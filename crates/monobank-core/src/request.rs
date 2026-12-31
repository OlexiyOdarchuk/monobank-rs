//! One call to an API, as an API crate describes it. Pure: no I/O, no `http` types.

use alloc::borrow::Cow;
use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;

use crate::error::{ApiError, Error, MAX_ERROR_READ, ResponseTooLarge, Result};
use crate::id::IdempotencyKey;
use crate::wire::{
    HeaderName, HeaderValue, Headers, Method, StatusCode, form_urlencode, push_percent,
};

/// The most a successful answer may have when the request sets no
/// [`max_body`](ApiRequest::max_body): 8 MiB. Far above the JSON answers known today (a
/// personal statement has at most 500 rows); an endpoint that returns a document raises
/// the limit for itself.
pub(crate) const DEFAULT_MAX_BODY: usize = 8 * 1024 * 1024;

/// The header an idempotency key travels in.
const IDEMPOTENCY_KEY: HeaderName = HeaderName::from_static("idempotency-key");

/// Whether a request may be sent again after a temporary failure.
///
/// `Debug` shows `Idempotent(..)` without the key: it is a header value, and a caller
/// may build it from an order id.
#[derive(Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum RetryClass {
    /// Repeating it cannot do the work twice: a read, or an endpoint the API crate
    /// knows to be idempotent (say why next to it).
    ///
    /// `GET` and `HEAD` get it by default; `DELETE` does not. If a 502 comes after the
    /// bank deleted the object, the retry answers 404 ("already cancelled") and the call
    /// fails although it worked. A crate opts a `DELETE` in per endpoint with
    /// `.retry(RetryClass::Safe)`, where a repeat is harmless, with a comment saying why
    /// and a test: either the bank answers success for an object that is already gone,
    /// or the crate says what a repeated 404 means (`gone_if_repeated` for one object,
    /// `unknown_if_repeated` for a list) and marks the change (`changes_state`). A
    /// `GET` that does something besides reading (say, sends a receipt by e-mail) opts
    /// out the other way, with [`Never`](Self::Never).
    Safe,
    /// The bank deduplicates it by this key, sent as `Idempotency-Key`.
    Idempotent(IdempotencyKey),
    /// Retry only a failed connection before sending, excluding timeouts. Once sent,
    /// the request may already have done the work. The default except for `GET` and `HEAD`.
    Never,
}

impl fmt::Debug for RetryClass {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Safe => f.write_str("Safe"),
            Self::Idempotent(_) => f.write_str("Idempotent(..)"),
            Self::Never => f.write_str("Never"),
        }
    }
}

/// What a 404 means on an attempt after one that went out, for a `DELETE` whose crate
/// opted into repeats.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Repeat404 {
    /// The object the path names is gone: success.
    Gone,
    /// Still the error, with this added to its text.
    Unknown(&'static str),
}

/// Whether an attempt answered with `status` may have made its change: every status but a 4xx
/// other than 408. A 4xx, 429 too, is a refusal: the bank did not carry the request out. No
/// other status says so: not a success (one the call cannot read or does not expect), a 5xx,
/// a 3xx (the SDK does not follow it, and a 303 is often the answer to a `POST` that was
/// done), nor one that HTTP does not have as a last answer (101, 600). The one place that
/// says so, for the text of an error and for what a repeat may assume of the attempt before it.
pub(crate) fn may_have_been_done(status: StatusCode) -> bool {
    !status.is_client_error() || status == StatusCode::REQUEST_TIMEOUT
}

