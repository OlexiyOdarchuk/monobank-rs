//! Building blocks of webhook receivers: the bank's key, redelivery filtering, body
//! limits, and what to answer.
//!
//! The receivers of `monobank-personal` and `monobank-acquiring` are built from these
//! pieces; most programs use those receivers and meet only [`Delivery`],
//! [`WebhookError`] and the [`Deduper`] they plug in. The pieces are public so a
//! receiver of your own (another framework, another flow) can reuse them.
//!
//! What a receiver does with a request, in order:
//!
//! 1. Refuses a body over its limit ([`check_body_size`], default
//!    [`DEFAULT_MAX_BODY_BYTES`]): [`WebhookError::TooLarge`]. Set the same limit in
//!    your framework, so a huge body is not read into memory in the first place.
//! 2. Verifies the signature with the bank's key from a [`KeyCache`], fetching the key
//!    again when the bank rotated it: [`WebhookError::Signature`] if it does not
//!    verify, [`WebhookError::KeyUnavailable`] if there is no key to verify with.
//! 3. Parses the body: [`WebhookError::InvalidBody`]. A receiver may then set an
//!    event aside without claiming it: one too old ([`Delivery::Stale`]), or one for
//!    an account it was not told to handle ([`Delivery::OtherAccount`]). Both are
//!    answered 200.
//! 4. Claims the event's [`DedupKey`] in the [`Deduper`] for a lease (default
//!    [`DEFAULT_LEASE`], 30 s; from [`MIN_LEASE`] to [`MAX_LEASE`], 1 to 59 s):
//!    [`Delivery::Duplicate`] if the event was processed
//!    already, [`WebhookError::InProgress`] (503) if another delivery of it is being
//!    processed now. The API crates' receivers first wait for a delivery of the same
//!    event in their own process, so there the 503 is about another process.
//! 5. Runs your handler with the new event, then **confirms** the key if the handler
//!    succeeded (later deliveries are duplicates) or **releases** it if it failed (the
//!    bank's redelivery is processed).
//!
//! If step 5 never ends (the process crashed, or the bank hung up and the framework
//! dropped the request's future), the claim expires and a later delivery
//! can be processed. Retry rules depend on the API. A delivery that arrives
//! while the lease of such a claim holds is answered 503, allowing a later retry.
//!
//! Each call to the deduper has 2 s, measured with tokio's timer: claiming, confirming and
//! releasing need a tokio runtime with time enabled. In the personal receiver the
//! claim and what the relay asks its record before the handler share a limit: until 4 s after
//! the delivery arrived, or 2 s together if that is later.
//!
//! Receivers have two ways in, and the difference is step 5:
//!
//! - **Recommended: `handle(&headers, &body, |event| async { .. })`**, one call (built
//!   on [`handle_with`]); with axum, `into_router(handler)`, with actix-web,
//!   `into_actix_resource(path, handler)`. The receiver runs your
//!   closure, confirms the key when it succeeds, and when it fails releases the key
//!   and answers [`WebhookError::Handler`] (HTTP 500), so the bank's redelivery is
//!   processed. You never see the claim.
//! - **`receive(&headers, &body)`**, for full control (built on [`claim`]): it returns
//!   [`Delivery::New`] with a [`Pending`] event, which you process yourself and then
//!   [`confirm`](Pending::confirm) or [`release`](Pending::release). A `Pending` you
//!   drop is safe: its claim holds until the lease runs out (a redelivery is answered
//!   503 until then and processed after it).
//!
//! [`WebhookError::status`] is the HTTP status to answer with; with the `axum` or the
//! `actix-web` feature a handler can return the error as is.
//!
//! A receiver of your own, with the closure flow (the signature check is a stand-in
//! for the real one of the API crate):
//!
//! ```
//! use std::borrow::Cow;
//! use http::HeaderMap;
//! use monobank_core::SignatureError;
//! use monobank_core::webhook::{
//!     DEFAULT_LEASE, DEFAULT_MAX_BODY_BYTES, DedupKey, Deduper, InvalidBody, MemoryDeduper,
//!     WebhookError, check_body_size, handle_with,
//! };
//!
//! #[derive(serde::Deserialize)]
//! struct Payment {
//!     id: String,
//!     amount: i64,
//! }
//!
//! impl DedupKey for Payment {
//!     fn dedup_key(&self) -> Option<Cow<'_, str>> {
//!         Some(Cow::Borrowed(&self.id))
//!     }
//! }
//!
//! struct Receiver<D> {
//!     dedup: D,
//! }
//!
//! impl<D: Deduper> Receiver<D> {
//!     async fn handle<F, Fut, E>(&self, headers: &HeaderMap, body: &[u8], handler: F)
//!         -> Result<(), WebhookError>
//!     where
//!         F: FnOnce(Payment) -> Fut,
//!         Fut: Future<Output = Result<(), E>>,
//!         E: Into<Box<dyn std::error::Error + Send + Sync + 'static>>,
//!     {
//!         check_body_size(body, DEFAULT_MAX_BODY_BYTES)?;
//!         // Stand-in: the API crate verifies `X-Sign` with the bank's key here.
//!         if headers.get("x-sign").is_none() {
//!             return Err(SignatureError::Missing.into());
//!         }
//!         let payment: Payment = serde_json::from_slice(body).map_err(InvalidBody::json)?;
//!         handle_with(&self.dedup, payment, DEFAULT_LEASE, handler).await
//!     }
//! }
//!
//! # #[tokio::main(flavor = "current_thread")]
//! # async fn main() {
//! let receiver = Receiver { dedup: MemoryDeduper::new() };
//! let mut headers = HeaderMap::new();
//! headers.insert("x-sign", "signed".parse().unwrap());
//! let body = br#"{"id":"p1","amount":100}"#;
//!
//! // The database is down: 500, and the event is released...
//! let err = receiver
//!     .handle(&headers, body, |_| async { Err("database down") })
//!     .await
//!     .unwrap_err();
//! assert_eq!(err.status(), 500);
//!
//! // ...so the bank's redelivery is processed, and confirmed.
//! receiver
//!     .handle(&headers, body, |p| async move {
//!         assert_eq!(p.amount, 100);
//!         Ok::<_, std::convert::Infallible>(())
//!     })
//!     .await
//!     .unwrap();
//!
//! // Another redelivery is a duplicate: answered 200, the handler does not run.
//! let ran = std::cell::Cell::new(false);
//! receiver
//!     .handle(&headers, body, |_| async {
//!         ran.set(true);
//!         Ok::<_, std::convert::Infallible>(())
//!     })
//!     .await
//!     .unwrap();
//! assert!(!ran.get());
//! # }
//! ```

