//! The one HTTP path of every API crate.

use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use bytes::{Bytes, BytesMut};
use http::HeaderMap;
use serde::de::DeserializeOwned;
use tracing::Instrument;
use url::Url;

use crate::auth::{Authorizer, SignableRequest};
use crate::call::{Answer, Call, decode_json, read_answer};
use crate::error::{Error, Result};
use crate::front::{
    BodyEnd, CONNECT_TIMEOUT, Deferred, REQUEST_TIMEOUT, Verdict, after_repeat,
    announced_too_large, broken_answer, check_max_response_size, check_proxy_url, checked_base_url,
    is_loopback, judge, record_attempt, record_outcome, request_headers, request_span, request_url,
    transport_failure, unread, url_origin, user_agent_value,
};
use crate::limit::{RateLimitContext, RateLimiter};
use crate::report;
use crate::request::{ApiRequest, DEFAULT_MAX_BODY, may_have_been_done};
use crate::retry::{Attempt, RetryPolicy, run_with_retries};
use crate::secret::Secret;
use crate::transport_error::TransportError;
use crate::wire::{HeaderValue, Headers, Method, StatusCode};

/// Sends requests for an API crate: base URL, retries, rate limit, errors, tracing.
///
/// Cheap to clone (an `Arc` inside); clones share the connection pool and the rate
/// limiter. Made by [`Transport::new`] (for `Client::new`) or [`TransportBuilder`].
///
/// The SDK's own HTTP client is built on the first request, once, and shared by all
/// clones: making a transport never fails and does no I/O, and if the build fails (the
/// TLS backend could not start) that call returns [`Error::Transport`] and the next
/// one tries again. If the user adjusts the client (`reqwest-0_13` feature),
/// [`TransportBuilder::build`] builds it instead, so a failure shows up there.
#[doc(hidden)]
#[derive(Clone)]
pub struct Transport {
    inner: Arc<Inner>,
}

struct Inner {
    /// Shared with the copies `without_rate_limiter` makes, so they use one pool.
    http: Arc<Http>,
    /// A default base URL that does not parse is a bug of the API crate; `new` cannot
    /// fail, so it is reported by every call instead.
    base_url: std::result::Result<Url, Deferred>,
    retry: RetryPolicy,
    limiter: Option<Arc<dyn RateLimiter>>,
    max_response_size: usize,
    /// The builder settings the user changed, by the names a report of undocumented
    /// behaviour gives them (`crate::report`).
    options: Vec<&'static str>,
    /// How a report of undocumented behaviour would leave: through the same proxy.
    via: report::Via,
    /// `monobank-rs/<version>`, after the application's part if it set one.
    user_agent: HeaderValue,
}

/// The HTTP client, built on first use (or by `TransportBuilder::build` when the user
/// adjusts it).
struct Http {
    settings: ClientSettings,
    client: OnceLock<reqwest::Client>,
}

/// What the SDK's HTTP client is built with.
#[derive(Clone)]
struct ClientSettings {
    connect_timeout: Duration,
    timeout: Duration,
    /// The base URL is on this machine: the proxy of the environment is not for it.
    direct: bool,
    /// In order: the API crate's adjustments (Open Banking's identity), then the
    /// proxy and the roots the user gave.
    configure: Vec<ConfigureClient>,
    /// The user's own adjustment (`reqwest-0_13` feature), applied after all of the
    /// above and before redirects are turned off.
    custom: Option<ConfigureClient>,
}

impl fmt::Debug for Transport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Transport")
            .field(
                "base_url",
                // Only the origin: the path of a proxy or a test server can be a secret.
                &self.base_url().map(|url| url_origin(url.as_str())),
            )
            .field("retry", &self.inner.retry)
            .field("rate_limiter", &self.inner.limiter.is_some())
            .finish_non_exhaustive()
    }
}

impl Transport {
    /// A transport with the defaults and `default_base_url`, for `Client::new`. Never
    /// fails: a problem shows up on the first call.
    #[must_use]
    pub fn new(default_base_url: &'static str) -> Self {
        TransportBuilder::new(default_base_url)
            .into_transport(HeaderValue::from_static(crate::front::USER_AGENT))
    }

    /// A builder whose base URL is `default_base_url` unless the user sets another.
    pub fn builder(default_base_url: &'static str) -> TransportBuilder {
        TransportBuilder::new(default_base_url)
    }

    /// The same transport (base URL, HTTP client and its pool, retries) without the rate
    /// limiter: for a call the SDK limits on its own and that must not spend the
    /// user's budget or wait in the user's queue (the personal relay's check of an
    /// account token, the webhook receivers' fetch of the bank's key).
    #[doc(hidden)]
    #[must_use]
    pub fn without_rate_limiter(&self) -> Self {
        let inner = &*self.inner;
        Self {
            inner: Arc::new(Inner {
                http: Arc::clone(&inner.http),
                base_url: inner.base_url.clone(),
                retry: inner.retry,
                limiter: None,
                max_response_size: inner.max_response_size,
                // The same client to a report: its settings and proxy.
                options: inner.options.clone(),
                via: inner.via.clone(),
                user_agent: inner.user_agent.clone(),
            }),
        }
    }

    /// The base URL requests go to (`None` if the default one is invalid).
    #[must_use]
    pub fn base_url(&self) -> Option<&Url> {
        self.inner.base_url.as_ref().ok()
    }

    /// How this client's reports of undocumented behaviour would leave (its proxy, and
    /// whether its settings hold them back), for the webhook receivers built on it.
    /// Internal to the SDK's crates.
    #[doc(hidden)]
    #[must_use]
    pub fn report_via(&self) -> &report::Via {
        &self.inner.via
    }

    /// The HTTP client, building the SDK's own on first use.
    fn http(&self) -> Result<&reqwest::Client> {
        let Http { settings, client } = &*self.inner.http;
        if let Some(built) = client.get() {
            return Ok(built);
        }
        // Not under a lock: two first calls may both build, one result is kept. A
        // failure is not stored, so the next call tries again.
        let built = default_http_client(settings)?;
        let _ = client.set(built);
        client
            .get()
            .ok_or_else(|| Error::invalid("the HTTP client could not be stored"))
    }