/// One request to an API: what to send, which statuses mean success, whether it may be
/// repeated. The request half of a [`Call`](crate::Call).
///
/// The route is the path template of the spec (`/personal/statement/{account}/{from}/{to}`):
/// it names the request in logs, and [`param`](Self::param) fills its placeholders,
/// each value percent-encoded as one path segment.
///
/// Defaults: no body, `200 OK` expected, `GET`/`HEAD` are [`RetryClass::Safe`], other
/// methods (`DELETE` too) [`RetryClass::Never`], an answer of at most 8 MiB.
///
/// A front-end reads it through the getters: [`method`](Self::method),
/// [`path`](Self::path) and [`query_string`](Self::query_string) (or
/// [`path_and_query`](Self::path_and_query)), [`headers`](Self::headers) (with
/// `Idempotency-Key` when there is one) and [`body`](Self::body).
///
/// ```
/// use monobank_core::{ApiRequest, Method};
///
/// # fn main() -> monobank_core::Result<()> {
/// let request = ApiRequest::get("/personal/statement/{account}/{from}")
///     .param("account", "0")
///     .param("from", "1700000000")
///     .query("limit", "50");
/// assert_eq!(*request.method(), Method::GET);
/// assert_eq!(request.path_and_query()?, "/personal/statement/0/1700000000?limit=50");
/// # Ok(())
/// # }
/// ```
#[derive(Clone)]
#[must_use]
pub struct ApiRequest {
    pub(crate) method: Method,
    pub(crate) route: &'static str,
    pub(crate) params: Vec<(&'static str, String)>,
    pub(crate) query: Vec<(&'static str, String)>,
    pub(crate) body: Option<Vec<u8>>,
    /// The JSON body's shape (field names and types only), for a report of undocumented
    /// behaviour (`crate::report`).
    #[cfg(feature = "tokio")]
    pub(crate) body_shape: Option<crate::report::BodyShape>,
    pub(crate) headers: Headers,
    pub(crate) retry: RetryClass,
    pub(crate) expect: Cow<'static, [StatusCode]>,
    pub(crate) limiter_key: Option<String>,
    pub(crate) max_body: Option<usize>,
    /// Marked with [`changes_state`](Self::changes_state).
    changes: bool,
    /// Marked with [`only_reads`](Self::only_reads).
    reads: bool,
    /// The call's own words for an outcome left unknown.
    change_note: Option<&'static str>,
    pub(crate) repeat_404: Option<Repeat404>,
    /// Where a success has the bank's id of what the call made
    /// ([`Call::with_answer_id`](crate::Call::with_answer_id)).
    pub(crate) answer_id: Option<&'static str>,
    /// A field of the answer and its value that say that nothing was done
    /// ([`Call::with_nothing_done`](crate::Call::with_nothing_done)).
    pub(crate) nothing_done: Option<(&'static str, &'static str)>,
}

impl fmt::Debug for ApiRequest {
    /// The call (method and path template), the names of the query parameters and
    /// headers, the size of the body. No path, query or header values, no body, no
    /// rate-limit key: they hold account ids, IBANs, IP addresses and card data.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let query: Vec<&str> = self.query.iter().map(|(name, _)| *name).collect();
        let headers: Vec<&str> = self.headers.iter().map(|(name, _)| name).collect();
        f.debug_struct("ApiRequest")
            .field("method", &self.method)
            .field("route", &self.route)
            .field("query", &query)
            .field("headers", &headers)
            .field("body_len", &self.body.as_ref().map_or(0, Vec::len))
            .field("retry", &self.retry)
            .field("expect", &self.expect)
            .field("max_body", &self.max_body)
            .finish_non_exhaustive()
    }
}

impl ApiRequest {
    /// A request to `route`, a path template starting with `/`.
    pub fn new(method: Method, route: &'static str) -> Self {
        // DELETE is not here: when the bank applied it and a proxy answered 502, the retry
        // gets 404 and the caller sees a failure of something that worked.
        let retry = if method == Method::GET || method == Method::HEAD {
            RetryClass::Safe
        } else {
            RetryClass::Never
        };
        Self {
            method,
            route,
            params: Vec::new(),
            query: Vec::new(),
            body: None,
            #[cfg(feature = "tokio")]
            body_shape: None,
            headers: Headers::new(),
            retry,
            expect: Cow::Borrowed(&[StatusCode::OK]),
            limiter_key: None,
            max_body: None,
            changes: false,
            reads: false,
            change_note: None,
            repeat_404: None,
            answer_id: None,
            nothing_done: None,
        }
    }

    /// A `GET` request.
    pub fn get(route: &'static str) -> Self {
        Self::new(Method::GET, route)
    }

    /// A `POST` request.
    pub fn post(route: &'static str) -> Self {
        Self::new(Method::POST, route)
    }

    /// A `PUT` request.
    pub fn put(route: &'static str) -> Self {
        Self::new(Method::PUT, route)
    }

    /// A `DELETE` request, sent at most once ([`RetryClass::Never`]): a repeat after a 502
    /// that came when the bank had already deleted the object would answer 404 and turn
    /// a success into an error. Where a repeat is harmless, opt in per endpoint with
    /// `.retry(RetryClass::Safe)`, say why in a comment next to it, and tell what a
    /// repeated 404 means with `gone_if_repeated` or `unknown_if_repeated` (see
    /// [`RetryClass::Safe`]).
    pub fn delete(route: &'static str) -> Self {
        Self::new(Method::DELETE, route)
    }

