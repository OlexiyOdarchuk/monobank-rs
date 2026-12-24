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
//!    processed now.
//! 5. Runs your handler with the new event, then **confirms** the key if the handler
//!    succeeded (later deliveries are duplicates) or **releases** it if it failed (the
//!    bank's redelivery is processed).
//!
//! If step 5 never ends (the process crashed, or the bank hung up and the framework
//! dropped the request's future), the claim's lease runs out, and the bank's
//! redelivery 60 s later is processed: the event is not lost. A delivery that arrives
//! while the first one's lease holds is answered 503, and the bank tries again later.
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

#[cfg(feature = "actix-web")]
mod actix;
mod dedup;
mod keys;
#[cfg(any(feature = "axum", feature = "actix-web"))]
mod serve;

use std::borrow::Cow;
use std::convert::Infallible;
use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use http::StatusCode;

pub use dedup::{
    Claim, ClaimToken, DEFAULT_LEASE, Deduper, MAX_LEASE, MIN_LEASE, MemoryDeduper, check_lease,
};
pub use keys::{BankKey, DEFAULT_MIN_REFRESH_INTERVAL, KeyCache, KeyUnavailable};

/// The actix-web glue of the API crates' resources. Not API.
#[cfg(feature = "actix-web")]
#[doc(hidden)]
pub mod __actix {
    pub use super::actix::{
        BodyError, accepted, malformed_headers, not_allowed, read_body, request_headers,
        request_method, response,
    };
}
#[cfg(any(feature = "axum", feature = "actix-web"))]
#[doc(hidden)]
pub use serve::{DetachedHandler, run_detached};

use crate::error::{Error, SignatureError};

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

/// The key that tells deliveries of one webhook from those of another.
///
/// The webhook events of the API crates implement it (personal: `account|id` of the
/// transaction; acquiring: `invoiceId`, `modifiedDate` and the state); it is what
/// their receivers [`claim`] in the [`Deduper`], and then confirm or release
/// ([`Pending`]).
pub trait DedupKey {
    /// The key, or `None` if the event carries no id: such an event is always new and
    /// is never recorded. Return `None` when the id is empty, never a key built from
    /// empty parts such as `"acc|"`: a store would record it once and take every later
    /// event without an id for a duplicate. (An empty key is treated as `None`.)
    fn dedup_key(&self) -> Option<Cow<'_, str>>;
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
    /// The key and the token of the claim; `None` for an event without a key.
    claim: Option<(String, ClaimToken)>,
    dedup: D,
}

impl<T, D: Deduper> Pending<T, D> {
    /// The event.
    pub fn event(&self) -> &T {
        &self.event
    }

    /// The event, giving up the claim: it can no longer be confirmed or released, and
    /// holds until its lease runs out.
    pub fn into_event(self) -> T {
        self.event
    }

    /// Marks the event processed: the bank's later deliveries of it are
    /// [`Delivery::Duplicate`]. Then answer 200.
    ///
    /// It returns nothing because there is nothing to do about a failure. If the
    /// deduper's store fails, a `warn` event is logged (without the key or the body)
    /// and the claim holds until its lease runs out. Answering 200 is still right: the
    /// event was processed, and an error answer would make the bank deliver it again,
    /// which after the lease would process it a second time.
    pub async fn confirm(self) {
        if let Some((key, _)) = &self.claim {
            confirm_or_warn(&self.dedup, key).await;
        }
    }

