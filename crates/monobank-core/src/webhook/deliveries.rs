//! What one process knows about the deliveries it is handling: which events and which
//! payments, orders or invoices are being handled now, which events were handled but
//! could not be recorded, and how many deliveries still run. The [`Deduper`] knows the
//! rest, and it alone is shared between processes and outlives them.
//!
//! Everything here is keyed by a verified event: a receiver comes here only after the
//! signature, so a forged delivery is never held, never waits and is never remembered.
//! Hidden: glue between our crates, not API.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet, VecDeque};
use std::convert::Infallible;
use std::fmt;
use std::future::Future;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use tokio::sync::{OwnedMutexGuard, oneshot, watch};
use tokio::task::JoinHandle;
use tokio::time::Instant;

use super::dedup::Deduper;
use super::{Delivery, Pending, StoreTime, WebhookError, WebhookNotice, claim_held, key_of};
use crate::report::Sighting;
use crate::webhook_body::DedupKey;

type BoxError = Box<dyn std::error::Error + Send + Sync + 'static>;

/// How many events that were handled but not recorded a process remembers. They come
/// one per failed `confirm`, so this many is a store that has been down for long.
const MAX_UNRECORDED: usize = 1024;

/// What a receiver's `on_notice` keeps.
#[doc(hidden)]
pub type NoticeHook = Arc<dyn Fn(&WebhookNotice) + Send + Sync + 'static>;

/// How long a direct `handle` or `receive` waits for another delivery, from its arrival:
/// with the 2 s its claim in the store may take after that, it answers within the 5 s the
/// bank waits (personal, the shortest of the APIs). The key fetch is inside it.
const DIRECT_WAIT: Duration = Duration::from_secs(3);

/// The deliveries of one receiver (its clones share it), with its deduper.
#[doc(hidden)]
#[derive(Clone)]
pub struct Deliveries {
    shared: Arc<Shared>,
}

struct Shared {
    dedup: Arc<dyn Deduper>,
    lease: Duration,
    /// The API's name, first in every key.
    api: &'static str,
    on_notice: Option<NoticeHook>,
    /// One delivery of an event at a time, by its dedup key.
    events: KeyLocks,
    /// One state of a payment, order or invoice at a time, by its serial key.
    objects: KeyLocks,
    unrecorded: Mutex<Unrecorded>,
    counts: watch::Sender<Counts>,
}

#[derive(Clone, Copy, Default)]
struct Counts {
    /// How many deliveries run now.
    running: usize,
    /// How many were cut where they waited: the runtime of their task ended.
    cut: usize,
}

impl fmt::Debug for Deliveries {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // The keys are transaction and invoice ids: counts only.
        f.debug_struct("Deliveries")
            .field("dedup_lease", &self.shared.lease)
            .field("running", &self.shared.counts.borrow().running)
            .finish_non_exhaustive()
    }
}

impl Deliveries {
    /// `api` begins the key of every event, `<api>|<the event's own key>`: receivers of
    /// several APIs may share one store, and an id of one is not an id of another.
    #[must_use]
    pub fn new(
        dedup: Arc<dyn Deduper>,
        lease: Duration,
        api: &'static str,
        on_notice: Option<NoticeHook>,
    ) -> Self {
        Self {
            shared: Arc::new(Shared {
                dedup,
                lease,
                api,
                on_notice,
                events: KeyLocks::default(),
                objects: KeyLocks::default(),
                unrecorded: Mutex::default(),
                counts: watch::Sender::new(Counts::default()),
            }),
        }
    }

    /// Whether the app hears notices.
    #[must_use]
    pub fn hears_notices(&self) -> bool {
        self.shared.on_notice.is_some()
    }

    /// Gives `notice` to the app's hook. A panic in it changes nothing.
    pub fn notify(&self, notice: &WebhookNotice) {
        let Some(hook) = &self.shared.on_notice else {
            return;
        };
        // AssertUnwindSafe: the hook only borrows the notice, and nothing of ours is used
        // after a panic in it.
        let call = std::panic::AssertUnwindSafe(|| hook(notice));
        if std::panic::catch_unwind(call).is_err() {
            tracing::warn!("monobank: the on_notice hook panicked; the answer is unchanged");
        }
    }

