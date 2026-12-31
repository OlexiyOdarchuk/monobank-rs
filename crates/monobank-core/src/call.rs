//! A call without I/O: the request to send and how to read the answer.

use alloc::borrow::Cow;
use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;

use serde::de::DeserializeOwned;

use crate::error::{ApiError, DecodeError, Error, Result};
use crate::request::ApiRequest;
use crate::wire::{Headers, Method, StatusCode};

/// The answer to a [`Call`] as a front-end received it: the status, the headers and the
/// body (read up to [`ApiRequest::read_limit`]).
#[derive(Clone, Copy)]
pub struct Answer<'a> {
    status: StatusCode,
    headers: &'a Headers,
    body: &'a [u8],
}

impl<'a> Answer<'a> {
    /// An answer with `status`, `headers` and `body`.
    #[must_use]
    pub fn new(status: StatusCode, headers: &'a Headers, body: &'a [u8]) -> Self {
        Self {
            status,
            headers,
            body,
        }
    }

    /// The status.
    #[must_use]
    pub fn status(&self) -> StatusCode {
        self.status
    }

    /// The headers.
    #[must_use]
    pub fn headers(&self) -> &'a Headers {
        self.headers
    }

    /// The body.
    #[must_use]
    pub fn body(&self) -> &'a [u8] {
        self.body
    }
}

impl fmt::Debug for Answer<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // The body and headers may hold personal data.
        f.debug_struct("Answer")
            .field("status", &self.status)
            .field("headers", &self.headers.len())
            .field("body_len", &self.body.len())
            .finish()
    }
}

/// How a call reads an answer with an expected status, given the time `finish` was
/// given (for a `Retry-After` date in an error such an answer carries).
type Parse<T> = Box<dyn FnOnce(&Answer<'_>, Option<jiff::Timestamp>) -> Result<T> + Send + Sync>;

/// One call to an API without I/O: the [`ApiRequest`] to send and the step that reads
/// the answer into a `T`.
///
/// The `calls` module of each API crate makes them (`calls::client_info()`), and every
/// front-end runs them the same way: the async client, the blocking one, a device. A
/// front-end sends [`request`](Self::request) (with the credentials of an
/// [`Authorizer`](crate::Authorizer)), repeats it as the
/// [`RetryPolicy`](crate::RetryPolicy) decides, and hands the last answer to
/// [`finish`](Self::finish).
///
/// ```
/// use monobank_core::{Answer, ApiRequest, Call, Headers, StatusCode};
///
/// #[derive(serde::Deserialize)]
/// struct Rate {
///     #[serde(rename = "currencyCodeA")]
///     code: u16,
/// }
///
/// # fn main() -> monobank_core::Result<()> {
/// let call: Call<Vec<Rate>> = Call::json(ApiRequest::get("/bank/currency"));
/// assert_eq!(call.request().path_and_query()?, "/bank/currency");
///
/// // What a front-end received:
/// let headers = Headers::new();
/// let answer = Answer::new(StatusCode::OK, &headers, br#"[{"currencyCodeA":840}]"#);
/// let rates = call.finish(&answer, None)?;
/// assert_eq!(rates[0].code, 840);
/// # Ok(())
/// # }
/// ```
#[must_use]
pub struct Call<T> {
    request: ApiRequest,
    parse: Parse<T>,
    /// Whether the call has a model of its answer. Without one ([`empty`](Call::empty)) any
    /// `errCode` in a success is a refusal
    /// ([`ApiError::is_refusal`](crate::ApiError::is_refusal)).
    #[cfg_attr(not(any(feature = "tokio", feature = "blocking")), allow(dead_code))]
    reads_answer: bool,
    /// The report check of the model the body decodes into (`crate::report`).
    #[cfg(feature = "tokio")]
    pub(crate) model: Option<crate::report::ModelCheck>,
}

impl<T> fmt::Debug for Call<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Call")
            .field("method", self.request.method())
            .field("route", &self.request.route())
            .finish_non_exhaustive()
    }
}

