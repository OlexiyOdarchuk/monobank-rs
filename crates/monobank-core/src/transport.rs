//! The one HTTP path of every API crate.

use std::borrow::Cow;
use std::fmt;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use bytes::{Bytes, BytesMut};
use http::HeaderMap;
use serde::de::DeserializeOwned;
use tracing::Instrument;
use tracing::field::Empty;
use url::{Host, Url};

use crate::auth::{Authorizer, SignableRequest};
use crate::call::{Answer, Call, decode_json};
use crate::error::{Error, Result};
use crate::limit::{RateLimitContext, RateLimiter};
use crate::report;
use crate::request::ApiRequest;
use crate::retry::{Attempt, RetryPolicy, run_with_retries};
use crate::secret::Secret;
use crate::transport_error::TransportError;
use crate::wire::{HeaderValue, Headers, StatusCode};

/// The `User-Agent` of every request.
pub const USER_AGENT: &str = concat!("monobank-rs/", env!("CARGO_PKG_VERSION"));

const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(60);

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
    /// The builder settings the user changed, by the names a report of undocumented
    /// behaviour gives them (`crate::report`).
    options: Vec<&'static str>,
    /// How a report of undocumented behaviour would leave: through the same proxy.
    via: report::Via,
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
    /// In order: the API crate's adjustments (Open Banking's identity), then the
    /// proxy and the roots the user gave.
    configure: Vec<ConfigureClient>,
    /// The user's own adjustment (`reqwest-0_13` feature), applied after all of the
    /// above and before redirects are turned off.
    custom: Option<ConfigureClient>,
}

/// A configuration error kept for the first call. `Error` is not `Clone`.
#[derive(Clone)]
enum Deferred {
    Invalid(Cow<'static, str>),
    Insecure(String),
}

impl Deferred {
    fn from_error(error: Error) -> Self {
        match error {
            Error::InsecureUrl(origin) => Self::Insecure(origin),
            Error::InvalidRequest(e) => Self::Invalid(Cow::Owned(e.message().to_owned())),
            _ => Self::Invalid(Cow::Borrowed("the base URL is invalid")),
        }
    }