    /// Frees the event's claim, so the bank's redelivery is processed: call it when
    /// processing failed, before answering with an error. Frees only this claim: if
    /// the lease ran out and a redelivery claimed the event since, or another delivery
    /// confirmed it, nothing changes.
    ///
    /// # Errors
    ///
    /// [`WebhookError::Deduper`] if the deduper's store fails; the claim then holds
    /// until its lease runs out, and the redelivery after that is processed.
    pub async fn release(self) -> Result<(), WebhookError> {
        match &self.claim {
            Some((key, token)) => self
                .dedup
                .release(key, token)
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
    /// # Errors
    ///
    /// [`WebhookError::Handler`] with the handler's error.
    pub async fn handle<F, Fut, E>(self, handler: F) -> Result<(), WebhookError>
    where
        F: FnOnce(T) -> Fut,
        Fut: Future<Output = Result<(), E>>,
        E: Into<Box<dyn std::error::Error + Send + Sync + 'static>>,
    {
        let Self {
            event,
            claim,
            dedup,
        } = self;
        let result = handler(event).await;
        let Some((key, token)) = claim else {
            return result.map_err(WebhookError::handler);
        };
        match result {
            Ok(()) => {
                confirm_or_warn(&dedup, &key).await;
                Ok(())
            }
            Err(error) => {
                if let Err(release_error) = dedup.release(&key, &token).await {
                    tracing::warn!(
                        error = %release_error,
                        "monobank: the webhook handler failed and its claim could not be \
                         released; the redelivery will be processed once the lease runs out"
                    );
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
/// `lease` should be within [`MIN_LEASE`]..=[`MAX_LEASE`] (1 to 59 s; receivers check
/// it with [`check_lease`] when they are built): longer than the handler takes,
/// shorter than the bank's first redelivery (60 s). The claim must end before that
/// redelivery, so a receiver that waits for the bank's key first also keeps the lease
/// plus that wait under 60 s.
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
    let Some(key) = key_of(&event).map(Cow::into_owned) else {
        return Ok(Delivery::New(Pending {
            event,
            claim: None,
            dedup,
        }));
    };
    match dedup
        .claim(&key, lease)
        .await
        .map_err(WebhookError::Deduper)?
    {
        Claim::Claimed(token) => Ok(Delivery::New(Pending {
            event,
            claim: Some((key, token)),
            dedup,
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
/// If this future is dropped while the handler runs, nothing is confirmed or released:
/// the claim holds until `lease` runs out, and the next delivery after that runs the
/// handler again. The release frees only this call's claim (by its token), so a
/// handler that fails after its lease ran out cannot free a redelivery's claim.
///
/// If confirming fails (the deduper's store is down), a `warn` event is logged (without
/// the key) and the result is still `Ok`: the event was processed, and an error answer
/// would make the bank deliver it again, which after the lease would process it a
/// second time. If releasing fails, a `warn` event is logged and the result is still
/// [`WebhookError::Handler`]; the redelivery is processed once the lease runs out.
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

/// Confirms `key`; a failure is only logged, see [`Pending::confirm`].
async fn confirm_or_warn<D: Deduper + ?Sized>(dedup: &D, key: &str) {
    if let Err(error) = dedup.confirm(key).await {
        // The error is the deduper's own; the key (transaction ids) is not logged.
        tracing::warn!(
            %error,
            "monobank: the webhook was processed but could not be confirmed; \
             a redelivery after the lease runs out will be processed again"
        );
    }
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
/// after an answer that is not 200 (its spec: up to 3 attempts in all, until a 200; another
/// page of its docs says up to 3 retries, so it may be one more). The personal spec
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
    /// claim's lease has not run out: its handler may still be running. The bank
    /// delivers again later; by then the webhook is confirmed (a duplicate) or free
    /// (processed then).
    #[error("the webhook is being processed by another delivery")]
    InProgress,

    /// The [`Deduper`] failed: it could not claim, confirm or release the webhook.
    #[error(transparent)]
    Deduper(Error),

    /// The receiver is shutting down and takes no more events; the bank delivers again
    /// later. (The personal receiver's relay, after its `shutdown`.)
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
    /// read). Answered 408, which the bank retries. (Every receiver's ready router and
    /// resource, and its `refuse_incomplete_body` for a host that reads the body itself.)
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
    #[cfg(any(feature = "axum", feature = "actix-web"))]
    const fn answer_text(&self) -> &'static str {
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
            Self::IncompleteBody => "request body did not arrive whole",
            Self::Handler(_) => "handler failed",
        }
    }
}

#[cfg(feature = "axum")]
impl axum::response::IntoResponse for WebhookError {
    fn into_response(self) -> axum::response::Response {
        (self.status(), self.answer_text()).into_response()
    }
}

/// A signed webhook body the SDK cannot read: not JSON, or JSON of another shape.
///
/// `Display` and `Debug` say what kind of mismatch it was and where, never a value
/// from the body: `serde_json`'s own message quotes the offending value, which may be
/// a name or an IBAN. That message is behind [`serde_error`](Self::serde_error) only,
/// and not in the error chain.
pub struct InvalidBody(Reason);

enum Reason {
    Json(serde_json::Error),
    Other(&'static str),
}

impl InvalidBody {
    /// A body `serde_json` could not decode.
    #[must_use]
    pub fn json(error: serde_json::Error) -> Self {
        Self(Reason::Json(error))
    }

    /// A body that decoded but cannot be used, with a fixed reason (no values from the
    /// body), such as `"invoiceId is empty"`.
    #[must_use]
    pub fn new(reason: &'static str) -> Self {
        Self(Reason::Other(reason))
    }

    /// The error of `serde_json`, which names the field. For debugging only: its
    /// message may quote a value from the body (personal data).
    #[must_use]
    pub fn serde_error(&self) -> Option<&serde_json::Error> {
        match &self.0 {
            Reason::Json(e) => Some(e),
            Reason::Other(_) => None,
        }
    }
}

impl fmt::Display for InvalidBody {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        use serde_json::error::Category;
        match &self.0 {
            Reason::Json(e) => {
                let what = match e.classify() {
                    Category::Data => "has another shape than expected",
                    Category::Syntax => "is not valid JSON",
                    Category::Eof => "ends too early",
                    Category::Io => "could not be read",
                };
                write!(
                    f,
                    "the webhook body {what}, at line {}, column {}",
                    e.line(),
                    e.column()
                )
            }
            Reason::Other(reason) => write!(f, "the webhook body is not valid: {reason}"),
        }
    }
}

impl fmt::Debug for InvalidBody {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.0 {
            Reason::Json(e) => f
                .debug_struct("InvalidBody")
                .field("category", &e.classify())
                .field("line", &e.line())
                .field("column", &e.column())
                .finish(),
            Reason::Other(reason) => f
                .debug_struct("InvalidBody")
                .field("reason", reason)
                .finish(),
        }
    }
}

impl std::error::Error for InvalidBody {}

impl From<InvalidBody> for WebhookError {
    fn from(e: InvalidBody) -> Self {
        Self::InvalidBody(e)
    }
}

#[cfg(test)]
mod tests;