impl<T> Call<T> {
    /// A call that reads an answer with an expected status with `parse`: for answers
    /// that are not one JSON value (a PDF, data in the headers).
    pub fn new(
        request: ApiRequest,
        parse: impl FnOnce(&Answer<'_>) -> Result<T> + Send + Sync + 'static,
    ) -> Self {
        Self::new_at(request, move |answer: &Answer<'_>, _| parse(answer))
    }

    /// As [`new`](Self::new), with `parse` also given the time that
    /// [`finish`](Self::finish) was given: for an API that answers some errors with an
    /// expected status, so that [`ApiError::from_answer`](crate::ApiError::from_answer)
    /// can read a `Retry-After` date in them. [`parse`](Self::parse) gives `None`.
    pub fn new_at(
        request: ApiRequest,
        parse: impl FnOnce(&Answer<'_>, Option<jiff::Timestamp>) -> Result<T> + Send + Sync + 'static,
    ) -> Self {
        Self {
            request,
            parse: Box::new(parse),
            reads_answer: true,
            #[cfg(feature = "tokio")]
            model: None,
        }
    }

    /// Names the model of the answers with `status`, for a call made with
    /// [`new`](Self::new) or [`new_at`](Self::new_at) that decodes them itself: the
    /// async client then reports what that model does not read, as it does for
    /// [`json`](Self::json). Answers with another status are not checked.
    #[doc(hidden)]
    pub fn with_model_on<B: DeserializeOwned + 'static>(self, status: StatusCode) -> Self {
        #[cfg(feature = "tokio")]
        {
            let mut call = self;
            call.model = Some(crate::report::ModelCheck::on::<B>(status.as_u16()));
            call
        }
        #[cfg(not(feature = "tokio"))]
        {
            let _ = status;
            self
        }
    }

    /// Names JSON keys of the answer's top level that the endpoint documents and this
    /// call's model does not read, so the report of undocumented behaviour does not call
    /// them new. Goes after [`json`](Self::json) or
    /// [`with_model_on`](Self::with_model_on), whose model it is about.
    #[doc(hidden)]
    pub fn with_known_fields(self, names: &'static [&'static str]) -> Self {
        #[cfg(feature = "tokio")]
        {
            let mut call = self;
            call.model = call.model.map(|model| model.knowing(names));
            call
        }
        #[cfg(not(feature = "tokio"))]
        {
            let _ = names;
            self
        }
    }

    /// The request to send.
    #[must_use]
    pub fn request(&self) -> &ApiRequest {
        &self.request
    }

    /// The same call with its request changed by `f`: for what a client adds from its
    /// own settings before sending (headers the pure form cannot know). The step that
    /// reads the answer stays.
    ///
    /// ```
    /// use monobank_core::{ApiRequest, Call};
    ///
    /// let call: Call<serde_json::Value> = ApiRequest::post("/x").into();
    /// let call = call.map_request(|request| request.header("x-cms", "WooCommerce"));
    /// assert_eq!(call.request().headers().get_str("x-cms"), Some("WooCommerce"));
    /// ```
    pub fn map_request(mut self, f: impl FnOnce(ApiRequest) -> ApiRequest) -> Self {
        self.request = f(self.request);
        self
    }

    /// The same call, its result passed through `f` (an answer wrapped in an object,
    /// say).
    pub fn map<U>(self, f: impl FnOnce(T) -> U + Send + Sync + 'static) -> Call<U>
    where
        T: 'static,
    {
        self.map_with_headers(|value, _| f(value))
    }

    /// The same call, its result passed through `f` with the headers of the same answer.
    /// `f` runs only when the answer was read: an error passes by it.
    ///
    /// ```
    /// use monobank_core::{Answer, ApiRequest, Call, Headers, StatusCode};
    ///
    /// # fn main() -> monobank_core::Result<()> {
    /// let ids: Call<Vec<u32>> = Call::json(ApiRequest::get("/v1/ids"));
    /// let call = ids.map_with_headers(|ids, headers| {
    ///     let trace = headers.get_str("x-trace-id").map(str::to_owned);
    ///     (ids, trace)
    /// });
    ///
    /// let mut headers = Headers::new();
    /// headers.insert("x-trace-id", "abc");
    /// let answer = Answer::new(StatusCode::OK, &headers, b"[1, 2]");
    /// let (ids, trace) = call.finish(&answer, None)?;
    /// assert_eq!(ids, [1, 2]);
    /// assert_eq!(trace.as_deref(), Some("abc"));
    /// # Ok(())
    /// # }
    /// ```
    pub fn map_with_headers<U>(
        self,
        f: impl FnOnce(T, &Headers) -> U + Send + Sync + 'static,
    ) -> Call<U>
    where
        T: 'static,
    {
        let parse = self.parse;
        Call {
            request: self.request,
            parse: Box::new(move |answer: &Answer<'_>, now| {
                parse(answer, now).map(|value| f(value, answer.headers()))
            }),
            reads_answer: self.reads_answer,
            #[cfg(feature = "tokio")]
            model: self.model,
        }
    }

    /// The same call, its result passed through `f`, which may refuse it.
    pub fn and_then<U>(self, f: impl FnOnce(T) -> Result<U> + Send + Sync + 'static) -> Call<U>
    where
        T: 'static,
    {
        let parse = self.parse;
        Call {
            request: self.request,
            parse: Box::new(move |answer: &Answer<'_>, now| parse(answer, now).and_then(f)),
            reads_answer: self.reads_answer,
            #[cfg(feature = "tokio")]
            model: self.model,
        }
    }

    /// The same call with `note` added to the text of its decode error: for a call
    /// that changes something, whose caller must know that it may have been done
    /// although the answer cannot be read.
    #[doc(hidden)]
    pub fn with_decode_note(self, note: &'static str) -> Self
    where
        T: 'static,
    {
        let parse = self.parse;
        Call {
            request: self.request,
            parse: Box::new(move |answer: &Answer<'_>, now| {
                parse(answer, now).map_err(|error| match error {
                    Error::Decode(error) => Error::Decode(error.with_note(note)),
                    other => other,
                })
            }),
            reads_answer: self.reads_answer,
            #[cfg(feature = "tokio")]
            model: self.model,
        }
    }

    /// The same call whose decode error names the bank's id of what the call made: `field`
    /// of the answer's top level
    /// ([`DecodeError::id`](crate::DecodeError::id)).
    #[doc(hidden)]
    pub fn with_decode_id(self, field: &'static str) -> Self
    where
        T: 'static,
    {
        let parse = self.parse;
        Call {
            request: self.request,
            parse: Box::new(move |answer: &Answer<'_>, now| {
                parse(answer, now).map_err(|error| match error {
                    Error::Decode(error) => Error::Decode(error.with_id_from(field, answer.body())),
                    other => other,
                })
            }),
            reads_answer: self.reads_answer,
            #[cfg(feature = "tokio")]
            model: self.model,
        }
    }

    /// The same call, but a refusal that came whole with a success status
    /// ([`ApiError::is_refusal`](crate::ApiError::is_refusal)) is [`Error::Api`]: for an API
    /// whose every answer may be one. For a call with a model of its answer that is a body
    /// the model cannot read, or one with nothing but `errCode` and `errText` (which a
    /// model of optional fields would read as empty); an answer that says more keeps its
    /// data, and a decode error that names what was made ([`DecodeError::id`]) stays.
    #[doc(hidden)]
    pub fn with_refusals(self) -> Self
    where
        T: 'static,
    {
        let (parse, reads_answer) = (self.parse, self.reads_answer);
        // Only what the error needs: the request may hold a card.
        let (method, route) = (*self.request.method(), self.request.route());
        let path = self.request.path().unwrap_or_else(|_| route.into());
        let note = self.request.note_for(StatusCode::OK);
        Call {
            request: self.request,
            parse: Box::new(move |answer: &Answer<'_>, now| {
                let read = parse(answer, now);
                let may_be_one = match &read {
                    Ok(_) => !reads_answer || is_only_a_refusal(answer.body()),
                    Err(Error::Decode(error)) => error.id().is_none(),
                    Err(_) => false,
                };
                if may_be_one && ApiError::is_refusal(answer.body(), reads_answer) {
                    let error = ApiError::from_answer(method, route, &path, answer, now);
                    return Err(Error::Api(match note {
                        Some(note) => error.with_note(note),
                        None => error,
                    }));
                }
                read
            }),
            reads_answer,
            #[cfg(feature = "tokio")]
            model: self.model,
        }
    }

    /// Reads `answer`: an expected status goes through the call's parse step, any other
    /// becomes [`Error::Api`] (see [`ApiRequest::error`] for `now`).
    ///
    /// # Errors
    ///
    /// [`Error::Api`] for a status the request does not expect, [`Error::Decode`] for a
    /// body that is not the call's answer.
    pub fn finish(self, answer: &Answer<'_>, now: Option<jiff::Timestamp>) -> Result<T> {
        if !self.request.expects(answer.status()) {
            return Err(Error::Api(self.request.error(answer, now)));
        }
        self.parse_at(answer, now)
    }

    /// Runs the parse step on `answer` without looking at its status: for a front-end
    /// that has already checked it with [`ApiRequest::expects`].
    ///
    /// # Errors
    ///
    /// [`Error::Decode`] for a body that is not the call's answer.
    pub fn parse(self, answer: &Answer<'_>) -> Result<T> {
        self.parse_at(answer, None)
    }

    /// As [`parse`](Self::parse), with the time a front-end read the answer at, for a
    /// parse step of [`new_at`](Self::new_at).
    pub(crate) fn parse_at(self, answer: &Answer<'_>, now: Option<jiff::Timestamp>) -> Result<T> {
        self.request.noted((self.parse)(answer, now))
    }

    /// Whether the call reads the body of a success.
    #[cfg(feature = "blocking")]
    pub(crate) fn request_mut(&mut self) -> &mut ApiRequest {
        &mut self.request
    }

    #[cfg(any(feature = "tokio", feature = "blocking"))]
    pub(crate) fn reads_answer(&self) -> bool {
        self.reads_answer
    }

    /// The request and the parse step apart, for a front-end that needs to keep the
    /// request after it has sent it.
    #[cfg(feature = "tokio")]
    pub(crate) fn into_parts(self) -> (ApiRequest, Parse<T>, Option<crate::report::ModelCheck>) {
        (self.request, self.parse, self.model)
    }
}

impl Call<()> {
    /// A call that needs only the status: for an endpoint whose success has no body, or
    /// one that says nothing.
    ///
    /// The body of a success is looked at only for a refusal, which some APIs send with a
    /// success status: a JSON object with an `errCode` that is not empty is
    /// [`Error::Api`](crate::Error::Api). Any other body is a success, whatever it is.
    ///
    /// If the body breaks off before one complete JSON value came, the call fails with
    /// [`Error::Transport`](crate::Error::Transport)
    /// ([`is_body`](crate::TransportError::is_body)): what is lost may be such a refusal. An
    /// empty body is a success.
    ///
    /// ```
    /// use monobank_core::{Answer, ApiRequest, Call, Headers, StatusCode};
    ///
    /// # fn main() -> monobank_core::Result<()> {
    /// let call = Call::empty(ApiRequest::delete("/x/{id}").param("id", "1"));
    /// let headers = Headers::new();
    /// call.finish(&Answer::new(StatusCode::OK, &headers, b"<deleted>"), None)?;
    /// # Ok(())
    /// # }
    /// ```
    pub fn empty(request: ApiRequest) -> Self {
        let refused = request.error_reader();
        Self::new_at(request, move |answer: &Answer<'_>, now| {
            if ApiError::is_refusal(answer.body(), false) {
                return Err(Error::Api(refused(answer, now)));
            }
            Ok(())
        })
        .reads_no_answer()
    }

    /// The same call for an endpoint whose success has no body, although its step looks at
    /// what comes, for a refusal
    /// ([`ApiError::is_refusal`](crate::ApiError::is_refusal)): any `errCode` in a body that
    /// broke off is then one too, as with [`empty`](Self::empty).
    #[doc(hidden)]
    pub fn reads_no_answer(mut self) -> Self {
        self.reads_answer = false;
        self
    }
}

impl<T: DeserializeOwned + 'static> Call<T> {
    /// A call whose answer is one JSON value. An empty body reads as JSON `null`, so
    /// `T = ()` or `Option<_>` fits answers without a body; [`serde::de::IgnoredAny`]
    /// accepts any answer.
    pub fn json(request: ApiRequest) -> Self {
        let (method, route) = (*request.method(), request.route());
        let mut call = Self::new(request, move |answer: &Answer<'_>| {
            decode_json(method, route, answer)
        });
        #[cfg(feature = "tokio")]
        {
            call.model = Some(crate::report::ModelCheck::of::<T>());
        }
        #[cfg(not(feature = "tokio"))]
        let _ = &mut call;
        call
    }
}