    /// Sends `request` and decodes a JSON answer into `T`.
    ///
    /// An empty body decodes as JSON `null`, so `T = ()` or `Option<_>` fits answers
    /// without a body; [`serde::de::IgnoredAny`] accepts any answer.
    ///
    /// # Errors
    ///
    /// As [`execute_bytes`](Self::execute_bytes), and [`Error::Decode`] if the body is
    /// not a `T`.
    pub async fn execute<T: DeserializeOwned>(
        &self,
        mut request: ApiRequest,
        auth: &dyn Authorizer,
    ) -> Result<ApiResponse<T>> {
        request.set_default_max_body(self.inner.max_response_size);
        let span = request_span(&request);
        let result = self.execute_in(&request, auth, &span).await;
        record_outcome(&span, &result);
        result
    }

    async fn execute_in<T: DeserializeOwned>(
        &self,
        request: &ApiRequest,
        auth: &dyn Authorizer,
        span: &tracing::Span,
    ) -> Result<ApiResponse<T>> {
        let (response, attempt, lost) = self
            .send_attempts(request, true, auth, span)
            .instrument(span.clone())
            .await?;
        let (method, route) = (*request.method(), request.route());
        let body = self.decode(
            request,
            &response,
            attempt,
            |answer: &Answer<'_>, now| {
                let parse = |answer: &Answer<'_>, _| decode_json::<T>(method, route, answer);
                read_answer(request, true, parse, answer, now)
            },
            Some(report::ModelCheck::of::<T>()),
            lost,
        )?;
        Ok(ApiResponse {
            status: response.status,
            headers: response.headers,
            body,
        })
    }

    /// Runs `call`: sends its request as [`execute_bytes`](Self::execute_bytes) does
    /// and reads the answer with the call's own step. The async front-end of the
    /// `calls` layer.
    ///
    /// # Errors
    ///
    /// As [`execute_bytes`](Self::execute_bytes), and what the call's step returns for
    /// the body ([`Error::Decode`] for JSON of another shape).
    pub async fn execute_call<T>(&self, call: Call<T>, auth: &dyn Authorizer) -> Result<T> {
        let data_beside_code = call.data_beside_code();
        let (mut request, parse, model) = call.into_parts();
        request.set_default_max_body(self.inner.max_response_size);
        let span = request_span(&request);
        let sent = self
            .send_attempts(&request, data_beside_code, auth, &span)
            .instrument(span.clone())
            .await;
        let read =
            |answer: &Answer<'_>, now| read_answer(&request, data_beside_code, parse, answer, now);
        let result = sent.and_then(|(response, attempt, lost)| {
            self.decode(&request, &response, attempt, read, model, lost)
        });
        record_outcome(&span, &result);
        result
    }

    /// Reads an answer with an expected status with `read`, and reports what the
    /// model `model` does not read (`crate::report`). `lost` is the error of an answer
    /// whose end was lost ([`Verdict::Expected`]): [`unread`] says when it is
    /// returned, and nothing is reported.
    fn decode<T>(
        &self,
        request: &ApiRequest,
        response: &ApiResponse<Bytes>,
        attempt: u32,
        read: impl FnOnce(&Answer<'_>, Option<jiff::Timestamp>) -> Result<T>,
        model: Option<report::ModelCheck>,
        lost: Option<Error>,
    ) -> Result<T> {
        let headers = Headers::from(&response.headers);
        let answer = Answer::new(StatusCode::from(response.status), &headers, &response.body);
        let watch = report::DecodeWatch::start();
        let decoded = read(&answer, Some(jiff::Timestamp::now()));
        let unknown = watch.saw_unknown();
        drop(watch);
        if let Some(lost) = lost {
            return decoded.map_err(|error| unread(error, Some(lost)));
        }
        // A step that returns another error than `Decode` made something else of the body
        // (an error the bank sends with a 200, an answer it documents for another call):
        // the model is not what to compare it with.
        if let Some(model) = model
            && matches!(decoded, Ok(_) | Err(Error::Decode(_)))
        {
            // What a report of undocumented behaviour may say about the request: names
            // and the body's shape only.
            let query: Vec<&'static str> = request.query_pairs().map(|(name, _)| name).collect();
            let seen = report::Seen {
                place: report::Place::Request {
                    method: request.method().as_str(),
                    route: request.route(),
                },
                options: &self.inner.options,
                attempt,
                query: &query,
                request_body: request.body_shape.as_ref(),
                status: response.status.as_u16(),
                headers: &response.headers,
                answer: 0,
                via: &self.inner.via,
            };
            let outcome = match &decoded {
                Err(Error::Decode(_)) => {
                    report::Outcome::Failed(report::Action::ReturnedDecodeError)
                }
                _ => report::Outcome::Decoded { unknown },
            };
            model.check(
                &seen,
                &response.body,
                outcome,
                report::Action::DecodedAsUnknown,
            );
        }
        decoded
    }

    /// Sends `request` and returns the body as is (PDF documents).
    ///
    /// Makes up to the retry policy's attempts if the request may be repeated, else one.
    /// Before each it waits for the rate limiter and then calls `auth`.
    ///
    /// The body is read in pieces and only up to a limit: the builder's
    /// `max_response_size` (8 MiB) for an expected status unless the request sets
    /// [`max_body`](ApiRequest::max_body), 64 KiB for any other. A body past the limit is
    /// not read to its end: the SDK stops and discards the rest (HTTP/1.1 closes the
    /// connection, HTTP/2 resets the stream).
    ///
    /// # Errors
    ///
    /// - [`Error::InvalidRequest`] if the route or a header is invalid, or `auth`
    ///   refuses; nothing is sent.
    /// - [`Error::RateLimiter`] if the rate limiter fails before the first attempt;
    ///   nothing is sent. If it fails before a repeat, the error is that of the attempt
    ///   before.
    /// - [`Error::Transport`] if the last attempt got no answer, or an expected status
    ///   whose body could not be read to its end.
    /// - [`Error::Api`] if the last answer had a status `request` does not expect. A
    ///   body past 64 KiB is cut there; the status still classifies it.
    /// - [`Error::ResponseTooLarge`] if the body of an expected answer is past the
    ///   limit. Not repeated.
    pub async fn execute_bytes(
        &self,
        mut request: ApiRequest,
        auth: &dyn Authorizer,
    ) -> Result<ApiResponse<Bytes>> {
        request.set_default_max_body(self.inner.max_response_size);
        let span = request_span(&request);
        let result = self
            .send_attempts(&request, true, auth, &span)
            .instrument(span.clone())
            .await
            .and_then(|(response, _, lost)| match lost {
                // Nothing here reads the body, so nothing can say that it is whole.
                Some(lost) => Err(lost),
                None => Ok(response),
            });
        record_outcome(&span, &result);
        result
    }

    /// Sends the attempts; the answer comes with the number of the attempt it answered.
    async fn send_attempts(
        &self,
        request: &ApiRequest,
        data_beside_code: bool,
        auth: &dyn Authorizer,
        span: &tracing::Span,
    ) -> Result<(ApiResponse<Bytes>, u32, Option<Error>)> {
        let inner = &*self.inner;
        let base_url = inner.base_url.as_ref().map_err(Deferred::to_error)?;
        let url = request_url(base_url, request)?;
        let path = request.path()?;
        let query_string = request.query_string();
        let http = self.http()?;
        let (method, route) = (*request.method(), request.route());
        let query: Vec<&'static str> = request.query_pairs().map(|(name, _)| name).collect();
        let (query, body_shape, options) = (&query, &request.body_shape, &inner.options);
        let headers = request_headers(request, &inner.user_agent)?;
        let limiter = inner.limiter.as_deref();
        let slot = RateLimitContext::new(&method, route, request.limiter_key_str());
        let admit = || async move {
            match limiter {
                Some(limiter) => limiter.acquire(slot).await,
                None => Ok(()),
            }
        };

        let body = request.body_bytes().map(Bytes::copy_from_slice);
        let http_method = http::Method::from(method);
        // Shared references only: each attempt's future copies them.
        let (url, path, query_string, headers, body, http_method) =
            (&url, &path, &query_string, &headers, &body, &http_method);
        // Whether an earlier attempt may have reached the bank: a later 404 then says less.
        let went_out = &AtomicBool::new(false);
        run_with_retries(&inner.retry, admit, |attempt| async move {
            record_attempt(span, attempt);
            let mut attempt_headers = headers.clone();
            if let Err(e) = auth.authorize(&mut SignableRequest::new(
                &method,
                path,
                query_string.as_deref(),
                body.as_deref().unwrap_or_default(),
                &mut attempt_headers,
            )) {
                return Attempt::NotSent(e);
            }
            let attempt_headers = match HeaderMap::try_from(&attempt_headers) {
                Ok(headers) => headers,
                Err(e) => return Attempt::NotSent(e),
            };
            let mut builder = http
                .request(http_method.clone(), url.clone())
                .headers(attempt_headers);
            if let Some(body) = body {
                builder = builder.body(body.clone());
            } else if [Method::POST, Method::PUT, Method::PATCH].contains(&method) {
                // A method that defines a meaning for content states its length even when
                // there is none (RFC 9110 §8.6), as Go's net/http and the blocking client
                // do; hyper sends no length for an empty body unless told (#314).
                builder = builder
                    .header(http::header::CONTENT_LENGTH, 0)
                    .body(Vec::new());
            }
            let response = match builder.send().await {
                Ok(response) => response,
                Err(e) => {
                    let error = TransportError::from_reqwest(e);
                    let arrived = error.may_have_arrived();
                    let went_out = went_out.fetch_or(arrived, Ordering::Relaxed) || arrived;
                    return transport_failure(request, error, went_out);
                }
            };
            if let Err(e) = same_url(url, response.url()) {
                return transport_failure(request, e, true);
            }
            let http_status = response.status();
            let status = StatusCode::from(http_status);
            let response_headers = response.headers().clone();
            if announced_too_large(request, status, response.content_length()) {
                span.record("status", status.as_u16());
                return Attempt::Done(Err(request.too_large(status)));
            }
            // An unexpected status gets the small error limit, so a proxy's page cannot
            // fill memory before the status is looked at.
            let (body, end) = read_capped(response, request.read_limit(status)).await;
            span.record("status", status.as_u16());
            let own_headers = Headers::from(&response_headers);
            let whole = matches!(end, BodyEnd::Whole);
            let mut verdict = judge(
                request,
                data_beside_code,
                status,
                &own_headers,
                &body,
                end,
                Some(jiff::Timestamp::now()),
            );
            if went_out.fetch_or(may_have_been_done(status), Ordering::Relaxed) {
                verdict = after_repeat(request, status, &body, whole, verdict);
            }
            match verdict {
                Verdict::Expected(lost) => Attempt::Done(Ok((
                    ApiResponse {
                        status: http_status,
                        headers: response_headers,
                        body,
                    },
                    attempt,
                    lost,
                ))),
                Verdict::TooLarge(error) => Attempt::Done(Err(error)),
                Verdict::Broken { error, repeat } => broken_answer(error, repeat),
                Verdict::Retry {
                    error,
                    status,
                    hint,
                } => Attempt::Retry {
                    error,
                    status: Some(status),
                    hint,
                },
                Verdict::Failed { error, whole } => {
                    // The final answer: a report if the spec does not list it. The body
                    // of one cut at the limit or broken off is not looked at.
                    if whole {
                        let seen = report::Seen {
                            place: report::Place::Request {
                                method: method.as_str(),
                                route,
                            },
                            options,
                            attempt,
                            query,
                            request_body: body_shape.as_ref(),
                            status: status.as_u16(),
                            headers: &response_headers,
                            answer: 0,
                            via: &inner.via,
                        };
                        let known_format = error.description().is_some() || error.code().is_some();
                        report::check_status(&seen, &body, known_format);
                    }
                    Attempt::Done(Err(Error::Api(error)))
                }
            }
        })
        .await
    }
}