#[doc(hidden)]
#[path = "body.rs"]
pub mod __body;
#[cfg(feature = "actix-web")]
mod actix;
mod dedup;
mod deliveries;
mod keys;
#[cfg(any(feature = "axum", feature = "actix-web"))]
mod serve;

use std::borrow::Cow;
use std::convert::Infallible;
use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use http::StatusCode;
use tokio::time::Instant;

pub use dedup::{
    Claim, ClaimToken, DEFAULT_LEASE, Deduper, MAX_LEASE, MIN_LEASE, MemoryDeduper, check_lease,
};
pub use keys::{BankKey, DEFAULT_MIN_REFRESH_INTERVAL, KeyCache, KeyUnavailable};

/// The actix-web glue of the API crates' resources. Not API.
#[cfg(feature = "actix-web")]
#[doc(hidden)]
pub mod __actix {
    pub use super::__body::BodyError;
    pub use super::actix::{
        accepted, malformed_headers, not_allowed, read_body, request_headers, request_method,
        response,
    };
}
#[doc(hidden)]
pub use deliveries::{Deliveries, NoticeHook, Origin, within_limit};
#[cfg(any(feature = "axum", feature = "actix-web"))]
#[doc(hidden)]
pub use serve::{DetachedHandler, run_detached};

use deliveries::Held;

use crate::error::{Error, SignatureError};
pub use crate::webhook_body::{DedupKey, InvalidBody};
#[doc(hidden)]
pub use crate::webhook_body::{REPEATED_KEY, has_repeated_key, refuse_repeated_keys};

/// Time to read a whole request body in the ready routers and resources.
/// Webhooks are small JSON messages sent at once. The personal API even gives
/// the whole exchange just five seconds.
pub const DEFAULT_BODY_TIMEOUT: Duration = Duration::from_secs(10);

/// The largest webhook body a receiver accepts unless told otherwise: 1 MiB.
///
/// Real webhooks are a few kilobytes (personal: one statement item; acquiring: one
/// invoice, with its basket). The limit keeps a stranger from making the receiver hold
/// a gigabyte in memory.
pub const DEFAULT_MAX_BODY_BYTES: usize = 1024 * 1024;

/// Checks that a webhook body is at most `max` bytes.
///
/// It runs after the body was read, so it only protects what comes next; set the same
/// limit in your framework too (in axum: `DefaultBodyLimit::max(DEFAULT_MAX_BODY_BYTES)`),
/// so a larger body is refused while it is being read.
///
/// ```
/// use monobank_core::webhook::{DEFAULT_MAX_BODY_BYTES, WebhookError, check_body_size};
///
/// assert!(check_body_size(b"{}", DEFAULT_MAX_BODY_BYTES).is_ok());
/// let err = check_body_size(&[b' '; 11], 10).unwrap_err();
/// assert!(matches!(err, WebhookError::TooLarge { limit: 10 }));
/// assert_eq!(err.status(), 413);
/// ```
///
/// # Errors
///
/// [`WebhookError::TooLarge`] if the body is longer than `max`.
pub fn check_body_size(body: &[u8], max: usize) -> Result<(), WebhookError> {
    if body.len() > max {
        Err(WebhookError::TooLarge { limit: max })
    } else {
        Ok(())
    }
}

/// What a webhook receiver got: a new event, one already processed, (a receiver with
/// an age limit) one too old to process as new, or (a receiver with a set of accounts)
/// one for another account.
///
/// Answer all with HTTP 200: a duplicate is the bank delivering again what it thinks
/// you did not get, and anything but 200 makes it try again. (A delivery of an event
/// that another delivery is processing right now is none of them: it is
/// [`WebhookError::InProgress`], answered 503.)
///
/// From a receiver's `receive`, `New` holds a [`Pending`]: the event with its claim,
/// to [`confirm`](Pending::confirm) or [`release`](Pending::release) when you have
/// processed it. The receivers' closure form (`handle`, see [`handle_with`]) does that
/// for you.
///
/// `S` is what `Stale` holds. It is [`Infallible`] unless the receiver has an age
/// limit, so `Stale` cannot occur and a `match` needs no arm for it. Acquiring's
/// receiver, whose `max_age` sets deliveries aside, uses
/// `Delivery<Pending<Invoice>, Invoice>`: a stale event is never claimed, so it comes
/// as the bare event, with nothing to confirm or release.
///
/// `O` is what `OtherAccount` holds, [`Infallible`] in the same way unless the
/// receiver can be limited to some accounts. The personal receiver, whose `accounts`
/// sets the accounts it handles, uses
/// `Delivery<Pending<WebhookEvent>, WebhookEvent, WebhookEvent>`.
#[derive(Debug, Clone, PartialEq, Eq)]
#[must_use]
pub enum Delivery<T, S = Infallible, O = Infallible> {
    /// A webhook not seen before (by the receiver's [`Deduper`]): process it.
    New(T),
    /// A redelivery of a webhook that was already processed, or a request with no event
    /// to process (the bank's empty test POST to a personal or corporate receiver): do
    /// nothing. In both cases answer 200.
    Duplicate,
    /// A verified event older than the receiver's age limit (acquiring's `max_age`):
    /// not claimed in the deduper, and not processed as new. Reconcile it with the
    /// bank's current state, or ignore it.
    Stale(S),
    /// A verified event for an account outside the set the receiver was given
    /// (personal's `accounts`): not claimed in the deduper, and not processed. Answer
    /// 200.
    OtherAccount(O),
}