impl Call<Vec<u8>> {
    /// A call whose answer is the body as it came (a PDF).
    pub fn bytes(request: ApiRequest) -> Self {
        Self::new(request, |answer: &Answer<'_>| Ok(answer.body().to_vec()))
    }
}

/// Whether `body` is a JSON object of nothing but `errCode` and `errText`.
fn is_only_a_refusal(body: &[u8]) -> bool {
    serde_json::from_slice::<serde_json::Map<String, serde_json::Value>>(body)
        .is_ok_and(|map| map.keys().all(|key| key == "errCode" || key == "errText"))
}

/// Reads one JSON value from an answer to `method route`; an empty body is `null`. A
/// broken character of a text is U+FFFD, so it does not lose the whole answer.
pub(crate) fn decode_json<T: DeserializeOwned>(
    method: Method,
    route: &'static str,
    answer: &Answer<'_>,
) -> Result<T> {
    let raw = answer.body().trim_ascii();
    let json = if raw.is_empty() {
        b"null".as_slice()
    } else {
        raw
    };
    serde_json::from_slice(json)
        .or_else(|source| {
            // Only once it failed, so a good answer is read once.
            repaired_text(json)
                .and_then(|json| serde_json::from_slice(&json).ok())
                .ok_or(source)
        })
        .map_err(|source| {
            Error::Decode(DecodeError::new(
                method,
                route,
                answer.status(),
                source,
                answer.body(),
            ))
        })
}

/// `json` with U+FFFD for each byte sequence that is not UTF-8 and each escaped surrogate
/// without its pair, which `serde_json` refuses; `None` if it has neither.
fn repaired_text(json: &[u8]) -> Option<Vec<u8>> {
    const REPLACEMENT: &[u8] = b"\\ufffd";
    let text = String::from_utf8_lossy(json);
    let mut repaired = matches!(text, Cow::Owned(_));
    let mut rest = text.as_bytes();
    let mut out = Vec::with_capacity(rest.len());
    while let Some(at) = rest.iter().position(|b| *b == b'\\') {
        let (before, escape) = rest.split_at(at);
        out.extend_from_slice(before);
        let (length, lone) = match (escaped_unit(escape), escape.get(6..).and_then(escaped_unit)) {
            (Some(0xd800..=0xdbff), Some(0xdc00..=0xdfff)) => (12, false),
            (Some(0xd800..=0xdfff), _) => (6, true),
            // Another escape: with the character after the backslash, which may be one.
            _ => (2, false),
        };
        repaired |= lone;
        let (escape, after) = escape.split_at(length.min(escape.len()));
        out.extend_from_slice(if lone { REPLACEMENT } else { escape });
        rest = after;
    }
    out.extend_from_slice(rest);
    repaired.then_some(out)
}

/// The UTF-16 unit of the `\uXXXX` that `json` starts with.
fn escaped_unit(json: &[u8]) -> Option<u16> {
    let digits = json.strip_prefix(b"\\u")?.get(..4)?;
    if !digits.iter().all(u8::is_ascii_hexdigit) {
        return None;
    }
    u16::from_str_radix(core::str::from_utf8(digits).ok()?, 16).ok()
}

impl<T: DeserializeOwned + 'static> From<ApiRequest> for Call<T> {
    /// [`Call::json`].
    fn from(request: ApiRequest) -> Self {
        Self::json(request)
    }
}

