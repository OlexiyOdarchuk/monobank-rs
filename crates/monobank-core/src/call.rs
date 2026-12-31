//! A call without I/O: the request to send and how to read the answer.

use alloc::borrow::Cow;
use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;
use core::marker::PhantomData;

use serde::de::value::MapAccessDeserializer;
use serde::de::{DeserializeOwned, MapAccess, Visitor};
use serde::{Deserialize, Deserializer};

use crate::error::{ApiError, DecodeError, Error, Result};
use crate::id::is_same_id;
use crate::request::{ApiRequest, Repeat404, RetryClass};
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
/// front-end sends [`request`](Self::request) (with the credentials that the crate's
/// `calls` module names), repeats it as the [`RetryPolicy`](crate::RetryPolicy) decides,
/// and hands the last answer to [`finish`](Self::finish), or to
/// [`finish_repeated`](Self::finish_repeated) if an earlier attempt may have reached the
/// bank.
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
    /// Whether an answer with data may have an `errCode` too
    /// ([`with_code_in_data`](Call::with_code_in_data)). If not, any `errCode` in a success is
    /// a refusal ([`ApiError::is_refusal`](crate::ApiError::is_refusal)).
    #[cfg_attr(not(any(feature = "tokio", feature = "blocking")), allow(dead_code))]
    data_beside_code: bool,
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
            data_beside_code: false,
            #[cfg(feature = "tokio")]
            model: None,
        }
    }

    /// The same call, whose answer may have an `errCode` of its own beside its data: an
    /// acquiring invoice says so why its payment failed.
    ///
    /// It is about `errCode` alone: an `errorCode` or `errorDescription` that is not empty
    /// refuses any call. Without this any `errCode` that is not empty makes a success the bank's refusal
    /// ([`Error::Api`]), whatever stands beside it: a model whose fields may all be missing
    /// would read `{"errCode": ..., "message": ...}` as an empty answer. With it the refusal
    /// is one that has no data beside the code, or that the call cannot read, so the model
    /// must require a field no refusal has, and have one for the code. Only for an answer that
    /// explains its data by the code: a call that makes something does not need this to keep
    /// the id, which is in the refusal ([`ApiError::id`](crate::ApiError::id)).
    pub fn with_code_in_data(mut self) -> Self {
        self.data_beside_code = true;
        self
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
            data_beside_code: self.data_beside_code,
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
            data_beside_code: self.data_beside_code,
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
            data_beside_code: self.data_beside_code,
            #[cfg(feature = "tokio")]
            model: self.model,
        }
    }

    /// The same call whose errors name the bank's id of what the call made: `field` of the
    /// answer's top level, or of an object there (`result.keyId`). It is in the
    /// [`Error::Decode`] of an answer that cannot be read and in the [`Error::Api`] of a
    /// success that is a refusal (`errCode`) or has a status the call does not expect
    /// ([`DecodeError::id`](crate::DecodeError::id), [`ApiError::id`](crate::ApiError::id)).
    /// The errors' texts show it, so never name a field whose value opens an access.
    #[doc(hidden)]
    pub fn with_answer_id(self, field: &'static str) -> Self
    where
        T: 'static,
    {
        let parse = self.parse;
        let mut request = self.request;
        request.answer_id = Some(field);
        Call {
            request,
            parse: Box::new(move |answer: &Answer<'_>, now| {
                parse(answer, now).map_err(|error| match error {
                    Error::Decode(error) => Error::Decode(error.with_id_from(field, answer.body())),
                    other => other,
                })
            }),
            data_beside_code: self.data_beside_code,
            #[cfg(feature = "tokio")]
            model: self.model,
        }
    }

    /// The same call, whose expected answer with `value` in `field` of its top level says that
    /// the bank did nothing: a refusal that says so does not tell the caller that the action
    /// may have been done.
    #[doc(hidden)]
    pub fn with_nothing_done(mut self, field: &'static str, value: &'static str) -> Self {
        self.request.nothing_done = Some((field, value));
        self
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

    /// As [`finish`](Self::finish), for the answer to a **repeat** of the request after an
    /// attempt that may have reached the bank. The clients read such an answer in the same
    /// way.
    ///
    /// Call it once an earlier attempt of this call ended in a lost or broken answer, a
    /// timeout after sending, or any status but a 4xx other than 408 (a 5xx, then). If each
    /// of them was a 429 or a connection that was never made, call `finish`. The difference:
    ///
    /// - A `DELETE` of one object that the SDK repeats (a consent, a payment, a payslip
    ///   import): a 404 with no body or a JSON object means that the earlier attempt deleted
    ///   it, so it is a success. `finish` says 404.
    /// - Any other refusal of a call that changes something, and a 404 for a list, stays
    ///   the error with that status, and its text says that the earlier attempt may have
    ///   been carried out ([`Error::may_have_been_done`] is true).
    /// - The rest reads as in `finish`.
    ///
    /// ```
    /// use monobank_core::{Answer, ApiRequest, Call, Headers, IdempotencyKey, StatusCode};
    ///
    /// # fn main() {
    /// let key = IdempotencyKey::from_random_bytes([7; 16]);
    /// let call = Call::empty(ApiRequest::post("/pay").idempotency_key(key));
    /// // The first attempt timed out; this is the answer to the second.
    /// let headers = Headers::new();
    /// let answer = Answer::new(StatusCode::BAD_REQUEST, &headers, b"");
    /// let error = call.finish_repeated(&answer, None).unwrap_err();
    /// assert!(error.may_have_been_done());
    /// # }
    /// ```
    ///
    /// # Errors
    ///
    /// As [`finish`](Self::finish), but for that 404.
    pub fn finish_repeated(self, answer: &Answer<'_>, now: Option<jiff::Timestamp>) -> Result<T> {
        if self.request.expects(answer.status()) {
            return self.parse_at(answer, now);
        }
        let error = || self.request.error(answer, now);
        let whole = answer.body().len() <= self.request.read_limit(answer.status());
        match after_repeat(&self.request, answer.status(), answer.body(), whole) {
            Some(Repeated::Gone) => self.parse_at(answer, now),
            Some(Repeated::LeftOpen(note)) => Err(Error::Api(error().left_open(note))),
            None => Err(Error::Api(error())),
        }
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
        read_answer(
            &self.request,
            self.data_beside_code,
            self.parse,
            answer,
            now,
        )
    }

    /// For what a front-end sets on every request.
    #[cfg(feature = "blocking")]
    pub(crate) fn request_mut(&mut self) -> &mut ApiRequest {
        &mut self.request
    }

    /// Whether an answer with data may have an `errCode` too.
    #[cfg(any(feature = "tokio", feature = "blocking"))]
    pub(crate) fn data_beside_code(&self) -> bool {
        self.data_beside_code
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
    /// A body that is empty or one whole JSON value is a success, unless the value is a
    /// refusal, which some APIs send with a success status: a JSON object with an `errCode`,
    /// `errorCode` or `errorDescription` that is not empty is
    /// [`Error::Api`](crate::Error::Api). Anything else (a page, plain text) is not the bank's
    /// answer: [`Error::Decode`](crate::Error::Decode), whose
    /// [`may_have_been_done`](crate::Error::may_have_been_done) is true for a call that
    /// changes something.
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
    /// call.finish(&Answer::new(StatusCode::OK, &headers, b""), None)?;
    ///
    /// let call = Call::empty(ApiRequest::delete("/x/{id}").param("id", "1"));
    /// let page = Answer::new(StatusCode::OK, &headers, b"<deleted>");
    /// assert!(call.finish(&page, None).unwrap_err().may_have_been_done());
    /// # Ok(())
    /// # }
    /// ```
    pub fn empty(request: ApiRequest) -> Self {
        let (method, route) = (*request.method(), request.route());
        Self::new(request, move |answer: &Answer<'_>| {
            decode_json::<serde::de::IgnoredAny>(method, route, answer).map(|_| ())
        })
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

/// `T` read from a JSON object only: a derived struct would be read from an array too,
/// field by field.
#[doc(hidden)]
#[derive(Debug)]
pub struct Object<T>(pub T);

impl<'de, T: Deserialize<'de>> Deserialize<'de> for Object<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> core::result::Result<Self, D::Error> {
        struct ObjectVisitor<T>(PhantomData<T>);

        impl<'de, T: Deserialize<'de>> Visitor<'de> for ObjectVisitor<T> {
            type Value = Object<T>;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("an object")
            }

            fn visit_map<A: MapAccess<'de>>(
                self,
                map: A,
            ) -> core::result::Result<Self::Value, A::Error> {
                T::deserialize(MapAccessDeserializer::new(map)).map(Object)
            }
        }

        deserializer.deserialize_map(ObjectVisitor(PhantomData))
    }
}