    /// Fills the placeholder `{name}` of the route with `value`, percent-encoded as one
    /// path segment. Blank values and the dot segments `.` and `..` are refused when
    /// sending. Spaces in a nonblank value are preserved.
    pub fn param(mut self, name: &'static str, value: impl Into<String>) -> Self {
        self.params.push((name, value.into()));
        self
    }

    /// Adds a query parameter (form-encoded).
    pub fn query(mut self, name: &'static str, value: impl Into<String>) -> Self {
        self.query.push((name, value.into()));
        self
    }

    /// Adds a query parameter if there is a value.
    pub fn query_opt(self, name: &'static str, value: Option<impl Into<String>>) -> Self {
        match value {
            Some(v) => self.query(name, v),
            None => self,
        }
    }

    /// Sets a JSON body and `Content-Type: application/json`.
    ///
    /// # Errors
    ///
    /// [`Error::InvalidRequest`] if `body` cannot be serialized (a map with non-string
    /// keys, a failing `Serialize` impl).
    pub fn json<T: serde::Serialize + ?Sized>(self, body: &T) -> Result<Self> {
        let bytes = serde_json::to_vec(body)
            .map_err(|_| Error::invalid("the request body could not be serialized to JSON"))?;
        #[allow(unused_mut)] // `body_shape` exists with `tokio` only
        let mut request = self.body(bytes, HeaderValue::from_static("application/json"));
        #[cfg(feature = "tokio")]
        {
            request.body_shape = crate::report::shape_of(body);
        }
        Ok(request)
    }

    /// Sets the body as is, with its content type. Signatures cover exactly these
    /// bytes.
    pub fn body(mut self, body: impl Into<Vec<u8>>, content_type: impl Into<HeaderValue>) -> Self {
        self.body = Some(body.into());
        #[cfg(feature = "tokio")]
        {
            self.body_shape = None;
        }
        self.headers.insert("content-type", content_type);
        self
    }

    /// Sets a header. A name or value a header cannot carry makes the request fail when
    /// it is sent ([`Error::InvalidRequest`]); [`try_header`](Self::try_header) says so
    /// at once.
    pub fn header(mut self, name: impl Into<HeaderName>, value: impl Into<HeaderValue>) -> Self {
        self.headers.insert(name, value);
        self
    }

    /// Sets a header from text, such as an id the caller gave.
    ///
    /// # Errors
    ///
    /// [`Error::InvalidRequest`] if `value` has characters a header cannot carry
    /// (line breaks, control characters), or `name` is not a header name.
    pub fn try_header(self, name: impl Into<HeaderName>, value: &str) -> Result<Self> {
        let name = name.into();
        let mut probe = Headers::new();
        probe.insert(name.clone(), "");
        if probe.check().is_err() {
            return Err(Error::invalid(alloc::format!(
                "{} is not a valid header name",
                name.as_str()
            )));
        }
        let value = HeaderValue::from_str(value).map_err(|_| {
            Error::invalid(alloc::format!(
                "the value of the {} header has characters not allowed in a header",
                name.as_str()
            ))
        })?;
        Ok(self.header(name, value))
    }

    /// Overrides whether the request may be repeated.
    pub fn retry(mut self, retry: RetryClass) -> Self {
        self.retry = retry;
        self
    }

    /// Sends `key` as `Idempotency-Key` and lets the request be repeated.
    pub fn idempotency_key(self, key: IdempotencyKey) -> Self {
        self.retry(RetryClass::Idempotent(key))
    }

    /// For a `DELETE` of the one object the path names, opted into repeats. "Repeated"
    /// below means after an attempt that may have reached the bank: a lost or broken
    /// answer, a timeout after sending, or any status but a 4xx other than 408 (a 3xx and
    /// a 5xx, then). A refused connection and a 429 are not such attempts.
    ///
    /// - A repeated 404 with an empty body or a JSON object means the object is gone:
    ///   success.
    /// - A repeated 404 with anything else (a gateway's page, a body that breaks off) is
    ///   the 404 error, saying the outcome is unknown.
    /// - Another 4xx on a repeat keeps its status and says the earlier attempt may have
    ///   been carried out.
    ///
    /// The first answer is never changed.
    #[doc(hidden)]
    pub fn gone_if_repeated(mut self) -> Self {
        self.repeat_404 = Some(Repeat404::Gone);
        self
    }

    /// For a `DELETE` of a list, opted into repeats: a repeated 404 stays an error,
    /// since it may mean that nothing was deleted, and its text ends with `note`, which
    /// says what to check. Another 4xx on a repeat says the earlier attempt may have
    /// been carried out. "Repeated" is as for [`gone_if_repeated`](Self::gone_if_repeated).
    #[doc(hidden)]
    pub fn unknown_if_repeated(mut self, note: &'static str) -> Self {
        self.repeat_404 = Some(Repeat404::Unknown(note));
        self
    }