impl<T, S, O> Delivery<T, S, O> {
    /// The event, if it is new.
    #[must_use]
    pub fn into_new(self) -> Option<T> {
        match self {
            Self::New(event) => Some(event),
            Self::Duplicate | Self::Stale(_) | Self::OtherAccount(_) => None,
        }
    }

    /// Whether it is a redelivery of a webhook already processed, or a request with no
    /// event to process (the bank's empty test POST to a personal or corporate
    /// receiver). In both cases answer 200.
    #[must_use]
    pub fn is_duplicate(&self) -> bool {
        matches!(self, Self::Duplicate)
    }

    /// Whether it was set aside as too old.
    #[must_use]
    pub fn is_stale(&self) -> bool {
        matches!(self, Self::Stale(_))
    }

    /// Whether it was set aside as an event for another account.
    #[must_use]
    pub fn is_other_account(&self) -> bool {
        matches!(self, Self::OtherAccount(_))
    }
}

/// The key of `event`, if it has a usable one.
fn key_of<T: DedupKey>(event: &T) -> Option<Cow<'_, str>> {
    event.dedup_key().filter(|key| !key.is_empty())
}

/// A new webhook event with its claim in the [`Deduper`]: what a receiver's `receive`
/// returns in [`Delivery::New`].
///
/// Read the event with [`event`](Self::event), process it, then:
///
/// - [`confirm`](Self::confirm) when processing succeeded: the bank's later deliveries
///   are [`Delivery::Duplicate`];
/// - [`release`](Self::release) when it failed, before answering with an error: the
///   bank's redelivery is processed.
///
/// Dropping it without either is safe: the claim holds until its lease runs out, so
/// deliveries until then are answered 503 and the one after is processed again. No
/// release runs on drop (it would need the deduper's I/O).
///
/// The claim's token stays inside: a release frees only this claim, never a later
/// one made by a redelivery after the lease ran out. An event without a dedup key was
/// never recorded, and both calls do nothing.
///
/// ```
/// use std::borrow::Cow;
/// use std::sync::Arc;
///
/// use monobank_core::webhook::{
///     DEFAULT_LEASE, DedupKey, Deduper, Delivery, MemoryDeduper, WebhookError, claim,
/// };
///
/// struct Payment(&'static str);
///
/// impl DedupKey for Payment {
///     fn dedup_key(&self) -> Option<Cow<'_, str>> {
///         Some(Cow::Borrowed(self.0))
///     }
/// }
///
/// # async fn save(_: &Payment) -> Result<(), std::io::Error> { Ok(()) }
/// # #[tokio::main(flavor = "current_thread")]
/// # async fn main() -> Result<(), WebhookError> {
/// let dedup: Arc<dyn Deduper> = Arc::new(MemoryDeduper::new());
/// let Delivery::New(pending) = claim(Arc::clone(&dedup), Payment("p1"), DEFAULT_LEASE).await?
/// else {
///     return Ok(()); // processed before: answer 200
/// };
/// match save(pending.event()).await {
///     Ok(()) => pending.confirm().await, // nothing to handle: see `confirm`
///     Err(error) => {
///         pending.release().await?;
///         return Err(WebhookError::handler(error));
///     }
/// }
/// let again = claim(dedup, Payment("p1"), DEFAULT_LEASE).await?;
/// assert!(again.is_duplicate());
/// # Ok(())
/// # }
/// ```
#[must_use = "confirm or release it when processed; dropped, its claim holds until the lease runs out"]
pub struct Pending<T, D = Arc<dyn Deduper>> {
    event: T,
    /// `None` for an event without a key.
    claim: Option<Claimed>,
    dedup: D,
    /// What a receiver's process holds until the event is dealt with; `None` for the
    /// free [`claim`]. Last, so it is let go after everything else.
    held: Option<Held>,
}

/// A claim in the deduper.
struct Claimed {
    key: String,
    token: ClaimToken,
    since: Instant,
    lease: Duration,
}

impl Claimed {
    /// Confirms the key; a failure is only logged, see [`Pending::confirm`], and the
    /// process remembers that the event was handled.
    async fn confirm<D: Deduper + ?Sized>(&self, dedup: &D, held: Option<&Held>) {
        let mut recording = held.map(|held| held.recording(&self.key));
        match in_store_time(dedup.confirm(&self.key)).await {
            Ok(()) => {
                if let Some(recording) = &mut recording {
                    recording.recorded = true;
                }
            }
            Err(error) => {
                // Dropped first, so the hook finds the event remembered.
                drop(recording);
                // The error is the deduper's own; the key (transaction ids) is not logged.
                tracing::warn!(
                    %error,
                    "monobank: the webhook was processed but could not be recorded; its \
                     redelivery may be processed again after the lease, by another process \
                     or after a restart"
                );
                if let Some(held) = held {
                    held.notify(&WebhookNotice::NotRecorded(error));
                }
            }
        }
    }
}