    /// The lease of a claim.
    #[must_use]
    pub fn lease(&self) -> Duration {
        self.shared.lease
    }

    /// A delivery handled by a direct call, which has just arrived: dropping the call's
    /// future is what ends it.
    pub fn direct(&self) -> Origin {
        Origin {
            running: Some(self.start(false)),
            wait: Wait::Until(Instant::now() + DIRECT_WAIT),
            seen: None,
            store_time: StoreTime::new(Instant::now()),
        }
    }

    /// A delivery handled in a task apart from its request. The request keeps the
    /// sender: dropping it says the request is over. The task keeps the [`Detached`].
    #[cfg(any(test, feature = "axum", feature = "actix-web"))]
    pub(super) fn detached(&self) -> (oneshot::Sender<Infallible>, Origin, Detached) {
        let (request, gone) = oneshot::channel();
        let origin = Origin {
            running: None,
            wait: Wait::WhileRequested(gone),
            seen: None,
            store_time: StoreTime::new(Instant::now()),
        };
        (request, origin, Detached(self.start(true)))
    }

    fn start(&self, detached: bool) -> Running {
        self.shared.counts.send_modify(|counts| counts.running += 1);
        Running {
            counts: self.shared.counts.clone(),
            cut_if_dropped: detached,
        }
    }

    /// Waits until no delivery runs, `limit` at most; how many did not finish: those that
    /// still run, and those that were cut.
    pub async fn wait(&self, limit: Duration) -> usize {
        let mut counts = self.shared.counts.subscribe();
        // The sender lives in `self`, so the only way out besides zero is the limit.
        let _ = tokio::time::timeout(limit, counts.wait_for(|counts| counts.running == 0)).await;
        let counts = *self.shared.counts.borrow();
        counts.running + counts.cut
    }

    /// Takes `event` for its handler: waits for a delivery of the same event, then for
    /// another state of the same payment, order or invoice, then claims it in the
    /// deduper.
    ///
    /// In a task apart from its request (the ready routes), a repeat waits while its
    /// request lives: the first delivery's result is its answer, and once nobody waits
    /// for the answer, the bank sends the event again. Another state is an event of its
    /// own and waits to the end: the bank may have given it its last attempt. A direct
    /// call cannot see its request, so either waits [`DIRECT_WAIT`] at most.
    ///
    /// # Errors
    /// As the public `claim`; [`WebhookError::InProgress`] also for a delivery that
    /// stopped waiting.
    pub async fn claim<T: DedupKey>(
        &self,
        event: T,
        origin: &mut Origin,
    ) -> Result<Delivery<Pending<T>>, WebhookError> {
        let key = key_of(&event).map(|key| format!("{}|{key}", self.shared.api));
        let object = event
            .serial_key()
            .filter(|key| !key.is_empty())
            .map(Cow::into_owned);
        let event_lock = match &key {
            Some(key) => Some(
                origin
                    .repeat(self.shared.events.lock(key))
                    .await
                    .ok_or(WebhookError::InProgress)?,
            ),
            None => None,
        };
        if key.as_deref().is_some_and(|key| self.unrecorded().has(key)) {
            return Ok(Delivery::Duplicate);
        }
        // Always after the event's own lock, so two deliveries cannot wait for each
        // other.
        let object_lock = match &object {
            Some(object) => Some(
                origin
                    .another_state(self.shared.objects.lock(object))
                    .await
                    .ok_or(WebhookError::InProgress)?,
            ),
            None => None,
        };
        let held = Held {
            deliveries: self.clone(),
            locks: Arc::new(Mutex::new(Some(Locks {
                _event: event_lock,
                _object: object_lock,
            }))),
            expiry: None,
            running: None,
            seen: origin.seen.take(),
        };
        let dedup = Arc::clone(&self.shared.dedup);
        let store_time = &origin.store_time;
        claim_held(dedup, event, key, self.shared.lease, Some(held), store_time).await
    }

