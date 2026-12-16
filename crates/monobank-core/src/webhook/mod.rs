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
//! 3. Parses the body: [`WebhookError::InvalidBody`].
//! 4. Asks the [`Deduper`] whether the webhook is new, by the event's [`DedupKey`]:
//!    [`Delivery::Duplicate`] if not.
//! 5. Runs your handler with the new event.
//!
//! Receivers have two ways in, and the difference is step 5:
//!
//! - **`handle(&headers, &body, |event| async { .. })`, the main one** (built on
//!   [`handle_with`]): the receiver runs your closure, and if it fails, tells the
//!   deduper to [`forget`](Deduper::forget) the event and answers
//!   [`WebhookError::Handler`] (HTTP 500), so the bank's redelivery is processed.
//! - **`receive(&headers, &body)`**, for full control (built on [`claim`]): it returns
//!   [`Delivery::New`] with the event and you process it yourself. If your processing
//!   fails, **you** must call the receiver's `forget(&event)` before answering;
//!   otherwise the event stays recorded, the bank's redelivery is a
//!   [`Delivery::Duplicate`], and the event is lost. Only the closure form calls
//!   `forget` by itself.
//!
//! [`WebhookError::status`] is the HTTP status to answer with; with the `axum` feature
//! a handler can return the error as is.
//!
//! A receiver of your own, with the closure flow (the signature check is a stand-in
//! for the real one of the API crate):
//!
//! ```
//! use std::borrow::Cow;
//! use http::HeaderMap;
//! use monobank_core::SignatureError;
//! use monobank_core::webhook::{
//!     DEFAULT_MAX_BODY_BYTES, DedupKey, Deduper, InvalidBody, MemoryDeduper, WebhookError,
//!     check_body_size, handle_with,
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
//!         handle_with(&self.dedup, payment, handler).await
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
//! // The database is down: 500, and the event is forgotten...
//! let err = receiver
//!     .handle(&headers, body, |_| async { Err("database down") })
//!     .await
//!     .unwrap_err();
//! assert_eq!(err.status(), 500);
//!
//! // ...so the bank's redelivery is processed.
//! receiver
//!     .handle(&headers, body, |p| async move {
//!         assert_eq!(p.amount, 100);
//!         Ok::<_, std::convert::Infallible>(())
//!     })
//!     .await
//!     .unwrap();
//! # }
//! ```

mod dedup;
mod keys;

use std::borrow::Cow;
use std::fmt;

use http::StatusCode;

pub use dedup::{Deduper, MemoryDeduper};
pub use keys::{BankKey, DEFAULT_MIN_REFRESH_INTERVAL, KeyCache, KeyUnavailable};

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

/// What a webhook receiver got: a new event, or one it has already seen.
///
/// Answer both with HTTP 200: a duplicate is the bank delivering again what it thinks
/// you did not get, and anything but 200 makes it try again.
///
/// A `New` event is already recorded by the [`Deduper`]. If processing it fails, call
/// the receiver's `forget(&event)` (it uses the event's [`DedupKey`]) before you answer
/// with an error; otherwise the bank's redelivery comes back as `Duplicate` and the
/// event is lost. The receivers' closure form (`handle`, see [`handle_with`]) does that
/// for you.
#[derive(Debug, Clone, PartialEq, Eq)]
#[must_use]
pub enum Delivery<T> {
    /// A webhook not seen before (by the receiver's [`Deduper`]): process it.
    New(T),
    /// A redelivery of a webhook that was already processed: do nothing.
    Duplicate,
}

impl<T> Delivery<T> {
    /// The event, if it is new.
    #[must_use]
    pub fn into_new(self) -> Option<T> {
        match self {
            Self::New(event) => Some(event),
            Self::Duplicate => None,
        }
    }

    /// Whether it is a redelivery.
    #[must_use]
    pub fn is_duplicate(&self) -> bool {
        matches!(self, Self::Duplicate)
    }
}

/// The key that tells deliveries of one webhook from those of another.
///
/// The webhook events of the API crates implement it (personal: `account|id` of the
/// transaction; acquiring: `invoiceId` with `modifiedDate`); it is what their receivers give the
/// [`Deduper`], and what their `forget(&event)` (built on [`forget`]) removes.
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

/// Asks `dedup` whether `event` is new, recording it if so: [`Delivery::New`] with the
/// event, or [`Delivery::Duplicate`]. An event without a key is always new.
///
/// What a receiver's `receive` ends with. The caller owns the next step: if processing
/// the event fails, it must call [`forget`](Deduper::forget) with the event's key, or
/// the redelivery is lost. [`handle_with`] does both steps.
///
/// # Errors
///
/// [`WebhookError::Deduper`] if the deduper fails.
pub async fn claim<T, D>(dedup: &D, event: T) -> Result<Delivery<T>, WebhookError>
where
    T: DedupKey,
    D: Deduper + ?Sized,
{
    let first = match key_of(&event) {
        Some(key) => dedup
            .first_seen(&key)
            .await
            .map_err(WebhookError::Deduper)?,
        None => true,
    };
    Ok(if first {
        Delivery::New(event)
    } else {
        Delivery::Duplicate
    })
}