/// What the bank answered with an expected status.
#[doc(hidden)]
#[derive(Clone)]
pub struct ApiResponse<T> {
    /// The status, one of the expected ones.
    pub status: http::StatusCode,
    /// The response headers (Open Banking returns data in them).
    pub headers: HeaderMap,
    /// The decoded body.
    pub body: T,
}

impl<T: fmt::Debug> fmt::Debug for ApiResponse<T> {
    /// The headers' names only: their values can hold ids. The body masks itself.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let headers: Vec<&str> = self.headers.keys().map(http::HeaderName::as_str).collect();
        f.debug_struct("ApiResponse")
            .field("status", &self.status)
            .field("headers", &headers)
            .field("body", &self.body)
            .finish()
    }
}

/// Redirects are off in every client the SDK builds; this holds even if a later change
/// let one through: an answer from another URL than the request is not read.
fn same_url(request: &Url, answered: &Url) -> std::result::Result<(), TransportError> {
    if answered == request {
        Ok(())
    } else {
        Err(TransportError::redirected())
    }
}

/// Reads the body piece by piece and stops as soon as it is past `limit`; returns what
/// was read (at most `limit` bytes) and how it ended. The response
/// is dropped on return, which discards the rest: HTTP/1.1 closes a connection whose
/// body was not read to its end, HTTP/2 resets the stream and keeps the connection.
///
/// The limit is on what the SDK holds, so it also counts a body the HTTP client
/// decompresses (a client the user passed in may), not only what travels.
async fn read_capped(mut response: reqwest::Response, limit: usize) -> (Bytes, BodyEnd) {
    let mut body = BytesMut::new();
    let end = loop {
        let chunk = match response.chunk().await {
            Ok(Some(chunk)) => chunk,
            Ok(None) => break BodyEnd::Whole,
            Err(e) => break BodyEnd::Broken(TransportError::from_reqwest_body(e)),
        };
        let room = limit.saturating_sub(body.len());
        if chunk.len() > room {
            body.extend_from_slice(chunk.get(..room).unwrap_or_default());
            break BodyEnd::Exceeded;
        }
        body.extend_from_slice(&chunk);
    };
    (body.freeze(), end)
}

