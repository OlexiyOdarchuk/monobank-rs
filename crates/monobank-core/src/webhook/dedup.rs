//! Filtering redeliveries of the same webhook: a claim with a lease, then confirmed or
//! released.

use std::collections::{HashMap, VecDeque};
use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use tokio::time::Instant;

use crate::error::Result;
use crate::limit::BoxFuture;

/// How long a claim holds a webhook unless the receiver is told otherwise: 30 s.
///
/// Long enough for a handler that answers within the bank's 5 s, short enough that a
/// claim left behind (the process crashed, the handler's future was dropped) has run
/// out by the bank's first redelivery, 60 s later.
pub const DEFAULT_LEASE: Duration = Duration::from_secs(30);

/// What [`Deduper::claim`] found for a key.
///
/// | Variant | The key was | A receiver answers |
/// |---|---|---|
/// | [`Claimed`](Self::Claimed) | free: never seen, released, or its lease ran out | runs the handler, then confirms or releases |
/// | [`InProgress`](Self::InProgress) | claimed by another delivery whose lease has not run out | 503 ([`WebhookError::InProgress`](super::WebhookError::InProgress)), the bank delivers again later |
/// | [`Done`](Self::Done) | confirmed | 200 ([`Delivery::Duplicate`](super::Delivery::Duplicate)), the handler does not run |
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Claim {
    /// The key was free and is now in progress, held by the caller until the lease
    /// runs out.
    Claimed,
    /// Another delivery holds the key and its lease has not run out: its handler may
    /// still be running.
    InProgress,
    /// The key was confirmed: the webhook has been processed.
    Done,
}