    /// [`claim`](Self::claim) for a caller that processes the event itself: the
    /// delivery runs until its [`Pending`] is gone, and holds its event and object until
    /// then or until its lease ends. Nothing tells a caller that is slow from one that
    /// lost the `Pending`, and the claim in the store ends then too.
    ///
    /// # Errors
    /// As [`claim`](Self::claim).
    pub async fn receive<T: DedupKey>(
        &self,
        event: T,
        mut origin: Origin,
    ) -> Result<Delivery<Pending<T>>, WebhookError> {
        let mut delivery = self.claim(event, &mut origin).await?;
        if let Delivery::New(Pending {
            held: Some(held), ..
        }) = &mut delivery
        {
            held.running = origin.running;
            held.let_go_after(self.shared.lease);
        }
        Ok(delivery)
    }

    /// Claims `event`, runs `handler` on it, and confirms or releases it.
    ///
    /// # Errors
    /// As the public `handle_with`.
    pub async fn handle<T, F, Fut, E>(
        &self,
        event: T,
        mut origin: Origin,
        handler: F,
    ) -> Result<(), WebhookError>
    where
        T: DedupKey,
        F: FnOnce(T) -> Fut,
        Fut: Future<Output = Result<(), E>>,
        E: Into<BoxError>,
    {
        match self.claim(event, &mut origin).await? {
            Delivery::New(pending) => pending.handle(handler).await,
            Delivery::Duplicate => Ok(()),
        }
    }

    fn unrecorded(&self) -> MutexGuard<'_, Unrecorded> {
        // Each change is one insertion into both collections; a panic between them (out
        // of memory) leaves at worst a key that is not pushed out.
        self.shared
            .unrecorded
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    #[cfg(test)]
    pub(super) fn keys_in_memory(&self) -> usize {
        self.shared.events.len() + self.shared.objects.len() + self.unrecorded().keys.len()
    }
}

/// Runs `handler` on `event`, for `limit` at most; a zero limit is none.
///
/// Past the limit the handler's future is dropped where it waits, so a write it had
/// begun may be left halfway: that is why receivers have no limit unless told to.
///
/// # Errors
/// The handler's error, or that it was stopped.
#[doc(hidden)]
pub async fn within_limit<T, F, Fut, E>(
    limit: Duration,
    handler: F,
    event: T,
) -> Result<(), BoxError>
where
    F: FnOnce(T) -> Fut,
    Fut: Future<Output = Result<(), E>>,
    E: Into<BoxError>,
{
    let run = handler(event);
    if limit.is_zero() {
        return run.await.map_err(Into::into);
    }
    match tokio::time::timeout(limit, run).await {
        Ok(result) => result.map_err(Into::into),
        Err(_) => {
            Err("the webhook handler did not finish within its time limit and was stopped".into())
        }
    }
}

/// Where a delivery comes from, and so how long it may wait for another.
#[doc(hidden)]
#[must_use]
pub struct Origin {
    /// A direct call counts as running until this is dropped; `None` for a delivery in a
    /// task of its own, whose [`Detached`] counts.
    running: Option<Running>,
    wait: Wait,
    /// What is to be reported of the event, given to its [`Pending`] if it is new.
    seen: Option<Sighting>,
    store_time: StoreTime,
}

enum Wait {
    Until(Instant),
    #[cfg_attr(
        not(any(test, feature = "axum", feature = "actix-web")),
        allow(
            dead_code,
            reason = "only the ready routes run apart from their request"
        )
    )]
    WhileRequested(oneshot::Receiver<Infallible>),
}

impl Origin {
    /// With what the receiver saw in the event, whose signature it has checked: reported
    /// once a handler's result is the answer, and not at all without one.
    pub fn with_sighting(mut self, seen: Option<Sighting>) -> Self {
        self.seen = seen;
        self
    }

