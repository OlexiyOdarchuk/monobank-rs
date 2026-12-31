//! The one error type of the SDK.

use alloc::borrow::{Cow, ToOwned};
use alloc::boxed::Box;
use alloc::string::{String, ToString};
use core::fmt;
use core::time::Duration;

use crate::any_json::{AnyJson, repeated_field};
use crate::call::{Answer, read_json, read_start};
use crate::retry::retry_after;
use crate::rows::RowError;
use crate::transport_error::TransportError;
use crate::wire::{Headers, Method, StatusCode};

/// How much of a response body an error keeps. Enough for any error message the
/// banks send, and a bound on what an error drags around (and what may end up in a
/// log if the caller prints it).
pub(crate) const MAX_ERROR_BODY: usize = 4 * 1024;

/// How much of an error answer the transport reads. An answer that reaches it is not
/// parsed for a message, as the transport cannot tell one of exactly this size from one
/// that was cut: no bank sends one this large, and reading or parsing whatever a proxy
/// streams would cost memory for nothing. It is still classified by its status; only
/// what follows the limit is discarded.
pub(crate) const MAX_ERROR_READ: usize = 64 * 1024;

/// The longest `description` or `code` kept, in characters: they go into `Display`,
/// which ends up in logs. A longer description is cut and ends with `…`, which this
/// limit does not count; a code is cut with no mark.
const MAX_MESSAGE_CHARS: usize = 512;

/// What ends a description that was cut, so a reader can tell it is not whole. The
/// same mark as go-monobank-sdk's.
const CUT_MARK: char = '…';

/// `core::result::Result` with this crate's [`Error`].
pub type Result<T> = core::result::Result<T, Error>;

/// Everything that can go wrong in a call to a monobank API.
///
/// Every crate of the SDK returns this type (re-exported as `monobank_x::Error`), so
/// one `match` handles all of them. The variants say *where* the call failed:
///
/// | Variant | What happened | What to do |
/// |---|---|---|
/// | [`Api`](Error::Api) | The bank answered with a status the call does not expect. | See [`ApiError`]: its helpers say whether to retry, re-authenticate or show the message. |
/// | [`Transport`](Error::Transport) | No answer: DNS, connect, TLS, timeout, broken connection; or a success status whose body did not come whole ([`TransportError`] says which). Rarely: the SDK's HTTP client, built on the first request, could not be built (TLS start-up failed). | Retry later. The SDK has already retried requests that are safe to repeat (see [`RetryPolicy`](crate::RetryPolicy)); a payment that failed here may still have reached the bank, and with [`is_body`](TransportError::is_body) the bank has answered it with success, so check its status before sending it again. A failed TLS start-up is a problem of the system (certificates, TLS library), not of the network; each call tries again. |
/// | [`Decode`](Error::Decode) | The bank answered with success, but the body is not what the SDK expects. | Log it and report it as a bug of the SDK: the bank changed its format. Do not repeat a payment: it went through. |
/// | [`ResponseTooLarge`](Error::ResponseTooLarge) | The answer is bigger than the SDK reads (8 MiB; a call that returns documents has more). The rest was not read: the SDK stopped and discarded it (HTTP/1.1 closes the connection, HTTP/2 resets the stream). | Check the base URL, the proxy and the network: the bank's answers are far smaller. The request was sent, so a payment may have gone through; check its status before sending it again. |
/// | [`InvalidRequest`](Error::InvalidRequest) | The SDK refused to send the request (an empty id, a bad header value, an empty token). In theory also: the system's random number generator failed while making an id. | Fix the input; retrying does not help. |
/// | [`InsecureUrl`](Error::InsecureUrl) | A client, or a webhook relay target, was configured with a plain `http://` URL of a host that is not this machine. | Use `https://`, or allow it explicitly: `allow_insecure_base_url(true)` for a client, `allow_insecure_relay_targets(true)` for relay targets. |
/// | [`Signature`](Error::Signature) | A webhook or callback did not carry a valid signature. | Answer the sender with an error; do not act on the content. |
/// | [`RateLimiter`](Error::RateLimiter) | Your own [`RateLimiter`][rate-limiter] failed before the first attempt (its store is down); nothing was sent. | See its error; the call is safe to repeat later. |
/// | [`Deduper`](Error::Deduper) | Your own webhook [`Deduper`][deduper] failed (its store is down). | See its error; a webhook receiver answers 503 (whether the bank delivers again depends on the API). |
/// | [`PageOverflow`](Error::PageOverflow) | A paginator met a whole answer's worth of rows (or more) at one second, which no request can split; some rows of that second may be missing. It ends the stream; the rows before it are correct. | The stream's docs say what it read: the personal statement stops at [`PageOverflow::at`] (for older rows, start a new range that ends a second before it); the corp-api statement has read the rest of its period. |
/// | [`Row`](Error::Row) | One row of a list cannot be read and was left out. The stream goes on. | Log it, note that the list is not complete, and go on (or stop, as `?` does). |
///
/// It implements `std::error::Error + Send + Sync + 'static`, so it goes into `anyhow`,
/// `Box<dyn Error>` and the error types of web frameworks as is.
///
/// Its `Display` and `Debug` never contain tokens, query strings or response bodies,
/// so logging an `Error` (also with `{:#}` or `{:?}` in `anyhow`) is safe. The body is
/// still there for debugging, through [`ApiError::body`] and [`DecodeError::body`].
///
/// ```no_run
/// # fn handle(result: monobank_core::Result<()>) {
/// use monobank_core::Error;
///
/// match result {
///     Ok(()) => {}
///     Err(Error::Api(e)) if e.is_rate_limited() => {
///         // Wait at least `e.retry_after()` before the next call.
///     }
///     Err(Error::Api(e)) if e.is_unauthorized() => {
///         // The token is wrong or revoked: ask for a new one.
///     }
///     Err(Error::Api(e)) => {
///         // The bank refused: its message is for the person who made the request.
///         eprintln!("{}", e.description().unwrap_or("the bank refused the request"));
///     }
///     Err(e) => eprintln!("monobank call failed: {e}"),
/// }
/// # }
/// ```
///
#[cfg_attr(feature = "tokio", doc = "[rate-limiter]: crate::RateLimiter")]
#[cfg_attr(not(feature = "tokio"), doc = docs_rs_link!("rate-limiter", "trait.RateLimiter.html"))]
#[cfg_attr(feature = "tokio", doc = "[deduper]: crate::webhook::Deduper")]
#[cfg_attr(not(feature = "tokio"), doc = docs_rs_link!("deduper", "webhook/trait.Deduper.html"))]
#[non_exhaustive]
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// The bank answered with a status the call does not expect (4xx, 5xx, or an
    /// unexpected 2xx/3xx).
    #[error(transparent)]
    Api(ApiError),

    /// The request did not get an answer (DNS, connect, TLS, timeout), or the bank
    /// answered with a success status and the body broke off
    /// ([`TransportError::is_body`]). An error status is [`Api`](Self::Api) also when its
    /// body broke off.
    ///
    /// Also returned when the SDK's own HTTP client, built on the first request,
    /// could not be built: TLS start-up failed (certificates, TLS library). Nothing was
    /// sent; the next call tries to build it again.
    ///
    /// [`TransportError`] says what kind of failure it was (timeout, connect, ...);
    /// `Display` and `Debug` never show the URL.
    #[error(transparent)]
    Transport(TransportError),

    /// The bank answered with a success status, but the body could not be decoded into
    /// the expected type.
    #[error(transparent)]
    Decode(DecodeError),

    /// The answer is larger than the SDK reads, so it stopped and discarded the rest
    /// (HTTP/1.1 closes the connection, HTTP/2 resets the stream). A proxy, a captive portal or a wrong base URL can stream a body
    /// without end; the bank's own answers are far smaller than the limit. The request
    /// itself reached the host, so this says nothing about whether it did its work.
    #[error(transparent)]
    ResponseTooLarge(ResponseTooLarge),

    /// The request was rejected before it was sent. In theory also: the system's
    /// random number generator failed while making an id (see
    /// [`IdempotencyKey::new`][new-key]).
    ///
    #[cfg_attr(feature = "std", doc = "[new-key]: crate::IdempotencyKey::new")]
    #[cfg_attr(
        not(feature = "std"),
        doc = docs_rs_link!("new-key", "struct.IdempotencyKey.html#method.new")
    )]
    #[error(transparent)]
    InvalidRequest(InvalidRequest),

    /// A plain `http://` URL of a host other than this machine, without the option
    /// that allows it: `allow_insecure_base_url(true)` for a client's base URL,
    /// `allow_insecure_relay_targets(true)` for a personal webhook relay target. Holds
    /// the scheme, host and port of the URL.
    #[error(
        "refusing plain http to {0}: credentials or events would travel unencrypted \
         (use https, or allow it: allow_insecure_base_url(true) for a client's base URL, \
         allow_insecure_relay_targets(true) for a webhook relay target)"
    )]
    InsecureUrl(String),

    /// A webhook or callback did not verify.
    #[error(transparent)]
    Signature(SignatureError),

    /// A [`RateLimiter`][rate-limiter] could not decide whether the call may go
    /// (a shared store is unreachable, say). Nothing was sent, so repeating the call
    /// later is safe: when the limiter fails only before a repeat, the call returns the
    /// failure that caused the repeat instead. The SDK's [`IntervalLimiter`][interval-limiter] never returns it;
    /// your own limiter puts its error inside.
    ///
    #[cfg_attr(feature = "tokio", doc = "[rate-limiter]: crate::RateLimiter")]
    #[cfg_attr(
        not(feature = "tokio"),
        doc = docs_rs_link!("rate-limiter", "trait.RateLimiter.html")
    )]
    #[cfg_attr(feature = "std", doc = "[interval-limiter]: crate::IntervalLimiter")]
    #[cfg_attr(
        not(feature = "std"),
        doc = docs_rs_link!("interval-limiter", "struct.IntervalLimiter.html")
    )]
    #[error("the client-side rate limiter failed")]
    RateLimiter(#[source] Box<dyn core::error::Error + Send + Sync + 'static>),

    /// A webhook [`Deduper`][deduper] could not claim, confirm or release a webhook
    /// (its store is unreachable, say). The SDK's [`MemoryDeduper`][memory-deduper]
    /// never returns it; your own deduper puts its error inside.
    ///
    #[cfg_attr(feature = "tokio", doc = "[deduper]: crate::webhook::Deduper")]
    #[cfg_attr(
        not(feature = "tokio"),
        doc = docs_rs_link!("deduper", "webhook/trait.Deduper.html")
    )]
    #[cfg_attr(
        feature = "tokio",
        doc = "[memory-deduper]: crate::webhook::MemoryDeduper"
    )]
    #[cfg_attr(
        not(feature = "tokio"),
        doc = docs_rs_link!("memory-deduper", "webhook/struct.MemoryDeduper.html")
    )]
    #[error("the webhook deduper failed")]
    Deduper(#[source] Box<dyn core::error::Error + Send + Sync + 'static>),

    /// A paginator cannot be sure it got all the data: a whole answer's worth of rows
    /// (or more) share the smallest step it can move by (one second of a statement),
    /// and the API has no cursor to go past them, so some rows of that second may be
    /// missing. The rows it yielded before are correct; which other rows it read
    /// depends on the stream (see its docs).
    #[error(transparent)]
    PageOverflow(PageOverflow),

    /// The bank answered with a success status and a body the SDK can read, but the
    /// data the call is for is not in it: corporate's `mono_id` for an access without
    /// the monoID permission, say. The text says what is missing and why, with nothing
    /// from the body. A repeat gives the same answer.
    #[error("the answer has no data for this call: {0}")]
    MissingData(&'static str),

    /// One row of a list cannot be read, and the stream or iterator that gave this error
    /// **goes on**: ask it for the next row. Any other error is its last item.
    ///
    /// The other rows are correct, but what you got is not the whole list: do not reconcile
    /// it, and do not move a mark of how far you have read past this row.
    ///
    /// ```
    /// use monobank_core::{Error, Result};
    ///
    /// /// The rows that could be read, and how many could not.
    /// fn read<T>(rows: impl Iterator<Item = Result<T>>) -> Result<(Vec<T>, usize)> {
    ///     let (mut read, mut lost) = (Vec::new(), 0);
    ///     for row in rows {
    ///         match row {
    ///             Ok(row) => read.push(row),
    ///             Err(Error::Row(row)) => {
    ///                 eprintln!("{row}");
    ///                 lost += 1;
    ///             }
    ///             Err(error) => return Err(error),
    ///         }
    ///     }
    ///     Ok((read, lost))
    /// }
    /// ```
    #[error(transparent)]
    Row(RowError),

    /// The state file of a personal webhook relay (`RelayApi::state_file`) is used by
    /// another relay, in another process or in this one, and still was after the wait, if
    /// there was one (`ReceiverBuilder::build_async` waits). Stop that one first: each
    /// saves its own copy of the file. The path is not in the error.
    #[error(
        "relay_api: the state file is used by another process, or by another receiver of \
         this one: stop it first"
    )]
    StateFileInUse,
}