/// How long the deduper's store has for one answer: 2 s. The bank waits 5 s for its own
/// (personal), so a store that hangs must not take all of it.
const STORE_TIMEOUT: Duration = Duration::from_secs(2);

/// `call`'s result, or [`Error::Deduper`] after [`STORE_TIMEOUT`].
async fn in_store_time<T>(
    call: impl Future<Output = crate::error::Result<T>>,
) -> crate::error::Result<T> {
    StoreTime::new(Instant::now()).run(call).await
}

/// How long after its arrival a delivery's stores may still work, whatever they took.
const STORES_UNTIL: Duration = Duration::from_secs(4);

/// The time the stores of one delivery have before its handler: the claim in the deduper,
/// and for the personal receiver the calls to the relay's record. A call may last until 4 s
/// after the arrival, or until these calls have used 2 s together, whichever is later, and
/// 2 s at most. So a slow store has 4 s when the bank's key was at hand, and after 3 s of
/// waiting for the key the stores still have 2 s, within the 5 s the bank waits. Only the
/// calls' own time counts for the 2 s. Clones share it.
#[doc(hidden)]
#[derive(Clone, Debug)]
pub struct StoreTime {
    arrived: Instant,
    /// What is left of the 2 s together.
    left: Arc<std::sync::Mutex<Duration>>,
}

impl StoreTime {
    /// For a delivery that came at `arrived`.
    #[must_use]
    pub fn new(arrived: Instant) -> Self {
        Self {
            arrived,
            left: Arc::new(std::sync::Mutex::new(STORE_TIMEOUT)),
        }
    }

    /// `call`'s result, if it comes in time. A store that answers at once is heard even
    /// when no time is left.
    ///
    /// # Errors
    /// The call's own, or [`Error::Deduper`] when the time is over.
    pub async fn run<T>(
        &self,
        call: impl Future<Output = crate::error::Result<T>>,
    ) -> crate::error::Result<T> {
        self.run_at_least(Duration::ZERO, call).await
    }

    /// [`run`](Self::run) with at least `least` for the call.
    ///
    /// # Errors
    /// As [`run`](Self::run).
    pub async fn run_at_least<T>(
        &self,
        least: Duration,
        call: impl Future<Output = crate::error::Result<T>>,
    ) -> crate::error::Result<T> {
        let start = Instant::now();
        let limit = self.limit(start).max(least);
        let result = tokio::time::timeout(limit, call).await;
        let mut left = self.lock();
        *left = left.saturating_sub(start.elapsed());
        drop(left);
        result.unwrap_or_else(|_| Err(Error::Deduper("the store did not answer in time".into())))
    }