/// The settings of a [`Transport`], shared by the `Client::builder` of every API crate
/// (see [`transport_builder_methods!`](crate::transport_builder_methods)).
#[doc(hidden)]
#[derive(Clone)]
#[must_use]
pub struct TransportBuilder {
    default_base_url: &'static str,
    /// As the user gave it: checked by `build`, so setting it cannot fail.
    base_url: Option<String>,
    allow_insecure: bool,
    configure: Vec<ConfigureClient>,
    /// The user's adjustment of the HTTP client (`reqwest-0_13` feature).
    custom: Option<ConfigureClient>,
    connect_timeout: Option<Duration>,
    timeout: Option<Duration>,
    /// May hold the proxy's password; checked by `build`.
    proxy: Option<Secret>,
    /// PEM, as the user gave it; parsed by `build`.
    roots: Vec<Vec<u8>>,
    /// The roots replace the system's instead of adding to them.
    only_roots: bool,
    retry: RetryPolicy,
    limiter: Option<Arc<dyn RateLimiter>>,
    max_response_size: usize,
    /// The settings changed, by their report names.
    options: Vec<&'static str>,
    /// See [`personal_api`](Self::personal_api).
    personal: bool,
    /// The application's part of the `User-Agent`; checked by `build`.
    user_agent: Option<String>,
}

/// `Fn`, not `FnOnce`: a failed lazy build is tried again on the next call.
type ConfigureClient = Arc<dyn Fn(reqwest::ClientBuilder) -> reqwest::ClientBuilder + Send + Sync>;

impl fmt::Debug for TransportBuilder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TransportBuilder")
            .field("default_base_url", &self.default_base_url)
            // Only the origin: the text is not checked yet and may hold a password or
            // a query string.
            .field("base_url", &self.base_url.as_deref().map(url_origin))
            .field("allow_insecure", &self.allow_insecure)
            .field("custom_http_client", &self.custom.is_some())
            .field("configured_default_client", &!self.configure.is_empty())
            .field("connect_timeout", &self.connect_timeout)
            .field("timeout", &self.timeout)
            // The proxy URL may hold a password.
            .field("proxy", &self.proxy.is_some())
            .field("root_certificates", &self.roots.len())
            .field("retry", &self.retry)
            .field("rate_limiter", &self.limiter.is_some())
            .field("max_response_size", &self.max_response_size)
            // Whether an application name is set; not the name (and not "user": the
            // origin test looks for a leaked URL user name by that word).
            .field("app_name", &self.user_agent.is_some())
            .finish_non_exhaustive()
    }
}

impl TransportBuilder {
    /// Defaults: `default_base_url`, an HTTP client with a 10 s connect timeout, a
    /// 60 s request timeout and no redirects, [`RetryPolicy::default`], no rate limiter.
    pub fn new(default_base_url: &'static str) -> Self {
        Self {
            default_base_url,
            base_url: None,
            allow_insecure: false,
            configure: Vec::new(),
            custom: None,
            connect_timeout: None,
            timeout: None,
            proxy: None,
            roots: Vec::new(),
            only_roots: false,
            retry: RetryPolicy::default(),
            limiter: None,
            max_response_size: DEFAULT_MAX_BODY,
            options: Vec::new(),
            personal: false,
            user_agent: None,
        }
    }

    /// This is the personal API's client. With a base URL of the application's it may talk
    /// to a webhook relay, whose refusals say nothing of the bank and are not reported.
    #[doc(hidden)]
    pub fn personal_api(mut self) -> Self {
        self.personal = true;
        self
    }

    /// Another default address, for a client's second host: the other settings stay, the
    /// user's [`base_url`](Self::base_url) is for the first host and is dropped. Not a
    /// setting of the user's, so reports of undocumented behaviour are not held back
    /// for it.
    #[doc(hidden)]
    pub fn default_base_url(mut self, url: &'static str) -> Self {
        self.default_base_url = url;
        self.base_url = None;
        self.options.retain(|option| *option != "base-url");
        self
    }

    /// Notes that the user changed a setting, for reports (names only, never values).
    fn set(mut self, option: &'static str) -> Self {
        if !self.options.contains(&option) {
            self.options.push(option);
        }
        self
    }

    /// Adjusts the SDK's own HTTP client, for what an API crate needs on top of the
    /// defaults (Open Banking: the mTLS identity). `configure` gets the builder with
    /// the timeouts and the TLS backend already set; redirects stay off whatever it
    /// does. Several calls apply in order, before the user's own adjustment.
    ///
    /// It runs when the client is built, on the first request, and again if that build
    /// failed: clone what it needs (a `reqwest::Identity` is cheap to clone).
    ///
    /// Public only with the `reqwest-0_13` feature (for the tests of this crate): the
    /// API crates reach reqwest only through this crate's own methods.
    #[cfg(feature = "reqwest-0_13")]
    pub fn configure_default_client(
        self,
        configure: impl Fn(reqwest::ClientBuilder) -> reqwest::ClientBuilder + Send + Sync + 'static,
    ) -> Self {
        self.configure_client(configure)
    }