/// Forgets `event` in `dedup`, so its next delivery counts as new: the counterpart of
/// [`claim`], for when processing a [`Delivery::New`] failed. A receiver's
/// `forget(&event)` calls it. An event without a key was never recorded: nothing to do.
///
/// # Errors
///
/// [`WebhookError::Deduper`] if the deduper fails; the redelivery is then taken for a
/// duplicate.
pub async fn forget<T, D>(dedup: &D, event: &T) -> Result<(), WebhookError>
where
    T: DedupKey,
    D: Deduper + ?Sized,
{
    match key_of(event) {
        Some(key) => dedup.forget(&key).await.map_err(WebhookError::Deduper),
        None => Ok(()),
    }
}

/// Runs `handler` on `event` once per webhook: claims the event's key in `dedup`, runs
/// the handler if the event is new, and if the handler fails, forgets the key, so the
/// bank's redelivery is processed again.
///
/// What a receiver's `handle` (the closure form) ends with. A duplicate returns `Ok`
/// without running the handler: answer it with 200 like a processed event.
///
/// If forgetting the key fails too (the deduper's store is down), a `warn` event is
/// logged (without the key) and the result is still [`WebhookError::Handler`]; the
/// redelivery is then taken for a duplicate.
///
/// # Errors
///
/// - [`WebhookError::Deduper`] if the deduper cannot say whether the event is new; the
///   handler does not run.
/// - [`WebhookError::Handler`] with the handler's error.
pub async fn handle_with<T, D, F, Fut, E>(
    dedup: &D,
    event: T,
    handler: F,
) -> Result<(), WebhookError>
where
    T: DedupKey,
    D: Deduper + ?Sized,
    F: FnOnce(T) -> Fut,
    Fut: Future<Output = Result<(), E>>,
    E: Into<Box<dyn std::error::Error + Send + Sync + 'static>>,
{
    // Owned: the event moves into the handler, the key is needed after it.
    let key = key_of(&event).map(Cow::into_owned);
    if let Some(key) = &key
        && !dedup.first_seen(key).await.map_err(WebhookError::Deduper)?
    {
        return Ok(());
    }
    let Err(error) = handler(event).await else {
        return Ok(());
    };
    if let Some(key) = &key
        && let Err(forget_error) = dedup.forget(key).await
    {
        tracing::warn!(
            error = %forget_error,
            "monobank: the webhook handler failed and its key could not be forgotten; \
             the bank's redelivery will be taken for a duplicate"
        );
    }
    Err(WebhookError::handler(error))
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
/// | [`Deduper`](Self::Deduper) | 503 | Your [`Deduper`]'s store failed. |
/// | [`Handler`](Self::Handler) | 500 | Your handler failed. |
///
/// Every answer other than 200 makes the bank deliver the webhook again later (the
/// personal API: after 60 and 600 seconds, and after the third failure it switches the
/// webhook off until it is set again). That is what you want after a 5xx; after a 4xx
/// the redelivery fails the same way, so log those: a 400 for a signed body means the
/// bank sends something the SDK cannot read.
///
/// `Display` and `Debug` contain nothing the SDK adds from the request (no body, no
/// signature, no ids), so the error is safe to log as long as the errors of your
/// handler and deduper inside ([`Handler`](Self::Handler), [`Deduper`](Self::Deduper))
/// are. With the `axum` feature it implements `axum::response::IntoResponse`: the
/// status and a short fixed text.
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

    /// The [`Deduper`] could not say whether the webhook is new.
    #[error(transparent)]
    Deduper(Error),

    /// Your handler of the event failed. The receiver has told the deduper to forget
    /// the webhook, so the bank's next delivery is processed.
    #[error("the webhook handler failed")]
    Handler(#[source] Box<dyn std::error::Error + Send + Sync + 'static>),
}

impl WebhookError {
    /// The HTTP status to answer the bank with.
    #[must_use]
    pub fn status(&self) -> StatusCode {
        match self {
            Self::Signature(_) => StatusCode::UNAUTHORIZED,
            Self::InvalidBody(_) => StatusCode::BAD_REQUEST,
            Self::TooLarge { .. } => StatusCode::PAYLOAD_TOO_LARGE,
            Self::KeyUnavailable(_) | Self::Deduper(_) => StatusCode::SERVICE_UNAVAILABLE,
            Self::Handler(_) => StatusCode::INTERNAL_SERVER_ERROR,
        }
    }

    /// Wraps the error of your handler.
    #[must_use]
    pub fn handler(error: impl Into<Box<dyn std::error::Error + Send + Sync + 'static>>) -> Self {
        Self::Handler(error.into())
    }
}

#[cfg(feature = "axum")]
impl axum::response::IntoResponse for WebhookError {
    fn into_response(self) -> axum::response::Response {
        // A fixed text per variant: nothing from the request goes back to the sender.
        let text = match &self {
            Self::Signature(_) => "invalid signature",
            Self::InvalidBody(_) => "invalid body",
            Self::TooLarge { .. } => "body too large",
            Self::KeyUnavailable(_) | Self::Deduper(_) => "temporarily unavailable",
            Self::Handler(_) => "handler failed",
        };
        (self.status(), text).into_response()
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