    /// The time the delivery's stores have before the handler, for a receiver that asks one
    /// more besides the deduper.
    #[must_use]
    pub fn store_time(&self) -> StoreTime {
        self.store_time.clone()
    }

    /// `wait`'s result, for a repeat, or `None` when it is not worth waiting any more.
    async fn repeat<F: Future>(&mut self, wait: F) -> Option<F::Output> {
        let gone = match &mut self.wait {
            // What is free is taken even if no time is left.
            Wait::Until(limit) => return tokio::time::timeout_at(*limit, wait).await.ok(),
            Wait::WhileRequested(gone) => gone,
        };
        let mut wait = std::pin::pin!(wait);
        let mut gone = std::pin::pin!(gone);
        std::future::poll_fn(|cx| {
            // What is free is taken even if the request just ended: only waiting stops.
            if let std::task::Poll::Ready(done) = wait.as_mut().poll(cx) {
                return std::task::Poll::Ready(Some(done));
            }
            gone.as_mut().poll(cx).map(|_| None)
        })
        .await
    }

    /// `wait`'s result, for another state of an object.
    async fn another_state<F: Future>(&self, wait: F) -> Option<F::Output> {
        match &self.wait {
            Wait::Until(limit) => tokio::time::timeout_at(*limit, wait).await.ok(),
            Wait::WhileRequested(_) => Some(wait.await),
        }
    }
}

/// One running delivery, while it lives.
struct Running {
    counts: watch::Sender<Counts>,
    /// Whether being dropped means that it was cut. For a direct call it does not: its
    /// request may have ended, or it finished; the call cannot tell.
    cut_if_dropped: bool,
}

impl Drop for Running {
    fn drop(&mut self) {
        // A panic is no cut: the delivery was answered 500.
        let cut = self.cut_if_dropped && !std::thread::panicking();
        self.counts.send_modify(|counts| {
            counts.running = counts.running.saturating_sub(1);
            counts.cut += usize::from(cut);
        });
        if cut {
            tracing::warn!(
                "monobank: a webhook delivery was cut before it finished: the runtime of its \
                 task ended; its event is held until its claim in the deduper runs out"
            );
        }
    }
}

/// A delivery in a task of its own, kept by that task. Dropped before
/// [`finished`](Self::finished), the delivery was cut.
#[cfg(any(test, feature = "axum", feature = "actix-web"))]
#[cfg_attr(
    not(any(feature = "axum", feature = "actix-web")),
    allow(dead_code, reason = "a test of core alone only holds it")
)]
pub(super) struct Detached(Running);

#[cfg(any(test, feature = "axum", feature = "actix-web"))]
#[cfg_attr(
    not(any(feature = "axum", feature = "actix-web")),
    allow(dead_code, reason = "a test of core alone only holds it")
)]
impl Detached {
    /// The delivery came to its end, unless its handler's task was cut on the way.
    pub(super) fn finished(mut self, handler_was_cut: bool) {
        self.0.cut_if_dropped = handler_was_cut;
    }
}

/// What a claimed event holds in the process until its [`Pending`] is gone.
pub(super) struct Held {
    deliveries: Deliveries,
    /// `None` once the lease of a `Pending` given to the caller ended.
    locks: Arc<Mutex<Option<Locks>>>,
    /// Takes `locks` when that lease ends.
    expiry: Option<Expiry>,
    /// Set for a `Pending` given to the caller, which outlives the call that made it.
    running: Option<Running>,
    seen: Option<Sighting>,
}

/// The locks of an event and of its object, let go in this order.
struct Locks {
    _event: Option<KeyLock>,
    _object: Option<KeyLock>,
}

struct Expiry(JoinHandle<()>);

impl Drop for Expiry {
    fn drop(&mut self) {
        self.0.abort();
    }
}

impl Held {
    /// The event is answered with `status`: gives what was seen in it.
    pub(super) fn answered(&mut self, status: u16) {
        if let Some(seen) = self.seen.take() {
            seen.answered(status);
        }
    }