    /// The statuses that mean success (default: `200 OK`). Any other comes back as
    /// [`Error::Api`]. Takes this crate's [`StatusCode`] or, with the `std` feature, the
    /// `http` crate's.
    pub fn expect<S: Copy + Into<StatusCode>>(mut self, statuses: &[S]) -> Self {
        self.expect = Cow::Owned(statuses.iter().map(|s| (*s).into()).collect());
        self
    }

    /// Raises (or lowers) the most a successful answer may have, in bytes. Without it
    /// the limit is the client's `max_response_size`, by default 8 MiB, far above the JSON
    /// answers known today; an endpoint that returns a document (installment PDFs) sets
    /// what it needs.
    ///
    /// Past the limit the call fails with [`Error::ResponseTooLarge`], without the
    /// rest of the body being read (HTTP/1.1 closes the connection, HTTP/2 resets the
    /// stream). An error answer has its own fixed limit of 64 KiB, whatever this says.
    pub fn max_body(mut self, bytes: usize) -> Self {
        self.max_body = Some(bytes);
        self
    }

    /// The limit of a request that has none of its own: the client's.
    #[cfg(any(feature = "tokio", feature = "blocking"))]
    pub(crate) fn set_default_max_body(&mut self, bytes: usize) {
        self.max_body.get_or_insert(bytes);
    }

    /// Marks a call that changes something, and gives it its own words for an outcome
    /// left unknown (`note`; `None` keeps the general sentence). The error's text then
    /// ends with them when the answer breaks off, times out, is past the size limit or
    /// cannot be read, on a status the request does not expect that is no refusal (any but a
    /// 4xx other than 408), and on any 4xx (429 too) after an earlier attempt that may have
    /// reached the bank.
    ///
    /// A request whose class is not [`RetryClass::Safe`] counts as such a call without
    /// this. Mark a change whose class is `Safe` (a repeated `DELETE`), and one with
    /// words of its own.
    #[doc(hidden)]
    pub fn changes_state(mut self, note: impl Into<Option<&'static str>>) -> Self {
        self.changes = true;
        self.change_note = note.into();
        self
    }

    /// Marks a request as one that only reads, so its errors say nothing of an outcome
    /// left unknown. Needed only for a read whose class is not [`RetryClass::Safe`], such
    /// as one its caller repeats itself: the method does not tell, as acquiring mails a
    /// receipt with a `GET`.
    #[doc(hidden)]
    pub fn only_reads(mut self) -> Self {
        self.reads = true;
        self
    }

    /// Whether the call may change something: marked so, or of any class but `Safe` and
    /// not marked as one that [only reads](Self::only_reads). One
    /// with a key counts too: a loop around the SDK may make a new key.
    pub(crate) fn is_write(&self) -> bool {
        self.changes || (!self.reads && self.retry != RetryClass::Safe)
    }

    /// The words of the call for an outcome left unknown: `None` for a read. An error that
    /// has them is the one whose [`Error::may_have_been_done`] is true: nothing else sets it,
    /// so the text and the answer of that method cannot differ.
    pub(crate) fn unknown_note(&self) -> Option<&'static str> {
        if !self.is_write() {
            return None;
        }
        Some(self.change_note.unwrap_or(match self.retry {
            RetryClass::Idempotent(_) => {
                "the action may have been done: repeat it only with the same idempotency key"
            }
            _ => "the action may have been done: check before you repeat it",
        }))
    }

    /// `read`, the result of the call's parse step, with what to say about the outcome
    /// added to a decode error of a change: the call's own words, or the general
    /// sentence if the error has none yet.
    pub(crate) fn noted<T>(&self, read: Result<T>) -> Result<T> {
        let Some(note) = self.unknown_note() else {
            return read;
        };
        read.map_err(|error| match error {
            // Words that the call's step gave tell the outcome (a rename the bank declined).
            Error::Decode(e) if self.change_note.is_some() || !e.has_note() => {
                Error::Decode(e.left_open(note))
            }
            other => other,
        })
    }