impl Error {
    /// The [`ApiError`] inside, if the bank answered with an unexpected status.
    #[must_use]
    pub fn api_error(&self) -> Option<&ApiError> {
        match self {
            Self::Api(e) => Some(e),
            _ => None,
        }
    }

    /// Whether the call may have done its work at the bank although it returned this error:
    /// a payment made, an invoice created, a registry sent. Look the object up before you
    /// repeat such a call, or repeat it with the same
    /// [`IdempotencyKey`][key] if it takes one. The text of the error says the same.
    ///
    /// - `true` for a call that changes something after an answer that leaves it open (a 5xx,
    ///   408, a 3xx, which the SDK does not follow, any other status that is not a 4xx, a
    ///   success that is a refusal, cannot be read or is not expected) or none at all, and after any last error, a 4xx too, if an earlier attempt of the same call may have
    ///   reached the bank.
    /// - `false` for a call that only reads, for a plain refusal (400, 429), and when nothing
    ///   was sent: no connection, an invalid request, a rate limiter that failed.
    ///
    /// It is about the calls of the SDK's clients. An error you made, or one of a webhook, is
    /// `false`.
    ///
    /// ```
    /// # fn handle(error: &monobank_core::Error) {
    /// if error.may_have_been_done() {
    ///     // Read the payment's state first: a second one could move the money twice.
    /// } else {
    ///     // The bank did not do it.
    /// }
    /// # }
    /// ```
    ///
    #[cfg_attr(feature = "std", doc = "[key]: crate::IdempotencyKey")]
    #[cfg_attr(not(feature = "std"), doc = docs_rs_link!("key", "struct.IdempotencyKey.html"))]
    #[must_use]
    pub fn may_have_been_done(&self) -> bool {
        match self {
            Self::Api(e) => e.0.note.is_some(),
            Self::Transport(e) => e.is_left_open(),
            Self::Decode(e) => e.0.left_open,
            Self::ResponseTooLarge(e) => e.0.note.is_some(),
            _ => false,
        }
    }

    /// A request rejected locally, with a message for the developer.
    pub(crate) fn invalid(message: impl Into<Cow<'static, str>>) -> Self {
        Self::InvalidRequest(InvalidRequest::new(message))
    }

    /// Wraps an error of reqwest, removing its URL (see [`TransportError`]).
    #[cfg(feature = "tokio")]
    pub(crate) fn transport(error: reqwest::Error) -> Self {
        Self::Transport(TransportError::from_reqwest(error))
    }
}

impl From<TransportError> for Error {
    fn from(e: TransportError) -> Self {
        Self::Transport(e)
    }
}

impl From<ApiError> for Error {
    fn from(e: ApiError) -> Self {
        Self::Api(e)
    }
}

impl From<DecodeError> for Error {
    fn from(e: DecodeError) -> Self {
        Self::Decode(e)
    }
}

impl From<RowError> for Error {
    fn from(e: RowError) -> Self {
        Self::Row(e)
    }
}

impl From<ResponseTooLarge> for Error {
    fn from(e: ResponseTooLarge) -> Self {
        Self::ResponseTooLarge(e)
    }
}

impl From<InvalidRequest> for Error {
    fn from(e: InvalidRequest) -> Self {
        Self::InvalidRequest(e)
    }
}

impl From<PageOverflow> for Error {
    fn from(e: PageOverflow) -> Self {
        Self::PageOverflow(e)
    }
}

impl From<SignatureError> for Error {
    fn from(e: SignatureError) -> Self {
        Self::Signature(e)
    }
}

/// The bank's id of what a call made or changed: `field` of `answer`'s top level, or of an
/// object there (`result.keyId`), if it is there and looks like an id (ASCII letters,
/// digits, `-`, `_` and `.`, at most 70; a whole number is taken as its digits). `None` for one
/// that came twice, as it can't be known which is right. It goes into
/// the texts of errors, so only for the bank's own ids, never for a credential or personal
/// data.
pub(crate) fn bank_id(field: &str, answer: &AnyJson) -> Option<String> {
    let id = field.split('.').try_fold(answer, |at, key| at.once(key))?;
    let id = match id.plain()? {
        serde_json::Value::String(id) => id.clone(),
        serde_json::Value::Number(id) if id.is_i64() || id.is_u64() => id.to_string(),
        _ => return None,
    };
    let is_id = (1..=70).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'));
    is_id.then_some(id)
}

/// Prints the size of a body instead of the body.
struct Omitted(usize);

impl fmt::Debug for Omitted {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "<{} bytes omitted>", self.0)
    }
}

/// The bank answered with a success status, but the body is not what the SDK expects.
///
/// Usually the bank changed its format: log the error and report it as a bug of the
/// SDK. The call itself went through, so do not repeat a payment.
///
/// A field that the SDK reads and that came twice in one object is such an answer too, also
/// with equal values: it can't be known which value is right.
///
/// `Display` and `Debug` give the call (method and path template), the status, what
/// kind of mismatch it was (of a repeated field its name) and where in the body, never a
/// value from the body but the bank's own id of what was made ([`id`](Self::id)):
/// `serde_json`'s own message quotes the offending value, which may be an IBAN or a name.
/// That message is only behind [`serde_error`](Self::serde_error), and the body
/// behind [`body`](Self::body); neither is part of the error chain
/// (`std::error::Error::source` returns `None`).
pub struct DecodeError(Box<DecodeErrorInner>);

struct DecodeErrorInner {
    method: Method,
    route: &'static str,
    status: StatusCode,
    source: serde_json::Error,
    body: String,
    note: Option<&'static str>,
    /// Whether the note says that the action may have been done.
    left_open: bool,
    id: Option<(&'static str, String)>,
    /// The bank's code beside that id, with its field.
    code: Option<(&'static str, String)>,
    /// The first row of the answer's list that cannot be read.
    row: Option<RowError>,
}

impl DecodeError {
    /// A body of the answer to `method route` (the path template) that did not decode.
    #[doc(hidden)]
    #[must_use]
    pub fn new(
        method: Method,
        route: &'static str,
        status: impl Into<StatusCode>,
        source: serde_json::Error,
        body: &[u8],
    ) -> Self {
        Self(Box::new(DecodeErrorInner {
            method,
            route,
            status: status.into(),
            source,
            body: truncated_text(body),
            note: None,
            left_open: false,
            id: None,
            code: None,
            row: None,
        }))
    }

    /// Keeps the id of what the call made or changed, for [`id`](Self::id) and the
    /// error's text, by the rules of [`bank_id`]. An `errCode` beside the id goes into the
    /// text too.
    #[doc(hidden)]
    #[must_use]
    pub fn with_id_from(mut self, field: &'static str, body: &[u8]) -> Self {
        let answer = read_start(body).unwrap_or_default();
        self.0.id = bank_id(field, &answer).map(|id| (field, id));
        self.0.code = single_code(&answer).filter(|_| self.0.id.is_some());
        self
    }

    /// The bank's id of what the call made or changed (an invoice, say), when the answer
    /// had it although the rest could not be read: read its state by this id before you
    /// repeat the call. Only calls whose answer names what they made or changed fill it in,
    /// and only when the id is no secret.
    #[must_use]
    pub fn id(&self) -> Option<&str> {
        self.0.id.as_ref().map(|(_, id)| id.as_str())
    }

    /// Says that the action may have been done, in the words of `note`.
    pub(crate) fn left_open(mut self, note: &'static str) -> Self {
        self.0.note = Some(note);
        self.0.left_open = true;
        self
    }

    /// Adds which row of the answer's list cannot be read.
    pub(crate) fn with_row(mut self, row: RowError) -> Self {
        self.0.row = Some(row);
        self
    }

    /// The first row that cannot be read, when the answer is a list and nothing else is
    /// wrong with it: its number and the field. The error's text says it too.
    #[must_use]
    pub fn row(&self) -> Option<&RowError> {
        self.0.row.as_ref()
    }

    /// Whether a note was added.
    pub(crate) fn has_note(&self) -> bool {
        self.0.note.is_some()
    }

    /// Adds `note` to the error's text: what the caller should know although the
    /// answer was not read. Never a value from the body.
    #[doc(hidden)]
    #[must_use]
    pub fn with_note(mut self, note: &'static str) -> Self {
        self.0.note = Some(note);
        self
    }

    /// The HTTP method of the request.
    #[must_use]
    pub fn method(&self) -> &Method {
        &self.0.method
    }

    /// The path template of the call, such as `/personal/client-info` (no ids).
    #[must_use]
    pub fn route(&self) -> &'static str {
        self.0.route
    }

    /// The HTTP status of the answer.
    #[must_use]
    pub fn status(&self) -> StatusCode {
        self.0.status
    }

    /// What kind of mismatch: not JSON at all (`Syntax`), cut short (`Eof`), or JSON of
    /// another shape (`Data`).
    #[must_use]
    pub fn category(&self) -> serde_json::error::Category {
        self.0.source.classify()
    }

    /// The line of the body where decoding stopped (from 1).
    #[must_use]
    pub fn line(&self) -> usize {
        self.0.source.line()
    }

    /// The column of the body where decoding stopped (from 1).
    #[must_use]
    pub fn column(&self) -> usize {
        self.0.source.column()
    }

    /// The error of `serde_json`, which names the field. For debugging only: its
    /// message may quote a value from the body (personal data).
    #[must_use]
    pub fn serde_error(&self) -> &serde_json::Error {
        &self.0.source
    }

    /// The body as received, cut to 4 KiB (lossy UTF-8). For debugging only: it may
    /// hold personal data.
    #[must_use]
    pub fn body(&self) -> &str {
        &self.0.body
    }
}

impl fmt::Display for DecodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        use serde_json::error::Category;
        let e = &self.0;
        let what = match self.category() {
            Category::Data => "has another shape than expected",
            Category::Syntax => "is not valid JSON",
            Category::Eof => "ends too early",
            Category::Io => "could not be read",
        };
        write!(
            f,
            "the answer of monobank to {} {} (HTTP {}) ",
            e.method, e.route, e.status
        )?;
        match repeated_field(&e.source) {
            Some(field) => write!(f, "has a repeated field `{}`", Escaped(&field))?,
            None => f.write_str(what)?,
        }
        // A refusal by the SDK's own rules has no place in the body.
        if self.line() > 0 {
            write!(f, ", at line {}, column {}", self.line(), self.column())?;
        }
        if let Some(row) = &e.row {
            f.write_str("; ")?;
            row.write_place(f)?;
        }
        if let Some(note) = e.note {
            write!(f, "; {note}")?;
        }
        write_found(f, e.code.as_ref(), e.id.as_ref())
    }
}

/// What a lost or unreadable answer still said: the bank's code and the id of what was made,
/// each with its field.
pub(crate) fn write_found(
    f: &mut fmt::Formatter<'_>,
    code: Option<&(&'static str, String)>,
    id: Option<&(&'static str, String)>,
) -> fmt::Result {
    let mut lead = "; the answer has";
    for (field, value) in [code, id].into_iter().flatten() {
        write!(f, "{lead} {field} {}", Escaped(value))?;
        lead = " and";
    }
    Ok(())
}

impl fmt::Debug for DecodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let e = &self.0;
        f.debug_struct("DecodeError")
            .field("method", &e.method)
            .field("route", &e.route)
            .field("status", &e.status)
            .field("category", &self.category())
            .field("repeated_field", &repeated_field(&e.source))
            .field("line", &self.line())
            .field("column", &self.column())
            .field("row", &e.row)
            .field("body", &Omitted(e.body.len()))
            .field("note", &e.note)
            .field("id", &self.id())
            .finish()
    }
}

impl core::error::Error for DecodeError {}