/// Remembers which webhooks are being processed and which are done, so a redelivery is
/// not processed twice and an unfinished one is not lost.
///
/// The bank delivers a webhook again when it got no HTTP 200 in time (personal: after
/// 60 and 600 seconds), also when your handler did the work but answered too late. A
/// receiver asks the deduper about each verified webhook, by a key the API crate
/// documents (personal: `account|id` of the transaction; acquiring: `invoiceId` with
/// `modifiedDate`), never by the signature header: one webhook can arrive with
/// different valid signatures.
///
/// A key is in one of three states:
///
/// | State | [`claim`](Self::claim) answers | Leaves it by |
/// |---|---|---|
/// | free (absent) | [`Claim::Claimed`], and the key is now in progress until now + `lease` | `claim` |
/// | in progress, lease not run out | [`Claim::InProgress`] | [`confirm`](Self::confirm), [`release`](Self::release), or the lease running out (then it counts as free) |
/// | done | [`Claim::Done`] | the deduper forgetting it (its window: a count, a time) |
///
/// 1. [`claim`](Self::claim) checks the key and takes it **in one step**, so two
///    deliveries arriving together are not both processed: the second gets
///    `InProgress` and is answered 503, and the bank delivers it again later.
/// 2. When the handler succeeds, [`confirm`](Self::confirm) marks the key done; a
///    later delivery is a duplicate, answered 200.
/// 3. When the handler fails, [`release`](Self::release) frees the key and the answer
///    is 500, so the bank's next delivery is processed.
///
/// If neither comes (the process crashed, the bank hung up and the framework dropped
/// the handler's future), the lease runs out and the next delivery is processed. So the
/// lease must be shorter than the bank's first redelivery (60 s) and longer than your
/// handler takes; the receivers default to [`DEFAULT_LEASE`] (30 s). A handler that
/// outlives its lease can run at the same time as the redelivery's.
///
/// The receivers' closure form (`handle`, built on [`handle_with`](super::handle_with))
/// does steps 2 and 3 itself; with `receive`, call the receiver's `confirm(&event)` and
/// `release(&event)`.
///
/// Keys reach the deduper only after the signature verified, so a stranger cannot fill
/// it.
///
/// The SDK has [`MemoryDeduper`], which forgets everything when the process restarts.
/// In production, and with more than one instance of the service, implement this
/// trait over a store they share, with an expiry: Redis (`SET NX PX`), or a table with a
/// unique key and a time column. How long a done key is kept (the dedup window) is the
/// deduper's choice: at least the bank's redelivery span (about 11 minutes for
/// personal), and at least `max_event_age` (24 h) for the planned webhook relay.
///
/// If the store fails, return [`Error::Deduper`](crate::Error::Deduper): a failed
/// `claim` is answered 503 and the bank delivers the webhook again later.
///
/// Over a store with expiring records (the comments say what Redis would do):
///
/// ```
/// use std::time::Duration;
///
/// use monobank_core::{BoxFuture, Error};
/// use monobank_core::webhook::{Claim, Deduper};
///
/// /// A key-value store whose records can expire.
/// trait Store: Send + Sync {
///     /// Sets `key` if it is absent; `false` if it was there. Redis: `SET key value NX PX ttl`.
///     fn set_if_absent<'a>(&'a self, key: &'a str, value: &'static str, ttl: Duration)
///         -> BoxFuture<'a, std::io::Result<bool>>;
///     /// Redis: `GET key`; an expired record is absent.
///     fn get<'a>(&'a self, key: &'a str) -> BoxFuture<'a, std::io::Result<Option<String>>>;
///     /// Redis: `SET key value PX ttl`.
///     fn set<'a>(&'a self, key: &'a str, value: &'static str, ttl: Duration)
///         -> BoxFuture<'a, std::io::Result<()>>;
///     /// Deletes `key` only if it holds `value`. Redis: a short Lua script.
///     fn delete_if<'a>(&'a self, key: &'a str, value: &'static str)
///         -> BoxFuture<'a, std::io::Result<()>>;
/// }
///
/// struct StoreDeduper<S> {
///     store: S,
///     /// How long a done key is kept: 24 h covers the relay's `max_event_age`.
///     window: Duration,
/// }
///
/// fn failed(e: std::io::Error) -> Error {
///     Error::Deduper(Box::new(e))
/// }
///
/// impl<S: Store> Deduper for StoreDeduper<S> {
///     fn claim<'a>(&'a self, key: &'a str, lease: Duration)
///         -> BoxFuture<'a, monobank_core::Result<Claim>>
///     {
///         Box::pin(async move {
///             // The lease is the record's lifetime: when it runs out, the key is free.
///             if self.store.set_if_absent(key, "in-progress", lease).await.map_err(failed)? {
///                 return Ok(Claim::Claimed);
///             }
///             Ok(match self.store.get(key).await.map_err(failed)?.as_deref() {
///                 Some("done") => Claim::Done,
///                 // Still held, or freed just now: the bank delivers again either way.
///                 _ => Claim::InProgress,
///             })
///         })
///     }
///
///     fn confirm<'a>(&'a self, key: &'a str) -> BoxFuture<'a, monobank_core::Result<()>> {
///         Box::pin(async move { self.store.set(key, "done", self.window).await.map_err(failed) })
///     }
///
///     fn release<'a>(&'a self, key: &'a str) -> BoxFuture<'a, monobank_core::Result<()>> {
///         // Only a claim: a key another delivery confirmed stays done.
///         Box::pin(async move { self.store.delete_if(key, "in-progress").await.map_err(failed) })
///     }
/// }
/// ```
pub trait Deduper: Send + Sync {
    /// Takes `key` for `lease` if it is free, and says what it found: [`Claim`]. Free
    /// means never seen, released, or claimed with a lease that has run out. Two
    /// concurrent calls with the same free key must not both return
    /// [`Claim::Claimed`].
    ///
    /// # Errors
    ///
    /// [`Error::Deduper`](crate::Error::Deduper) if the store cannot answer.
    fn claim<'a>(&'a self, key: &'a str, lease: Duration) -> BoxFuture<'a, Result<Claim>>;

    /// Marks `key` done: the webhook was processed, and its deliveries from now on are
    /// [`Claim::Done`] for as long as the deduper keeps it. Called when the handler
    /// succeeded; a key that is not claimed (its record was evicted, say) is recorded
    /// as done all the same.
    ///
    /// # Errors
    ///
    /// [`Error::Deduper`](crate::Error::Deduper) if the store cannot answer.
    fn confirm<'a>(&'a self, key: &'a str) -> BoxFuture<'a, Result<()>>;