    /// [`unknown_note`](Self::unknown_note), if an answer with `status` leaves open
    /// whether a change was made: any but a 4xx refusal ([`may_have_been_done`]).
    pub(crate) fn note_for(&self, status: StatusCode) -> Option<&'static str> {
        self.unknown_note().filter(|_| may_have_been_done(status))
    }

    /// What the client's rate limiter counts this request under.
    pub fn limiter_key(mut self, key: impl Into<String>) -> Self {
        self.limiter_key = Some(key.into());
        self
    }

    /// The HTTP method.
    #[must_use]
    pub fn method(&self) -> &Method {
        &self.method
    }

    /// The path template.
    #[must_use]
    pub fn route(&self) -> &'static str {
        self.route
    }

    /// The path as sent: the route with its parameters filled in and percent-encoded,
    /// without a base URL prefix or query.
    ///
    /// # Errors
    ///
    /// [`Error::InvalidRequest`] if a parameter is missing, blank or a dot segment, or
    /// one is given that the route does not have.
    pub fn path(&self) -> Result<String> {
        fill_route(self.route, &self.params)
    }

    /// The query string as sent (form-encoded, without `?`), or `None` without query
    /// parameters.
    #[must_use]
    pub fn query_string(&self) -> Option<String> {
        if self.query.is_empty() {
            return None;
        }
        let mut out = String::new();
        form_urlencode(self.query.iter().map(|(k, v)| (*k, v.as_str())), &mut out);
        Some(out)
    }

    /// The query parameters as given, not encoded.
    pub fn query_pairs(&self) -> impl Iterator<Item = (&'static str, &str)> {
        self.query.iter().map(|(k, v)| (*k, v.as_str()))
    }

    /// [`path`](Self::path), then `?` and the [query string](Self::query_string) if
    /// there is one: what goes after the host (and the base URL's own path).
    ///
    /// # Errors
    ///
    /// As [`path`](Self::path).
    pub fn path_and_query(&self) -> Result<String> {
        let mut out = self.path()?;
        if let Some(query) = self.query_string() {
            out.push('?');
            out.push_str(&query);
        }
        Ok(out)
    }

    /// The headers the API crate set, plus `Idempotency-Key` for a request that has
    /// one. Credentials are not here: an [`Authorizer`](crate::Authorizer) adds them
    /// to each attempt.
    #[must_use]
    pub fn headers(&self) -> Cow<'_, Headers> {
        match &self.retry {
            RetryClass::Idempotent(key) => {
                let mut headers = self.headers.clone();
                headers.insert(IDEMPOTENCY_KEY, String::from(key.as_str()));
                Cow::Owned(headers)
            }
            _ => Cow::Borrowed(&self.headers),
        }
    }

    /// The body, if there is one.
    #[must_use]
    pub fn body_bytes(&self) -> Option<&[u8]> {
        self.body.as_deref()
    }

    /// Whether the request may be repeated, and how.
    #[must_use]
    pub fn retry_class(&self) -> &RetryClass {
        &self.retry
    }

    /// Whether repeating the request cannot do its work twice: [`RetryClass::Safe`] or
    /// [`RetryClass::Idempotent`].
    #[must_use]
    pub fn is_replay_safe(&self) -> bool {
        !matches!(self.retry, RetryClass::Never)
    }

    /// What the rate limiter counts the request under, if anything.
    #[must_use]
    pub fn limiter_key_str(&self) -> Option<&str> {
        self.limiter_key.as_deref()
    }

    /// Whether `status` means success for this request.
    #[must_use]
    pub fn expects(&self, status: StatusCode) -> bool {
        self.expect.contains(&status)
    }

    /// The statuses that mean success.
    #[must_use]
    pub fn expected_statuses(&self) -> &[StatusCode] {
        &self.expect
    }

    /// How much of an answer with `status` a front-end reads: the request's
    /// [`max_body`](Self::max_body) (8 MiB by default) for an expected status, 64 KiB
    /// for any other. An answer past it is not read to its end.
    #[must_use]
    pub fn read_limit(&self, status: StatusCode) -> usize {
        if self.expects(status) {
            self.max_body.unwrap_or(DEFAULT_MAX_BODY)
        } else {
            MAX_ERROR_READ
        }
    }

    /// The error for an expected answer whose body went past
    /// [`read_limit`](Self::read_limit).
    #[must_use]
    pub fn too_large(&self, status: StatusCode) -> Error {
        let mut error =
            ResponseTooLarge::new(self.method, self.route, status, self.read_limit(status));
        if let Some(note) = self.note_for(status) {
            error = error.left_open(note);
        }
        Error::ResponseTooLarge(error)
    }

    /// The error for an answer with a status the request does not expect. `now` reads
    /// a `Retry-After` given as a date; without it only one given in seconds counts.
    ///
    /// A front-end reads at most [`read_limit`](Self::read_limit) bytes; a body that
    /// reached the limit is not parsed for a message.
    #[must_use]
    pub fn error(
        &self,
        answer: &crate::call::Answer<'_>,
        now: Option<jiff::Timestamp>,
    ) -> ApiError {
        let path = self.path().unwrap_or_else(|_| String::from(self.route));
        let mut error = ApiError::from_answer(self.method, self.route, &path, answer, now);
        if answer.status().is_success() {
            error = error.with_found_in(self.answer_id, answer.body());
        }
        match self.note_for(answer.status()) {
            Some(note) if !self.says_nothing_done(answer) => error.left_open(note),
            _ => error,
        }
    }

    fn says_nothing_done(&self, answer: &crate::call::Answer<'_>) -> bool {
        self.nothing_done.is_some_and(|(field, value)| {
            self.expects(answer.status())
                && crate::call::read_json::<crate::any_json::AnyJson>(answer.body()).is_ok_and(
                    |body| body.once(field).and_then(|said| said.as_str()) == Some(value),
                )
        })
    }

    /// Whether a front-end repeats the request after `error`: it may be repeated
    /// ([`is_replay_safe`](Self::is_replay_safe)), the status is one that passes (429,
    /// a 5xx but 501 and 505), and the answer is not the bank's edge refusing the address
    /// ([`ApiError::is_edge_block`]). The [`RetryPolicy`](crate::RetryPolicy) then says
    /// whether attempts are left and how long to wait.
    #[must_use]
    pub fn should_retry(&self, error: &ApiError) -> bool {
        self.is_replay_safe()
            && crate::retry::is_retryable_status(error.status())
            && !error.is_edge_block()
    }
}