/// The answer to a call is larger than the limit the SDK reads, so it stopped reading
/// and discarded the rest (HTTP/1.1 closes the connection, HTTP/2 resets the stream).
///
/// The limit is the builder's `max_response_size` (8 MiB) for a successful answer unless
/// the call has its own (the endpoints that return documents do), and 64 KiB for an
/// error answer, which is then still classified by its status as an [`ApiError`] and never
/// gets here. The usual cause is not the bank: a proxy, a captive portal or a wrong base URL answering with a page
/// that does not end.
///
/// `Display` and `Debug` have the call (method and path template), the status and the
/// limit, and nothing from the body, which was not kept. Not repeated by the SDK: a
/// second try would meet the same answer. The bank answered with success, so a call that
/// changes something **may have been done**, which the text says: check before you repeat it.
pub struct ResponseTooLarge(Box<ResponseTooLargeInner>);

struct ResponseTooLargeInner {
    method: Method,
    route: &'static str,
    status: StatusCode,
    limit: usize,
    /// That the action may have been done.
    note: Option<&'static str>,
}

impl ResponseTooLarge {
    /// Says that the action may have been done, in the words of `note`.
    pub(crate) fn left_open(mut self, note: &'static str) -> Self {
        self.0.note = Some(note);
        self
    }

    /// An answer to `method route` with `status` that went past `limit` bytes.
    #[doc(hidden)]
    #[must_use]
    pub fn new(method: Method, route: &'static str, status: StatusCode, limit: usize) -> Self {
        Self(Box::new(ResponseTooLargeInner {
            method,
            route,
            status,
            limit,
            note: None,
        }))
    }

    /// The HTTP method of the request.
    #[must_use]
    pub fn method(&self) -> &Method {
        &self.0.method
    }

    /// The path template of the call, such as `/personal/client-info` (no ids).
    #[must_use]
    pub fn route(&self) -> &'static str {
        self.0.route
    }

    /// The HTTP status of the answer.
    #[must_use]
    pub fn status(&self) -> StatusCode {
        self.0.status
    }

    /// The limit, in bytes, that the answer went past.
    #[must_use]
    pub fn limit(&self) -> usize {
        self.0.limit
    }
}

impl fmt::Display for ResponseTooLarge {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let e = &self.0;
        write!(
            f,
            "the answer to {} {} (HTTP {}) is larger than the limit of {} bytes; \
             the SDK stopped reading it",
            e.method, e.route, e.status, e.limit
        )?;
        if let Some(note) = e.note {
            write!(f, "; {note}")?;
        }
        Ok(())
    }
}

impl fmt::Debug for ResponseTooLarge {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let e = &self.0;
        f.debug_struct("ResponseTooLarge")
            .field("method", &e.method)
            .field("route", &e.route)
            .field("status", &e.status)
            .field("limit", &e.limit)
            .finish()
    }
}

impl core::error::Error for ResponseTooLarge {}

/// The bank answered with a status the call does not expect.
///
/// Every monobank API has its own error body; `ApiError` reads all of them into the
/// same fields:
///
/// | API | Body | [`description`](Self::description) | [`code`](Self::code) |
/// |---|---|---|---|
/// | personal, corporate | `{"errorDescription"}` | `errorDescription` | — |
/// | corp-api (business) | `{"errorCode", "errorDescription"}` | `errorDescription` | `errorCode` |
/// | acquiring, send.monobank.ua | `{"errCode", "errText"}` | `errText` | `errCode` |
/// | Покупка частинами (installment) | `{"message"}` | `message` | — |
/// | Open Banking | `{"apiClientMessages": [{"category", "code", "text"}]}` (Berlin Group `tppMessages` too) | first `text` | first `code` |
/// | the bank's edge (AWS) | a page: `text/html`, or a body neither blank nor JSON | — | — |
///
/// For Open Banking, "first" is the first entry that is an object, of
/// `apiClientMessages`, or of `tppMessages` when `apiClientMessages` has none.
///
/// # What to do with it
///
/// - **Retry?** Only [`is_rate_limited`](Self::is_rate_limited) (after
///   [`retry_after`](Self::retry_after), or your own backoff) and 5xx
///   ([`status`](Self::status)`().is_server_error()`) are worth repeating, and only for
///   requests that cannot do the work twice (reads, or calls with an
///   [`IdempotencyKey`](crate::IdempotencyKey)). The SDK has already retried those as
///   far as its [`RetryPolicy`](crate::RetryPolicy) allows. Never retry
///   [`is_edge_block`](Self::is_edge_block) or [`is_vpn_blocked`](Self::is_vpn_blocked).
///   Repeated calls can extend an IP block.
/// - **Show?** [`description`](Self::description) is the bank's message for the end
///   user (often in Ukrainian). Programs should branch on [`status`](Self::status) and
///   [`code`](Self::code), not on the text.
/// - **Log?** `Display` and `Debug` are safe to log: status, method, the path
///   template of the call ([`route`](Self::route), no ids), code, description, the
///   [`id`](Self::id) of what the call made and [`trace_id`](Self::trace_id), which the
///   bank's support asks for; no filled path,
///   query string or body. [`body`](Self::body) is for debugging: it may
///   hold personal data.
#[derive(Clone)]
pub struct ApiError(Box<ApiErrorInner>);

#[derive(Clone)]
struct ApiErrorInner {
    status: StatusCode,
    method: Method,
    route: &'static str,
    path: String,
    description: Option<String>,
    code: Option<String>,
    trace_id: Option<String>,
    retry_after: Option<Duration>,
    body: String,
    /// The whole body, when `body` is only its start and it was short of
    /// [`MAX_ERROR_READ`].
    long_body: Option<String>,
    html: bool,
    edge_block: bool,
    /// A field that refuses with neither a text nor a number: only its name is shown.
    odd_field: Option<&'static str>,
    /// That the action may have been done: this answer, or an earlier attempt, leaves it open.
    note: Option<&'static str>,
    /// The bank's id of what the call made, with the field it came in.
    id: Option<(&'static str, String)>,
}

impl ApiError {
    /// Whether the `body` of an expected `status` is a refusal: a JSON object with an
    /// `errCode`, `errorCode` or `errorDescription` that is not empty ([`is_told`]), whatever
    /// stands beside it.
    ///
    /// With `data_beside_code` ([`Call::with_code_in_data`](crate::Call::with_code_in_data))
    /// an `errCode` is one only if nothing else holds something (see [`holds_data`]): an
    /// acquiring invoice has an `errCode` of its own (why its payment failed). For an error
    /// status a call expects only that counts: what else it says is for the call's step to
    /// read.
    ///
    /// Of a field that came twice any value counts.
    ///
    /// The one rule for every call: [`Call`](crate::Call) asks it about a body that came
    /// whole, a front-end about one that broke off.
    #[doc(hidden)]
    #[must_use]
    pub fn is_refusal(status: StatusCode, body: &[u8], data_beside_code: bool) -> bool {
        Said::of(status, body).refuses(data_beside_code)
    }

    /// Reads an error answer to `method route`; `path` is the route filled in, without
    /// the query string. `now` reads a `Retry-After` given as a date; without it only
    /// one in seconds counts.
    #[doc(hidden)]
    #[must_use]
    pub fn from_answer(
        method: Method,
        route: &'static str,
        path: &str,
        answer: &Answer<'_>,
        now: Option<jiff::Timestamp>,
    ) -> Self {
        let (status, headers, body) = (answer.status(), answer.headers(), answer.body());
        let html = is_html(headers, body);
        let edge_block = status == StatusCode::FORBIDDEN && is_edge_page(headers, body);
        let parsed = if html {
            ParsedBody::default()
        } else {
            ParsedBody::parse(body)
        };
        let trace_id = headers
            .get_str("trace-id")
            .filter(|v| !v.is_empty())
            .map(str::to_owned);
        Self(Box::new(ApiErrorInner {
            status,
            method,
            route,
            path: path.to_owned(),
            description: parsed.description,
            code: parsed.code,
            odd_field: parsed.odd_field,
            trace_id,
            retry_after: retry_after(headers, now),
            body: truncated_text(body),
            long_body: (body.len() > MAX_ERROR_BODY && body.len() < MAX_ERROR_READ)
                .then(|| String::from_utf8_lossy(body).into_owned()),
            html,
            edge_block,
            note: None,
            id: None,
        }))
    }

    /// Says that the action may have been done, in the words of `note`.
    pub(crate) fn left_open(mut self, note: &'static str) -> Self {
        self.0.note = Some(note);
        self
    }

    /// Takes `code` for [`code`](Self::code) if the bank sent none: for an answer that says
    /// by a status of its own (`"status": "ERROR"`) that a call did not work out.
    #[doc(hidden)]
    #[must_use]
    pub fn or_code(mut self, code: &str) -> Self {
        self.0.code.get_or_insert_with(|| cut_code(code));
        self
    }

    /// Keeps the id of what the call made or changed, for [`id`](Self::id) and the error's
    /// text: the `field` of the answer, by the rules of [`bank_id`]. Also the bank's code, if
    /// the answer broke off after it.
    pub(crate) fn with_found_in(mut self, field: Option<&'static str>, body: &[u8]) -> Self {
        let answer = read_start(body).unwrap_or_default();
        self.0.id = field.and_then(|field| Some((field, bank_id(field, &answer)?)));
        if self.0.code.is_none() {
            self.0.code = told_code(&answer).map(|(_, code)| code);
        }
        self
    }

    /// [`from_answer`](Self::from_answer) for the async front-end and the API crates'
    /// own requests: the `http` crate's status and headers, and the clock of this
    /// machine.
    #[doc(hidden)]
    #[cfg(feature = "std")]
    #[must_use]
    pub fn from_response(
        method: Method,
        route: &'static str,
        path: &str,
        status: impl Into<StatusCode>,
        headers: &http::HeaderMap,
        body: &[u8],
    ) -> Self {
        let headers = Headers::from(headers);
        let answer = Answer::new(status.into(), &headers, body);
        Self::from_answer(method, route, path, &answer, Some(jiff::Timestamp::now()))
    }

    /// The connection broke while the body was read, so a body that is not JSON may be
    /// the start of one that is: only what says it is a page makes a 403 an edge block.
    #[cfg(any(feature = "tokio", feature = "blocking"))]
    pub(crate) fn body_broke_off(&mut self) {
        self.0.edge_block &= self.0.html;
    }

    /// The HTTP status of the answer.
    #[must_use]
    pub fn status(&self) -> StatusCode {
        self.0.status
    }

    /// The HTTP method of the request.
    #[must_use]
    pub fn method(&self) -> &Method {
        &self.0.method
    }

    /// The path template of the call, as in the bank's docs:
    /// `/personal/statement/{account}/{from}/{to}`. No ids; this is what `Display`
    /// shows.
    #[must_use]
    pub fn route(&self) -> &'static str {
        self.0.route
    }

    /// The path as sent, with the ids filled in (account, invoice, order), without the
    /// query string. For debugging: the ids may identify a person, so it is not part
    /// of `Display` or `Debug`.
    #[must_use]
    pub fn path(&self) -> &str {
        &self.0.path
    }

    /// The bank's message (`errorDescription`, `errText`, `message`, or the first Open
    /// Banking message text). Meant for the end user; often in Ukrainian.
    ///
    /// At most 512 characters of it are kept; a longer one is cut there and ends with
    /// `…` (U+2026), which the limit does not count. As sent otherwise: `Display`
    /// escapes its control and invisible characters, this accessor does not.
    #[must_use]
    pub fn description(&self) -> Option<&str> {
        self.0.description.as_deref()
    }

    /// The bank's machine-readable code (`errorCode`, `errCode`, or the first Open
    /// Banking message code), such as `"BAD_REQUEST"` or `"1001"`. Each API crate
    /// documents the codes of its calls. At most 512 characters, cut with no mark.
    ///
    /// A code sent as a JSON number is written as `serde_json` prints it (without its
    /// `arbitrary_precision` feature, which keeps the raw text): `5` → `"5"`, `5.0` →
    /// `"5.0"`, `-7` → `"-7"`, but a small exponent such as `1e3` → `"1000.0"` (and
    /// `1e300` → `"1e+300"`), where go-monobank-sdk keeps the raw `1e3`. No bank is known
    /// to send that form.
    #[must_use]
    pub fn code(&self) -> Option<&str> {
        self.0.code.as_deref()
    }

