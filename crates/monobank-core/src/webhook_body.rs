//! The parts of a webhook receiver that need no I/O: what parsing an event returns.
//! [`webhook`](crate::webhook) re-exports them; with `tokio` off they are all it holds.

use alloc::borrow::Cow;
use core::fmt;

/// The key that tells deliveries of one webhook from those of another.
///
/// The webhook events of the API crates implement it (personal: `account|id` of the
/// transaction; acquiring: `invoiceId`, `modifiedDate` and the state); it is what
/// their receivers [`claim`] in the [`Deduper`], and then confirm or release
/// ([`Pending`]).
///
// Without `tokio` those are not in this build: the links go to the docs built with every
// feature, so the text reads the same.
#[cfg_attr(feature = "tokio", doc = "[`claim`]: crate::webhook::claim")]
#[cfg_attr(feature = "tokio", doc = "[`Deduper`]: crate::webhook::Deduper")]
#[cfg_attr(feature = "tokio", doc = "[`Pending`]: crate::webhook::Pending")]
#[cfg_attr(not(feature = "tokio"), doc = docs_rs_link!("`claim`", "webhook/fn.claim.html"))]
#[cfg_attr(not(feature = "tokio"), doc = docs_rs_link!("`Deduper`", "webhook/trait.Deduper.html"))]
#[cfg_attr(not(feature = "tokio"), doc = docs_rs_link!("`Pending`", "webhook/struct.Pending.html"))]
pub trait DedupKey {
    /// The key, or `None` if the event carries no id: such an event is always new and
    /// is never recorded. Return `None` when the id is empty, never a key built from
    /// empty parts such as `"acc|"`: a store would record it once and take every later
    /// event without an id for a duplicate. (An empty key is treated as `None`.)
    fn dedup_key(&self) -> Option<Cow<'_, str>>;

    /// The payment, order or invoice this event is a state of, if the API sends one
    /// webhook per state: the SDK's receivers handle the states of one object one after
    /// the other, so a handler that reads what it stored and writes the newer state is
    /// not run twice at once for it. `None` (the default) for an event that is no state
    /// of anything, such as a transaction: it waits only for its own repeats.
    ///
    /// This holds inside one process, and it orders nothing: the bank may send the
    /// states in any order. Compare the time or the status with what you stored.
    fn serial_key(&self) -> Option<Cow<'_, str>> {
        None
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

impl core::error::Error for InvalidBody {}