/// Whether `value` is empty or only whitespace (a no-break space too): the rule for path
/// parameters here, and for the ids the API crates send in a body or a query.
#[doc(hidden)]
#[must_use]
pub fn is_blank(value: &str) -> bool {
    value.trim().is_empty()
}

/// Whether `value` has the form of an IBAN (ISO 13616): two capital letters, two digits
/// and 1 to 30 letters or digits, without spaces. The check digits are not verified.
#[doc(hidden)]
#[must_use]
pub fn is_iban(value: &str) -> bool {
    let bytes = value.as_bytes();
    (5..=34).contains(&bytes.len())
        && bytes
            .get(..2)
            .is_some_and(|country| country.iter().all(u8::is_ascii_uppercase))
        && bytes
            .get(2..4)
            .is_some_and(|check| check.iter().all(u8::is_ascii_digit))
        && bytes
            .get(4..)
            .is_some_and(|rest| rest.iter().all(u8::is_ascii_alphanumeric))
}

/// Replaces each `{name}` of `route` with its encoded value.
fn fill_route(route: &'static str, params: &[(&'static str, String)]) -> Result<String> {
    if !route.starts_with('/') {
        return Err(Error::invalid(alloc::format!(
            "route {route} does not start with /"
        )));
    }
    let mut out = String::with_capacity(route.len() + 32);
    let mut used = 0;
    let mut rest = route;
    while let Some(open) = rest.find('{') {
        let (before, after) = rest.split_at(open);
        out.push_str(before);
        let Some(close) = after.find('}') else {
            return Err(Error::invalid(alloc::format!(
                "route {route} has an unclosed {{"
            )));
        };
        let name = after.get(1..close).unwrap_or_default();
        let Some((_, value)) = params.iter().find(|(n, _)| *n == name) else {
            return Err(Error::invalid(alloc::format!(
                "route {route} needs the parameter {name}"
            )));
        };
        if is_blank(value) || value == "." || value == ".." {
            return Err(Error::invalid(alloc::format!(
                "the parameter {name} of {route} is blank or a dot segment"
            )));
        }
        encode_segment(value, &mut out);
        used += 1;
        rest = after.get(close + 1..).unwrap_or_default();
    }
    out.push_str(rest);
    if used != params.len() {
        return Err(Error::invalid(alloc::format!(
            "route {route} got parameters it does not have"
        )));
    }
    Ok(out)
}

