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
//! 4. Asks the [`Deduper`] whether the webhook is new: [`Delivery::Duplicate`] if not.
//! 5. Gives you [`Delivery::New`] with the event. If your handler fails, the receiver
//!    tells the deduper to [`forget`](Deduper::forget) it and the answer is
//!    [`WebhookError::Handler`] (HTTP 500), so the bank delivers it again.
//!
//! [`WebhookError::status`] is the HTTP status to answer with; with the `axum` feature
//! a handler can return the error as is.

mod dedup;
mod keys;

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