/// Writes each endpoint of an API crate once, in two forms: a pure one in a `calls`
/// module that returns a [`Call`], and an `async` method of the client that runs it.
///
/// ```
/// use monobank_core::{ApiRequest, Call, Error, Result, endpoints};
///
/// #[derive(Debug, PartialEq, serde::Deserialize)]
/// pub struct Jar {
///     pub balance: i64,
/// }
///
/// pub struct Client;
///
/// impl Client {
///     /// The client's front-end: sends a call and reads its answer (here, a canned one).
///     async fn send<T>(&self, call: Call<T>) -> Result<T> {
///         let headers = monobank_core::Headers::new();
///         let answer = monobank_core::Answer::new(
///             monobank_core::StatusCode::OK,
///             &headers,
///             br#"{"balance":500}"#,
///         );
///         call.finish(&answer, None)
///     }
/// }
///
/// endpoints! {
///     /// The pure forms of the endpoints.
///     pub mod calls;
///     impl Client via send;
///
///     /// A jar. `GET /bank/jar/{id}`.
///     ///
///     /// # Errors
///     ///
///     /// An empty `id`, before anything is sent.
///     #[doc(alias = "/bank/jar/{id}")]
///     pub fn jar(&self, id: &str) -> Jar {
///         if id.is_empty() {
///             return Err(Error::from(monobank_core::InvalidRequest::new("the jar id is empty")));
///         }
///         ApiRequest::get("/bank/jar/{id}").param("id", id)
///     }
/// }
///
/// # fn main() -> Result<()> {
/// let call = calls::jar("abc")?;
/// assert_eq!(call.request().path()?, "/bank/jar/abc");
/// assert!(calls::jar("").is_err());
/// // The async form runs the same call: `Client.jar("abc").await` gives `Jar { balance: 500 }`.
/// let _future = Client.jar("abc");
/// # Ok(())
/// # }
/// ```
///
/// The list starts with the module the pure forms go into (`pub mod calls;`, with its
/// docs) and the client with the method that runs a call (`impl Client via send;`:
/// `async fn send<T>(&self, call: Call<T>) -> Result<T>`). Attributes before `impl`
/// (`#[cfg(feature = "tokio")]`) go onto the generated `impl` block. Then each
/// endpoint, written like a method:
///
/// - its docs (`///` lines), then, if a client must check something before the
///   arguments, `#[guard(method(args))]`, then `#[doc(alias = "<wire path>")]`, which is
///   required, then any other attributes, in this order. The guard is a client method
///   `fn method(&self, ..) -> Result<()>` that each client form calls first, so its
///   error comes before any from the body (a client that refuses a call outright says
///   so, not that an argument of the call is wrong); the pure form has no client and
///   leaves it out;
///
///   ```compile_fail
///   # use monobank_core::{ApiRequest, Call, Result, endpoints};
///   # pub struct Client;
///   # impl Client { async fn send<T>(&self, call: Call<T>) -> Result<T> { todo!() } }
///   # fn main() {}
///   endpoints! {
///       pub mod calls;
///       impl Client via send;
///
///       /// No alias: does not compile.
///       pub fn rates(&self) -> Vec<u8> {
///           ApiRequest::get("/bank/currency")
///       }
///   }
///   ```
///
/// - `pub` or `pub(crate)`: a private `fn` in the `calls` module would be out of the
///   client's reach;
/// - `&self` and arguments `name: Type` (no patterns, no generics of its own);
/// - the answer type `T`, not `Result<T>`;
/// - a body whose last expression is an [`ApiRequest`] (its answer is JSON, read with
///   [`Call::json`]) or a `Call<T>` (another parse step). `?` and `return Err(..)` in
///   the body reach the caller of either form, before anything is sent. The body must
///   not use `self`: the pure form has none.
///
/// The macro writes `calls::name(args) -> Result<Call<T>>` and
/// `async fn name(&self, args) -> Result<T>` on the client. Both carry the endpoint's
/// docs, alias and attributes, so a search for the wire path finds both, also in a
/// build without the async client; the pure form adds a "Sending" section that says it
/// sends nothing.
///
/// A second `impl` line after the first names the blocking client and its runner
/// (`impl blocking::Client via send;`: `fn send<T>(&self, call: Call<T>) -> Result<T>`,
/// usually the blocking transport's `execute_call`).
/// The macro then also writes `fn name(&self, args) -> Result<T>` on it, with the
/// endpoint's docs, alias and attributes and a "Blocking" section, built only with the
/// calling crate's `blocking` feature (`#[cfg(feature = "blocking")]` is the macro's;
/// the line takes no attributes of its own, and one there does not compile).
///
/// ```compile_fail
/// # use monobank_core::{ApiRequest, Call, Result, endpoints};
/// # pub struct Client;
/// # impl Client { async fn send<T>(&self, call: Call<T>) -> Result<T> { todo!() } }
/// # pub struct Blocking;
/// # impl Blocking { fn send<T>(&self, call: Call<T>) -> Result<T> { todo!() } }
/// # fn main() {}
/// endpoints! {
///     pub mod calls;
///     impl Client via send;
///     #[cfg(feature = "blocking")]
///     impl Blocking via send;
///
///     /// The rates.
///     #[doc(alias = "/bank/currency")]
///     pub fn rates(&self) -> Vec<u8> {
///         ApiRequest::get("/bank/currency")
///     }
/// }
/// ```
///
/// The same list without the attribute compiles:
///
/// ```
/// # use monobank_core::{ApiRequest, Call, Result, endpoints};
/// # pub struct Client;
/// # impl Client { async fn send<T>(&self, call: Call<T>) -> Result<T> { todo!() } }
/// # pub struct Blocking;
/// # impl Blocking { fn send<T>(&self, call: Call<T>) -> Result<T> { todo!() } }
/// # fn main() {}
/// endpoints! {
///     pub mod calls;
///     impl Client via send;
///     impl Blocking via send;
///
///     /// The rates.
///     #[doc(alias = "/bank/currency")]
///     pub fn rates(&self) -> Vec<u8> {
///         ApiRequest::get("/bank/currency")
///     }
/// }
/// ```
///
/// An endpoint's examples are copied into every form, so they must compile in each,
/// and in each build: an example that awaits the async client shows on the blocking
/// method too, where a build with `blocking` alone has no async client. Write them over
/// the pure form (`calls::name(..)?` and what it sends), or put the lines that need a
/// front-end behind hidden `# #[cfg(feature = "tokio")]` lines, which compile them to
/// nothing without it.
#[macro_export]
macro_rules! endpoints {
    // The blocking line with attributes: macro_rules could not tell them from the
    // first endpoint's docs, so they are refused with a message, not a parse error.
    (
        $(#[$mod_meta:meta])*
        $mod_vis:vis mod $calls:ident;
        $(#[$impl_meta:meta])*
        impl $client:ident via $exec:ident;
        $(#[$blocking_meta:meta])+
        impl $($rest:tt)*
    ) => {
        ::core::compile_error!(
            "the blocking `impl` line of `endpoints!` takes no attributes: the macro adds \
             `#[cfg(feature = \"blocking\")]` itself"
        );
    };
    // With a blocking client: the forms above, then the blocking one.
    (
        $(#[$mod_meta:meta])*
        $mod_vis:vis mod $calls:ident;
        $(#[$impl_meta:meta])*
        impl $client:ident via $exec:ident;
        impl $($blocking:ident)::+ via $blocking_exec:ident;
        $(
            $(#[doc = $doc:literal])*
            $(#[guard($check:ident($($check_arg:expr),* $(,)?))])?
            #[doc(alias = $alias:literal)]
            $(#[$meta:meta])*
            $vis:vis fn $name:ident(&self $(, $arg:ident : $ty:ty)* $(,)?) -> $ret:ty $body:block
        )*
    ) => {
        $crate::endpoints! {
            $(#[$mod_meta])*
            $mod_vis mod $calls;
            $(#[$impl_meta])*
            impl $client via $exec;
            $(
                $(#[doc = $doc])*
                $(#[guard($check($($check_arg),*))])?
                #[doc(alias = $alias)]
                $(#[$meta])*
                $vis fn $name(&self $(, $arg: $ty)*) -> $ret $body
            )*
        }

        // The calling crate's feature: every API crate has `blocking`.
        #[cfg(feature = "blocking")]
        impl $($blocking)::+ {
            $(
                $(#[doc = $doc])*
                #[doc = ""]
                #[doc = "# Blocking"]
                #[doc = ""]
                #[doc = concat!(
                    "The blocking form of `", stringify!($client), "::", stringify!($name),
                    "`: the same call, made on the calling thread, which waits for the ",
                    "answer (and for the retries and the rate limiter). Do not call it from ",
                    "an async task, where it would hold up the executor's thread: there, use ",
                    "the async form, or run this one in `tokio::task::spawn_blocking`."
                )]
                #[doc(alias = $alias)]
                $(#[$meta])*
                $vis fn $name(&self $(, $arg: $ty)*) -> $crate::Result<$ret> {
                    $(self.$check($($check_arg),*)?;)?
                    self.$blocking_exec($calls::$name($($arg),*)?)
                }
            )*
        }
    };
    (
        $(#[$mod_meta:meta])*
        $mod_vis:vis mod $calls:ident;
        $(#[$impl_meta:meta])*
        impl $client:ident via $exec:ident;
        $(
            $(#[doc = $doc:literal])*
            $(#[guard($check:ident($($check_arg:expr),* $(,)?))])?
            #[doc(alias = $alias:literal)]
            $(#[$meta:meta])*
            $vis:vis fn $name:ident(&self $(, $arg:ident : $ty:ty)* $(,)?) -> $ret:ty $body:block
        )*
    ) => {
        $(#[$mod_meta])*
        $mod_vis mod $calls {
            #[allow(unused_imports)]
            use super::*;

            $(
                $(#[doc = $doc])*
                #[doc = ""]
                #[doc = "# Sending"]
                #[doc = ""]
                // Plain text, not a link: the async method may be left out of the build.
                #[doc = concat!(
                    "This form builds the request and the step that reads its answer, ",
                    "and sends nothing; its errors are those found before sending (a ",
                    "refused argument). Run the [`Call`](", stringify!($crate), "::Call) ",
                    "with a front-end: `", stringify!($client), "::", stringify!($name),
                    "` is the async one, and a crate's blocking client, if it has one, ",
                    "has a method of the same name."
                )]
                #[doc(alias = $alias)]
                $(#[$meta])*
                $vis fn $name($($arg: $ty),*) -> $crate::Result<$crate::Call<$ret>> {
                    let call: $crate::Call<$ret> = ::core::convert::Into::into($body);
                    ::core::result::Result::Ok(call)
                }
            )*
        }

        $(#[$impl_meta])*
        impl $client {
            $(
                $(#[doc = $doc])*
                #[doc(alias = $alias)]
                $(#[$meta])*
                $vis async fn $name(&self $(, $arg: $ty)*) -> $crate::Result<$ret> {
                    $(self.$check($($check_arg),*)?;)?
                    self.$exec($calls::$name($($arg),*)?).await
                }
            )*
        }
    };
}

#[cfg(test)]
mod tests {
    use alloc::string::String;
    use alloc::vec;

    use serde::Deserialize;

    use super::*;
    use crate::request::RetryClass;
    use crate::wire::HeaderValue;

    #[derive(Debug, PartialEq, Deserialize)]
    struct Info {
        name: String,
    }

    fn answer<'a>(status: u16, headers: &'a Headers, body: &'a [u8]) -> Answer<'a> {
        Answer::new(StatusCode::from_u16(status).unwrap(), headers, body)
    }

    #[test]
    fn json_reads_the_expected_answer() {
        let h = Headers::new();
        let call: Call<Info> = Call::json(ApiRequest::get("/personal/client-info"));
        let info = call.finish(&answer(200, &h, br#"{"name":"A","extra":1}"#), None);
        assert_eq!(info.unwrap(), Info { name: "A".into() });
    }

    #[test]
    fn an_empty_body_is_null() {
        let h = Headers::new();
        for body in [&b""[..], b"  \r\n"] {
            let unit: Call<()> = Call::json(ApiRequest::post("/x"));
            assert!(unit.finish(&answer(200, &h, body), None).is_ok());
            let none: Call<Option<Info>> = Call::json(ApiRequest::post("/x"));
            assert_eq!(none.finish(&answer(200, &h, body), None).unwrap(), None);
        }
    }

    #[test]
    fn a_whole_refusal_in_a_success_is_an_api_error() {
        #[derive(Debug, Default, PartialEq, Deserialize)]
        struct Loose {
            name: Option<String>,
        }
        let h = Headers::new();
        let post = || ApiRequest::post("/x").changes_state("look for it");
        let both = r#"{"errCode":"NO","errText":"no"}"#;
        let more = r#"{"errCode":"NO","errText":"no","name":"A","id":"i1"}"#;

        let empty = |body: &str| {
            let call = Call::empty(post()).with_refusals();
            call.finish(&answer(200, &h, body.as_bytes()), None)
        };
        for body in [
            "",
            "{}",
            "ok",
            "[]",
            r#"{"errText":"no"}"#,
            r#"{"errCode":null}"#,
        ] {
            assert!(empty(body).is_ok(), "{body}");
        }
        for body in [both, more, r#"{"errCode":"NO","x":1}"#] {
            let Err(Error::Api(e)) = empty(body) else {
                panic!("{body}");
            };
            assert_eq!((e.code(), e.status()), (Some("NO"), StatusCode::OK));
            assert!(e.to_string().ends_with("; look for it"), "{e}");
        }

        // A model of optional fields would read a refusal as an answer without them.
        let loose = |body: &str| {
            let call: Call<Loose> = Call::json(ApiRequest::get("/x")).with_refusals();
            call.finish(&answer(200, &h, body.as_bytes()), None)
        };
        assert!(matches!(loose(both), Err(Error::Api(_))));
        assert_eq!(loose(more).unwrap().name.as_deref(), Some("A"));
        assert_eq!(loose("{}").unwrap(), Loose::default());

        // One that needs a field cannot read it; the id of what was made is kept.
        let strict = |body: &str| {
            let call: Call<Info> = Call::json(post()).with_decode_id("id").with_refusals();
            call.finish(&answer(200, &h, body.as_bytes()), None)
        };
        assert!(matches!(strict(both), Err(Error::Api(_))));
        assert_eq!(strict(more).unwrap().name, "A");
        assert!(matches!(strict("{}"), Err(Error::Decode(_))));
        let made = r#"{"id":"i1","errCode":"NO","errText":"no"}"#;
        assert!(matches!(strict(made), Err(Error::Decode(e)) if e.id() == Some("i1")));
    }

    fn name_in(body: &[u8]) -> Result<String> {
        let call: Call<Info> = Call::json(ApiRequest::get("/x"));
        call.finish(&answer(200, &Headers::new(), body), None)
            .map(|info| info.name)
    }

    // Issue #453: one broken character of a text (a description cut in the middle, say)
    // must not lose the whole answer.
    #[test]
    fn a_broken_character_becomes_the_replacement_character() {
        let bodies: [(&[u8], &str); 8] = [
            (b"{\"name\":\"a\xffb\"}", "a\u{fffd}b"),
            (b"{\"name\":\"\xd0\"}", "\u{fffd}"),
            (br#"{"name":"a\ud83db"}"#, "a\u{fffd}b"),
            (br#"{"name":"\uDE00"}"#, "\u{fffd}"),
            (br#"{"name":"\ud83d\ud83d\ude00"}"#, "\u{fffd}\u{1f600}"),
            (br#"{"name":"\ud83d\n"}"#, "\u{fffd}\n"),
            // An escaped backslash before `ud83d` is no surrogate.
            (b"{\"name\":\"\\\\ud83d\xff\"}", "\\ud83d\u{fffd}"),
            // The key of another field.
            (b"{\"\xff\":1,\"name\":\"a\"}", "a"),
        ];
        for (body, name) in bodies {
            let shown = String::from_utf8_lossy(body);
            assert_eq!(name_in(body).unwrap(), name, "{shown}");
        }
    }

    #[test]
    fn a_body_that_is_broken_otherwise_stays_an_error() {
        for body in [
            &b"{\"name\":\"\xff"[..],
            b"\xff",
            br#"{"name":"\ud8"}"#,
            br#"{"name":"\"#,
        ] {
            let Err(Error::Decode(e)) = name_in(body) else {
                panic!("{}", String::from_utf8_lossy(body));
            };
            assert_eq!(e.body(), String::from_utf8_lossy(body));
        }
    }

    #[test]
    fn a_body_of_another_shape_is_a_decode_error() {
        let h = Headers::new();
        let call: Call<Info> = Call::json(ApiRequest::get("/personal/client-info"));
        let err = call
            .finish(&answer(200, &h, br#"{"nom":"A"}"#), None)
            .unwrap_err();
        let Error::Decode(e) = err else {
            panic!("{err:?}");
        };
        assert_eq!(e.route(), "/personal/client-info");
        assert_eq!(e.status(), StatusCode::OK);
        assert_eq!(*e.method(), Method::GET);
        assert_eq!(e.body(), r#"{"nom":"A"}"#);
    }

    /// The error text of `request` answered with `status` and a body of another shape.
    fn told(request: ApiRequest, status: u16) -> alloc::string::String {
        let h = Headers::new();
        let call: Call<Info> = Call::json(request);
        let error = call
            .finish(&answer(status, &h, br#"{"nom":"A"}"#), None)
            .unwrap_err();
        alloc::format!("{error}")
    }

    #[test]
    fn a_change_left_unknown_says_so() {
        const DONE: &str = "may have been done";
        // Unmarked: every class but `Safe`. Marked: a `Safe` one too.
        let writes = [
            ApiRequest::post("/x"),
            ApiRequest::delete("/x"),
            ApiRequest::delete("/x")
                .retry(RetryClass::Safe)
                .changes_state(None),
        ];
        let reads = [
            ApiRequest::get("/x"),
            ApiRequest::post("/x").retry(RetryClass::Safe),
        ];
        // 200 does not decode; 201 is a success not expected.
        for status in [200, 201, 408, 429, 500, 503] {
            for write in &writes {
                assert!(told(write.clone(), status).contains(DONE), "{status}");
            }
            for read in &reads {
                assert!(!told(read.clone(), status).contains(DONE), "{status}");
            }
        }
        for status in [400, 401, 403, 404, 409] {
            for write in &writes {
                assert!(!told(write.clone(), status).contains(DONE), "{status}");
            }
        }
    }

    #[test]
    fn the_words_are_the_calls_own_or_fit_its_key() {
        let keyed = ApiRequest::post("/x").idempotency_key("abc".parse().unwrap());
        for status in [200, 502] {
            let text = told(keyed.clone(), status);
            assert!(text.contains("same idempotency key"), "{text}");
            let own = told(ApiRequest::post("/x").changes_state("ask for it"), status);
            assert!(own.ends_with("; ask for it"), "{own}");
            assert!(!own.contains("may have been done"), "{own}");
        }
    }

    #[test]
    fn an_unexpected_status_is_an_api_error() {
        let mut h = Headers::new();
        h.insert("retry-after", "7");
        let call: Call<Info> = Call::json(
            ApiRequest::get("/x/{id}")
                .param("id", "42")
                .expect(&[StatusCode::CREATED]),
        );
        let err = call
            .finish(&answer(200, &h, br#"{"errorDescription":"no"}"#), None)
            .unwrap_err();
        let Error::Api(e) = err else {
            panic!("{err:?}");
        };
        assert_eq!(e.status(), StatusCode::OK);
        assert_eq!(e.description(), Some("no"));
        assert_eq!(e.path(), "/x/42");
        assert_eq!(e.route(), "/x/{id}");
        assert_eq!(e.retry_after(), Some(core::time::Duration::from_secs(7)));
    }

    // The bank says with a 200 that it refused; the same check as for a body that broke off.
    #[test]
    fn a_whole_refusal_fails_a_call_that_reads_no_answer() {
        let h = Headers::new();
        let finish = |body: &str| {
            let call = Call::empty(ApiRequest::post("/x/{id}").param("id", "secret-id"));
            call.finish(&answer(200, &h, body.as_bytes()), None)
        };
        for body in [
            r#"{"errCode":"X","errText":"no"}"#,
            r#"{"errCode":"X"}"#,
            r#"{"errCode":1001,"status":"ok"}"#,
        ] {
            let error = finish(body).unwrap_err();
            let api = error
                .api_error()
                .unwrap_or_else(|| panic!("{body}: {error:?}"));
            assert_eq!(api.status(), 200);
            assert!(matches!(api.code(), Some("X" | "1001")), "{api:?}");
            let text = alloc::format!("{error}");
            assert!(text.contains("may have been done"), "{text}");
        }
        for body in [
            "",
            "{}",
            "<html>ok</html>",
            "ok",
            "null",
            r#"{"status":"ok"}"#,
            r#"{"errCode":null}"#,
            r#"{"errCode":"","errText":""}"#,
        ] {
            assert!(finish(body).is_ok(), "{body}");
        }
    }

    #[test]
    fn parse_skips_the_status_check() {
        let h = Headers::new();
        let call: Call<Info> = Call::json(ApiRequest::get("/x"));
        assert_eq!(
            call.parse(&answer(404, &h, br#"{"name":"B"}"#)).unwrap(),
            Info { name: "B".into() }
        );
    }

    #[test]
    fn new_at_gives_the_step_the_time_of_finish() {
        let h = Headers::new();
        let at = jiff::Timestamp::from_second(1_800_000_000).unwrap();
        let call = || Call::new_at(ApiRequest::get("/x"), |_: &Answer<'_>, now| Ok(now));
        assert_eq!(
            call().finish(&answer(200, &h, b""), Some(at)).unwrap(),
            Some(at)
        );
        assert_eq!(call().finish(&answer(200, &h, b""), None).unwrap(), None);
        // Through `map`, and without `finish`'s time.
        let mapped = call().map(|now| now.map(jiff::Timestamp::as_second));
        assert_eq!(
            mapped.finish(&answer(200, &h, b""), Some(at)).unwrap(),
            Some(1_800_000_000)
        );
        assert_eq!(call().parse(&answer(200, &h, b"")).unwrap(), None);
    }

    #[test]
    fn map_and_and_then() {
        let h = Headers::new();
        let call: Call<Vec<Info>> = Call::json(ApiRequest::get("/x"));
        let first = call.map(|v| v.into_iter().next());
        let got = first.finish(&answer(200, &h, br#"[{"name":"C"}]"#), None);
        assert_eq!(got.unwrap(), Some(Info { name: "C".into() }));
        let refuse: Call<Info> = Call::json(ApiRequest::get("/x"));
        let refuse = refuse.and_then(|_| -> Result<u8> { Err(Error::invalid("no")) });
        assert!(matches!(
            refuse.finish(&answer(200, &h, br#"{"name":"C"}"#), None),
            Err(Error::InvalidRequest(_))
        ));
    }

    #[test]
    fn map_with_headers_gets_the_headers_of_a_read_answer_only() {
        let mut h = Headers::new();
        h.append("x-left", "1");
        h.append("x-left", "2");
        let call = || {
            Call::<Info>::json(ApiRequest::get("/x")).map_with_headers(|info, headers| {
                let left: Vec<String> = headers
                    .get_all("X-Left")
                    .map(|value| value.to_str().unwrap().into())
                    .collect();
                (info.name, left)
            })
        };
        #[cfg(feature = "tokio")]
        assert!(call().model.is_some(), "the report check is kept");
        let body = br#"{"name":"D"}"#;
        assert_eq!(
            call().finish(&answer(200, &h, body), None).unwrap(),
            ("D".into(), vec!["1".into(), "2".into()])
        );
        // The step is not reached: an unexpected status, a body of another shape.
        let reached = || {
            Call::<Info>::json(ApiRequest::get("/x"))
                .map_with_headers(|_, _| -> u8 { panic!("the step ran on a failed answer") })
        };
        assert!(matches!(
            reached().finish(&answer(429, &h, body), None),
            Err(Error::Api(_))
        ));
        assert!(matches!(
            reached().finish(&answer(200, &h, b"[]"), None),
            Err(Error::Decode(_))
        ));
    }

    #[test]
    fn bytes_and_custom_steps() {
        let mut h = Headers::new();
        h.insert("x-total", HeaderValue::from(3u64));
        let pdf = Call::bytes(ApiRequest::get("/doc"));
        assert_eq!(
            pdf.finish(&answer(200, &h, b"%PDF"), None).unwrap(),
            vec![b'%', b'P', b'D', b'F']
        );
        let total = Call::new(ApiRequest::get("/x"), |a: &Answer<'_>| {
            a.headers()
                .get_str("x-total")
                .and_then(|v| v.parse::<u32>().ok())
                .ok_or_else(|| Error::invalid("no total"))
        });
        assert_eq!(total.finish(&answer(200, &h, b""), None).unwrap(), 3);
    }

    #[test]
    fn a_request_converts_into_a_json_call() {
        let h = Headers::new();
        let call: Call<Info> = ApiRequest::get("/x").into();
        assert_eq!(call.request().route(), "/x");
        assert!(
            call.finish(&answer(200, &h, br#"{"name":"D"}"#), None)
                .is_ok()
        );
    }

    #[test]
    fn debug_shows_the_call_only() {
        let call: Call<Info> = Call::json(ApiRequest::get("/x/{id}").param("id", "secret-id"));
        let debug = alloc::format!("{call:?}");
        assert!(
            debug.contains("/x/{id}") && !debug.contains("secret-id"),
            "{debug}"
        );
        let h = Headers::new();
        let debug = alloc::format!("{:?}", answer(200, &h, b"{\"iban\":\"UA21\"}"));
        assert!(!debug.contains("UA21"), "{debug}");
    }
}