/// Percent-encodes what a path segment may not hold as it is (RFC 3986 `pchar`): `/`,
/// `?`, `#`, `%`, space, other ASCII outside `pchar`, controls and non-ASCII, so a value
/// cannot add path segments, a query or a fragment. The rest (unreserved, the
/// sub-delims `! $ & ' ( ) * + , ; =`, and `:` `@`) stays as it is, so for such values
/// the path sent and the decoded path are the same string. That matters for corporate
/// signatures: the spec says the actual path is signed, go-monobank-sdk signs the
/// decoded one, and which form the bank checks is not known.
fn encode_segment(value: &str, out: &mut String) {
    for &b in value.as_bytes() {
        if b.is_ascii_alphanumeric()
            || matches!(
                b,
                b'-' | b'.'
                    | b'_'
                    | b'~'
                    | b'!'
                    | b'$'
                    | b'&'
                    | b'\''
                    | b'('
                    | b')'
                    | b'*'
                    | b'+'
                    | b','
                    | b';'
                    | b'='
                    | b':'
                    | b'@'
            )
        {
            out.push(char::from(b));
        } else {
            push_percent(b, out);
        }
    }
}

#[cfg(test)]
mod tests {
    use alloc::format;

    use super::*;

    #[test]
    fn fills_and_encodes_params() {
        let req = ApiRequest::get("/personal/statement/{account}/{from}/{to}")
            .param("account", "a/b c?d#e%")
            .param("from", "100")
            .param("to", "200");
        assert_eq!(
            req.path().unwrap(),
            "/personal/statement/a%2Fb%20c%3Fd%23e%25/100/200"
        );
        assert_eq!(req.query_string(), None);
        let path = ApiRequest::get("/x/{id}").param("id", "Є").path().unwrap();
        assert_eq!(path, "/x/%D0%84");
    }

    #[test]
    fn keeps_pchar_and_encodes_the_rest() {
        let path = |value: &str| {
            ApiRequest::get("/x/{id}")
                .param("id", value)
                .path()
                .unwrap()
        };
        // Sub-delims, `:` and `@` are sent as they are.
        let kept = "aZ09-._~!$&'()*+,;=:@";
        assert_eq!(path(kept), format!("/x/{kept}"));
        for (value, sent) in [
            ("a/b", "a%2Fb"),
            ("a?b", "a%3Fb"),
            ("a#b", "a%23b"),
            ("a%b", "a%25b"),
            ("a b", "a%20b"),
            ("a\"b<>`{}|\\^[]", "a%22b%3C%3E%60%7B%7D%7C%5C%5E%5B%5D"),
            ("a\u{7f}\n", "a%7F%0A"),
        ] {
            assert_eq!(path(value), format!("/x/{sent}"), "{value:?}");
        }
    }

    #[test]
    fn refuses_blank_params() {
        // Spaces, a tab, a newline, a no-break space, a mix of them.
        for value in [" ", "   ", "\t", "\n", "\u{a0}", " \t\r\n\u{a0}"] {
            let err = ApiRequest::get("/x/{id}").param("id", value).path();
            assert!(matches!(err, Err(Error::InvalidRequest(_))), "{value:?}");
        }
        // Spaces around other text are part of the value.
        for (value, sent) in [("a b", "a%20b"), (" a ", "%20a%20"), (" .. ", "%20..%20")] {
            let path = ApiRequest::get("/x/{id}")
                .param("id", value)
                .path()
                .unwrap();
            assert_eq!(path, format!("/x/{sent}"), "{value:?}");
        }
    }

    #[test]
    fn query_is_form_encoded() {
        let req = ApiRequest::get("/bank/currency")
            .query("a", "1 2")
            .query("b", "&");
        assert_eq!(req.path().unwrap(), "/bank/currency");
        assert_eq!(req.query_string().as_deref(), Some("a=1+2&b=%26"));
        assert_eq!(req.path_and_query().unwrap(), "/bank/currency?a=1+2&b=%26");
        let pairs: Vec<_> = req.query_pairs().collect();
        assert_eq!(pairs, [("a", "1 2"), ("b", "&")]);
    }

    #[test]
    fn refuses_bad_params() {
        for value in ["", ".", ".."] {
            let err = ApiRequest::get("/x/{id}").param("id", value).path();
            assert!(matches!(err, Err(Error::InvalidRequest(_))), "{value:?}");
        }
        assert!(ApiRequest::get("/x/{id}").path().is_err());
        assert!(ApiRequest::get("/x/{id").param("id", "1").path().is_err());
        assert!(ApiRequest::get("/x").param("id", "1").path().is_err());
        assert!(ApiRequest::get("x").path().is_err());
        // ".." inside a longer value is a plain segment.
        let path = ApiRequest::get("/x/{id}")
            .param("id", "..a")
            .path()
            .unwrap();
        assert_eq!(path, "/x/..a");
    }