    /// Frees `key` if it is in progress, so its next delivery is processed. Called
    /// when the handler failed. A done key stays done (another delivery processed the
    /// webhook), and freeing an absent key is not an error.
    ///
    /// # Errors
    ///
    /// [`Error::Deduper`](crate::Error::Deduper) if the store cannot answer.
    fn release<'a>(&'a self, key: &'a str) -> BoxFuture<'a, Result<()>>;
}

impl<T: Deduper + ?Sized> Deduper for Arc<T> {
    fn claim<'a>(&'a self, key: &'a str, lease: Duration) -> BoxFuture<'a, Result<Claim>> {
        (**self).claim(key, lease)
    }

    fn confirm<'a>(&'a self, key: &'a str) -> BoxFuture<'a, Result<()>> {
        (**self).confirm(key)
    }

    fn release<'a>(&'a self, key: &'a str) -> BoxFuture<'a, Result<()>> {
        (**self).release(key)
    }
}

/// A [`Deduper`] in memory: the last `capacity` keys, the oldest forgotten first.
///
/// **It loses everything when the process restarts**, and instances of a service do
/// not share it. After a restart:
///
/// - a webhook the bank delivers again (because the old process answered too late or
///   not at all) is processed a second time;
/// - a webhook someone captured can be sent again and is accepted, since its signature
///   is still valid: the personal and acquiring webhooks carry no one-time token.
///
/// So it suits development, tests and a single instance that can live with that. In
/// production use a persistent one (see [`Deduper`] for an example).
///
/// The capacity bounds the memory: about two pointers, the key and a timestamp per
/// entry. Keys in progress and done keys count alike, and age is counted from the
/// claim. The bank redelivers within minutes, so it needs to hold the webhooks of the
/// last quarter of an hour or so; the default, 10 000, is plenty for most accounts. It
/// keeps no time bound: a done key stays until 10 000 newer ones push it out. The
/// empty key is never recorded: an event without an id cannot be told apart from
/// another one, so it is always claimed.
///
/// Leases are measured with tokio's clock (`tokio::time::Instant`), so a test with
/// `#[tokio::test(start_paused = true)]` and `tokio::time::advance` can run them out
/// without waiting. Expired leases are found when the key is asked about: nothing runs
/// in the background.
///
/// Safe for concurrent use; share it with an [`Arc`] or give it to a receiver.
///
/// ```
/// use std::time::Duration;
///
/// use monobank_core::webhook::{Claim, Deduper, MemoryDeduper};
///
/// # #[tokio::main(flavor = "current_thread")]
/// # async fn main() -> monobank_core::Result<()> {
/// let lease = Duration::from_secs(30);
/// let seen = MemoryDeduper::with_capacity(2);
/// assert_eq!(seen.claim("a", lease).await?, Claim::Claimed);
/// assert_eq!(seen.claim("a", lease).await?, Claim::InProgress); // the handler runs
/// seen.confirm("a").await?;
/// assert_eq!(seen.claim("a", lease).await?, Claim::Done); // a redelivery
/// seen.claim("b", lease).await?;
/// seen.claim("c", lease).await?; // "a" is the oldest: forgotten
/// assert_eq!(seen.claim("a", lease).await?, Claim::Claimed);
/// # Ok(())
/// # }
/// ```
pub struct MemoryDeduper {
    capacity: usize,
    state: Mutex<Entries>,
}

#[derive(Default)]
struct Entries {
    states: HashMap<Arc<str>, State>,
    /// The same keys, oldest claim first; the next to evict is at the front.
    order: VecDeque<Arc<str>>,
}

#[derive(Debug, Clone, Copy)]
enum State {
    InProgress { since: Instant, lease: Duration },
    Done,
}

impl Entries {
    /// Adds a new key at the back, evicting the oldest ones to stay within `capacity`.
    fn insert(&mut self, key: &str, state: State, capacity: usize) {
        while self.order.len() >= capacity {
            match self.order.pop_front() {
                Some(oldest) => {
                    self.states.remove(&oldest);
                }
                None => break,
            }
        }
        let key: Arc<str> = Arc::from(key);
        self.states.insert(Arc::clone(&key), state);
        self.order.push_back(key);
    }