    /// The most a call that starts at `now` may take.
    fn limit(&self, now: Instant) -> Duration {
        let until_four = STORES_UNTIL.saturating_sub(now.duration_since(self.arrived));
        let left = *self.lock();
        until_four.max(left).min(STORE_TIMEOUT)
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Duration> {
        // A duration is never half written, so a poisoned lock holds a valid one.
        self.left
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

impl<T, D: Deduper> Pending<T, D> {
    /// The event.
    pub fn event(&self) -> &T {
        &self.event
    }

    /// The event, giving up the claim: it can no longer be confirmed or released, and
    /// holds until its lease runs out. What a receiver's process holds for the event ends
    /// here: its repeats no longer wait but get 503 while the claim holds, another state of
    /// the object may run, and `wait_for_handlers` no longer counts it.
    pub fn into_event(self) -> T {
        self.event
    }

    /// The event is being dealt with, so its process holds it past the lease too, if the
    /// lease has not ended yet.
    fn keep_held(&mut self) {
        if let Some(held) = &mut self.held {
            held.keep();
        }
    }

    /// Gives the report of what a receiver saw in the event, if anything.
    fn answered(&mut self, status: u16) {
        if let Some(held) = &mut self.held {
            held.answered(status);
        }
    }

    /// Marks the event processed: the bank's later deliveries of it are
    /// [`Delivery::Duplicate`]. Then answer 200.
    ///
    /// If the event was one the SDK could not read, or had a value it does not know, this
    /// is where that is reported (see [`crate::report`]): the SDK does not know what you
    /// answer without it. An event your app always releases is therefore never reported.
    ///
    /// It returns nothing because there is nothing to do about a failure. If the
    /// deduper's store fails or does not answer within 2 s, a `warn` event is logged
    /// (without the key or the body) and the claim holds until its lease runs out; a
    /// receiver remembers the event and answers its repeats as duplicates. Answering 200 is still right: the
    /// event was processed, and an error answer could make the bank deliver it again,
    /// which after the lease would process it a second time.
    ///
    /// # Panics
    ///
    /// Outside a tokio runtime with time enabled, which the time limit of the store's calls needs.
    pub async fn confirm(mut self) {
        self.keep_held();
        if let Some(claim) = &self.claim {
            if claim.since.elapsed() > claim.lease {
                warn_past_the_lease();
            }
            claim.confirm(&self.dedup, self.held.as_ref()).await;
        }
        self.answered(200);
    }

    /// Frees the event's claim, so the bank's redelivery is processed: call it when
    /// processing failed, before answering with an error. Frees only this claim: if
    /// the lease ran out and a redelivery claimed the event since, or another delivery
    /// confirmed it, nothing changes. Nothing is reported of the event
    /// (see [`confirm`](Self::confirm)).
    ///
    /// # Panics
    ///
    /// Outside a tokio runtime with time enabled, which the time limit of the store's calls needs.
    ///
    /// # Errors
    ///
    /// [`WebhookError::Deduper`] if the deduper's store fails or does not answer within
    /// 2 s; the claim then holds until its lease runs out, and the redelivery after that is processed.
    pub async fn release(mut self) -> Result<(), WebhookError> {
        self.keep_held();
        match &self.claim {
            Some(claim) => in_store_time(self.dedup.release(&claim.key, &claim.token))
                .await
                .map_err(WebhookError::Deduper),
            None => Ok(()),
        }
    }

    /// Runs `handler` on the event, then confirms the claim if the handler succeeded or
    /// releases it if it failed: the rest of [`handle_with`], for a receiver that does
    /// something between claiming an event and handling it (the personal receiver's
    /// relay queues the event for its targets there).
    ///
    /// A failed confirm or release is logged and handled as in [`handle_with`].
    ///
    /// Call it within the lease: a receiver then holds the event until the handler is done.
    /// Once the lease has ended, another delivery may have been given the event, and the
    /// handler runs a second time.
    ///
    /// # Panics
    ///
    /// Outside a tokio runtime with time enabled, which the time limit of the store's calls needs.
    ///
    /// # Errors
    ///
    /// [`WebhookError::Handler`] with the handler's error.
    pub async fn handle<F, Fut, E>(mut self, handler: F) -> Result<(), WebhookError>
    where
        F: FnOnce(T) -> Fut,
        Fut: Future<Output = Result<(), E>>,
        E: Into<Box<dyn std::error::Error + Send + Sync + 'static>>,
    {
        self.keep_held();
        let Self {
            event,
            claim,
            dedup,
            mut held,
        } = self;
        let Some(claim) = claim else {
            let result = handler(event).await.map_err(WebhookError::handler);
            if let Some(held) = &mut held {
                held.answered(if result.is_ok() { 200 } else { 500 });
            }
            return result;
        };
        let result = warning_past(claim.since, claim.lease, handler(event)).await;
        match result {
            Ok(()) => {
                claim.confirm(&dedup, held.as_ref()).await;
                if let Some(held) = &mut held {
                    held.answered(200);
                }
                Ok(())
            }
            Err(error) => {
                let released = in_store_time(dedup.release(&claim.key, &claim.token)).await;
                if let Err(release_error) = released {
                    tracing::warn!(
                        error = %release_error,
                        "monobank: the webhook handler failed and its claim could not be \
                         released; the redelivery will be processed once the lease runs out"
                    );
                    if let Some(held) = &held {
                        held.notify(&WebhookNotice::NotReleased(release_error));
                    }
                }
                if let Some(held) = &mut held {
                    held.answered(500);
                }
                Err(WebhookError::handler(error))
            }
        }
    }
}

impl<T: fmt::Debug, D> fmt::Debug for Pending<T, D> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // The event's own `Debug` masks what it must; the key repeats its ids.
        f.debug_struct("Pending")
            .field("event", &self.event)
            .finish_non_exhaustive()
    }
}

/// Something a receiver did not refuse a delivery for, and that still asks for a look:
/// what its builder's `on_notice` hook gets. The errors a delivery is answered with go to
/// `on_rejected`.
///
/// Only a delivery whose signature checked out causes one. `Display` names no event; an
/// error in it is your deduper's own.
#[derive(Debug)]
#[non_exhaustive]
pub enum WebhookNotice {
    /// The event was handled and answered 200, and the [`Deduper`] could not record it.
    /// This process remembers it; another one, or this one after a restart, handles the
    /// bank's repeat again.
    NotRecorded(Error),
    /// The handler failed, or the event could not be passed on, and the [`Deduper`] could
    /// not free its claim: repeats are answered 503 until the lease runs out.
    NotReleased(Error),
    /// The event is older than the receiver's age limit (acquiring's `max_age`,
    /// personal's `max_event_age`): answered 200, and the handler did not get it.
    #[non_exhaustive]
    Stale {
        /// How old it was.
        age: Duration,
    },
}

impl WebhookNotice {
    /// [`Stale`](Self::Stale), for the receivers of our crates.
    #[doc(hidden)]
    #[must_use]
    pub const fn stale(age: Duration) -> Self {
        Self::Stale { age }
    }
}

impl fmt::Display for WebhookNotice {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotRecorded(error) => {
                write!(f, "a handled webhook event was not recorded: {error}")
            }
            Self::NotReleased(error) => {
                write!(f, "the claim of a webhook event was not released: {error}")
            }
            Self::Stale { age } => {
                write!(f, "a webhook event {} s old was set aside", age.as_secs())
            }
        }
    }
}