    fn configure_client(
        mut self,
        configure: impl Fn(reqwest::ClientBuilder) -> reqwest::ClientBuilder + Send + Sync + 'static,
    ) -> Self {
        self.configure.push(Arc::new(configure));
        self
    }

    /// Presents a client certificate in the TLS handshake (mutual TLS, Open Banking's
    /// QWAC) from the SDK's own HTTP client. `cert_pem` is the certificate chain, leaf
    /// first; `key_pem` the leaf's private key.
    ///
    /// Whenever the `rustls` feature is compiled in, this client uses rustls, also when
    /// `native-tls` is on too (other clients keep native-tls): native-tls cannot
    /// present a PEM identity on Windows and reads only RSA keys on macOS. rustls reads
    /// PKCS#8, SEC1 (`EC PRIVATE KEY`) and PKCS#1 (`RSA PRIVATE KEY`) keys. With
    /// `native-tls` alone the key must be PKCS#8 (`-----BEGIN PRIVATE KEY-----`), RSA on
    /// macOS, and on Windows the identity is refused.
    ///
    /// # Errors
    ///
    /// [`Error::InvalidRequest`] if a PEM block is missing, the key is encrypted or of a
    /// kind the backend does not read, the PEM does not parse, the backend cannot
    /// present it (native-tls alone on Windows), or no TLS feature is on. The message
    /// never quotes the key. With `rustls`, a key that does not belong to the
    /// certificate is refused here too. With `native-tls` alone it cannot be checked:
    /// the TLS library finds it when the client is built on the first request.
    #[cfg(any(feature = "rustls", feature = "native-tls"))]
    pub fn client_identity(self, cert_pem: &[u8], key_pem: &[u8]) -> Result<Self> {
        let identity = crate::tls::identity(cert_pem, key_pem)?;
        Ok(self
            .configure_client(move |builder| {
                // Runs after `default_http_client` picked native-tls (if on), so this client
                // alone switches to the backend its identity was made for.
                #[cfg(feature = "rustls")]
                let builder = builder.tls_backend_rustls();
                builder.identity(identity.clone())
            })
            .set("client-identity"))
    }

    /// See the other `client_identity`: without a TLS feature it always fails.
    ///
    /// # Errors
    ///
    /// [`Error::InvalidRequest`], always.
    #[cfg(not(any(feature = "rustls", feature = "native-tls")))]
    pub fn client_identity(self, cert_pem: &[u8], key_pem: &[u8]) -> Result<Self> {
        crate::tls::check_without_backend(cert_pem, key_pem).map(|()| self)
    }

    /// See [`transport_builder_methods!`](crate::transport_builder_methods). Checked by
    /// [`build`](Self::build).
    pub fn root_certificate(mut self, pem: impl AsRef<[u8]>) -> Self {
        self.roots.push(pem.as_ref().to_vec());
        self.set("root-certificate")
    }

    /// See [`transport_builder_methods!`](crate::transport_builder_methods). Checked by
    /// [`build`](Self::build).
    pub fn max_response_size(mut self, bytes: usize) -> Self {
        self.max_response_size = bytes;
        self.set("max-response-size")
    }

    /// [`root_certificate`](Self::root_certificate), and the system's roots are not
    /// trusted any more: only the roots the user gave.
    pub fn trust_only_root_certificate(mut self, pem: impl AsRef<[u8]>) -> Self {
        self.only_roots = true;
        self.root_certificate(pem)
    }

    /// See [`transport_builder_methods!`](crate::transport_builder_methods).
    pub fn connect_timeout(mut self, timeout: Duration) -> Self {
        self.connect_timeout = Some(timeout);
        self.set("connect-timeout")
    }

    /// See [`transport_builder_methods!`](crate::transport_builder_methods).
    pub fn timeout(mut self, timeout: Duration) -> Self {
        self.timeout = Some(timeout);
        self.set("timeout")
    }

    /// See [`transport_builder_methods!`](crate::transport_builder_methods). Checked by
    /// [`build`](Self::build).
    pub fn proxy(mut self, url: impl Into<String>) -> Self {
        self.proxy = Some(Secret::new(url));
        self.set("proxy")
    }

    /// Whether the user adjusts the HTTP client themselves (`reqwest-0_13` feature):
    /// Open Banking then lets them present the certificate from their adjustment.
    #[must_use]
    pub fn has_custom_client(&self) -> bool {
        self.custom.is_some()
    }

    /// See [`transport_builder_methods!`](crate::transport_builder_methods).
    #[cfg(feature = "reqwest-0_13")]
    pub fn configure_reqwest_0_13(
        mut self,
        configure: impl Fn(reqwest::ClientBuilder) -> reqwest::ClientBuilder + Send + Sync + 'static,
    ) -> Self {
        self.custom = Some(Arc::new(configure));
        self.set("http-client")
    }

    /// See [`transport_builder_methods!`](crate::transport_builder_methods). Checked by
    /// [`build`](Self::build). A report says that it was set, never the value.
    pub fn user_agent(mut self, app: impl Into<String>) -> Self {
        self.user_agent = Some(app.into());
        self.set("user-agent")
    }

    /// See [`transport_builder_methods!`](crate::transport_builder_methods). Checked by
    /// [`build`](Self::build).
    pub fn base_url(mut self, url: impl Into<String>) -> Self {
        self.base_url = Some(url.into());
        self.set("base-url")
    }

    /// See [`transport_builder_methods!`](crate::transport_builder_methods).
    pub fn allow_insecure_base_url(mut self, allow: bool) -> Self {
        self.allow_insecure = allow;
        if allow {
            self.set("insecure-base-url")
        } else {
            self.options.retain(|o| *o != "insecure-base-url");
            self
        }
    }

    /// See [`transport_builder_methods!`](crate::transport_builder_methods).
    pub fn retry(mut self, policy: RetryPolicy) -> Self {
        self.retry = policy;
        self.set("retry")
    }

    /// See [`transport_builder_methods!`](crate::transport_builder_methods).
    pub fn rate_limiter(mut self, limiter: impl RateLimiter + 'static) -> Self {
        self.limiter = Some(Arc::new(limiter));
        self.set("rate-limiter")
    }