impl<T: DeserializeOwned + 'static> Call<T> {
    /// [`json`](Self::json) of a call about the id `asked`, whose answer names it too
    /// (`id`): an answer about another one says nothing of what was asked, so it is a decode
    /// error. `what` says what the answer is then ("the state of another order").
    #[doc(hidden)]
    pub fn json_about(
        request: ApiRequest,
        asked: &str,
        id: fn(&T) -> &str,
        what: &'static str,
    ) -> Self {
        let (method, route, asked) = (*request.method(), request.route(), String::from(asked));
        Self::new(request, move |answer: &Answer<'_>| {
            let Object(read) = decode_json::<Object<T>>(method, route, answer)?;
            if is_same_id(&asked, id(&read)) {
                return Ok(read);
            }
            Err(Error::Decode(DecodeError::new(
                method,
                route,
                answer.status(),
                serde::de::Error::custom(what),
                answer.body(),
            )))
        })
        .with_model_on::<T>(StatusCode::OK)
    }
}

impl Call<Vec<u8>> {
    /// A call whose answer is the body as it came (a PDF). A JSON object with an `errCode`,
    /// `errorCode` or `errorDescription` that is not empty is no document but the bank's refusal: [`Error::Api`].
    pub fn bytes(request: ApiRequest) -> Self {
        Self::new(request, |answer: &Answer<'_>| Ok(answer.body().to_vec()))
    }
}

/// What an answer to a repeat says when an earlier attempt may have reached the bank.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Repeated {
    /// The earlier attempt did what was asked: success.
    Gone,
    /// The answer stays the error it is, and says this of the earlier attempt.
    LeftOpen(&'static str),
}

/// The meaning of an answer with `status` to a repeat of `request`, given that an earlier
/// attempt may have reached the bank; `None` if that changes nothing. For a request whose crate
/// said what that means ([`ApiRequest::gone_if_repeated`],
/// [`ApiRequest::unknown_if_repeated`]): a 404 with an empty body or a JSON object says the
/// object of a single delete is gone; any other 404 may come from a gateway, and any other 4xx
/// may only mean that the earlier attempt worked, so the error says so. A 4xx to a call with an
/// idempotency key says so too: a caller who reads it as a clean refusal could pay again with a
/// new key. So does a 4xx to any other change, in the call's words, and any other status that
/// is neither a success nor a 5xx (a 3xx). `whole` is `false` for a body cut or lost.
pub(crate) fn after_repeat(
    request: &ApiRequest,
    status: StatusCode,
    body: &[u8],
    whole: bool,
) -> Option<Repeated> {
    // Neither a redirect, which is not followed, nor a status that HTTP does not have as a
    // last answer (101, 600) says anything of the earlier attempt either.
    let refused = !status.is_success() && !status.is_server_error();
    let note = if status == StatusCode::NOT_FOUND
        && let Some(meaning) = request.repeat_404
    {
        // A gateway may answer `null` or `"Not Found"`, so only an object is the bank's.
        let text = without_bom(body).trim_ascii();
        let object = text.starts_with(b"{") && is_complete_json(body);
        let banks = whole && (text.is_empty() || object);
        match meaning {
            Repeat404::Gone if banks => return Some(Repeated::Gone),
            Repeat404::Gone => {
                "an earlier attempt may have been carried out, so the outcome is unknown: \
                 read the state before you try again"
            }
            Repeat404::Unknown(note) => note,
        }
    } else if refused && matches!(request.retry, RetryClass::Idempotent(_)) {
        "an earlier attempt may have been carried out: repeat it only with the same \
         idempotency key"
    } else if refused && request.repeat_404.is_some() {
        "an earlier attempt may have been carried out: read the state before you try again"
    } else if refused {
        request.unknown_note()?
    } else {
        return None;
    };
    Some(Repeated::LeftOpen(note))
}

/// Whether `body` is one JSON value that shows its own end. A number does not (`12` may be
/// the start of `123`), so only an object, an array or a string counts.
pub(crate) fn is_complete_json(body: &[u8]) -> bool {
    matches!(
        without_bom(body).trim_ascii_start().first(),
        Some(b'{' | b'[' | b'"')
    ) && read_json::<serde::de::IgnoredAny>(body).is_ok()
}

/// Reads the answer to `request` with `parse`, a call's step, unless the body is the bank's
/// refusal sent with a success status ([`ApiError::is_refusal`]). A model that cannot read a
/// body with an `errCode` says less than the refusal does, so that is the error then too,
/// unless the decode error names what the call made ([`DecodeError::id`]).
pub(crate) fn read_answer<T>(
    request: &ApiRequest,
    data_beside_code: bool,
    parse: impl FnOnce(&Answer<'_>, Option<jiff::Timestamp>) -> Result<T>,
    answer: &Answer<'_>,
    now: Option<jiff::Timestamp>,
) -> Result<T> {
    let refusal = || Err(Error::Api(request.error(answer, now)));
    // A repeated delete's 404 is read as a success: it says so in the words of an error.
    if request.expects(answer.status())
        && ApiError::is_refusal(answer.status(), answer.body(), data_beside_code)
    {
        return refusal();
    }
    match request.noted(parse(answer, now)) {
        Err(Error::Decode(error))
            if error.id().is_none()
                && ApiError::is_refusal(answer.status(), answer.body(), false) =>
        {
            refusal()
        }
        read => read,
    }
}

/// Reads one JSON value from an answer to `method route`; an empty body is `null`. A
/// broken character of a text is U+FFFD, so it does not lose the whole answer.
#[doc(hidden)]
pub fn decode_json<T: DeserializeOwned>(
    method: Method,
    route: &'static str,
    answer: &Answer<'_>,
) -> Result<T> {
    let raw = without_bom(answer.body()).trim_ascii();
    let json = if raw.is_empty() {
        b"null".as_slice()
    } else {
        raw
    };
    parse_json(json).map_err(|source| {
        Error::Decode(DecodeError::new(
            method,
            route,
            answer.status(),
            source,
            answer.body(),
        ))
    })
}

/// Reads one JSON value of an answer, with U+FFFD for each broken character of a text.
/// Everything that reads the bank's JSON goes through here, the checks that only look at
/// it too (a refusal, an error's message): else one broken character would hide from a
/// check what the call then reads. One byte order mark at the start is skipped. Not for a
/// webhook's body: that is signed as it came, and a mark there means that it is no JSON.
#[doc(hidden)]
pub fn read_json<T: DeserializeOwned>(json: &[u8]) -> serde_json::Result<T> {
    parse_json(without_bom(json))
}

/// The body of an answer without the UTF-8 byte order mark it may start with (one).
#[doc(hidden)]
#[must_use]
pub fn without_bom(body: &[u8]) -> &[u8] {
    body.strip_prefix(b"\xef\xbb\xbf").unwrap_or(body)
}

fn parse_json<T: DeserializeOwned>(json: &[u8]) -> serde_json::Result<T> {
    serde_json::from_slice(json).or_else(|source| {
        // Only once it failed, so a good answer is read once.
        repaired_text(json)
            .and_then(|json| serde_json::from_slice(&json).ok())
            .ok_or(source)
    })
}

/// What the start of an answer that broke off says: its whole values, at the top and one
/// object deep, as if the answer had ended there. A text, a list or an object counts once it
/// is closed; a number, `true`, `false` or `null` only with a comma after it, as more of it may
/// have been lost. A body that is whole is read as it is; `None` if nothing can be read.
pub(crate) fn read_start(body: &[u8]) -> Option<serde_json::Value> {
    let body = without_bom(body);
    if let Ok(value) = parse_json(body) {
        return Some(value);
    }
    // The end of the last whole value, and what closes the containers it is in.
    let mut end = None;
    let mut open: Vec<u8> = Vec::new();
    let mut is_value = false;
    let mut in_text = false;
    let mut escaped = false;
    for (at, byte) in body.iter().enumerate() {
        if in_text {
            match byte {
                _ if escaped => escaped = false,
                b'\\' => escaped = true,
                b'"' => {
                    in_text = false;
                    if is_value && open.len() <= 2 {
                        end = Some((at + 1, open.clone()));
                    }
                }
                _ => {}
            }
            continue;
        }
        match byte {
            b'"' => in_text = true,
            b':' => is_value = true,
            b',' => {
                if open.len() <= 2 {
                    end = Some((at, open.clone()));
                }
                is_value = open.last() == Some(&b']');
            }
            b'{' | b'[' => {
                open.push(if *byte == b'{' { b'}' } else { b']' });
                is_value = *byte == b'[';
                if open.len() <= 2 {
                    end = Some((at + 1, open.clone()));
                }
            }
            b'}' | b']' => {
                if open.pop() != Some(*byte) {
                    return None;
                }
                if open.len() <= 2 {
                    end = Some((at + 1, open.clone()));
                }
            }
            _ => {}
        }
    }
    let (end, open) = end?;
    let mut start = body.get(..end)?.to_vec();
    start.extend(open.iter().rev());
    parse_json(&start).ok()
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
        for status in [200, 201, 408, 500, 503] {
            for write in &writes {
                assert!(told(write.clone(), status).contains(DONE), "{status}");
            }
            for read in &reads {
                assert!(!told(read.clone(), status).contains(DONE), "{status}");
            }
        }
        // A 429 is a refusal too: the bank did not carry the request out.
        for status in [400, 401, 403, 404, 409, 429] {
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
            r#"{"errCode":"X","errText":"\ud83d"}"#,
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
            " \n",
            "{}",
            "null",
            "true",
            "[1]",
            r#""ok""#,
            r#"{"status":"ok"}"#,
            r#"{"errCode":null}"#,
            r#"{"errCode":"","errText":""}"#,
        ] {
            assert!(finish(body).is_ok(), "{body}");
        }
        // Not the bank's answer, so it says nothing of the action.
        for body in [
            "<html>ok</html>",
            "ok",
            "<deleted>",
            "{} {}",
            r#"{"status":"#,
        ] {
            let error = finish(body).unwrap_err();
            assert!(matches!(error, Error::Decode(_)), "{body}: {error:?}");
            assert!(error.may_have_been_done(), "{body}");
            assert!(error.to_string().contains(" may "), "{error}");
        }
    }

    // What a body that broke off still says: its whole values, down to one object deep.
    #[test]
    fn the_start_of_an_answer_has_its_whole_values() {
        for (body, start) in [
            (r#"{"id":"k1""#, r#"{"id":"k1"}"#),
            (r#"{"id":"k1","na"#, r#"{"id":"k1"}"#),
            (r#"{"id":"k1","name""#, r#"{"id":"k1"}"#),
            (r#"{"id":"k1","name":"P"#, r#"{"id":"k1"}"#),
            (r#"{"id":"k"#, "{}"),
            (r#"{"id":"k\""#, "{}"),
            (r#"{"id":"k\\""#, r#"{"id":"k\\"}"#),
            // More digits may have followed.
            (r#"{"id":12"#, "{}"),
            (r#"{"id":12 "#, "{}"),
            (r#"{"id":12,"#, r#"{"id":12}"#),
            (r#"{"a":true"#, "{}"),
            (r#"{"a":null,"b":false"#, r#"{"a":null}"#),
            (r#"{"a":[1,2],"id":"#, r#"{"a":[1,2]}"#),
            (r#"{"a":{"b":{"c":1}}"#, r#"{"a":{"b":{"c":1}}}"#),
            (r#"{"result":{"keyId":"k1""#, r#"{"result":{"keyId":"k1"}}"#),
            (
                r#"{"result":{"keyId":"k1","x":5"#,
                r#"{"result":{"keyId":"k1"}}"#,
            ),
            (r#"{"a":"},{","id":"1""#, r#"{"a":"},{","id":"1"}"#),
            // Whole already.
            (r#" {"id":12} "#, r#"{"id":12}"#),
        ] {
            let start: serde_json::Value = serde_json::from_str(start).unwrap();
            assert_eq!(read_start(body.as_bytes()), Some(start), "{body}");
        }
        for nothing in [
            "",
            "<html",
            "\"a",
            r#"{"a" "b","#,
            r#"{"a":nope,"b":"#,
            "}{",
        ] {
            assert_eq!(read_start(nothing.as_bytes()), None, "{nothing}");
        }
        let deep = "[".repeat(100_000);
        read_start(deep.as_bytes());
        read_start(format!(r#"{{"id":"1","a":{deep}"#).as_bytes());
    }

    // An `errCode` is the bank's refusal whatever the model. For a call whose data may have
    // one it is if nothing else stands there, or if the model cannot read the answer.
    #[test]
    fn a_whole_refusal_in_place_of_an_answer_is_an_api_error() {
        #[derive(Debug, Default, PartialEq, Deserialize)]
        struct Loose {
            name: Option<String>,
            #[serde(default)]
            list: Vec<Info>,
        }
        let h = Headers::new();
        let requests = || [ApiRequest::get("/x"), ApiRequest::post("/x")];
        for request in requests() {
            let loose = |body: &str| {
                let call = Call::<Loose>::json(request.clone()).with_code_in_data();
                call.finish(&answer(200, &h, body.as_bytes()), None)
            };
            let strict = |body: &str| {
                let call = Call::<Info>::json(request.clone()).with_code_in_data();
                call.finish(&answer(200, &h, body.as_bytes()), None)
            };
            let rows = |body: &str| {
                let call = Call::<Loose>::json(request.clone())
                    .with_code_in_data()
                    .map(|loose| loose.list);
                call.finish(&answer(200, &h, body.as_bytes()), None)
            };
            let bytes = |body: &str| {
                Call::bytes(request.clone()).finish(&answer(200, &h, body.as_bytes()), None)
            };
            for body in [
                r#"{"errCode":"X","errText":"no"}"#,
                r#"{"errCode":1001}"#,
                r#"{"errCode":"X","errText":"no","traceId":"t","name":null}"#,
                r#"{"errCode":"X","list":[]}"#,
            ] {
                let refused = |error: Error| {
                    let api = error.api_error().unwrap_or_else(|| panic!("{error:?}"));
                    assert_eq!(api.status(), 200);
                    assert!(matches!(api.code(), Some("X" | "1001")), "{body}");
                };
                refused(loose(body).unwrap_err());
                refused(strict(body).unwrap_err());
                refused(rows(body).unwrap_err());
                refused(bytes(body).unwrap_err());
            }
            // Other keys hold something: the model reads it.
            let own = r#"{"errCode":"59","errText":"declined","name":"A"}"#;
            assert_eq!(loose(own).unwrap().name.as_deref(), Some("A"));
            assert_eq!(strict(own).unwrap().name, "A");
            let listed = r#"{"errCode":"59","list":[{"name":"A"}]}"#;
            assert_eq!(rows(listed).unwrap().len(), 1);
            // Unless the call says that its data may have a code, it is a refusal.
            assert!(matches!(bytes(own), Err(Error::Api(_))));
            for body in [own, listed, r#"{"errCode":"X","message":"no"}"#] {
                let call: Call<Loose> = Call::json(request.clone());
                let read = call.finish(&answer(200, &h, body.as_bytes()), None);
                assert!(matches!(read, Err(Error::Api(_))), "{body}: {read:?}");
            }
            // And if it cannot, the refusal says more than what is wrong with the shape.
            for body in [r#"{"errCode":"X","id":"1"}"#, r#"{"errCode":"X","name":7}"#] {
                assert!(matches!(strict(body), Err(Error::Api(_))), "{body}");
            }
            // Unless the answer names what was made: its id must not be lost.
            let made = Call::<Info>::json(request.clone())
                .with_code_in_data()
                .with_answer_id("id");
            let body = br#"{"errCode":"X","errText":"no","id":"i1"}"#;
            let error = made.finish(&answer(200, &h, body), None).unwrap_err();
            assert!(matches!(error, Error::Decode(e) if e.id() == Some("i1")));
            // Without that the code decides, and the refusal names it.
            let made = Call::<Info>::json(request.clone()).with_answer_id("id");
            let body = br#"{"errCode":"X","errText":"no","id":"i1","name":"A"}"#;
            let error = made.finish(&answer(200, &h, body), None).unwrap_err();
            assert!(matches!(error, Error::Api(e) if e.id() == Some("i1")));
            // No code: an answer as any other.
            assert_eq!(loose(r#"{"errCode":null}"#).unwrap(), Loose::default());
            assert!(matches!(strict("{}"), Err(Error::Decode(_))));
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