/// Claims `event` in `dedup` for `lease`: [`Delivery::New`] with a [`Pending`] event if
/// it was free, [`Delivery::Duplicate`] if it was processed already. An event without
/// a key is always new and is never recorded.
///
/// What a receiver's `receive` ends with; `dedup` is usually the receiver's
/// `Arc<dyn Deduper>`, cloned (a `&MemoryDeduper` works too). The caller owns the
/// next step: [`Pending::confirm`] when processing succeeded, [`Pending::release`]
/// when it failed. Without either, the claim holds until `lease` runs out, and then
/// the next delivery is processed. [`handle_with`] does all of it.
///
/// A receiver written by hand with this has the lease alone: a handler that outlives it
/// can run twice at once, a repeat is answered 503 instead of waiting for the first
/// delivery's result, an event that was handled but not recorded runs again after the
/// lease, and two states of one payment, order or invoice may run at the same time. The
/// `Receiver` of each API crate prevents all of these inside one process, for its `handle`
/// and its ready routes; for a [`Pending`] from its `receive`, only until the lease ends.
///
/// `lease` should be within [`MIN_LEASE`]..=[`MAX_LEASE`] (1 to 59 s; receivers check
/// it with [`check_lease`] when they are built): longer than the handler takes,
/// shorter than the bank's first redelivery (60 s). The claim must end before that
/// redelivery, so a receiver that waits for the bank's key first also keeps the lease
/// plus that wait under 60 s.
///
/// # Panics
///
/// Outside a tokio runtime with time enabled, which the time limit of the store's calls needs.
///
/// # Errors
///
/// - [`WebhookError::InProgress`] (503) if another delivery holds the event and its
///   lease has not run out.
/// - [`WebhookError::Deduper`] (503) if the deduper fails.
pub async fn claim<T, D>(
    dedup: D,
    event: T,
    lease: Duration,
) -> Result<Delivery<Pending<T, D>>, WebhookError>
where
    T: DedupKey,
    D: Deduper,
{
    let key = key_of(&event).map(Cow::into_owned);
    claim_held(
        dedup,
        event,
        key,
        lease,
        None,
        &StoreTime::new(Instant::now()),
    )
    .await
}

/// [`claim`] of an event whose key was read, with what the process holds for it.
async fn claim_held<T, D: Deduper>(
    dedup: D,
    event: T,
    key: Option<String>,
    lease: Duration,
    held: Option<Held>,
    store_time: &StoreTime,
) -> Result<Delivery<Pending<T, D>>, WebhookError> {
    let Some(key) = key else {
        return Ok(Delivery::New(Pending {
            event,
            claim: None,
            dedup,
            held,
        }));
    };
    let since = Instant::now();
    let found = store_time
        .run(dedup.claim(&key, lease))
        .await
        .map_err(WebhookError::Deduper)?;
    match found {
        Claim::Claimed(token) => Ok(Delivery::New(Pending {
            event,
            claim: Some(Claimed {
                key,
                token,
                since,
                lease,
            }),
            dedup,
            held,
        })),
        Claim::Done => Ok(Delivery::Duplicate),
        Claim::InProgress => Err(WebhookError::InProgress),
    }
}

/// Runs `handler` on `event` once per webhook: claims the event's key in `dedup` for
/// `lease`, runs the handler if the event is new, then confirms the key if the handler
/// succeeded or releases its claim if it failed, so the bank's redelivery is processed
/// again.
///
/// What a receiver's `handle` (the closure form) ends with. A duplicate returns `Ok`
/// without running the handler: answer it with 200 like a processed event. `lease`
/// as in [`claim`] (1 to 59 s).
///
/// It has the lease alone, as [`claim`] says: the `Receiver` of each API crate does more.
///
/// If this future is dropped while the handler runs, nothing is confirmed or released:
/// the claim holds until `lease` runs out, and the next delivery after that runs the
/// handler again. The release frees only this call's claim (by its token), so a
/// handler that fails after its lease ran out cannot free a redelivery's claim.
///
/// If confirming fails (the deduper's store is down), a `warn` event is logged (without
/// the key) and the result is still `Ok`: the event was processed, and an error answer
/// could make the bank deliver it again, which after the lease would process it a
/// second time. If releasing fails, a `warn` event is logged and the result is still
/// [`WebhookError::Handler`]; the redelivery is processed once the lease runs out.
///
/// # Panics
///
/// Outside a tokio runtime with time enabled, which the time limit of the store's calls needs.
///
/// # Errors
///
/// - [`WebhookError::InProgress`] if another delivery holds the event; the handler
///   does not run.
/// - [`WebhookError::Deduper`] if the deduper cannot claim the event; the handler does
///   not run.
/// - [`WebhookError::Handler`] with the handler's error.
pub async fn handle_with<T, D, F, Fut, E>(
    dedup: &D,
    event: T,
    lease: Duration,
    handler: F,
) -> Result<(), WebhookError>
where
    T: DedupKey,
    D: Deduper + ?Sized,
    F: FnOnce(T) -> Fut,
    Fut: Future<Output = Result<(), E>>,
    E: Into<Box<dyn std::error::Error + Send + Sync + 'static>>,
{
    match claim(dedup, event, lease).await? {
        Delivery::New(pending) => pending.handle(handler).await,
        Delivery::Duplicate => Ok(()),
    }
}

/// Runs `handler`, with a `warn` when the claim's lease runs out first.
async fn warning_past<F: Future>(since: Instant, lease: Duration, handler: F) -> F::Output {
    let mut handler = std::pin::pin!(handler);
    let left = lease.saturating_sub(since.elapsed());
    if let Ok(done) = tokio::time::timeout(left, &mut handler).await {
        return done;
    }
    warn_past_the_lease();
    handler.await
}

fn warn_past_the_lease() {
    tracing::warn!(
        "monobank: a webhook handler ran longer than its claim in the deduper (dedup_lease); \
         another process may handle the bank's redelivery at the same time"
    );
}