    /// Checks the settings the user gave and makes the transport. The HTTP client is
    /// built later, on the first request (see [`Transport`]), unless the user adjusts
    /// it (`reqwest-0_13` feature): then it is built here.
    ///
    /// # Errors
    ///
    /// - [`Error::InvalidRequest`] if the base URL is not an absolute `http` or `https`
    ///   URL, or has a user name, password, query or fragment (for the default base
    ///   URL: a bug of the API crate).
    /// - [`Error::InsecureUrl`] for a plain `http` base URL of a host that is not
    ///   loopback, unless [`allow_insecure_base_url`](Self::allow_insecure_base_url).
    /// - [`Error::InvalidRequest`] if a root certificate has no PEM block or does not
    ///   parse, or no TLS feature is on to use it; if the proxy URL is not an `http` or
    ///   `https` URL (the message does not quote it: it may hold a password).
    /// - [`Error::InvalidRequest`] for a [`max_response_size`](Self::max_response_size) of 0.
    /// - [`Error::InvalidRequest`] if the application name given to [`user_agent`](Self::user_agent)
    ///   is empty or has anything but visible ASCII and spaces (the message does not
    ///   quote it).
    /// - [`Error::Transport`] if the user adjusts the HTTP client and it cannot be
    ///   built (TLS start-up failed, or the adjustment is invalid).
    pub fn build(mut self) -> Result<Transport> {
        let user_agent = user_agent_value(self.user_agent.as_deref())?;
        check_max_response_size(self.max_response_size)?;
        let mut report_proxy = None;
        if let Some(proxy) = self.proxy.take() {
            let proxy = parse_proxy(&proxy)?;
            report_proxy = Some(proxy.clone());
            self = self.configure_client(move |builder| builder.proxy(proxy.clone()));
        }
        for pem in std::mem::take(&mut self.roots) {
            let only = self.only_roots;
            self = with_root(self, &pem, only)?;
        }
        let eager = self.custom.is_some();
        let personal = self.personal;
        let mut transport = self.into_transport(user_agent);
        if let Some(inner) = Arc::get_mut(&mut transport.inner) {
            inner.via = report::Via::of(&inner.options, report_proxy, personal);
        }
        if let Err(deferred) = &transport.inner.base_url {
            return Err(deferred.to_error());
        }
        if eager {
            // The user chose their own settings, so they get the build failure now,
            // when the app starts, not on the first call.
            transport.http()?;
        }
        Ok(transport)
    }

    /// The transport, with any configuration error kept for the first call.
    fn into_transport(self, user_agent: HeaderValue) -> Transport {
        let base_url = checked_base_url(
            self.base_url.as_deref(),
            self.default_base_url,
            self.allow_insecure,
        );
        let http = Http {
            settings: ClientSettings {
                connect_timeout: self.connect_timeout.unwrap_or(CONNECT_TIMEOUT),
                timeout: self.timeout.unwrap_or(REQUEST_TIMEOUT),
                direct: base_url.as_ref().is_ok_and(is_loopback),
                configure: self.configure,
                custom: self.custom,
            },
            client: OnceLock::new(),
        };
        Transport {
            inner: Arc::new(Inner {
                http: Arc::new(http),
                base_url,
                retry: self.retry,
                limiter: self.limiter,
                max_response_size: self.max_response_size,
                via: report::Via::of(&self.options, None, self.personal),
                options: self.options,
                user_agent,
            }),
        }
    }
}

/// A proxy for all requests: `http://` or `https://`, user name and password allowed.
/// The messages never quote the URL, which may hold the password.
fn parse_proxy(url: &Secret) -> Result<reqwest::Proxy> {
    let parsed = check_proxy_url(url.expose_secret())?;
    reqwest::Proxy::all(parsed).map_err(|_| Error::invalid("the proxy URL is not valid"))
}

/// Trusts the roots of `pem` in the SDK's own client: besides the system's, or with
/// `only` instead of them. Either way, several calls add several roots.
#[cfg(any(feature = "rustls", feature = "native-tls"))]
fn with_root(builder: TransportBuilder, pem: &[u8], only: bool) -> Result<TransportBuilder> {
    let roots = crate::tls::root_certificates(pem)?;
    Ok(builder.configure_client(move |b| {
        if only {
            b.tls_certs_only(roots.iter().cloned())
        } else {
            b.tls_certs_merge(roots.iter().cloned())
        }
    }))
}

/// Without a TLS backend a root is of no use: the checks run, then the missing backend
/// is the error.
#[cfg(not(any(feature = "rustls", feature = "native-tls")))]
fn with_root(builder: TransportBuilder, pem: &[u8], _only: bool) -> Result<TransportBuilder> {
    crate::tls::check_root_without_backend(pem).map(|()| builder)
}

fn default_http_client(settings: &ClientSettings) -> Result<reqwest::Client> {
    let builder = reqwest::Client::builder()
        .connect_timeout(settings.connect_timeout)
        .timeout(settings.timeout);
    // First, so a proxy the user set below still counts.
    let builder = if settings.direct {
        builder.no_proxy()
    } else {
        builder
    };
    #[cfg(feature = "native-tls")]
    let builder = builder.tls_backend_native();
    // Named, not left to reqwest's default: if another crate of the build turns on
    // reqwest's native-tls, reqwest would pick it although this crate asked for rustls.
    #[cfg(all(feature = "rustls", not(feature = "native-tls")))]
    let builder = builder.tls_backend_rustls();
    let builder = settings.configure.iter().fold(builder, |b, f| f(b));
    let builder = match &settings.custom {
        Some(custom) => force_safe_settings(custom(builder)),
        None => builder,
    };
    // Set last, so no adjustment (the user's included) can turn it back on: a redirect
    // would carry the credential headers to wherever it points. The APIs do not
    // redirect; a 3xx comes back as an error instead.
    builder
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(Error::transport)
}

/// What the user's `configure_reqwest_0_13` may not change (maintainer, 2026-12-17):
/// the certificate and host name checks, and reqwest's own retries, which would resend
/// a request the SDK's retry policy decided not to repeat (a payment). Redirects are
/// turned off after this, for every client.
///
/// What cannot be taken back is a whole TLS configuration given with
/// `tls_backend_preconfigured`: reqwest uses it as is. The docs say so.
fn force_safe_settings(builder: reqwest::ClientBuilder) -> reqwest::ClientBuilder {
    #[cfg(any(feature = "rustls", feature = "native-tls"))]
    let builder = builder
        .tls_danger_accept_invalid_certs(false)
        .tls_danger_accept_invalid_hostnames(false);
    builder.retry(protocol_nacks_only())
}