    /// The `Trace-Id` header of the answer (Покупка частинами sends it): give it to the
    /// bank's support to find the request. Only a value of visible ASCII, spaces and tabs
    /// is kept. `Display` ends with it (at most 128 characters), as `Debug` with a tab
    /// escaped, as `\t`.
    #[must_use]
    pub fn trace_id(&self) -> Option<&str> {
        self.0.trace_id.as_deref()
    }

    /// The bank's id of what the call made or changed (an invoice, a payment), when the bank refused
    /// with a success status (`errCode`) but sent the id too, or answered with a success
    /// status the call does not expect: read its state by this id before you repeat the call.
    /// Only calls whose answer names it fill it in, and only when the id is no secret.
    /// `Display` ends with it.
    #[must_use]
    pub fn id(&self) -> Option<&str> {
        self.0.id.as_ref().map(|(_, id)| id.as_str())
    }

    /// How long the bank asked to wait before the next request, from `Retry-After` or
    /// corp-api's `X-Rate-Limit-Retry-After-Seconds`. At most 24 hours: a longer wait, and
    /// a number too big to read, are told as 24 hours.
    #[must_use]
    pub fn retry_after(&self) -> Option<Duration> {
        self.0.retry_after
    }

    /// The body of the answer, cut to 4 KiB (lossy UTF-8), or what came of it before the
    /// connection broke. For debugging only: it may hold personal data, so it is not part of `Display` or `Debug`.
    #[must_use]
    pub fn body(&self) -> &str {
        &self.0.body
    }

    /// All of the body the client read, for the API crates that parse more of it than
    /// [`body`](Self::body) keeps. A body of 64 KiB or more may have been cut and is
    /// given as [`body`](Self::body). May hold personal data, as that does.
    #[doc(hidden)]
    #[must_use]
    pub fn __whole_body(&self) -> &str {
        self.0.long_body.as_deref().unwrap_or(&self.0.body)
    }

    /// 401: the token (or signature) is missing, wrong or revoked. Retrying does not
    /// help; get a new token. Corporate API: also "the user has not confirmed access
    /// yet", which `monobank-corporate` reports as a status, not an error.
    #[must_use]
    pub fn is_unauthorized(&self) -> bool {
        self.0.status == StatusCode::UNAUTHORIZED
    }

    /// HTTP 403. Access may be missing. For a page rather than an API answer (HTML, or a
    /// body neither blank nor JSON), check [`is_edge_block`](Self::is_edge_block) before
    /// changing credentials.
    #[must_use]
    pub fn is_forbidden(&self) -> bool {
        self.0.status == StatusCode::FORBIDDEN
    }

    /// 404: the object (account, invoice, order) does not exist, or the id is wrong.
    #[must_use]
    pub fn is_not_found(&self) -> bool {
        self.0.status == StatusCode::NOT_FOUND
    }

    /// Too many requests: HTTP 429, or the [`code`](Self::code) `TMR` (the jar
    /// endpoints use it, and `send.monobank.ua` sends it with HTTP 200 too). Wait
    /// [`retry_after`](Self::retry_after) if the bank said how long, otherwise the
    /// documented interval of the call (personal API: 60 s).
    #[must_use]
    pub fn is_rate_limited(&self) -> bool {
        self.0.status == StatusCode::TOO_MANY_REQUESTS || self.0.code.as_deref() == Some("TMR")
    }

    /// HTTP 400 with `VPN_BLOCKED`. Which field of the answer carries it is not
    /// confirmed, so both the code and the description are checked.
    ///
    /// Developers reported this on personal and acquiring calls when the bank
    /// classified the source IP as a VPN, proxy or hosting provider. The SDK never
    /// retries a 400. Stop automated retries and try another network.
    #[must_use]
    pub fn is_vpn_blocked(&self) -> bool {
        self.status() == StatusCode::BAD_REQUEST
            && (self.code() == Some("VPN_BLOCKED") || self.description() == Some("VPN_BLOCKED"))
    }

    /// HTTP 403 that is a page, not an answer of the API: its `Content-Type` is
    /// `text/html`, or its body is neither blank nor JSON (the rule of the Go SDK too).
    /// This can mean the bank's edge (AWS) blocked the IP after too many requests,
    /// typically for about a day. Stop calling from this address. Each retry can
    /// extend the block. The SDK never retries it. A 403 with a JSON or blank body is
    /// the bank refusing, see [`is_forbidden`](Self::is_forbidden).
    ///
    /// A corp-api developer also reported this response with a missing `User-Agent`.
    /// The SDK sends `monobank-rs/<version>` by default. Check that proxies preserve it.
    #[must_use]
    pub fn is_edge_block(&self) -> bool {
        self.0.edge_block
    }
}

impl fmt::Display for ApiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let e = &self.0;
        write!(
            f,
            "monobank answered HTTP {} to {} {}",
            e.status, e.method, e.route
        )?;
        if e.html {
            f.write_str(" with an HTML page")?;
        }
        // The bank's text goes into logs: line breaks and other control characters are
        // shown escaped, so it cannot start a log line of its own or move the cursor.
        let (code, text) = (
            e.code.as_deref().map(Escaped),
            e.description.as_deref().map(Escaped),
        );
        match (code, text) {
            (Some(code), Some(text)) => write!(f, ": {code}: {text}"),
            (Some(code), None) => write!(f, ": {code}"),
            (None, Some(text)) => write!(f, ": {text}"),
            (None, None) => Ok(()),
        }?;
        if let Some(field) = e.odd_field {
            write!(f, "; {field} is neither a text nor a number")?;
        }
        match self.trace_id().map(str::trim) {
            // Visible ASCII, spaces and tabs only, so cut anywhere.
            Some(id) if !id.is_empty() => {
                let shown = id.get(..MAX_SHOWN_TRACE_ID).unwrap_or(id);
                write!(f, " (trace id {})", Escaped(shown))?;
            }
            _ => {}
        }
        if let Some(note) = e.note {
            write!(f, "; {note}")?;
        }
        write_found(f, None, e.id.as_ref())
    }
}

/// How much of a `Trace-Id` `Display` shows; the bank's have 32 to 36 characters.
const MAX_SHOWN_TRACE_ID: usize = 128;

/// Text from the network for `Display`: control characters (`\n`, `\r`, escape...),
/// line and paragraph separators, and every Unicode `Default_Ignorable_Code_Point`
/// (characters that are not drawn but reorder or hide text: bidirectional marks,
/// zero-width and invisible operators, the soft hyphen, variation selectors, tag
/// characters, Hangul fillers) and the interlinear annotation characters (U+FFF9 to
/// U+FFFB, which hide or reorder the text between them) are written as escapes, `\n` or
/// `\u{202e}`. A backslash is written `\\`, so a `\n` the bank sent as two characters
/// differs from an escaped line break. The set and the form are go-monobank-sdk's too.
pub(crate) struct Escaped<'a>(pub(crate) &'a str);

/// Whether a character of text from the network is written as an escape wherever the
/// SDK shows such text: the set of [`Escaped`] (the bank's error text) and of the relay's
/// quoted field names, each in its own form. One function, so the two cannot drift.
#[doc(hidden)]
#[must_use]
pub fn is_hidden_char(c: char) -> bool {
    c.is_control()
        || matches!(c, '\u{2028}' | '\u{2029}' | '\u{fff9}'..='\u{fffb}')
        || is_default_ignorable(c)
}

/// Unicode's `Default_Ignorable_Code_Point` (DerivedCoreProperties.txt, stable since
/// Unicode 6; the whole plane-14 block is reserved for it).
fn is_default_ignorable(c: char) -> bool {
    matches!(
        c,
        '\u{00ad}'
            | '\u{034f}'
            | '\u{061c}'
            | '\u{115f}'..='\u{1160}'
            | '\u{17b4}'..='\u{17b5}'
            | '\u{180b}'..='\u{180f}'
            | '\u{200b}'..='\u{200f}'
            | '\u{202a}'..='\u{202e}'
            | '\u{2060}'..='\u{206f}'
            | '\u{3164}'
            | '\u{fe00}'..='\u{fe0f}'
            | '\u{feff}'
            | '\u{ffa0}'
            | '\u{fff0}'..='\u{fff8}'
            | '\u{1bca0}'..='\u{1bca3}'
            | '\u{1d173}'..='\u{1d17a}'
            | '\u{e0000}'..='\u{e0fff}'
    )
}

impl fmt::Display for Escaped<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        use fmt::Write as _;
        for c in self.0.chars() {
            if c == '\\' || is_hidden_char(c) {
                write!(f, "{}", c.escape_default())?;
            } else {
                f.write_char(c)?;
            }
        }
        Ok(())
    }
}

impl fmt::Debug for ApiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let e = &self.0;
        f.debug_struct("ApiError")
            .field("status", &e.status)
            .field("method", &e.method)
            .field("route", &e.route)
            .field("description", &e.description)
            .field("code", &e.code)
            .field("trace_id", &e.trace_id)
            .field("retry_after", &e.retry_after)
            .field("body", &Omitted(e.body.len()))
            .field("note", &e.note)
            .field("id", &self.id())
            .finish()
    }
}

impl core::error::Error for ApiError {}

/// What the fields that refuse a success ([`REFUSING`]) say in a body.
#[derive(Default)]
pub(crate) struct Said {
    is_success: bool,
    /// The `errCode` says something.
    code: bool,
    /// The `errorCode` or the `errorDescription` does.
    other: bool,
    /// Nothing beside them holds something.
    alone: bool,
    /// The first of the fields of a success that came twice. Without a refusal it is a
    /// decode error.
    pub(crate) repeated: Option<&'static str>,
}

impl Said {
    pub(crate) fn of(status: StatusCode, body: &[u8]) -> Self {
        // What the three names start with.
        const FIELD: &[u8] = b"\"err";
        // Nearly every answer ends here: a good one is not parsed twice.
        if !body.trim_ascii_start().starts_with(b"{")
            || !body.windows(FIELD.len()).any(|part| part == FIELD)
        {
            return Self::default();
        }
        let Ok(answer) = read_json::<AnyJson>(body) else {
            return Self::default();
        };
        let is_success = status.is_success();
        let told = |key: &str| answer.all(key).any(is_told);
        let twice = |key: &str| answer.all(key).nth(1).is_some();
        let code_twice = is_success && twice("errCode");
        let describes = |key: &str| {
            describes_error(key)
                // In a success the two others are empty here, so whatever they hold is no data.
                || (is_success && REFUSING.contains(&key))
                // Beside a single code it is left to the model, which may have a `message`.
                || (code_twice && key == "message")
        };
        Self {
            is_success,
            code: told("errCode"),
            other: told("errorCode") || told("errorDescription"),
            alone: !answer
                .fields()
                .iter()
                .any(|(key, value)| !describes(key) && holds_data(value)),
            repeated: REFUSING.into_iter().find(|key| is_success && twice(key)),
        }
    }

    /// Whether it is a refusal ([`ApiError::is_refusal`]).
    pub(crate) fn refuses(&self, data_beside_code: bool) -> bool {
        if !self.is_success {
            return self.code && self.alone;
        }
        self.other || (self.code && (!data_beside_code || self.alone))
    }
}

/// The fields of the banks' error bodies, whichever format was used.
#[derive(Default)]
struct ParsedBody {
    description: Option<String>,
    code: Option<String>,
    odd_field: Option<&'static str>,
}

/// The fields that refuse a success ([`ApiError::is_refusal`]).
const REFUSING: [&str; 3] = ["errorCode", "errCode", "errorDescription"];

impl ParsedBody {
    fn parse(body: &[u8]) -> Self {
        // Parsed as a generic value, field by field: a field of an unexpected type
        // must not hide the others.
        // `>=`: the transport hands over at most this much, so a body of this size may
        // be one that was cut, and a cut one is not a message the bank wrote.
        if body.len() >= MAX_ERROR_READ {
            return Self::default();
        }
        let Ok(answer) = read_json::<AnyJson>(body) else {
            return Self::default();
        };
        let text = |key: &str| last(&answer, key).and_then(non_empty_str);
        let told = |key: &str| last(&answer, key).filter(|value| is_told(value));
        let odd_field = REFUSING
            .into_iter()
            .find(|key| told(key).is_some_and(|value| code_text(value).is_none()));
        let numbered = |key: &str| {
            last(&answer, key)
                .filter(|value| value.plain().is_some_and(serde_json::Value::is_number))
                .and_then(code_text)
        };
        let first_code = ["errorCode", "errCode"].into_iter().find_map(told);
        // The first entry that is an object, of the first list that has one: an entry
        // that is not an object carries no message. monobank-openbanking's
        // `client_messages` keeps the same rule, so its first message is this one.
        let first_message = ["apiClientMessages", "tppMessages"]
            .iter()
            .find_map(|key| last(&answer, key)?.items().iter().find(|m| m.is_object()));
        let message_field = |key: &str| first_message.and_then(|m| last(m, key));
        Self {
            description: text("errorDescription")
                .or_else(|| text("errText"))
                .or_else(|| text("message"))
                .or_else(|| message_field("text").and_then(non_empty_str))
                .map(marked_cut)
                .or_else(|| numbered("errorDescription")),
            code: match first_code {
                Some(code) => code_text(code),
                None => message_field("code").and_then(code_text),
            },
            odd_field,
        }
    }
}