/// Why a webhook was not accepted, and the HTTP status to answer with
/// ([`status`](Self::status)).
///
/// | Variant | Status | Meaning |
/// |---|---|---|
/// | [`Signature`](Self::Signature) | 401 | Not signed by the bank, or not this body. |
/// | [`InvalidBody`](Self::InvalidBody) | 400 | Signed, but not a webhook the SDK can read. |
/// | [`TooLarge`](Self::TooLarge) | 413 | Body over the limit. |
/// | [`KeyUnavailable`](Self::KeyUnavailable) | 503 | The bank's key could not be fetched yet. |
/// | [`InProgress`](Self::InProgress) | 503 | Another delivery of the webhook is being processed now. |
/// | [`Deduper`](Self::Deduper) | 503 | Your [`Deduper`]'s store failed. |
/// | [`ShuttingDown`](Self::ShuttingDown) | 503 | The receiver is shutting down. |
/// | [`TokensUnavailable`](Self::TokensUnavailable) | 503 | No access token to check the request with (business). |
/// | [`OutsideWindow`](Self::OutsideWindow) | 503 | Signed, but its time is too far from this server's clock (business). |
/// | [`UnsupportedVersion`](Self::UnsupportedVersion) | 503 | A signature version this SDK does not know (business). |
/// | [`IncompleteBody`](Self::IncompleteBody) | 408 | The body did not arrive whole (the ready routers and resources, `refuse_incomplete_body`). |
/// | [`Handler`](Self::Handler) | 500 | Your handler failed. |
///
/// Which answers bring the webhook again differs by API. corp-api (business) delivers
/// again after a 5xx, a 408 or a 429, and not after another 4xx. Acquiring tries again
/// after an answer that is not 200 (its docs: up to 3 attempts in all). The personal spec
/// asks for exactly 200 and says the bank tries again after 60 and 600 s when no answer
/// comes within 5 s, and switches the webhook off after the third failure; it does not
/// say what follows another answer. The installment docs do not say. A redelivery is
/// what you want after a 5xx; after a 4xx it would fail the same way, so log those: a
/// 400 for a signed body means the bank sends something the SDK cannot read.
///
/// `Display` and `Debug` contain nothing the SDK adds from the request (no body, no
/// signature, no ids), so the error is safe to log as long as the errors of your
/// handler and deduper inside ([`Handler`](Self::Handler), [`Deduper`](Self::Deduper))
/// are. With the `axum` feature it implements `axum::response::IntoResponse`, and with
/// the `actix-web` feature `actix_web::ResponseError`: the status and a short fixed
/// text.
#[non_exhaustive]
#[derive(Debug, thiserror::Error)]
pub enum WebhookError {
    /// The signature is missing, malformed, or does not match the body.
    #[error("webhook rejected: {0}")]
    Signature(#[from] SignatureError),

    /// The signature is valid, but the body is not a webhook of this API.
    #[error(transparent)]
    InvalidBody(InvalidBody),

    /// The body is longer than the receiver's limit.
    #[error("webhook rejected: the body is over {limit} bytes")]
    TooLarge {
        /// The limit, in bytes.
        limit: usize,
    },

    /// There is no key to verify the signature with: the bank's key could not be
    /// fetched yet.
    #[error(transparent)]
    KeyUnavailable(#[from] KeyUnavailable),

    /// Another delivery of this webhook holds its claim in the [`Deduper`], and the
    /// claim's lease has not run out: its handler may still be running. On a later
    /// delivery the webhook may be confirmed (a duplicate) or free for processing.
    #[error("the webhook is being processed by another delivery")]
    InProgress,

    /// The [`Deduper`] failed: it could not claim, confirm or release the webhook.
    #[error(transparent)]
    Deduper(Error),

    /// The receiver is shutting down and takes no more events; this is the personal
    /// receiver's relay after its `shutdown`. Redelivery is not guaranteed.
    #[error("the webhook receiver is shutting down")]
    ShuttingDown,

    /// There is no access token to check the request's bearer token with: your list of
    /// the tokens in force failed (its error is the source) or held none. Answered 503,
    /// so the bank delivers again once a token is known. (The business receiver.)
    #[error("no access token in force to check the webhook with")]
    TokensUnavailable(#[source] Option<Box<dyn std::error::Error + Send + Sync + 'static>>),

    /// The signature is valid, but the request's time is more than the allowed window
    /// (300 s) from this server's clock: `seconds_behind` is how far it is behind the
    /// clock, negative when ahead. Answered 503, so the bank delivers again; while the
    /// clock is off, every delivery fails this way. (The business receiver.)
    #[error(
        "webhook rejected for now: it was signed {} s {} this server's clock",
        seconds_behind.unsigned_abs(),
        if *seconds_behind < 0 { "ahead of" } else { "behind" }
    )]
    OutsideWindow {
        /// This server's time minus the request's, in seconds.
        seconds_behind: i64,
    },

    /// The request names a signature version this SDK does not know, so it cannot be
    /// checked. Answered 503 and logged as an error: the bank delivers again, and an
    /// update of the SDK can take it. (The business receiver.)
    #[error("webhook rejected for now: its signature version is not supported by this SDK")]
    UnsupportedVersion,

    /// The body did not arrive whole (the connection broke or stalled while it was
    /// read). Answered 408; corp-api and acquiring document another attempt after it.
    /// (Every receiver's ready router and resource, and its `refuse_incomplete_body` for
    /// a host that reads the body itself.)
    #[error("the webhook body did not arrive whole")]
    IncompleteBody,

    /// Your handler of the event failed. The receivers' closure form (`handle`,
    /// [`handle_with`]) has released the event's claim (or logged a `warn` if the
    /// deduper could not), so the bank's next delivery is processed. Made by you with
    /// [`handler`](Self::handler), it means what you made it mean: with `receive`,
    /// release the [`Pending`] yourself.
    #[error("the webhook handler failed")]
    Handler(#[source] Box<dyn std::error::Error + Send + Sync + 'static>),
}

impl WebhookError {
    /// The variant name alone, safe to log even when the cause contains private data.
    #[must_use]
    pub const fn log_name(&self) -> &'static str {
        match self {
            Self::Signature(_) => "Signature",
            Self::InvalidBody(_) => "InvalidBody",
            Self::TooLarge { .. } => "TooLarge",
            Self::KeyUnavailable(_) => "KeyUnavailable",
            Self::InProgress => "InProgress",
            Self::Deduper(_) => "Deduper",
            Self::ShuttingDown => "ShuttingDown",
            Self::Handler(_) => "Handler",
            Self::TokensUnavailable(_) => "TokensUnavailable",
            Self::OutsideWindow { .. } => "OutsideWindow",
            Self::UnsupportedVersion => "UnsupportedVersion",
            Self::IncompleteBody => "IncompleteBody",
        }
    }

    /// The level a receiver logs this rejection at. `debug` for what anyone who knows
    /// the URL can cause, where a flood at `warn` would bury everything else, and for
    /// a shutdown; `warn` for a body the sender signed and for failures on your side,
    /// even when anyone can trigger them, as with `TokensUnavailable` while the token
    /// store is empty or down: whoever runs the service has to see that; `error` for a signature version the SDK does not know, which stops every
    /// delivery until the SDK is updated.
    #[doc(hidden)]
    #[must_use]
    pub fn log_level(&self) -> tracing::Level {
        match self {
            Self::Signature(_)
            | Self::TooLarge { .. }
            | Self::KeyUnavailable(_)
            | Self::InProgress
            | Self::ShuttingDown
            | Self::IncompleteBody => tracing::Level::DEBUG,
            Self::InvalidBody(_)
            | Self::Deduper(_)
            | Self::Handler(_)
            | Self::TokensUnavailable(_)
            | Self::OutsideWindow { .. } => tracing::Level::WARN,
            Self::UnsupportedVersion => tracing::Level::ERROR,
        }
    }

    /// Gives the error to a receiver's `on_rejected` hook; `false` if the hook
    /// panicked.
    #[doc(hidden)]
    #[must_use]
    pub fn notify(&self, hook: Option<&(dyn Fn(&Self) + Send + Sync)>) -> bool {
        // A panicking hook must not change the answer: uncaught, it would turn a 401
        // into a dropped connection, and in `into_router` come back as a handler
        // failure that calls the hook a second time. AssertUnwindSafe: the hook only
        // borrows the error, and nothing of ours is used after a panic in it.
        hook.is_none_or(|hook| {
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| hook(self))).is_ok()
        })
    }

    /// The HTTP status to answer the bank with.
    ///
    /// The `http` crate's type, not [`crate::StatusCode`]: webhook receivers run on a
    /// server framework (axum, Laravel for Rust), which wants it as is.
    #[must_use]
    pub fn status(&self) -> StatusCode {
        match self {
            Self::Signature(_) => StatusCode::UNAUTHORIZED,
            Self::InvalidBody(_) => StatusCode::BAD_REQUEST,
            Self::TooLarge { .. } => StatusCode::PAYLOAD_TOO_LARGE,
            Self::KeyUnavailable(_)
            | Self::InProgress
            | Self::Deduper(_)
            | Self::ShuttingDown
            | Self::TokensUnavailable(_)
            | Self::OutsideWindow { .. }
            | Self::UnsupportedVersion => StatusCode::SERVICE_UNAVAILABLE,
            Self::IncompleteBody => StatusCode::REQUEST_TIMEOUT,
            Self::Handler(_) => StatusCode::INTERNAL_SERVER_ERROR,
        }
    }

    /// Wraps the error of your handler.
    #[must_use]
    pub fn handler(error: impl Into<Box<dyn std::error::Error + Send + Sync + 'static>>) -> Self {
        Self::Handler(error.into())
    }
}