    fn remove_from_order(&mut self, key: &str) -> Option<Arc<str>> {
        // The key asked about is usually a recent one: search from the back.
        let at = self.order.iter().rposition(|k| &**k == key)?;
        self.order.remove(at)
    }
}

impl MemoryDeduper {
    /// The capacity of [`MemoryDeduper::new`].
    pub const DEFAULT_CAPACITY: usize = 10_000;

    /// A deduper of the last [`DEFAULT_CAPACITY`](Self::DEFAULT_CAPACITY) keys.
    #[must_use]
    pub fn new() -> Self {
        Self::with_capacity(Self::DEFAULT_CAPACITY)
    }

    /// A deduper of the last `capacity` keys (at least one).
    #[must_use]
    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            capacity: capacity.max(1),
            state: Mutex::default(),
        }
    }

    /// The most keys it holds.
    #[must_use]
    pub fn capacity(&self) -> usize {
        self.capacity
    }

    /// How many keys it holds now, in progress (expired leases included) and done.
    #[must_use]
    pub fn len(&self) -> usize {
        self.lock().states.len()
    }

    /// Whether it holds no keys.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    fn lock(&self) -> MutexGuard<'_, Entries> {
        // Every change below leaves `states` and `order` consistent before anything
        // that could panic, so a poisoned lock holds valid data.
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn take(&self, key: &str, lease: Duration) -> Claim {
        if key.is_empty() {
            return Claim::Claimed;
        }
        let now = Instant::now();
        let claimed = State::InProgress { since: now, lease };
        let mut entries = self.lock();
        match entries.states.get_mut(key) {
            Some(State::Done) => Claim::Done,
            // A lease runs out after exactly `lease`; measured as a duration, so no
            // `Instant` arithmetic can overflow, whatever lease the caller gives.
            Some(State::InProgress { since, lease: held })
                if now.duration_since(*since) < *held =>
            {
                Claim::InProgress
            }
            Some(state) => {
                // An expired lease: the key is free, and taken anew. It moves to the
                // back, so it is not the next to be evicted while its handler runs.
                *state = claimed;
                if let Some(key) = entries.remove_from_order(key) {
                    entries.order.push_back(key);
                }
                Claim::Claimed
            }
            None => {
                entries.insert(key, claimed, self.capacity);
                Claim::Claimed
            }
        }
    }

    fn mark_done(&self, key: &str) {
        if key.is_empty() {
            return;
        }
        let mut entries = self.lock();
        match entries.states.get_mut(key) {
            Some(state) => *state = State::Done,
            None => entries.insert(key, State::Done, self.capacity),
        }
    }

    fn free(&self, key: &str) {
        let mut entries = self.lock();
        if matches!(entries.states.get(key), Some(State::InProgress { .. })) {
            entries.states.remove(key);
            entries.remove_from_order(key);
        }
    }
}

impl Default for MemoryDeduper {
    fn default() -> Self {
        Self::new()
    }
}

impl fmt::Debug for MemoryDeduper {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // The keys are transaction and invoice ids: count them, do not print them.
        f.debug_struct("MemoryDeduper")
            .field("capacity", &self.capacity)
            .field("len", &self.len())
            .finish()
    }
}

impl Deduper for MemoryDeduper {
    /// Never fails.
    fn claim<'a>(&'a self, key: &'a str, lease: Duration) -> BoxFuture<'a, Result<Claim>> {
        // Inside the future: a future that is never polled must not record anything.
        Box::pin(async move { Ok(self.take(key, lease)) })
    }

    /// Never fails.
    fn confirm<'a>(&'a self, key: &'a str) -> BoxFuture<'a, Result<()>> {
        Box::pin(async move {
            self.mark_done(key);
            Ok(())
        })
    }