    #[test]
    fn retry_class_by_method() {
        assert_eq!(ApiRequest::get("/").retry, RetryClass::Safe);
        assert_eq!(ApiRequest::new(Method::HEAD, "/").retry, RetryClass::Safe);
        // A DELETE that a proxy answered with 502 may have been applied.
        assert_eq!(ApiRequest::delete("/").retry, RetryClass::Never);
        assert_eq!(
            ApiRequest::delete("/").retry(RetryClass::Safe).retry,
            RetryClass::Safe
        );
        assert_eq!(ApiRequest::post("/").retry, RetryClass::Never);
        assert_eq!(ApiRequest::put("/").retry, RetryClass::Never);
        assert!(!ApiRequest::post("/").is_replay_safe());
        let key: IdempotencyKey = "key-1".parse().unwrap();
        let req = ApiRequest::post("/").idempotency_key(key.clone());
        assert!(req.is_replay_safe());
        assert_eq!(req.headers().get("Idempotency-Key").unwrap(), "key-1");
        assert_eq!(req.retry, RetryClass::Idempotent(key));
        assert!(
            ApiRequest::get("/")
                .headers()
                .get("idempotency-key")
                .is_none()
        );
    }

    #[test]
    fn read_limits() {
        assert_eq!(ApiRequest::get("/").max_body, None);
        assert_eq!(
            ApiRequest::get("/").max_body(1 << 20).max_body,
            Some(1 << 20)
        );
        // 8 MiB: far above the JSON answers known today, far below what could hurt.
        assert_eq!(DEFAULT_MAX_BODY, 8 * 1024 * 1024);
        let req = ApiRequest::get("/").expect(&[StatusCode::OK, StatusCode::CREATED]);
        assert_eq!(req.read_limit(StatusCode::CREATED), DEFAULT_MAX_BODY);
        assert_eq!(req.read_limit(StatusCode::BAD_REQUEST), 64 * 1024);
        assert_eq!(req.max_body(10).read_limit(StatusCode::OK), 10);
    }

    #[test]
    fn json_body_sets_content_type() {
        let req = ApiRequest::post("/")
            .json(&serde_json::json!({"a": 1}))
            .unwrap();
        assert_eq!(req.body_bytes(), Some(&b"{\"a\":1}"[..]));
        assert_eq!(
            req.headers().get("content-type").unwrap(),
            "application/json"
        );
        assert!(
            ApiRequest::get("/")
                .try_header("x-request-id", "a\nb")
                .is_err()
        );
        assert!(ApiRequest::get("/").try_header("a b", "1").is_err());
        let bad = ApiRequest::get("/").header("x-a", String::from("a\nb"));
        assert!(bad.headers().check().is_err());
    }

    #[test]
    fn debug_leaves_out_values_and_the_body() {
        // A caller may derive the key from an order id: it is a header value too.
        let key = IdempotencyKey::from_random_bytes([0xab; 16]);
        let key_text = String::from(key.as_str());
        let req = ApiRequest::post("/personal/statement/{account}")
            .idempotency_key(key)
            .param("account", "acc-SECRET-1")
            .query("iban", "UA213223130000026007233566001")
            .limiter_key("acc-SECRET-2")
            .header("x-request-id", "app-SECRET-4")
            .header("x-token", {
                let mut v = HeaderValue::from_str("tok-SECRET-3").unwrap();
                v.set_sensitive(true);
                v
            })
            .json(&serde_json::json!({"pan": "4111111111111111", "cvv": "123"}))
            .unwrap();
        let debug = format!("{req:?}");
        for secret in [
            "acc-SECRET-1",
            "UA2132",
            "acc-SECRET-2",
            "tok-SECRET-3",
            "4111111111111111",
            "cvv",
            "app-SECRET-4",
            key_text.as_str(),
            "abab",
        ] {
            assert!(!debug.contains(secret), "{secret} in {debug}");
        }
        // What it does show: the call, the names, the size of the body
        // (`{"cvv":"123","pan":"4111111111111111"}` is 38 bytes).
        for shown in [
            "POST",
            "/personal/statement/{account}",
            "iban",
            "x-request-id",
            "body_len: 38",
            "Idempotent(..)",
        ] {
            assert!(debug.contains(shown), "{shown} not in {debug}");
        }
        let alt = format!("{req:#?}");
        assert!(
            !alt.contains("4111111111111111") && !alt.contains("acc-SECRET"),
            "{alt}"
        );
    }

    #[test]
    fn expected_statuses() {
        let req = ApiRequest::post("/").expect(&[StatusCode::CREATED]);
        assert!(req.expects(StatusCode::CREATED));
        assert!(!req.expects(StatusCode::OK));
        assert!(ApiRequest::get("/").expects(StatusCode::OK));
    }
}