/// Whether a key of an error body is about the error, not data of the answer: its code, its
/// text, or a trace id (`traceId`, `trace_id`, `Trace-Id`).
fn describes_error(key: &str) -> bool {
    let trace_id = || {
        key.bytes()
            .filter(|b| !matches!(b, b'-' | b'_'))
            .map(|b| b.to_ascii_lowercase())
            .eq(*b"traceid")
    };
    matches!(key, "errCode" | "errText") || trace_id()
}

/// The value of a field of an error body. If it came more than once, the last that says
/// something, else the last.
pub(crate) fn last<'a>(object: &'a AnyJson, key: &str) -> Option<&'a AnyJson> {
    let told = object.all(key).rfind(|value| is_told(value));
    told.or_else(|| object.all(key).next_back())
}

/// Whether `value` holds something: not `null`, an empty text, or a list or an object with
/// nothing but these in it. A number and a bool say something whatever they are.
fn holds_data(value: &AnyJson) -> bool {
    match value.plain() {
        Some(serde_json::Value::Bool(_)) => true,
        Some(value) => is_filled(value),
        None => parts(value).any(holds_data),
    }
}

/// Whether a field that refuses says so: anything but `null`, a blank text, `false`, or a
/// list or an object with nothing but these in it. A number does whatever it is, 0 too.
fn is_told(value: &AnyJson) -> bool {
    match value.plain() {
        Some(serde_json::Value::Bool(told)) => *told,
        Some(value) => is_filled(value),
        None => parts(value).any(is_told),
    }
}

/// Whether it is a number, or a text that is not blank.
fn is_filled(value: &serde_json::Value) -> bool {
    value.is_number() || value.as_str().is_some_and(|text| !text.trim().is_empty())
}

/// What a list or an object has in it.
fn parts(value: &AnyJson) -> impl Iterator<Item = &AnyJson> {
    let fields = value.fields().iter().map(|(_, value)| value);
    value.items().iter().chain(fields)
}

/// The code of an answer that was not read as a refusal, with its field: the first of the two
/// that is not empty, if it is a text or a number.
pub(crate) fn told_code(answer: &AnyJson) -> Option<(&'static str, String)> {
    let (field, code) = ["errorCode", "errCode"]
        .into_iter()
        .find_map(|key| Some((key, last(answer, key).filter(|value| is_told(value))?)))?;
    Some((field, code_text(code)?))
}

/// [`told_code`] for the error of an answer that is no refusal: only if its field came once, as
/// no error but a refusal shows a value of a repeated field.
pub(crate) fn single_code(answer: &AnyJson) -> Option<(&'static str, String)> {
    told_code(answer).filter(|(field, _)| answer.once(field).is_some())
}

/// The string, whole: [`ParsedBody::parse`] cuts the description and the code each its
/// own way, before copying them.
fn non_empty_str(value: &AnyJson) -> Option<&str> {
    value.as_str().filter(|s| !s.trim().is_empty())
}

/// The first [`MAX_MESSAGE_CHARS`] characters of a description, and [`CUT_MARK`] when
/// there were more.
fn marked_cut(text: &str) -> String {
    let kept = cut_chars(text, MAX_MESSAGE_CHARS);
    if kept.len() == text.len() {
        return kept.to_owned();
    }
    let mut marked = String::with_capacity(kept.len() + CUT_MARK.len_utf8());
    marked.push_str(kept);
    marked.push(CUT_MARK);
    marked
}

/// The first `max` characters of `s`.
fn cut_chars(s: &str, max: usize) -> &str {
    match s.char_indices().nth(max) {
        Some((end, _)) => s.get(..end).unwrap_or(s),
        None => s,
    }
}

/// A string, or a number written as text: acquiring documents codes such as `1001`
/// and does not promise they come quoted.
fn code_text(value: &AnyJson) -> Option<String> {
    let text: Cow<'_, str> = match value.plain()? {
        serde_json::Value::Number(n) => n.to_string().into(),
        _ => non_empty_str(value)?.into(),
    };
    Some(cut_code(&text))
}

/// The first [`MAX_MESSAGE_CHARS`] characters of a code. A number needs the cut as much
/// as a string: with `serde_json`'s `arbitrary_precision` (which any crate in the app's
/// tree can turn on) it keeps its raw text, of any length.
fn cut_code(text: &str) -> String {
    cut_chars(text, MAX_MESSAGE_CHARS).to_owned()
}

fn is_html(headers: &Headers, body: &[u8]) -> bool {
    let by_type = headers
        .get_str("content-type")
        .is_some_and(|v| v.trim_start().to_ascii_lowercase().starts_with("text/html"));
    by_type || body.trim_ascii_start().starts_with(b"<")
}

/// A page rather than an answer of the API: an HTML type, with any parameters, or a
/// body that is neither blank nor JSON (the bank's API answers JSON or nothing).
fn is_edge_page(headers: &Headers, body: &[u8]) -> bool {
    let html_type = headers
        .get_str("content-type")
        .and_then(|v| v.split(';').next())
        .is_some_and(|media| media.trim().eq_ignore_ascii_case("text/html"));
    html_type
        || (!body.trim_ascii().is_empty() && read_json::<serde::de::IgnoredAny>(body).is_err())
}

/// The start of a body as text: at most [`MAX_ERROR_BODY`] bytes, cut at a character
/// boundary, invalid UTF-8 replaced.
pub(crate) fn truncated_text(body: &[u8]) -> String {
    let head = body.get(..MAX_ERROR_BODY).unwrap_or(body);
    match core::str::from_utf8(head) {
        Ok(s) => s.to_owned(),
        // The cut went through a multi-byte character: drop its first bytes.
        Err(e) if e.error_len().is_none() => {
            String::from_utf8_lossy(head.get(..e.valid_up_to()).unwrap_or_default()).into_owned()
        }
        Err(_) => String::from_utf8_lossy(head).into_owned(),
    }
}

/// The SDK refused to send a request: the input cannot make a valid one.
///
/// Retrying does not help; the message says what to fix.
#[derive(Debug, Clone, thiserror::Error)]
#[error("invalid request: {message}")]
pub struct InvalidRequest {
    message: Cow<'static, str>,
}

impl InvalidRequest {
    /// A rejection with a message for the developer. The message must not contain
    /// secrets or personal data.
    #[doc(hidden)]
    #[must_use]
    pub fn new(message: impl Into<Cow<'static, str>>) -> Self {
        Self {
            message: message.into(),
        }
    }

    /// What is wrong with the request.
    #[must_use]
    pub fn message(&self) -> &str {
        &self.message
    }
}

/// A whole answer's worth of rows or more share one second, so a paginator cannot
/// know whether it got them all (see [`Error::PageOverflow`]).
///
/// Holds the call (path template), the second and the page size, no ids.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error(
    "{}: {} or more rows at {}; some may be missing (the API has no cursor past them)",
    .0.route, .0.page_rows, .0.at
)]
pub struct PageOverflow(Box<PageOverflowInner>);

#[derive(Debug, Clone, PartialEq, Eq)]
struct PageOverflowInner {
    route: &'static str,
    at: jiff::Timestamp,
    page_rows: usize,
}

impl PageOverflow {
    /// The paginator of `route` met `page_rows` rows or more at the second `at`.
    #[doc(hidden)]
    #[must_use]
    pub fn new(route: &'static str, at: jiff::Timestamp, page_rows: usize) -> Self {
        Self(Box::new(PageOverflowInner {
            route,
            at,
            page_rows,
        }))
    }

    /// The path template of the call, such as
    /// `/personal/statement/{account}/{from}/{to}`.
    #[must_use]
    pub fn route(&self) -> &'static str {
        self.0.route
    }

    /// A second that holds a whole answer's worth of rows or more. The personal
    /// statement stream ended there: to get the older rows, start a new range
    /// `(from, at - 1 s)`. The corp-api statement stream read the rest of its period
    /// first, and `at` is the first such second it met. At second 0
    /// (1970-01-01T00:00:00Z), which can only be asked together with second 1, `at`
    /// may hold less than a page: it and second 1 hold a page together.
    #[must_use]
    pub fn at(&self) -> jiff::Timestamp {
        self.0.at
    }

    /// How many rows one answer holds at most (500 for statements).
    #[must_use]
    pub fn page_rows(&self) -> usize {
        self.0.page_rows
    }
}

/// A webhook or callback that did not verify. Answer the sender with an error and do
/// not act on the content.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SignatureError {
    /// The request has no signature header.
    #[error("the request is not signed")]
    Missing,
    /// The signature header is not in the expected format (base64, length, encoding).
    #[error("the signature is malformed")]
    Malformed,
    /// The signature is well-formed but does not match the body.
    #[error("the signature does not match the body")]
    Mismatch,
}

#[cfg(test)]
mod tests {
    use http::header::{HeaderMap, HeaderValue};

    use super::*;