/// reqwest 0.13's default retry rule, built by hand: its constructor
/// (`retry::Builder::default`) is not public, and any policy set replaces it. The rule:
/// resend only what an HTTP/2 server refused before processing it, a `REFUSED_STREAM`
/// reset or a graceful `GOAWAY` (`NO_ERROR`), at most twice, with no budget, for every
/// host. A request the server may have processed is never resent here.
fn protocol_nacks_only() -> reqwest::retry::Builder {
    reqwest::retry::for_host(AnyHost)
        .no_budget()
        .max_retries_per_request(2)
        .classify_fn(|attempt| {
            if attempt.error().is_some_and(refused_by_http2_server) {
                attempt.retryable()
            } else {
                attempt.success()
            }
        })
}

/// The scope of [`protocol_nacks_only`]: every host, as reqwest's own default.
struct AnyHost;

impl PartialEq<&str> for AnyHost {
    fn eq(&self, _: &&str) -> bool {
        true
    }
}

/// An HTTP/2 error in the chain that says the server did not process the request
/// (RFC 9113, 8.7): the same conditions as reqwest's `is_retryable_error`, looked for
/// anywhere in the error chain rather than at a fixed depth.
fn refused_by_http2_server(error: &(dyn std::error::Error + 'static)) -> bool {
    let mut next = Some(error);
    while let Some(e) = next {
        if let Some(h2) = e.downcast_ref::<h2::Error>() {
            let graceful_goaway =
                h2.is_go_away() && h2.is_remote() && h2.reason() == Some(h2::Reason::NO_ERROR);
            let refused =
                h2.is_reset() && h2.is_remote() && h2.reason() == Some(h2::Reason::REFUSED_STREAM);
            return graceful_goaway || refused;
        }
        next = e.source();
    }
    false
}

/// `configure_reqwest_0_13` for [`transport_builder_methods!`], when this crate has the
/// `reqwest-0_13` feature. A macro of this crate, so its feature decides, not the
/// feature list of the crate the methods expand in.
#[cfg(feature = "reqwest-0_13")]
#[doc(hidden)]
#[macro_export]
macro_rules! __reqwest_0_13_builder_method {
    ($field:ident) => {
        /// Adjusts the reqwest 0.13 client the SDK builds (`reqwest-0_13` feature), for
        /// a setting this builder does not offer: pool sizes, HTTP/2 options, a client
        /// certificate, your own TLS roots.
        ///
        /// `configure` gets a `reqwest::ClientBuilder` with the SDK's settings already
        /// applied (timeouts, TLS backend, proxy, root certificates, Open Banking's
        /// client certificate) and returns it changed. A builder rather than a finished
        /// client, so the SDK can apply its own settings; the price is that the SDK's
        /// clients cannot share a connection pool with yours.
        ///
        /// Whatever `configure` sets, the SDK then puts back:
        ///
        /// - redirects off: a redirect would carry your credentials to another host
        ///   (an answer from another URL than the request is refused as well);
        /// - certificate and host name checks on
        ///   (`tls_danger_accept_invalid_certs(false)`,
        ///   `tls_danger_accept_invalid_hostnames(false)`);
        /// - reqwest's own retries limited to its default rule (only HTTP/2 requests
        ///   the server refused before processing them): the SDK's `RetryPolicy`
        ///   decides what is repeated, so a payment is not sent twice.
        ///
        /// Everything else `configure` sets is used as given, including settings that
        /// weaken the connection: `tls_certs_only` (drops the built-in roots),
        /// `tls_version_min` (native-tls can go below TLS 1.2), `tls_sslkeylogfile`
        /// (writes the session keys to a file) and `connection_verbose` (logs the raw
        /// bytes, the token included, at trace level). A whole TLS configuration given
        /// with `tls_backend_preconfigured` cannot be checked or undone: it is used as
        /// is, and its safety is yours.
        ///
        /// A `user_agent` set here has no effect: every request carries the SDK's own
        /// header. Name your application with [`user_agent`](Self::user_agent).
        ///
        /// With it the client is built by `build`, so a TLS start-up failure shows up
        /// there (`Error::Transport`), not on the first call. `configure` runs once per
        /// client made (twice for `JarClient`, one per host).
        ///
        /// The feature names the version: a later reqwest comes with a feature of its
        /// own, so upgrading reqwest is never a breaking change of this SDK.
        ///
        /// ```ignore
        /// let client = Client::builder(token)
        ///     .configure_reqwest_0_13(|http| http.pool_max_idle_per_host(4))
        ///     .build()?;
        /// ```
        pub fn configure_reqwest_0_13(
            mut self,
            configure: impl ::std::ops::Fn(
                $crate::__private::reqwest::ClientBuilder,
            ) -> $crate::__private::reqwest::ClientBuilder
            + ::std::marker::Send
            + ::std::marker::Sync
            + 'static,
        ) -> Self {
            self.$field = self.$field.configure_reqwest_0_13(configure);
            self
        }
    };
}

#[cfg(not(feature = "reqwest-0_13"))]
#[doc(hidden)]
#[macro_export]
macro_rules! __reqwest_0_13_builder_method {
    ($field:ident) => {};
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::front::{ensure_secure_url, parse_base_url};

    #[test]
    fn a_copy_without_the_rate_limiter_shares_the_pool() {
        let t = Transport::builder("https://api.monobank.ua")
            .rate_limiter(crate::IntervalLimiter::new(Duration::from_secs(1)))
            .build()
            .unwrap();
        let free = t.without_rate_limiter();
        assert!(Arc::ptr_eq(&t.inner.http, &free.inner.http));
        assert!(t.inner.limiter.is_some());
        assert!(free.inner.limiter.is_none());
        assert_eq!(free.inner.retry, t.inner.retry);
    }

    fn guard(url: &str, allow: bool) -> Result<()> {
        ensure_secure_url(&parse_base_url(url)?, allow)
    }

    #[test]
    fn plain_http_only_for_loopback() {
        for ok in [
            "https://api.monobank.ua",
            "http://localhost:8080",
            "http://LOCALHOST",
            "http://127.0.0.1:9000",
            "http://127.1.2.3",
            "http://[::1]:9000/prefix",
            // As in Go, whose `IsLoopback` reads a mapped address as its IPv4 one.
            "http://[::ffff:127.0.0.1]",
        ] {
            assert!(guard(ok, false).is_ok(), "{ok}");
        }
        for bad in [
            "http://api.monobank.ua",
            "http://10.0.0.1",
            "http://localhost.evil.com",
            "http://127.0.0.1.evil.com",
            "http://0.0.0.0",
        ] {
            match guard(bad, false) {
                Err(Error::InsecureUrl(origin)) => assert!(!origin.contains('?'), "{origin}"),
                other => panic!("{bad}: {other:?}"),
            }
            assert!(guard(bad, true).is_ok(), "{bad}");
        }
    }

    #[test]
    fn base_url_must_be_plain() {
        for bad in [
            "api.monobank.ua",
            "ftp://api.monobank.ua",
            "https://user:pass@api.monobank.ua",
            "https://api.monobank.ua/?token=1",
            "https://api.monobank.ua/#x",
            "not a url",
        ] {
            assert!(
                matches!(parse_base_url(bad), Err(Error::InvalidRequest(_))),
                "{bad}"
            );
        }
    }

    #[test]
    fn api_response_debug_shows_header_names_only() {
        let mut headers = HeaderMap::new();
        headers.insert("x-request-id", http::HeaderValue::from_static("s3cret"));
        let response = ApiResponse {
            status: http::StatusCode::OK,
            headers,
            body: 7,
        };
        let debug = format!("{response:?}");
        assert!(
            debug.contains("x-request-id") && debug.contains("200"),
            "{debug}"
        );
        assert!(debug.contains("body: 7"), "{debug}");
        assert!(!debug.contains("s3cret"), "{debug}");
    }

    #[test]
    fn insecure_check_does_not_depend_on_order() {
        let built = Transport::builder("https://api.monobank.ua")
            .base_url("http://example.com")
            .allow_insecure_base_url(true)
            .build();
        assert!(built.is_ok());
        let refused = Transport::builder("https://api.monobank.ua")
            .base_url("http://example.com")
            .build();
        assert!(matches!(refused, Err(Error::InsecureUrl(_))));
        let invalid = Transport::builder("https://api.monobank.ua")
            .base_url("not a url")
            .build();
        assert!(matches!(invalid, Err(Error::InvalidRequest(_))));
    }

    #[test]
    fn builder_debug_shows_only_the_origin() {
        let builder = Transport::builder("https://api.monobank.ua")
            .base_url("https://user:secret@h.example:8443/p?token=abc#frag");
        let debug = format!("{builder:?}");
        assert!(debug.contains("https://h.example:8443"), "{debug}");
        for hidden in ["user", "secret", "token", "abc", "frag", "/p"] {
            assert!(!debug.contains(hidden), "{hidden} in {debug}");
        }
        let invalid = format!(
            "{:?}",
            Transport::builder("https://a").base_url("x?token=abc")
        );
        assert!(
            invalid.contains("<invalid>") && !invalid.contains("abc"),
            "{invalid}"
        );
    }

    #[test]
    fn a_base_url_without_two_slashes_is_refused_unquoted() {
        for url in [
            "http:/s3cret/x",
            "http:///s3cret/x",
            "http:s3cret/x",
            "https:/s3cret/v1",
            "https:///s3cret/v1",
            "https:s3cret/x",
            "https:\\s3cret\\x",
        ] {
            for allow in [false, true] {
                let builder = Transport::builder("https://api.monobank.ua")
                    .base_url(url)
                    .allow_insecure_base_url(allow);
                assert!(!format!("{builder:?}").contains("s3cret"), "{url}");
                let error = builder.build().unwrap_err();
                assert!(
                    matches!(error, Error::InvalidRequest(_)),
                    "{url}: {error:?}"
                );
                assert!(!format!("{error} {error:?}").contains("s3cret"), "{url}");
            }
        }
        // As a default base URL: what the built client prints.
        for url in ["http:/s3cret/x", "https:/s3cret/v1", "https:s3cret/x"] {
            let debug = format!("{:?}", Transport::new(url));
            assert!(!debug.contains("s3cret"), "{url}: {debug}");
        }
        for (url, shown) in [
            ("HTTPS://H.example/v1", "https://h.example"),
            ("https://h.example:8443/v1", "https://h.example:8443"),
            ("https://[2001:db8::1]/v1", "https://[2001:db8::1]"),
            ("http://127.0.0.1/v1", "http://127.0.0.1"),
        ] {
            let built = Transport::builder("https://api.monobank.ua")
                .base_url(url)
                .build()
                .unwrap();
            assert!(format!("{built:?}").contains(shown), "{url}: {built:?}");
        }
    }

    #[test]
    fn debug_shows_only_the_origin() {
        let transport = Transport::builder("https://api.monobank.ua")
            .base_url("https://h.example:8443/s3cret/v1")
            .build()
            .unwrap();
        for debug in [format!("{transport:?}"), format!("{transport:#?}")] {
            assert!(debug.contains("https://h.example:8443"), "{debug}");
            assert!(!debug.contains("s3cret"), "{debug}");
            assert!(!debug.contains("v1"), "{debug}");
        }
    }

    #[test]
    fn an_answer_from_another_url_is_refused() {
        let request = Url::parse("https://api.monobank.ua/personal/client-info").unwrap();
        assert!(same_url(&request, &request).is_ok());
        for other in [
            "https://evil.example/personal/client-info",
            "https://api.monobank.ua/personal/other",
            "http://api.monobank.ua/personal/client-info",
            "https://api.monobank.ua/personal/client-info?x=1",
        ] {
            let err = same_url(&request, &Url::parse(other).unwrap()).unwrap_err();
            assert!(err.to_string().contains("another URL"), "{other}: {err}");
            assert!(!format!("{err} {err:?}").contains("evil"), "{err:?}");
        }
    }

    #[test]
    fn transport_is_clone_send_sync_static() {
        fn check<T: Clone + Send + Sync + 'static>() {}
        check::<Transport>();
        fn check_builder<T: Send + Sync + 'static>() {}
        check_builder::<TransportBuilder>();
    }

    #[test]
    fn futures_are_send() {
        fn check<T: Send>(_: &T) {}
        let transport = Transport::builder("https://api.monobank.ua")
            .build()
            .unwrap();
        let auth = crate::auth::NoAuth;
        check(&transport.execute::<()>(ApiRequest::get("/"), &auth));
        check(&transport.execute_bytes(ApiRequest::get("/"), &auth));
    }
}