    pub(super) fn notify(&self, notice: &WebhookNotice) {
        self.deliveries.notify(notice);
    }

    /// Lets the locks go once `lease` ends, wherever this is by then.
    fn let_go_after(&mut self, lease: Duration) {
        let locks = Arc::downgrade(&self.locks);
        self.expiry = Some(Expiry(tokio::spawn(async move {
            tokio::time::sleep(lease).await;
            if let Some(locks) = locks.upgrade() {
                let ended = locks.lock().unwrap_or_else(PoisonError::into_inner).take();
                drop(ended);
            }
        })));
    }

    /// Keeps the locks for as long as this lives: the event is being handled, recorded or
    /// freed, so it is not lost. Does nothing once the lease ended.
    pub(super) fn keep(&mut self) {
        self.expiry = None;
    }

    /// Remembers `key`, whose event was handled, unless told that it was recorded: also
    /// when the call that records it is dropped or panics halfway.
    pub(super) fn recording<'a>(&'a self, key: &'a str) -> Recording<'a> {
        Recording {
            deliveries: &self.deliveries,
            key,
            recorded: false,
        }
    }
}

pub(super) struct Recording<'a> {
    deliveries: &'a Deliveries,
    key: &'a str,
    pub(super) recorded: bool,
}

impl Drop for Recording<'_> {
    fn drop(&mut self) {
        if !self.recorded {
            self.deliveries.unrecorded().add(self.key);
        }
    }
}

/// The keys of the last events that were handled but not recorded, the oldest first.
#[derive(Default)]
struct Unrecorded {
    keys: HashSet<Arc<str>>,
    order: VecDeque<Arc<str>>,
}

impl Unrecorded {
    fn has(&self, key: &str) -> bool {
        self.keys.contains(key)
    }

    fn add(&mut self, key: &str) {
        let key: Arc<str> = Arc::from(key);
        if !self.keys.insert(Arc::clone(&key)) {
            return;
        }
        self.order.push_back(key);
        if self.order.len() > MAX_UNRECORDED
            && let Some(oldest) = self.order.pop_front()
        {
            self.keys.remove(&oldest);
        }
    }
}

/// A lock per key, in the order asked for, kept only while somebody holds or waits for
/// it.
#[derive(Clone, Default)]
struct KeyLocks {
    locks: Arc<Mutex<HashMap<Arc<str>, Entry>>>,
}

struct Entry {
    lock: Arc<tokio::sync::Mutex<()>>,
    /// Those who hold it or wait for it; the last one takes the entry away.
    users: usize,
}

struct KeyLock {
    // Before the ticket: the entry may go only once the lock is free.
    _guard: OwnedMutexGuard<()>,
    _ticket: Ticket,
}

struct Ticket {
    locks: KeyLocks,
    key: Arc<str>,
}

impl Drop for Ticket {
    fn drop(&mut self) {
        let mut locks = self.locks.entries();
        if let Some(entry) = locks.get_mut(&self.key) {
            entry.users = entry.users.saturating_sub(1);
            if entry.users == 0 {
                locks.remove(&self.key);
            }
        }
    }
}

impl KeyLocks {
    fn entries(&self) -> MutexGuard<'_, HashMap<Arc<str>, Entry>> {
        // The count and the entry change together, without anything between that panics.
        self.locks.lock().unwrap_or_else(PoisonError::into_inner)
    }

    async fn lock(&self, key: &str) -> KeyLock {
        let key: Arc<str> = Arc::from(key);
        let lock = {
            let mut locks = self.entries();
            let entry = locks.entry(Arc::clone(&key)).or_insert_with(|| Entry {
                lock: Arc::default(),
                users: 0,
            });
            entry.users += 1;
            Arc::clone(&entry.lock)
        };
        let ticket = Ticket {
            locks: self.clone(),
            key,
        };
        KeyLock {
            _guard: lock.lock_owned().await,
            _ticket: ticket,
        }
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.entries().len()
    }
}