    fn to_error(&self) -> Error {
        match self {
            Self::Invalid(message) => Error::invalid(message.clone()),
            Self::Insecure(origin) => Error::InsecureUrl(origin.clone()),
        }
    }
}

impl fmt::Debug for Transport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Transport")
            .field("base_url", &self.base_url().map(Url::as_str))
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
        TransportBuilder::new(default_base_url).into_transport()
    }

    /// A builder whose base URL is `default_base_url` unless the user sets another.
    pub fn builder(default_base_url: &'static str) -> TransportBuilder {
        TransportBuilder::new(default_base_url)
    }

    /// The same transport (base URL, HTTP client and its pool, retries) without the rate
    /// limiter: for a call the SDK limits on its own and that must not spend the
    /// user's budget or wait in the user's queue (the personal relay's check of an
    /// account token).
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
                // The same client to a report: its settings and proxy.
                options: inner.options.clone(),
                via: inner.via.clone(),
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
        request: ApiRequest,
        auth: &dyn Authorizer,
    ) -> Result<ApiResponse<T>> {
        let span = request_span(&request);
        let (response, attempt) = self
            .send_attempts(&request, auth, &span)
            .instrument(span.clone())
            .await?;
        let (method, route) = (*request.method(), request.route());
        let body = self.decode(
            &request,
            &response,
            attempt,
            |answer: &Answer<'_>, _| decode_json::<T>(method, route, answer),
            Some(report::ModelCheck::of::<T>()),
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
        let (request, parse, model) = call.into_parts();
        let span = request_span(&request);
        let (response, attempt) = self
            .send_attempts(&request, auth, &span)
            .instrument(span.clone())
            .await?;
        self.decode(&request, &response, attempt, parse, model)
    }

    /// Reads an answer with an expected status with `parse`, and reports what the
    /// model `model` does not read (`crate::report`).
    fn decode<T>(
        &self,
        request: &ApiRequest,
        response: &ApiResponse<Bytes>,
        attempt: u32,
        parse: impl FnOnce(&Answer<'_>, Option<jiff::Timestamp>) -> Result<T>,
        model: Option<report::ModelCheck>,
    ) -> Result<T> {
        let headers = Headers::from(&response.headers);
        let answer = Answer::new(StatusCode::from(response.status), &headers, &response.body);
        let watch = report::DecodeWatch::start();
        let decoded = parse(&answer, Some(jiff::Timestamp::now()));
        let unknown = watch.saw_unknown();
        drop(watch);
        if let Some(model) = model {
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
    /// Waits for the rate limiter once, then makes up to the retry policy's attempts
    /// if the request may be repeated, calling `auth` before each one.
    ///
    /// The body is read in pieces and only up to a limit: 8 MiB for an expected
    /// status unless the request sets [`max_body`](ApiRequest::max_body), 64 KiB for
    /// any other. A body past the limit is not read to its end: the SDK stops and
    /// discards the rest (HTTP/1.1 closes the connection, HTTP/2 resets the stream).
    ///
    /// # Errors
    ///
    /// - [`Error::InvalidRequest`] if the route or a header is invalid, or `auth`
    ///   refuses; nothing is sent.
    /// - [`Error::RateLimiter`] if the rate limiter fails; nothing is sent.
    /// - [`Error::Transport`] if the last attempt got no answer.
    /// - [`Error::Api`] if the last answer had a status `request` does not expect. A
    ///   body past 64 KiB is cut there; the status still classifies it.
    /// - [`Error::ResponseTooLarge`] if the body of an expected answer is past the
    ///   limit. Not repeated.
    pub async fn execute_bytes(
        &self,
        request: ApiRequest,
        auth: &dyn Authorizer,
    ) -> Result<ApiResponse<Bytes>> {
        let span = request_span(&request);
        self.send_attempts(&request, auth, &span)
            .instrument(span.clone())
            .await
            .map(|(response, _)| response)
    }

    /// Sends the attempts; the answer comes with the number of the attempt it answered.
    async fn send_attempts(
        &self,
        request: &ApiRequest,
        auth: &dyn Authorizer,
        span: &tracing::Span,
    ) -> Result<(ApiResponse<Bytes>, u32)> {
        let inner = &*self.inner;
        let base_url = inner.base_url.as_ref().map_err(Deferred::to_error)?;
        let path = request.path()?;
        let query_string = request.query_string();
        let url = join_url(base_url, &path, query_string.as_deref());
        let http = self.http()?;
        let (method, route) = (*request.method(), request.route());
        let query: Vec<&'static str> = request.query_pairs().map(|(name, _)| name).collect();
        let (query, body_shape, options) = (&query, &request.body_shape, &inner.options);
        let mut headers = request.headers().into_owned();
        headers.entry_or_insert("accept", HeaderValue::from_static("application/json"));
        headers.entry_or_insert("user-agent", HeaderValue::from_static(USER_AGENT));
        // A header a header cannot carry fails the call before the limiter is asked.
        headers.check()?;
        let replay_safe = request.is_replay_safe();
        if let Some(limiter) = &inner.limiter {
            limiter
                .acquire(RateLimitContext::new(
                    &method,
                    route,
                    request.limiter_key_str(),
                ))
                .await?;
        }

        let body = request.body_bytes().map(Bytes::copy_from_slice);
        let http_method = http::Method::from(method);
        // Shared references only: each attempt's future copies them.
        let (url, path, query_string, headers, body, http_method) =
            (&url, &path, &query_string, &headers, &body, &http_method);
        run_with_retries(&inner.retry, |attempt| async move {
            span.record("attempt", attempt);
            let mut attempt_headers = headers.clone();
            if let Err(e) = auth.authorize(&mut SignableRequest::new(
                &method,
                path,
                query_string.as_deref(),
                body.as_deref().unwrap_or_default(),
                &mut attempt_headers,
            )) {
                return Attempt::Done(Err(e));
            }
            let attempt_headers = match HeaderMap::try_from(&attempt_headers) {
                Ok(headers) => headers,
                Err(e) => return Attempt::Done(Err(e)),
            };
            let mut builder = http
                .request(http_method.clone(), url.clone())
                .headers(attempt_headers);
            if let Some(body) = body {
                builder = builder.body(body.clone());
            }
            let response = match builder.send().await {
                Ok(response) => response,
                Err(e) => return transport_failure(e, replay_safe),
            };
            if let Err(e) = same_url(url, response.url()) {
                return Attempt::Done(Err(Error::Transport(e)));
            }
            let http_status = response.status();
            let status = StatusCode::from(http_status);
            let response_headers = response.headers().clone();
            let expected = request.expects(status);
            // An unexpected status gets the small error limit, so a proxy's page cannot
            // fill memory before the status is looked at.
            let limit = request.read_limit(status);
            let too_large = || {
                span.record("status", status.as_u16());
                Attempt::Done(Err(request.too_large(status)))
            };
            // The length the host announces settles a plain case without reading
            // anything. A host can lie (or send no length), so the read below counts
            // too.
            if expected
                && response
                    .content_length()
                    .is_some_and(|len| len > u64::try_from(limit).unwrap_or(u64::MAX))
            {
                return too_large();
            }
            let read = match read_capped(response, limit).await {
                Ok(read) => read,
                // The answer began: the host has the request, so it is not repeated.
                Err(e) => {
                    return Attempt::Done(Err(Error::Transport(
                        TransportError::from_reqwest_body(e),
                    )));
                }
            };
            span.record("status", status.as_u16());
            if expected {
                if read.exceeded {
                    return too_large();
                }
                return Attempt::Done(Ok((
                    ApiResponse {
                        status: http_status,
                        headers: response_headers,
                        body: read.body,
                    },
                    attempt,
                )));
            }
            // An error body that was cut at the limit is not parsed for a message: it may
            // still be valid JSON (a short object followed by blanks), so the error
            // skips every body that reaches the limit. The status classifies it, as it
            // does for any other.
            let own_headers = Headers::from(&response_headers);
            let answer = Answer::new(status, &own_headers, &read.body);
            let error = request.error(&answer, Some(jiff::Timestamp::now()));
            if request.should_retry(&error) {
                let hint = error.retry_after();
                Attempt::Retry {
                    error: Error::Api(error),
                    status: Some(status),
                    hint,
                }
            } else {
                // The final answer: a report if the spec does not list it. The body of
                // one cut at the limit is not looked at, as for the message.
                if !read.exceeded {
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
                    report::check_status(&seen, &read.body, known_format);
                }
                Attempt::Done(Err(Error::Api(error)))
            }
        })
        .await
    }
}

/// The URL of a request: the base URL's path, then the API path, then the query.
fn join_url(base: &Url, path: &str, query: Option<&str>) -> Url {
    let mut url = base.clone();
    let prefix = base.path().trim_end_matches('/');
    url.set_path(&format!("{prefix}{path}"));
    // Form-encoded already: only ASCII letters, digits, `*-._+%=&`, which the URL keeps.
    url.set_query(query);
    url
}

/// What the bank answered with an expected status.
#[doc(hidden)]
#[derive(Debug, Clone)]
pub struct ApiResponse<T> {
    /// The status, one of the expected ones.
    pub status: http::StatusCode,
    /// The response headers (Open Banking returns data in them).
    pub headers: HeaderMap,
    /// The decoded body.
    pub body: T,
}

/// The span of one call. Only the template of the path: the filled path holds ids, the
/// query holds more, and the body and headers hold personal data and credentials.
fn request_span(request: &ApiRequest) -> tracing::Span {
    tracing::info_span!(
        "monobank.request",
        method = %request.method(),
        path = request.route(),
        status = Empty,
        attempt = Empty,
    )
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

/// What came of reading a body up to a limit.
struct CappedBody {
    /// All of the body, or its first `limit` bytes if `exceeded`.
    body: Bytes,
    /// The body had more than `limit` bytes; the rest was not read.
    exceeded: bool,
}

/// Reads the body piece by piece and stops as soon as it is past `limit`. The response
/// is dropped on return, which discards the rest: HTTP/1.1 closes a connection whose
/// body was not read to its end, HTTP/2 resets the stream and keeps the connection.
///
/// The limit is on what the SDK holds, so it also counts a body the HTTP client
/// decompresses (a client the user passed in may), not only what travels.
async fn read_capped(
    mut response: reqwest::Response,
    limit: usize,
) -> std::result::Result<CappedBody, reqwest::Error> {
    let mut body = BytesMut::new();
    while let Some(chunk) = response.chunk().await? {
        let room = limit.saturating_sub(body.len());
        if chunk.len() > room {
            body.extend_from_slice(chunk.get(..room).unwrap_or_default());
            return Ok(CappedBody {
                body: body.freeze(),
                exceeded: true,
            });
        }
        body.extend_from_slice(&chunk);
    }
    Ok(CappedBody {
        body: body.freeze(),
        exceeded: false,
    })
}

/// An attempt that got no (complete) answer: repeated if the failure is temporary.
fn transport_failure<T>(e: reqwest::Error, replay_safe: bool) -> Attempt<T> {
    let error = TransportError::from_reqwest(e);
    let retryable = error.is_retryable(replay_safe);
    let error = Error::Transport(error);
    if retryable {
        Attempt::Retry {
            error,
            status: None,
            hint: None,
        }
    } else {
        Attempt::Done(Err(error))
    }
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
    retry: RetryPolicy,
    limiter: Option<Arc<dyn RateLimiter>>,
    /// The settings changed, by their report names.
    options: Vec<&'static str>,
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
            retry: RetryPolicy::default(),
            limiter: None,
            options: Vec::new(),
        }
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
    /// never quotes the key. A key that does not match the certificate is found only by
    /// the TLS library, when the client is built on the first request.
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
    /// - [`Error::Transport`] if the user adjusts the HTTP client and it cannot be
    ///   built (TLS start-up failed, or the adjustment is invalid).
    pub fn build(mut self) -> Result<Transport> {
        let mut report_proxy = None;
        if let Some(proxy) = self.proxy.take() {
            let proxy = parse_proxy(&proxy)?;
            report_proxy = Some(proxy.clone());
            self = self.configure_client(move |builder| builder.proxy(proxy.clone()));
        }
        for pem in std::mem::take(&mut self.roots) {
            self = with_root(self, &pem)?;
        }
        let eager = self.custom.is_some();
        let mut transport = self.into_transport();
        if let Some(inner) = Arc::get_mut(&mut transport.inner) {
            inner.via = report::Via::of(&inner.options, report_proxy);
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
    fn into_transport(self) -> Transport {
        let base_url = parse_base_url(self.base_url.as_deref().unwrap_or(self.default_base_url))
            // Checked here, not in `base_url`, so the order of the builder calls does not
            // matter.
            .and_then(|url| ensure_secure_url(&url, self.allow_insecure).map(|()| url))
            .map_err(Deferred::from_error);
        let http = Http {
            settings: ClientSettings {
                connect_timeout: self.connect_timeout.unwrap_or(CONNECT_TIMEOUT),
                timeout: self.timeout.unwrap_or(REQUEST_TIMEOUT),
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
                via: report::Via::of(&self.options, None),
                options: self.options,
            }),
        }
    }
}

/// The scheme, host and port of `url`, or `<invalid>`: what a `Debug` of a base URL
/// that is not checked yet may show.
fn url_origin(url: &str) -> String {
    Url::parse(url).map_or_else(
        |_| "<invalid>".to_owned(),
        |u| u.origin().ascii_serialization(),
    )
}

/// A proxy for all requests: `http://` or `https://`, user name and password allowed.
/// The messages never quote the URL, which may hold the password.
fn parse_proxy(url: &Secret) -> Result<reqwest::Proxy> {
    let parsed = Url::parse(url.expose_secret())
        .map_err(|_| Error::invalid("the proxy URL is not a valid absolute URL"))?;
    if !matches!(parsed.scheme(), "http" | "https") || parsed.host().is_none() {
        return Err(Error::invalid(
            "the proxy URL must be http:// or https:// with a host",
        ));
    }
    reqwest::Proxy::all(parsed).map_err(|_| Error::invalid("the proxy URL is not valid"))
}

/// Trusts the roots of `pem` in the SDK's own client.
#[cfg(any(feature = "rustls", feature = "native-tls"))]
fn with_root(builder: TransportBuilder, pem: &[u8]) -> Result<TransportBuilder> {
    let roots = crate::tls::root_certificates(pem)?;
    Ok(builder.configure_client(move |b| b.tls_certs_merge(roots.iter().cloned())))
}

/// Without a TLS backend a root is of no use: the checks run, then the missing backend
/// is the error.
#[cfg(not(any(feature = "rustls", feature = "native-tls")))]
fn with_root(builder: TransportBuilder, pem: &[u8]) -> Result<TransportBuilder> {
    crate::tls::check_root_without_backend(pem).map(|()| builder)
}

fn default_http_client(settings: &ClientSettings) -> Result<reqwest::Client> {
    let builder = reqwest::Client::builder()
        .connect_timeout(settings.connect_timeout)
        .timeout(settings.timeout);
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

/// Parses a base URL: absolute, `http` or `https`, with a host, and nothing that would
/// be sent along by accident (credentials, query, fragment).
fn parse_base_url(url: &str) -> Result<Url> {
    let parsed =
        Url::parse(url).map_err(|_| Error::invalid("the base URL is not a valid absolute URL"))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(Error::invalid(
            "the base URL must use https (or http for loopback)",
        ));
    }
    if parsed.host().is_none() {
        return Err(Error::invalid("the base URL has no host"));
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(Error::invalid(
            "the base URL must not contain a user name or password",
        ));
    }
    if parsed.query().is_some() || parsed.fragment().is_some() {
        return Err(Error::invalid(
            "the base URL must not have a query or fragment",
        ));
    }
    Ok(parsed)
}

/// Refuses plain `http` unless the host is this machine (`localhost`, `127.0.0.0/8`,
/// `::1`) or `allow_insecure` is set. Also for URLs the bank calls back (corporate
/// callback URL).
///
/// # Errors
///
/// [`Error::InsecureUrl`] for plain `http` to another host; [`Error::InvalidRequest`]
/// for a scheme other than `http` and `https`.
#[doc(hidden)]
pub fn ensure_secure_url(url: &Url, allow_insecure: bool) -> Result<()> {
    match url.scheme() {
        "https" => Ok(()),
        "http" if allow_insecure || is_loopback(url) => Ok(()),
        "http" => Err(Error::InsecureUrl(url.origin().ascii_serialization())),
        _ => Err(Error::invalid("the URL must use https")),
    }
}

fn is_loopback(url: &Url) -> bool {
    match url.host() {
        // The URL parser lowercases domains.
        Some(Host::Domain(domain)) => domain == "localhost",
        Some(Host::Ipv4(ip)) => ip.is_loopback(),
        Some(Host::Ipv6(ip)) => ip.is_loopback(),
        None => false,
    }
}

/// Adds the transport settings to the `Client` builder of an API crate.
///
/// Write it inside `impl ClientBuilder { ... }`, naming the builder's
/// [`TransportBuilder`] field. It adds `base_url`, `allow_insecure_base_url`, `retry`,
/// `rate_limiter`, `timeout`, `connect_timeout`, `proxy` and `root_certificate`, and
/// with the `reqwest-0_13` feature `configure_reqwest_0_13`, documented for users of
/// that crate. None of them names a type of the HTTP library.
///
/// The pattern of every API crate: `Client::new` never fails (the HTTP client is built
/// on the first call), `builder()...build()` checks what the user configured.
///
/// ```
/// use std::time::Duration;
///
/// use monobank_core::{Result, Secret, TokenAuth, Transport, TransportBuilder};
///
/// const BASE_URL: &str = "https://api.monobank.ua";
///
/// #[derive(Clone)]
/// pub struct Client {
///     transport: Transport,
///     auth: TokenAuth,
/// }
///
/// impl Client {
///     pub fn new(token: impl Into<Secret>) -> Self {
///         Self { transport: Transport::new(BASE_URL), auth: TokenAuth::new(token.into()) }
///     }
///
///     pub fn builder(token: impl Into<Secret>) -> ClientBuilder {
///         ClientBuilder { transport: Transport::builder(BASE_URL), token: token.into() }
///     }
/// }
///
/// pub struct ClientBuilder {
///     transport: TransportBuilder,
///     token: Secret,
/// }
///
/// impl ClientBuilder {
///     monobank_core::transport_builder_methods!(transport);
///
///     pub fn build(self) -> Result<Client> {
///         Ok(Client { transport: self.transport.build()?, auth: TokenAuth::new(self.token) })
///     }
/// }
///
/// # fn main() -> std::result::Result<(), Box<dyn std::error::Error>> {
/// let client = Client::new("token");
/// let local = Client::builder("token").base_url("http://127.0.0.1:9000").build()?;
/// let proxied = Client::builder("token")
///     .proxy("http://proxy.internal:3128")
///     .timeout(Duration::from_secs(20))
///     .build()?;
/// # let _ = (client, local, proxied);
/// # Ok(())
/// # }
/// ```
#[doc(hidden)]
#[macro_export]
macro_rules! transport_builder_methods {
    ($field:ident) => {
        /// Sends requests to another address: a test server, a proxy, a mock.
        ///
        /// A path in the URL is kept as a prefix of every request path. `build` checks
        /// the URL: it must be an absolute `http` or `https` URL without a user name,
        /// password, query or fragment (`Error::InvalidRequest` otherwise), and plain
        /// `http://` is accepted only for this machine (`localhost`, `127.0.0.0/8`,
        /// `::1`), unless [`allow_insecure_base_url`](Self::allow_insecure_base_url) is
        /// set (`Error::InsecureUrl` otherwise), so credentials do not travel
        /// unencrypted by mistake.
        pub fn base_url(mut self, url: impl ::std::convert::Into<::std::string::String>) -> Self {
            self.$field = self.$field.base_url(url);
            self
        }

        /// Allows a plain `http://` base URL of another host (a debugging proxy, a
        /// staging setup behind a VPN). Credentials then travel unencrypted.
        pub fn allow_insecure_base_url(mut self, allow: bool) -> Self {
            self.$field = self.$field.allow_insecure_base_url(allow);
            self
        }

        /// When failed requests are repeated (default: `RetryPolicy::default()`, three
        /// attempts for requests that are safe to repeat). See `RetryPolicy`.
        pub fn retry(mut self, policy: $crate::RetryPolicy) -> Self {
            self.$field = self.$field.retry(policy);
            self
        }

        /// Paces requests on the client side (default: none), for example
        /// `IntervalLimiter::per_key(Duration::from_secs(60))`. Asked once per call, not
        /// per retry. Pass an `Arc` of a limiter to share it between clients.
        pub fn rate_limiter(mut self, limiter: impl $crate::RateLimiter + 'static) -> Self {
            self.$field = self.$field.rate_limiter(limiter);
            self
        }

        /// The longest one attempt of a request may take, from connecting to the last
        /// byte of the answer (default: 60 s). A repeated request gets the time again.
        /// Past it the attempt fails with `Error::Transport`, whose `is_timeout()` is
        /// true.
        pub fn timeout(mut self, timeout: ::std::time::Duration) -> Self {
            self.$field = self.$field.timeout(timeout);
            self
        }

        /// The longest connecting to the host may take, TLS handshake included
        /// (default: 10 s).
        pub fn connect_timeout(mut self, timeout: ::std::time::Duration) -> Self {
            self.$field = self.$field.connect_timeout(timeout);
            self
        }

        /// Sends every request through this proxy: `http://host:port` or
        /// `https://host:port`, with `user:password@` if it needs them (sent as basic
        /// authentication). HTTPS to the bank is tunnelled through it, so the proxy does
        /// not see the requests.
        ///
        /// Without it the proxy of the environment is used (`HTTPS_PROXY`, `HTTP_PROXY`,
        /// `ALL_PROXY`, `NO_PROXY`), as most HTTP tools do. `build` checks the URL and
        /// refuses one that is not `http` or `https` with `Error::InvalidRequest`,
        /// without quoting it (it may hold a password); `Debug` of the builder does not
        /// show it either.
        pub fn proxy(mut self, url: impl ::std::convert::Into<::std::string::String>) -> Self {
            self.$field = self.$field.proxy(url);
            self
        }

        /// Trusts the CA certificates of `pem` (one or more
        /// `-----BEGIN CERTIFICATE-----` blocks) for the server's certificate, besides
        /// the system's roots: for a test host or a TLS-inspecting proxy with a private
        /// CA. The bank's hosts need none. Several calls add several roots.
        ///
        /// A TLS-inspecting proxy decrypts the traffic: it sees the token, every request
        /// and every answer. Trust its CA only for a proxy you control and trust with
        /// your credentials.
        ///
        /// `build` refuses a certificate that does not parse, and any root when no TLS
        /// feature (`rustls`, `native-tls`) is on, with `Error::InvalidRequest`.
        pub fn root_certificate(mut self, pem: impl ::std::convert::AsRef<[u8]>) -> Self {
            self.$field = self.$field.root_certificate(pem);
            self
        }

        $crate::__reqwest_0_13_builder_method!($field);
    };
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

    #[test]
    fn keeps_a_base_path_prefix() {
        let request = ApiRequest::get("/bank/currency")
            .query("a", "1 2")
            .query("b", "&");
        let base = Url::parse("http://127.0.0.1:9000/proxy/").unwrap();
        let url = join_url(
            &base,
            &request.path().unwrap(),
            request.query_string().as_deref(),
        );
        assert_eq!(
            url.as_str(),
            "http://127.0.0.1:9000/proxy/bank/currency?a=1+2&b=%26"
        );
        let base = Url::parse("https://api.monobank.ua").unwrap();
        let path = ApiRequest::get("/x/{id}")
            .param("id", "aZ09-._~!$&'()*+,;=:@ /?#")
            .path()
            .unwrap();
        let url = join_url(&base, &path, None);
        // The URL keeps the path as the SDK encoded it.
        assert_eq!(url.path(), path);
        assert_eq!(url.query(), None);
    }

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
        ] {
            assert!(guard(ok, false).is_ok(), "{ok}");
        }
        for bad in [
            "http://api.monobank.ua",
            "http://10.0.0.1",
            "http://localhost.evil.com",
            "http://127.0.0.1.evil.com",
            "http://[::ffff:127.0.0.1]",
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