    fn api_error(status: u16, headers: &[(&'static str, &str)], body: &str) -> ApiError {
        let mut map = HeaderMap::new();
        for (name, value) in headers {
            map.insert(*name, HeaderValue::from_str(value).unwrap());
        }
        ApiError::from_response(
            Method::GET,
            "/x",
            "/x",
            StatusCode::from_u16(status).unwrap(),
            &map,
            body.as_bytes(),
        )
    }

    #[test]
    fn a_status_stands_in_for_a_code_the_bank_did_not_send() {
        let e = api_error(200, &[], r#"{"message":"no"}"#).or_code("ERR\n1");
        assert_eq!(e.code(), Some("ERR\n1"));
        assert!(e.to_string().ends_with(": ERR\\n1: no"), "{e}");
        let e = api_error(200, &[], r#"{"errorCode":"E1"}"#).or_code("ERROR");
        assert_eq!(e.code(), Some("E1"));
        // Cut as any code.
        let e = api_error(200, &[], "{}").or_code(&"я".repeat(600));
        assert_eq!(e.code().map(|code| code.chars().count()), Some(512));
    }

    #[test]
    fn a_decode_error_names_the_id_of_what_was_made() {
        let error = |body: &str| {
            let source = serde_json::from_str::<u8>("{}").unwrap_err();
            DecodeError::new(Method::POST, "/x", StatusCode::OK, source, body.as_bytes())
                .with_note("it may have been done")
                .with_id_from("invoiceId", body.as_bytes())
        };
        let e = error(r#"{"invoiceId":"p2_9Zgp-1","name":"Петро"}"#);
        assert_eq!(e.id(), Some("p2_9Zgp-1"));
        assert!(
            e.to_string()
                .ends_with("; it may have been done; the answer has invoiceId p2_9Zgp-1"),
            "{e}"
        );
        assert!(!format!("{e} {e:?}").contains("Петро"), "{e:?}");
        for (body, id) in [
            (r#"{"invoiceId":5}"#, "5"),
            (r#"{"invoiceId":"p2.x"}"#, "p2.x"),
            // Half of a surrogate pair elsewhere.
            (r#"{"invoiceId":"p2","name":"\ud83d"}"#, "p2"),
        ] {
            assert_eq!(error(body).id(), Some(id), "{body}");
        }
        // The bank's code beside the id, escaped as in `ApiError`.
        let e = error(r#"{"invoiceId":"p2","errCode":"5\n9\u202e","errText":"Петро"}"#);
        assert_eq!(e.id(), Some("p2"));
        let text = e.to_string();
        assert!(
            text.ends_with("; the answer has errCode 5\\n9\\u{202e} and invoiceId p2"),
            "{text}"
        );
        assert!(!format!("{e} {e:?}").contains("Петро"), "{e:?}");
        let e = error(r#"{"invoiceId":"p2","errCode":59}"#);
        assert!(e.to_string().contains("errCode 59 and"), "{e}");
        for none in ["null", r#""""#] {
            let e = error(&format!(r#"{{"invoiceId":"p2","errCode":{none}}}"#));
            assert!(!e.to_string().contains("errCode"), "{e}");
        }
        // Open Banking's `paymentId` has up to 70 characters (its spec).
        let id = "a".repeat(70);
        let longest = error(&format!(r#"{{"invoiceId":"{id}"}}"#));
        assert_eq!(longest.id(), Some(id.as_str()));
        let long = format!(r#"{{"invoiceId":"{}"}}"#, "a".repeat(71));
        for body in [
            "",
            "[]",
            "{}",
            r#"{"invoiceId":""}"#,
            r#"{"invoiceId":1.5}"#,
            r#"{"invoiceId":"a b"}"#,
            r#"{"invoiceId":"a\nb"}"#,
            r#"{"other":"p2"}"#,
            long.as_str(),
        ] {
            assert_eq!(error(body).id(), None, "{body}");
        }
    }

    #[test]
    fn an_api_error_names_the_id_of_what_was_made() {
        let error = |status: u16, body: &str| {
            let h = Headers::new();
            let status = StatusCode::from_u16(status).unwrap();
            let request = |field| {
                let call =
                    crate::Call::<u8>::json(crate::ApiRequest::post("/x")).with_answer_id(field);
                call.request()
                    .error(&Answer::new(status, &h, body.as_bytes()), None)
            };
            (request("made.id"), request("id"))
        };
        let (nested, top) = error(
            200,
            r#"{"errCode":"X","id":7,"made":{"id":"m-1"},"name":"Петро"}"#,
        );
        assert_eq!((nested.id(), top.id()), (Some("m-1"), Some("7")));
        assert!(
            nested.to_string().ends_with(
                "/x: X; the action may have been done: check before you repeat it; \
                 the answer has made.id m-1"
            ),
            "{nested}"
        );
        assert!(!format!("{nested} {nested:?}").contains("Петро"));
        // What does not look like an id is not shown, and an error status made nothing.
        for (status, body) in [
            (
                200,
                r#"{"errCode":"X","id":"a b","made":{"id":"4444 1111"}}"#,
            ),
            (200, r#"{"errCode":"X","id":{"id":"1"},"made":["id"]}"#),
            (200, r#"["id"]"#),
            (400, r#"{"errCode":"X","id":"1","made":{"id":"1"}}"#),
        ] {
            let (nested, top) = error(status, body);
            assert_eq!((nested.id(), top.id()), (None, None), "{body}");
        }
    }

    #[test]
    fn a_broken_character_does_not_hide_the_message() {
        let headers = Headers::new();
        for body in [
            &b"{\"errCode\":\"TMR\",\"errText\":\"no \xd0\"}"[..],
            br#"{"errCode":"TMR","errText":"no \ud83d"}"#,
        ] {
            let answer = Answer::new(StatusCode::BAD_REQUEST, &headers, body);
            let e = ApiError::from_answer(Method::GET, "/x", "/x", &answer, None);
            assert_eq!(e.code(), Some("TMR"));
            assert_eq!(e.description(), Some("no \u{fffd}"));
            assert!(e.is_rate_limited());
        }
    }

    #[test]
    fn display_escapes_control_characters_of_the_bank_text() {
        let e = api_error(
            400,
            &[],
            "{\"errorCode\":\"A\\r\\nB\",\"errorDescription\":\"bad\\nINFO forged line \\u001b[2J \\u202egnp.exe\"}",
        );
        // The values themselves are kept as sent.
        assert_eq!(
            e.description(),
            Some("bad\nINFO forged line \u{1b}[2J \u{202e}gnp.exe")
        );
        let shown = e.to_string();
        assert!(!shown.chars().any(char::is_control), "{shown:?}");
        assert!(!shown.contains('\u{202e}'), "{shown:?}");
        assert!(
            shown.ends_with(r": A\r\nB: bad\nINFO forged line \u{1b}[2J \u{202e}gnp.exe"),
            "{shown}"
        );
        // Plain text, Ukrainian included, is shown as is.
        let e = api_error(400, &[], r#"{"errorDescription":"Невірний рахунок"}"#);
        assert!(e.to_string().ends_with(": Невірний рахунок"), "{e}");
    }

    #[test]
    fn display_escapes_separators_invisible_marks_and_the_backslash() {
        let hidden = [
            '\u{00ad}',
            '\u{061c}',
            '\u{200b}',
            '\u{200f}',
            '\u{2028}',
            '\u{2029}',
            '\u{202a}',
            '\u{2060}',
            '\u{2064}',
            '\u{2066}',
            '\u{2069}',
            '\u{206a}',
            '\u{206f}',
            '\u{feff}',
            // The rest of Default_Ignorable_Code_Point.
            '\u{034f}',
            '\u{115f}',
            '\u{1160}',
            '\u{17b4}',
            '\u{180b}',
            '\u{180e}',
            '\u{180f}',
            '\u{2065}',
            '\u{3164}',
            '\u{fe00}',
            '\u{fe0f}',
            '\u{ffa0}',
            '\u{fff0}',
            // Interlinear annotation anchor, separator and terminator: not
            // Default_Ignorable, but they hide or reorder the text between them.
            '\u{fff9}',
            '\u{fffa}',
            '\u{fffb}',
            '\u{1bca0}',
            '\u{1d173}',
            '\u{e0001}',
            '\u{e0041}',
            '\u{e007f}',
            '\u{e0100}',
            '\u{e0fff}',
        ];
        for c in hidden {
            let body = serde_json::json!({ "errorDescription": format!("a{c}b") }).to_string();
            let shown = api_error(400, &[], &body).to_string();
            assert!(!shown.contains(c), "{c:?} in {shown:?}");
            let escaped = format!("a{}b", c.escape_default());
            assert!(shown.ends_with(&escaped), "{shown}");
        }
        // Visible text around them is left alone, the object replacement character
        // right after the annotation characters included.
        let e = api_error(400, &[], r#"{"errorDescription":"Ліміт — 5 € \ufffc"}"#);
        assert!(e.to_string().ends_with(": Ліміт — 5 € \u{fffc}"), "{e}");
        let e = api_error(400, &[], r#"{"errorDescription":"Ліміт — 5 €"}"#);
        assert!(e.to_string().ends_with(": Ліміт — 5 €"), "{e}");
        // A backslash and `n` sent as two characters, then a real line break: told apart.
        let e = api_error(400, &[], r#"{"errorDescription":"x\\ny\nz"}"#);
        assert_eq!(e.description(), Some("x\\ny\nz"));
        assert!(e.to_string().ends_with(r": x\\ny\nz"), "{e}");
    }

    /// `Default_Ignorable_Code_Point` as Unicode 18's DerivedCoreProperties.txt lists it
    /// (adjacent lines joined). Copied from there and not from the code under test, so
    /// that a range lost or shortened in the code fails.
    const DEFAULT_IGNORABLE: [(u32, u32); 17] = [
        (0x00AD, 0x00AD),
        (0x034F, 0x034F),
        (0x061C, 0x061C),
        (0x115F, 0x1160),
        (0x17B4, 0x17B5),
        (0x180B, 0x180F),
        (0x200B, 0x200F),
        (0x202A, 0x202E),
        (0x2060, 0x206F),
        (0x3164, 0x3164),
        (0xFE00, 0xFE0F),
        (0xFEFF, 0xFEFF),
        (0xFFA0, 0xFFA0),
        (0xFFF0, 0xFFF8),
        (0x1_BCA0, 0x1_BCA3),
        (0x1_D173, 0x1_D17A),
        (0xE_0000, 0xE_0FFF),
    ];

    /// go-monobank-sdk's `TestEscape_everyCharacter`: every Unicode scalar value through
    /// `Display`, against a set and a form written out here.
    #[test]
    fn display_escapes_exactly_the_hidden_set_of_every_scalar() {
        let (mut controls, mut separators, mut ignorable, mut annotations) = (0, 0, 0, 0);
        let mut expected = |c: char| -> String {
            let n = u32::from(c);
            match n {
                0x00..=0x1F | 0x7F..=0x9F => controls += 1,
                0x2028 | 0x2029 => separators += 1,
                0xFFF9..=0xFFFB => annotations += 1,
                _ if DEFAULT_IGNORABLE.iter().any(|&(a, b)| (a..=b).contains(&n)) => {
                    ignorable += 1;
                }
                _ if c == '\\' => return r"\\".to_owned(),
                _ => return c.to_string(),
            }
            match c {
                '\n' => r"\n".to_owned(),
                '\r' => r"\r".to_owned(),
                '\t' => r"\t".to_owned(),
                _ => format!(r"\u{{{n:x}}}"),
            }
        };
        let scalars: Vec<char> = (0..=0x10_FFFF).filter_map(char::from_u32).collect();
        assert_eq!(scalars.len(), 1_112_064);
        // A description holds up to 512 characters uncut.
        for chunk in scalars.chunks(MAX_MESSAGE_CHARS) {
            let text: String = chunk.iter().collect();
            let body = serde_json::json!({ "errorDescription": text }).to_string();
            let shown = api_error(400, &[], &body).to_string();
            let want: String = chunk.iter().map(|&c| expected(c)).collect();
            assert!(
                shown.ends_with(&format!(": {want}")),
                "in the 512 from U+{:04X}: {shown:?}",
                u32::from(chunk[0])
            );
        }
        // The property's total is the one DerivedCoreProperties.txt states.
        assert_eq!(
            (controls, separators, ignorable, annotations),
            (65, 2, 4174, 3)
        );
    }

    #[test]
    fn personal_and_corporate_format() {
        let e = api_error(400, &[], r#"{"errorDescription":"Unknown 'X-Token'"}"#);
        assert_eq!(e.description(), Some("Unknown 'X-Token'"));
        assert_eq!(e.code(), None);
    }

    #[test]
    fn corp_api_format() {
        let e = api_error(
            400,
            &[],
            r#"{"errorCode":"VALIDATION_ERROR","errorDescription":"must be a valid URL"}"#,
        );
        assert_eq!(e.description(), Some("must be a valid URL"));
        assert_eq!(e.code(), Some("VALIDATION_ERROR"));
    }

    #[test]
    fn acquiring_format() {
        let e = api_error(
            404,
            &[],
            r#"{"errCode":"NOT_FOUND","errText":"invalid 'invoiceId'"}"#,
        );
        assert_eq!(e.description(), Some("invalid 'invoiceId'"));
        assert_eq!(e.code(), Some("NOT_FOUND"));
        assert!(e.is_not_found());
        let numeric = api_error(400, &[], r#"{"errCode":1001,"errText":"bad"}"#);
        assert_eq!(numeric.code(), Some("1001"));
    }

    #[test]
    fn installment_format_with_trace_id() {
        let e = api_error(
            500,
            &[("trace-id", "abc123")],
            r#"{"message":"Котик перегриз кабель"}"#,
        );
        assert_eq!(e.description(), Some("Котик перегриз кабель"));
        assert_eq!(e.trace_id(), Some("abc123"));
    }

    // Issue #453: the bank's support asks for it, and a log often keeps only the text.
    #[test]
    fn display_shows_the_trace_id() {
        let shown = |headers: &[(&'static str, &str)], body: &str| {
            api_error(400, headers, body).to_string()
        };
        assert_eq!(
            shown(&[("trace-id", "abc123")], r#"{"message":"no"}"#),
            "monobank answered HTTP 400 Bad Request to GET /x: no (trace id abc123)"
        );
        assert_eq!(
            shown(&[("trace-id", "abc123")], ""),
            "monobank answered HTTP 400 Bad Request to GET /x (trace id abc123)"
        );
        // Only the id: no other header, and nothing when there is none.
        for headers in [
            &[("x-request-id", "s3cret")][..],
            &[("trace-id", "")],
            &[("trace-id", " ")],
        ] {
            assert_eq!(
                shown(headers, ""),
                "monobank answered HTTP 400 Bad Request to GET /x"
            );
        }
        // Text from the network: escaped and of a bounded length, as the message.
        assert!(shown(&[("trace-id", "a\tb")], "").ends_with(r"(trace id a\tb)"));
        let long = "x".repeat(10_000);
        assert!(shown(&[("trace-id", &long)], "").len() < 700);
    }

    #[test]
    fn installment_text_and_trace_id_are_escaped_where_shown() {
        // A header value can hold no control character but a tab; the body any.
        let e = api_error(
            500,
            &[("trace-id", "abc\tdef")],
            "{\"message\":\"a\\u001bb\u{3164}c \\\"q\\\"\"}",
        );
        assert_eq!(e.description(), Some("a\u{1b}b\u{3164}c \"q\""));
        assert_eq!(e.trace_id(), Some("abc\tdef"));
        let shown = e.to_string();
        assert!(
            shown.ends_with(r#": a\u{1b}b\u{3164}c "q" (trace id abc\tdef)"#),
            "{shown}"
        );
        let debug = format!("{e:?}");
        for hidden in ['\u{1b}', '\u{3164}', '\t'] {
            assert!(!debug.contains(hidden), "{hidden:?} in {debug}");
        }
        assert!(
            debug.contains(r#"description: Some("a\u{1b}b\u{3164}c \"q\"")"#),
            "{debug}"
        );
        assert!(debug.contains(r#"trace_id: Some("abc\tdef")"#), "{debug}");
        assert!(debug.contains("code: None"), "{debug}");
    }

    #[test]
    fn a_numeric_code_is_written_as_serde_json_prints_it() {
        // This test assumes serde_json's `arbitrary_precision` is off, as it is in this
        // workspace: with it on, the raw text (`1e3`) is kept. A float has `.0` or a
        // signed exponent.
        for (sent, shown) in [
            ("5", "5"),
            ("5.0", "5.0"),
            ("-7", "-7"),
            ("1e3", "1000.0"),
            ("1e300", "1e+300"),
        ] {
            let e = api_error(400, &[], &format!(r#"{{"errCode":{sent}}}"#));
            assert_eq!(e.code(), Some(shown), "{sent}");
        }
    }

    #[test]
    fn a_long_code_is_cut() {
        // On the text, not through a body: serde_json refuses a 600-digit number unless
        // `arbitrary_precision` is on, so such a body would show nothing here.
        let digits = "9".repeat(600);
        assert_eq!(cut_code(&digits), "9".repeat(MAX_MESSAGE_CHARS));
        assert_eq!(cut_code(&"й".repeat(513)), "й".repeat(512));
        assert_eq!(cut_code("1001"), "1001");
    }

    #[test]
    fn a_cut_description_ends_with_an_ellipsis() {
        let error_with = |text: &str| {
            let body = serde_json::json!({ "errorDescription": text, "errorCode": text });
            api_error(400, &[], &body.to_string())
        };
        // 512 characters are whole: no mark.
        let whole = "й".repeat(MAX_MESSAGE_CHARS);
        let e = error_with(&whole);
        assert_eq!(e.description(), Some(whole.as_str()));
        assert!(!e.to_string().contains('…'), "{e}");
        // 513: the first 512 kept, then the mark, which the limit does not count.
        let e = error_with(&format!("{whole}ж"));
        assert_eq!(e.description(), Some(format!("{whole}…").as_str()));
        assert!(e.to_string().ends_with(&format!("{whole}…")), "{e}");
        // The code is an identifier, not a message: cut with no mark (as Go does).
        assert_eq!(e.code(), Some(whole.as_str()));
        // A hidden character in the kept part is still escaped before the mark.
        let e = error_with(&format!(
            "{}\u{202e}{whole}",
            "й".repeat(MAX_MESSAGE_CHARS - 1)
        ));
        assert!(e.to_string().ends_with(r"\u{202e}…"), "{e}");
        // Open Banking's first message text is a description too.
        let body = serde_json::json!({ "apiClientMessages": [{ "text": format!("{whole}ж") }] });
        let e = api_error(400, &[], &body.to_string());
        assert_eq!(e.description(), Some(format!("{whole}…").as_str()));
    }

    #[test]
    fn open_banking_formats() {
        let e = api_error(
            400,
            &[],
            r#"{"apiClientMessages":[{"category":"ERROR","code":"CURRENCY_MISMATCH","text":"expected UAH, got USD"}]}"#,
        );
        assert_eq!(e.code(), Some("CURRENCY_MISMATCH"));
        assert_eq!(e.description(), Some("expected UAH, got USD"));
        let e = api_error(
            401,
            &[],
            r#"{"tppMessages":[{"category":"ERROR","code":"CERTIFICATE_INVALID","text":"bad cert"}]}"#,
        );
        assert_eq!(e.code(), Some("CERTIFICATE_INVALID"));
        assert_eq!(e.description(), Some("bad cert"));
        // The first entry that is an object: one that is not carries no message.
        let e = api_error(
            400,
            &[],
            r#"{"apiClientMessages":[1,{"code":"X","text":"t"}],"tppMessages":[{"code":"Y","text":"u"}]}"#,
        );
        assert_eq!((e.code(), e.description()), (Some("X"), Some("t")));
        // No object in apiClientMessages: tppMessages.
        let e = api_error(
            400,
            &[],
            r#"{"apiClientMessages":[null,"a"],"tppMessages":[false,{"code":"Y","text":"u"}]}"#,
        );
        assert_eq!((e.code(), e.description()), (Some("Y"), Some("u")));
    }

    #[test]
    fn html_edge_block() {
        let page = "<html><body>403 Forbidden</body></html>";
        let e = api_error(403, &[("content-type", "text/html")], page);
        assert!(e.is_edge_block());
        assert!(e.is_forbidden());
        assert_eq!(e.description(), None);
        assert_eq!(e.body(), page);
        // No content type, but the body is a page.
        assert!(api_error(403, &[], "  <!DOCTYPE html>").is_edge_block());
        // A JSON 403 is an ordinary refusal.
        assert!(!api_error(403, &[], r#"{"errorDescription":"no"}"#).is_edge_block());
    }

    /// The rule agreed with the Go SDK (go-monobank-sdk #295): a 403 is the edge's block
    /// when its type is `text/html` (any case, any parameters) or its body is not blank
    /// and not JSON. A JSON body, or a blank body that is not HTML, is the bank refusing;
    /// so is every 401.
    #[test]
    fn edge_block_classification_matches_go() {
        let json = ("content-type", "application/json");
        let html = ("content-type", "text/html");
        for (status, headers, body, block) in [
            (403, vec![html], "", true),
            (
                403,
                vec![("content-type", "Text/HTML; charset=UTF-8")],
                "",
                true,
            ),
            (
                403,
                vec![("content-type", " text/html;charset=utf-8")],
                "x",
                true,
            ),
            (403, vec![html], r#"{"errorDescription":"no"}"#, true),
            (403, vec![("content-type", "text/plain")], "Forbidden", true),
            (403, vec![], "Forbidden", true),
            (403, vec![json], "<html>403</html>", true),
            (403, vec![json], r#"{"errorDescription":"no"}"#, false),
            (403, vec![], r#" {"errText":"no"} "#, false),
            (403, vec![], "null", false),
            (403, vec![], "", false),
            (403, vec![("content-type", "text/plain")], " \r\n\t", false),
            (403, vec![("content-type", "text/htmlx")], "", false),
            (401, vec![html], "<html>401</html>", false),
            (401, vec![], "Unauthorized", false),
            (500, vec![html], "<html>500</html>", false),
        ] {
            let e = api_error(status, &headers, body);
            assert_eq!(e.is_edge_block(), block, "{status} {headers:?} {body:?}");
        }
    }

    #[test]
    fn odd_bodies_do_not_fail() {
        for body in ["", "null", "[]", "not json", r#"{"message":{"nested":1}}"#] {
            let e = api_error(500, &[], body);
            assert_eq!(e.description(), None, "{body}");
        }
        // A field of the wrong type does not hide the others.
        let e = api_error(400, &[], r#"{"errorDescription":5,"errText":"ok"}"#);
        assert_eq!(e.description(), Some("ok"));
    }

    #[test]
    fn display_and_debug_show_the_route_not_the_ids() {
        let e = ApiError::from_response(
            Method::GET,
            "/personal/statement/{account}/{from}/{to}",
            "/personal/statement/acc-SECRET-77/1/2",
            StatusCode::NOT_FOUND,
            &HeaderMap::new(),
            br#"{"errorDescription":"not found"}"#,
        );
        for text in [
            e.to_string(),
            format!("{e:?}"),
            format!("{:?}", Error::Api(e.clone())),
        ] {
            assert!(!text.contains("acc-SECRET-77"), "{text}");
            assert!(
                text.contains("/personal/statement/{account}/{from}/{to}"),
                "{text}"
            );
        }
        assert_eq!(e.path(), "/personal/statement/acc-SECRET-77/1/2");
        assert_eq!(e.route(), "/personal/statement/{account}/{from}/{to}");
    }

    #[test]
    fn a_body_that_reaches_the_read_limit_is_not_parsed() {
        // The transport cuts at the limit, so a body of this size may be a cut one, and
        // a short object followed by blanks is still valid JSON after the cut.
        let padded = |len: usize| {
            let object = r#"{"errText":"early"}"#;
            format!("{object}{}", " ".repeat(len - object.len()))
        };
        let e = api_error(400, &[], &padded(MAX_ERROR_READ - 1));
        assert_eq!(e.description(), Some("early"));
        for len in [MAX_ERROR_READ, MAX_ERROR_READ + 1] {
            let e = api_error(400, &[], &padded(len));
            assert_eq!(e.description(), None, "{len}");
            assert_eq!(e.status(), StatusCode::BAD_REQUEST);
        }
    }

    #[test]
    fn messages_are_bounded() {
        let long = "й".repeat(100_000);
        let body = format!(r#"{{"errCode":"{long}","errText":"{long}"}}"#);
        let e = api_error(400, &[], &body);
        // Over 64 KiB: not parsed at all.
        assert_eq!(e.description(), None);
        assert!(e.to_string().len() < 200);

        let body = format!(
            r#"{{"errCode":"{}","errText":"{}"}}"#,
            "c".repeat(600),
            "й".repeat(600)
        );
        let e = api_error(400, &[], &body);
        // The kept characters and the mark (#362).
        assert_eq!(
            e.description().unwrap().chars().count(),
            MAX_MESSAGE_CHARS + 1
        );
        assert_eq!(e.code().unwrap().len(), MAX_MESSAGE_CHARS);
        assert!(e.to_string().len() < 3 * MAX_MESSAGE_CHARS + 100);
        assert_eq!(cut_chars("abc", 2), "ab");
        assert_eq!(cut_chars("abc", 5), "abc");
    }

    #[test]
    fn retry_after_is_read() {
        let e = api_error(429, &[("retry-after", "7")], "");
        assert!(e.is_rate_limited());
        assert_eq!(e.retry_after(), Some(Duration::from_secs(7)));
        let e = api_error(429, &[("x-rate-limit-retry-after-seconds", "3")], "");
        assert_eq!(e.retry_after(), Some(Duration::from_secs(3)));
    }

    #[test]
    fn tmr_code_is_rate_limited_whatever_the_status() {
        let e = api_error(
            200,
            &[],
            r#"{"errCode":"TMR","errText":"Too many requests"}"#,
        );
        assert!(e.is_rate_limited());
        assert!(!api_error(200, &[], r#"{"errCode":"NOT_FOUND"}"#).is_rate_limited());
        assert!(!api_error(400, &[], "").is_rate_limited());
    }

    #[test]
    fn body_is_truncated_at_a_char_boundary() {
        let body = "є".repeat(MAX_ERROR_BODY); // two bytes each
        let e = api_error(500, &[], &body);
        assert_eq!(e.body().len(), MAX_ERROR_BODY);
        let odd = format!("a{body}");
        let e = api_error(500, &[], &odd);
        assert_eq!(e.body().len(), MAX_ERROR_BODY - 1);
        assert!(e.body().ends_with('є'));
    }

    #[test]
    fn display_and_debug_hide_the_body() {
        let e = api_error(
            400,
            &[],
            r#"{"errCode":"BAD_REQUEST","errText":"secret-body-part"}"#,
        );
        assert_eq!(
            e.to_string(),
            "monobank answered HTTP 400 Bad Request to GET /x: BAD_REQUEST: secret-body-part"
        );
        let debug = format!("{e:?}");
        assert!(debug.contains("bytes omitted"));
        assert!(!debug.contains(r#""errCode""#));
    }

    #[test]
    fn decode_error_does_not_quote_the_body() {
        #[derive(Debug, serde::Deserialize)]
        #[allow(dead_code, reason = "only decoded")]
        struct Account {
            id: u64,
        }
        const IBAN: &str = "UA213223130000026007233566001";
        let body = format!(r#"{{"id":"{IBAN}"}}"#);
        let source = serde_json::from_str::<Account>(&body).unwrap_err();
        // The trap: serde quotes the value.
        assert!(source.to_string().contains(IBAN));
        let err = Error::Decode(DecodeError::new(
            Method::GET,
            "/accounts/{id}",
            StatusCode::OK,
            source,
            body.as_bytes(),
        ));
        let mut shown = vec![err.to_string(), format!("{err:?}"), format!("{err:#?}")];
        let mut cause: Option<&dyn std::error::Error> = std::error::Error::source(&err);
        while let Some(e) = cause {
            shown.push(e.to_string());
            shown.push(format!("{e:?}"));
            cause = e.source();
        }
        for text in &shown {
            assert!(!text.contains(IBAN), "{text}");
            assert!(!text.contains("UA2132"), "{text}");
        }
        assert_eq!(
            err.to_string(),
            "the answer of monobank to GET /accounts/{id} (HTTP 200 OK) has another shape \
             than expected, at line 1, column 37"
        );
        let Error::Decode(decode) = &err else {
            unreachable!()
        };
        assert_eq!(decode.body(), body);
        assert_eq!(decode.category(), serde_json::error::Category::Data);
        assert!(decode.serde_error().to_string().contains("id"));
    }

    #[test]
    fn too_large_names_the_call_and_the_limit_only() {
        let err = Error::from(ResponseTooLarge::new(
            Method::GET,
            "/personal/statement/{account}/{from}/{to}",
            StatusCode::OK,
            1024,
        ));
        assert_eq!(
            err.to_string(),
            "the answer to GET /personal/statement/{account}/{from}/{to} (HTTP 200 OK) is larger \
             than the limit of 1024 bytes; the SDK stopped reading it"
        );
        assert_eq!(
            format!("{err:?}"),
            "ResponseTooLarge(ResponseTooLarge { method: GET, \
             route: \"/personal/statement/{account}/{from}/{to}\", status: 200, limit: 1024 })"
        );
        let Error::ResponseTooLarge(e) = &err else {
            unreachable!()
        };
        assert_eq!((e.status(), e.limit()), (StatusCode::OK, 1024));
        assert!(std::error::Error::source(&err).is_none());
    }

    #[test]
    fn error_is_send_sync_static() {
        fn check<T: std::error::Error + Send + Sync + 'static>() {}
        check::<Error>();
        check::<ApiError>();
        check::<ResponseTooLarge>();
    }

    #[test]
    fn page_overflow_names_the_route_and_the_second() {
        let at = jiff::Timestamp::from_second(1_700_000_000).unwrap();
        let err = Error::from(PageOverflow::new("/a/{id}", at, 500));
        assert_eq!(
            err.to_string(),
            "/a/{id}: 500 or more rows at 2023-11-14T22:13:20Z; \
             some may be missing (the API has no cursor past them)"
        );
    }

    #[test]
    fn error_stays_small() {
        // Results of every call carry it: keep it two words wide or so.
        assert!(size_of::<Error>() <= 40);
    }

    // Monobank's `{"errCode","errText"}` with a success status. A model may have an `errCode`
    // of its own (an acquiring invoice: why its payment failed); no answer at all may not.
    #[test]
    fn a_refusal_is_told_from_a_models_own_code() {
        let cases = [
            // body, for a call that reads a model, for one that reads nothing
            (r#"{"errCode":"X","errText":"no"}"#, true, true),
            (r#"{"errCode":"X"}"#, true, true),
            (r#"{"errCode":1001}"#, true, true),
            // Beside it nothing that holds something.
            (r#"{"errCode":"X","errText":"no","id":null}"#, true, true),
            (r#"{"errCode":"X","traceId":"t"}"#, true, true),
            (
                r#"{"errCode":"X","Trace-Id":"t","trace_id":"t"}"#,
                true,
                true,
            ),
            (r#"{"errCode":"X","list":[]}"#, true, true),
            (
                r#"{"errCode":"X","status":"","page":{"next":null}}"#,
                true,
                true,
            ),
            // Data of its own: a model's to read.
            (r#"{"errCode":"X","errText":"no","id":"1"}"#, false, true),
            (r#"{"errCode":"59","invoiceId":"i"}"#, false, true),
            (r#"{"errCode":"X","list":[{"id":"1"}]}"#, false, true),
            (r#"{"errCode":"X","amount":0}"#, false, true),
            (r#"{"errCode":"X","paid":false}"#, false, true),
            (r#"{"errCode":"","errText":""}"#, false, false),
            (r#"{"errCode":null}"#, false, false),
            (r#"{"errText":"no"}"#, false, false),
            ("{}", false, false),
            ("", false, false),
            (r#"[{"errCode":"X"}]"#, false, false),
            // Cut: not known to be a refusal.
            (r#"{"errCode":"X""#, false, false),
            // Empty in each way a value can be.
            (r#"{"errCode":" \u00a0"}"#, false, false),
            (r#"{"errCode":false}"#, false, false),
            (r#"{"errCode":[]}"#, false, false),
            (r#"{"errCode":[null,[],{"a":" "}]}"#, false, false),
            // And not.
            (r#"{"errCode":0}"#, true, true),
            (r#"{"errCode":true}"#, true, true),
            (r#"{"errCode":{"a":["b"]}}"#, true, true),
        ];
        for (body, with_model, without) in cases {
            assert_eq!(
                ApiError::is_refusal(StatusCode::OK, body.as_bytes(), true),
                with_model,
                "{body}"
            );
            assert_eq!(
                ApiError::is_refusal(StatusCode::OK, body.as_bytes(), false),
                without,
                "{body}"
            );
            // An expected error status is not a success, whatever the call.
            assert_eq!(
                ApiError::is_refusal(StatusCode::UNAUTHORIZED, body.as_bytes(), false),
                with_model,
                "{body}"
            );
        }
    }

    // The two other fields that refuse are nobody's data, so they do for every call.
    #[test]
    fn a_code_or_a_description_refuses_whatever_the_call() {
        let refused = |body: &str| {
            let of = |beside| ApiError::is_refusal(StatusCode::OK, body.as_bytes(), beside);
            assert_eq!(of(true), of(false), "{body}");
            of(true)
        };
        for field in ["errorCode", "errorDescription"] {
            for told in ["\"X\"", "0", "-1.5", "true", "[0]", r#"{"a":{"b":true}}"#] {
                assert!(
                    refused(&format!(r#"{{"{field}":{told},"id":"1"}}"#)),
                    "{told}"
                );
            }
            for empty in [
                "null",
                "\"\"",
                "\" \\n\"",
                "false",
                "[]",
                "{}",
                r#"[{"a":[false,""]}]"#,
            ] {
                assert!(
                    !refused(&format!(r#"{{"{field}":{empty},"id":"1"}}"#)),
                    "{empty}"
                );
            }
        }
        assert!(!refused(r#"{"errText":"no","message":"no","id":"1"}"#));
        // Below the top it is somebody else's.
        assert!(!refused(r#"{"rows":[{"errorCode":"X"}]}"#));
    }

    #[test]
    fn the_code_is_the_first_of_the_two_that_is_not_empty() {
        for (body, code) in [
            (r#"{"errorCode":"A","errCode":"B"}"#, Some("A")),
            (r#"{"errorCode":" ","errCode":"B"}"#, Some("B")),
            (r#"{"errorCode":false,"errCode":0}"#, Some("0")),
            (r#"{"errorCode":[""],"errCode":" "}"#, None),
        ] {
            assert_eq!(api_error(200, &[], body).code(), code, "{body}");
        }
        let e = api_error(200, &[], r#"{"errorDescription":5}"#);
        assert_eq!(e.description(), Some("5"));
    }

    /// Of a code that came twice the last that says something, whatever the order.
    #[test]
    fn a_repeated_code_is_its_last_that_is_not_blank() {
        for (body, code) in [
            (r#"{"errCode":"","errCode":"B"}"#, "B"),
            (r#"{"errCode":"B","errCode":""}"#, "B"),
            (r#"{"errCode":"B","errCode":null}"#, "B"),
            (r#"{"errCode":"A","errCode":"B"}"#, "B"),
            (r#"{"errCode":"B","errCode":"B","errorCode":" "}"#, "B"),
            (r#"{"errCode":"A","errorCode":"B","errorCode":""}"#, "B"),
        ] {
            assert_eq!(api_error(200, &[], body).code(), Some(code), "{body}");
            assert!(
                ApiError::is_refusal(StatusCode::OK, body.as_bytes(), false),
                "{body}"
            );
        }
        for blank in [
            r#""errCode":"","errCode":null"#,
            r#""errorCode":" ","errorCode":"""#,
        ] {
            let body = format!("{{{blank}}}");
            assert!(!ApiError::is_refusal(
                StatusCode::OK,
                body.as_bytes(),
                false
            ));
            assert!(Said::of(StatusCode::OK, body.as_bytes()).repeated.is_some());
        }
    }

    /// The same for the status of an error: a blank value takes nothing from what was said.
    #[test]
    fn a_blank_value_does_not_wipe_out_what_came_before_it() {
        for status in [200, 400, 403, 422, 500, 503] {
            for blank in [r#""""#, r#"" ""#, "null"] {
                for name in ["errCode", "errorCode"] {
                    for body in [
                        format!(r#"{{"{name}":"X","{name}":{blank}}}"#),
                        format!(r#"{{"{name}":{blank},"{name}":"X"}}"#),
                    ] {
                        let e = api_error(status, &[], &body);
                        assert_eq!(e.code(), Some("X"), "{status} {body}");
                    }
                }
                for name in ["errorDescription", "errText"] {
                    let body = format!(r#"{{"errCode":"C","{name}":"X","{name}":{blank}}}"#);
                    let e = api_error(status, &[], &body);
                    assert_eq!(e.description(), Some("X"), "{status} {body}");
                }
            }
        }
    }

    /// A last value that is no text and no number is told by its field, as a single one is:
    /// the code before it is not taken instead.
    #[test]
    fn a_repeated_code_whose_last_value_is_odd_is_no_code() {
        for status in [200, 400, 500] {
            for name in ["errCode", "errorCode"] {
                for odd in ["true", r#"["SECRET"]"#, r#"{"iban":"SECRET"}"#] {
                    let body = format!(r#"{{"{name}":"FIRST","{name}":{odd}}}"#);
                    let single = api_error(status, &[], &format!(r#"{{"{name}":{odd}}}"#));
                    let e = api_error(status, &[], &body);
                    assert_eq!(e.code(), None, "{status} {body}");
                    assert_eq!(e.to_string(), single.to_string(), "{status} {body}");
                    let text = format!("{e} {e:?}");
                    assert!(e.to_string().contains(name), "{text}");
                    assert!(
                        !text.contains("SECRET") && !text.contains("FIRST"),
                        "{text}"
                    );
                }
            }
        }
    }

    #[test]
    fn an_id_that_came_twice_is_not_given() {
        let id = |field: &str, body: &str| bank_id(field, &serde_json::from_str(body).unwrap());
        assert_eq!(id("id", r#"{"id":"a","x":1,"x":1}"#).as_deref(), Some("a"));
        assert_eq!(id("id", r#"{"id":"a","id":"a"}"#), None);
        assert_eq!(id("r.id", r#"{"r":{"id":"a"}}"#).as_deref(), Some("a"));
        assert_eq!(id("r.id", r#"{"r":{"id":"a","id":"b"}}"#), None);
        assert_eq!(id("r.id", r#"{"r":{"id":"a"},"r":{}}"#), None);
    }

    #[test]
    fn a_value_that_is_no_text_is_told_by_its_field_only() {
        for (body, field) in [
            (r#"{"errCode":{"iban":"SECRET"}}"#, "errCode"),
            (r#"{"errorCode":["SECRET"],"errCode":"B"}"#, "errorCode"),
            (r#"{"errorDescription":["SECRET"]}"#, "errorDescription"),
            (r#"{"errCode":true}"#, "errCode"),
        ] {
            let e = api_error(200, &[], body);
            assert_eq!(e.code(), None, "{body}");
            let text = format!("{e} {e:?}");
            assert!(e.to_string().contains(field), "{text}");
            assert!(!text.contains("SECRET"), "{text}");
        }
    }
}