impl WebhookError {
    /// The text a ready router answers with (axum and actix-web alike): fixed per
    /// variant, so nothing from the request goes back to the sender.
    #[doc(hidden)]
    #[must_use]
    pub const fn public_text(&self) -> &'static str {
        match self {
            Self::Signature(_) => "invalid signature",
            Self::InvalidBody(_) => "invalid body",
            Self::TooLarge { .. } => "body too large",
            Self::KeyUnavailable(_) | Self::Deduper(_) | Self::TokensUnavailable(_) => {
                "temporarily unavailable"
            }
            Self::InProgress => "being processed",
            Self::ShuttingDown => "shutting down",
            Self::OutsideWindow { .. } => "timestamp outside the allowed window",
            Self::UnsupportedVersion => "signature version not supported",
            Self::IncompleteBody => "the body did not arrive whole",
            Self::Handler(_) => "handler failed",
        }
    }
}

#[cfg(feature = "axum")]
impl axum::response::IntoResponse for WebhookError {
    fn into_response(self) -> axum::response::Response {
        (self.status(), self.public_text()).into_response()
    }
}

impl From<InvalidBody> for WebhookError {
    fn from(e: InvalidBody) -> Self {
        Self::InvalidBody(e)
    }
}

#[cfg(test)]
mod tests;