    /// Never fails.
    fn release<'a>(&'a self, key: &'a str) -> BoxFuture<'a, Result<()>> {
        Box::pin(async move {
            self.free(key);
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LEASE: Duration = DEFAULT_LEASE;

    async fn claim(d: &MemoryDeduper, key: &str) -> Claim {
        d.claim(key, LEASE).await.unwrap()
    }

    /// Claims and confirms: a webhook processed.
    async fn process(d: &MemoryDeduper, key: &str) -> Claim {
        let claim = claim(d, key).await;
        if claim == Claim::Claimed {
            d.confirm(key).await.unwrap();
        }
        claim
    }

    #[tokio::test(start_paused = true)]
    async fn claim_confirm_and_duplicates() {
        let d = MemoryDeduper::with_capacity(10);
        assert_eq!(claim(&d, "tx-1").await, Claim::Claimed);
        assert_eq!(claim(&d, "tx-1").await, Claim::InProgress);
        d.confirm("tx-1").await.unwrap();
        assert_eq!(claim(&d, "tx-1").await, Claim::Done);
        // Done does not expire with the lease.
        tokio::time::advance(LEASE * 100).await;
        assert_eq!(claim(&d, "tx-1").await, Claim::Done);
        assert_eq!(claim(&d, "tx-2").await, Claim::Claimed);
        assert_eq!(d.len(), 2);
    }

    #[tokio::test(start_paused = true)]
    async fn a_lease_runs_out_after_exactly_its_length() {
        let d = MemoryDeduper::with_capacity(10);
        assert_eq!(claim(&d, "a").await, Claim::Claimed);
        tokio::time::advance(LEASE - Duration::from_millis(1)).await;
        assert_eq!(claim(&d, "a").await, Claim::InProgress);
        tokio::time::advance(Duration::from_millis(1)).await;
        // Free again, and taken by this call: the next one is in progress.
        assert_eq!(claim(&d, "a").await, Claim::Claimed);
        assert_eq!(claim(&d, "a").await, Claim::InProgress);
        assert_eq!(d.len(), 1);
        // Each claim has its own lease.
        assert_eq!(d.claim("b", Duration::ZERO).await.unwrap(), Claim::Claimed);
        assert_eq!(d.claim("b", Duration::MAX).await.unwrap(), Claim::Claimed);
        tokio::time::advance(LEASE * 1000).await;
        assert_eq!(claim(&d, "b").await, Claim::InProgress);
    }

    #[tokio::test(start_paused = true)]
    async fn release_frees_a_claim_but_never_a_done_key() {
        let d = MemoryDeduper::with_capacity(10);
        assert_eq!(claim(&d, "a").await, Claim::Claimed);
        d.release("a").await.unwrap();
        d.release("never-seen").await.unwrap();
        assert!(d.is_empty());
        assert_eq!(claim(&d, "a").await, Claim::Claimed);
        d.confirm("a").await.unwrap();
        d.release("a").await.unwrap();
        assert_eq!(claim(&d, "a").await, Claim::Done);
        // Confirming a key that is not there records it as done.
        d.confirm("evicted").await.unwrap();
        assert_eq!(claim(&d, "evicted").await, Claim::Done);
    }

    #[tokio::test(start_paused = true)]
    async fn capacity_is_respected_and_oldest_goes_first() {
        let d = MemoryDeduper::with_capacity(3);
        for k in ["a", "b", "c"] {
            assert_eq!(process(&d, k).await, Claim::Claimed);
        }
        // A duplicate does not refresh "a": eviction is by age, not by use.
        assert_eq!(claim(&d, "a").await, Claim::Done);
        assert_eq!(process(&d, "d").await, Claim::Claimed);
        assert_eq!(d.len(), 3);
        for k in ["b", "c", "d"] {
            assert_eq!(claim(&d, k).await, Claim::Done);
        }
        // "a" was evicted; seeing it again evicts "b", the oldest now.
        assert_eq!(process(&d, "a").await, Claim::Claimed);
        assert_eq!(process(&d, "b").await, Claim::Claimed);
        assert_eq!(d.len(), 3);
    }

    #[tokio::test(start_paused = true)]
    async fn a_reclaimed_key_moves_to_the_back() {
        let d = MemoryDeduper::with_capacity(2);
        assert_eq!(claim(&d, "a").await, Claim::Claimed);
        assert_eq!(process(&d, "b").await, Claim::Claimed);
        tokio::time::advance(LEASE).await;
        // The lease of "a" ran out: claimed anew, it is now younger than "b".
        assert_eq!(claim(&d, "a").await, Claim::Claimed);
        assert_eq!(process(&d, "c").await, Claim::Claimed);
        assert_eq!(claim(&d, "a").await, Claim::InProgress);
        assert_eq!(claim(&d, "b").await, Claim::Claimed, "b was evicted");
    }

    #[tokio::test(start_paused = true)]
    async fn a_released_key_leaves_the_order_too() {
        let d = MemoryDeduper::with_capacity(3);
        assert_eq!(claim(&d, "a").await, Claim::Claimed);
        d.release("a").await.unwrap();
        assert_eq!(process(&d, "a").await, Claim::Claimed);
        assert_eq!(process(&d, "b").await, Claim::Claimed);
        // Room for "c" without evicting: the released entry of "a" left the order,
        // so it cannot count against the capacity or evict the new "a".
        assert_eq!(process(&d, "c").await, Claim::Claimed);
        assert_eq!(claim(&d, "a").await, Claim::Done);
        assert_eq!(d.len(), 3);
    }

    #[tokio::test]
    async fn an_unpolled_call_changes_nothing() {
        let d = MemoryDeduper::with_capacity(2);
        drop(d.claim("a", LEASE));
        assert!(d.is_empty());
        assert_eq!(claim(&d, "a").await, Claim::Claimed);
        drop(d.release("a"));
        drop(d.confirm("a"));
        assert_eq!(claim(&d, "a").await, Claim::InProgress);
    }

    #[tokio::test]
    async fn empty_key_is_always_claimed_and_never_recorded() {
        let d = MemoryDeduper::with_capacity(2);
        assert_eq!(claim(&d, "").await, Claim::Claimed);
        assert_eq!(claim(&d, "").await, Claim::Claimed);
        d.confirm("").await.unwrap();
        assert_eq!(claim(&d, "").await, Claim::Claimed);
        assert!(d.is_empty());
    }

    #[test]
    fn zero_capacity_means_one() {
        assert_eq!(MemoryDeduper::with_capacity(0).capacity(), 1);
        assert_eq!(
            MemoryDeduper::default().capacity(),
            MemoryDeduper::DEFAULT_CAPACITY
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn concurrent_use_claims_each_key_once() {
        let d = Arc::new(MemoryDeduper::with_capacity(1_000));
        let tasks: Vec<_> = (0..16)
            .map(|_| {
                let d = Arc::clone(&d);
                tokio::spawn(async move {
                    let mut claimed = 0;
                    for i in 0..500 {
                        if d.claim(&i.to_string(), LEASE).await.unwrap() == Claim::Claimed {
                            claimed += 1;
                        }
                    }
                    claimed
                })
            })
            .collect();
        let mut total = 0;
        for t in tasks {
            total += t.await.unwrap();
        }
        assert_eq!(total, 500);
        assert_eq!(d.len(), 500);
    }

    #[tokio::test]
    async fn debug_does_not_show_keys() {
        let d = MemoryDeduper::with_capacity(5);
        claim(&d, "UA213223130000026007233566001").await;
        let debug = format!("{d:?}");
        assert!(!debug.contains("UA2132"), "{debug}");
        assert!(debug.contains("len: 1"), "{debug}");
    }

    #[test]
    fn usable_as_shared_trait_object() {
        fn check<T: Deduper + 'static>(_: &T) {}
        let shared: Arc<dyn Deduper> = Arc::new(MemoryDeduper::new());
        check(&shared);
    }

    #[test]
    fn a_poisoned_lock_is_still_usable() {
        let d = Arc::new(MemoryDeduper::with_capacity(5));
        let poisoner = Arc::clone(&d);
        let panicked = std::thread::spawn(move || {
            let _guard = poisoner.state.lock().unwrap();
            panic!("poison the lock");
        })
        .join();
        assert!(panicked.is_err());
        assert!(d.state.is_poisoned());
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        runtime.block_on(async {
            assert_eq!(claim(&d, "a").await, Claim::Claimed);
            assert_eq!(claim(&d, "a").await, Claim::InProgress);
        });
    }
}
