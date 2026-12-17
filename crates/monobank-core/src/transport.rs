//! The one HTTP path of every API crate.

use std::borrow::Cow;
use std::fmt;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use bytes::{Bytes, BytesMut};
use reqwest::Url;
use reqwest::header::{ACCEPT, HeaderName, HeaderValue, USER_AGENT as USER_AGENT_HEADER};
use serde::de::DeserializeOwned;
use tracing::Instrument;
use tracing::field::Empty;
use url::Host;

use crate::auth::{Authorizer, SignableRequest};
use crate::error::{ApiError, DecodeError, Error, MAX_ERROR_READ, ResponseTooLarge, Result};
use crate::limit::{RateLimitContext, RateLimiter};
use crate::request::{ApiRequest, ApiResponse, DEFAULT_MAX_BODY, RetryClass};
use crate::retry::{
    Attempt, RetryPolicy, is_retryable_status, is_retryable_transport, run_with_retries,
};

/// The `User-Agent` of every request.
pub const USER_AGENT: &str = concat!("monobank-rs/", env!("CARGO_PKG_VERSION"));

const IDEMPOTENCY_KEY: HeaderName = HeaderName::from_static("idempotency-key");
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
/// one tries again. To see a TLS start-up failure when the app starts instead, build the
/// `reqwest::Client` yourself and pass it to [`TransportBuilder::http_client`]: then
/// nothing is lazy, and the client can share a connection pool with the rest of the app.
#[doc(hidden)]
#[derive(Clone)]
pub struct Transport {
    inner: Arc<Inner>,
}

struct Inner {
    http: Http,
    /// A default base URL that does not parse is a bug of the API crate; `new` cannot
    /// fail, so it is reported by every call instead.
    base_url: std::result::Result<Url, Deferred>,
    retry: RetryPolicy,
    limiter: Option<Arc<dyn RateLimiter>>,
}

enum Http {
    /// The user's own client.
    Given(reqwest::Client),
    /// The SDK's client, built on first use.
    Lazy {
        configure: Vec<ConfigureClient>,
        client: OnceLock<reqwest::Client>,
    },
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

    /// The base URL requests go to (`None` if the default one is invalid).
    #[must_use]
    pub fn base_url(&self) -> Option<&Url> {
        self.inner.base_url.as_ref().ok()
    }

    /// The HTTP client, building the SDK's own on first use.
    fn http(&self) -> Result<&reqwest::Client> {
        match &self.inner.http {
            Http::Given(client) => Ok(client),
            Http::Lazy { configure, client } => {
                if let Some(built) = client.get() {
                    return Ok(built);
                }
                // Not under a lock: two first calls may both build, one result is
                // kept. A failure is not stored, so the next call tries again.
                let built = default_http_client(configure)?;
                let _ = client.set(built);
                client
                    .get()
                    .ok_or_else(|| Error::invalid("the HTTP client could not be stored"))
            }
        }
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
        let (method, route) = (request.method.clone(), request.route);
        let response = self.execute_bytes(request, auth).await?;
        let raw = response.body.trim_ascii();
        let json = if raw.is_empty() {
            b"null".as_slice()
        } else {
            raw
        };
        match serde_json::from_slice(json) {
            Ok(body) => Ok(ApiResponse {
                status: response.status,
                headers: response.headers,
                body,
            }),
            Err(source) => Err(Error::Decode(DecodeError::new(
                method,
                route,
                response.status,
                source,
                &response.body,
            ))),
        }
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
        // Only the template of the path: the filled path holds ids, the query holds
        // more, and the body and headers hold personal data and credentials.
        let span = tracing::info_span!(
            "monobank.request",
            method = %request.method,
            path = request.route,
            status = Empty,
            attempt = Empty,
        );
        self.send_attempts(request, auth, &span)
            .instrument(span.clone())
            .await
    }

    async fn send_attempts(
        &self,
        request: ApiRequest,
        auth: &dyn Authorizer,
        span: &tracing::Span,
    ) -> Result<ApiResponse<Bytes>> {
        let inner = &*self.inner;
        let base_url = inner.base_url.as_ref().map_err(Deferred::to_error)?;
        let target = request.target(base_url)?;
        let http = self.http()?;
        let ApiRequest {
            method,
            route,
            mut headers,
            body,
            retry,
            expect,
            limiter_key,
            max_body,
            ..
        } = request;
        let max_body = max_body.unwrap_or(DEFAULT_MAX_BODY);
        headers
            .entry(ACCEPT)
            .or_insert(HeaderValue::from_static("application/json"));
        headers
            .entry(USER_AGENT_HEADER)
            .or_insert(HeaderValue::from_static(USER_AGENT));
        let max_attempts = match &retry {
            RetryClass::Never => 1,
            RetryClass::Safe => inner.retry.attempts(),
            RetryClass::Idempotent(key) => {
                let value = HeaderValue::from_str(key.as_str()).map_err(|_| {
                    Error::invalid("the idempotency key is not a valid header value")
                })?;
                headers.insert(IDEMPOTENCY_KEY, value);
                inner.retry.attempts()
            }
        };
        if let Some(limiter) = &inner.limiter {
            limiter
                .acquire(RateLimitContext::new(
                    &method,
                    route,
                    limiter_key.as_deref(),
                ))
                .await?;
        }

        // Shared references only: each attempt's future copies them.
        let (method, target, headers, body) = (&method, &target, &headers, &body);
        run_with_retries(&inner.retry, max_attempts, |attempt| async move {
            span.record("attempt", attempt);
            let mut attempt_headers = headers.clone();
            if let Err(e) = auth.authorize(&mut SignableRequest::new(
                method,
                &target.path,
                target.query.as_deref(),
                body.as_deref().unwrap_or_default(),
                &mut attempt_headers,
            )) {
                return Attempt::Done(Err(e));
            }
            let mut builder = http
                .request(method.clone(), target.url.clone())
                .headers(attempt_headers);
            if let Some(body) = body {
                builder = builder.body(body.clone());
            }
            let response = match builder.send().await {
                Ok(response) => response,
                Err(e) => return transport_failure(e),
            };
            let status = response.status();
            let response_headers = response.headers().clone();
            let expected = expect.contains(&status);
            // An unexpected status gets the small error limit, so a proxy's page cannot
            // fill memory before the status is looked at.
            let limit = if expected { max_body } else { MAX_ERROR_READ };
            let too_large = || {
                span.record("status", status.as_u16());
                Attempt::Done(Err(Error::ResponseTooLarge(ResponseTooLarge::new(
                    method.clone(),
                    route,
                    status,
                    limit,
                ))))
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
                Err(e) => return transport_failure(e),
            };
            span.record("status", status.as_u16());
            if expected {
                if read.exceeded {
                    return too_large();
                }
                return Attempt::Done(Ok(ApiResponse {
                    status,
                    headers: response_headers,
                    body: read.body,
                }));
            }
            // An error body that was cut at the limit is not parsed for a message: it may
            // still be valid JSON (a short object followed by blanks), so `from_response`
            // skips every body that reaches the limit. The status classifies it, as it
            // does for any other.
            let error = ApiError::from_response(
                method.clone(),
                route,
                &target.path,
                status,
                &response_headers,
                &read.body,
            );
            if is_retryable_status(status) && !error.is_edge_block() {
                let hint = error.retry_after();
                Attempt::Retry {
                    error: Error::Api(error),
                    status: Some(status),
                    hint,
                }
            } else {
                Attempt::Done(Err(Error::Api(error)))
            }
        })
        .await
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
fn transport_failure<T>(e: reqwest::Error) -> Attempt<T> {
    let retryable = is_retryable_transport(&e);
    let error = Error::transport(e);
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
    http: Option<reqwest::Client>,
    configure: Vec<ConfigureClient>,
    retry: RetryPolicy,
    limiter: Option<Arc<dyn RateLimiter>>,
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
            .field("own_http_client", &self.http.is_some())
            .field("configured_default_client", &!self.configure.is_empty())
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
            http: None,
            configure: Vec::new(),
            retry: RetryPolicy::default(),
            limiter: None,
        }
    }

    /// Adjusts the SDK's own HTTP client, for what an API crate needs on top of the
    /// defaults (Open Banking: the mTLS identity). `configure` gets the builder with
    /// the timeouts and the TLS backend already set; redirects stay off whatever it
    /// does. Several calls apply in order. Ignored if the user gives their own client
    /// with `http_client` (then they must add, say, the identity to it themselves).
    ///
    /// It runs when the client is built, on the first request, and again if that build
    /// failed: clone what it needs (a `reqwest::Identity` is cheap to clone).
    pub fn configure_default_client(
        mut self,
        configure: impl Fn(reqwest::ClientBuilder) -> reqwest::ClientBuilder + Send + Sync + 'static,
    ) -> Self {
        self.configure.push(Arc::new(configure));
        self
    }

    /// Presents a client certificate in the TLS handshake (mutual TLS, Open Banking's
    /// QWAC) from the SDK's own HTTP client. `cert_pem` is the certificate chain, leaf
    /// first; `key_pem` the leaf's private key. Ignored if the user gives their own
    /// client with `http_client` (check [`has_http_client`](Self::has_http_client)).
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
        Ok(self.configure_default_client(move |builder| {
            // Runs after `default_http_client` picked native-tls (if on), so this client
            // alone switches to the backend its identity was made for.
            #[cfg(feature = "rustls")]
            let builder = builder.tls_backend_rustls();
            builder.identity(identity.clone())
        }))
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

    /// Trusts the certificates of `pem` (one or more `CERTIFICATE` blocks) as roots in
    /// the SDK's own HTTP client, besides the system's roots: for a test host served by
    /// a private CA. Ignored if the user gives their own client with `http_client`.
    ///
    /// # Errors
    ///
    /// [`Error::InvalidRequest`] if `pem` has no certificate, a certificate does not
    /// parse, or no TLS feature is on.
    #[cfg(any(feature = "rustls", feature = "native-tls"))]
    pub fn root_certificate(self, pem: &[u8]) -> Result<Self> {
        let roots = crate::tls::root_certificates(pem)?;
        Ok(self.configure_default_client(move |builder| {
            builder.tls_certs_merge(roots.iter().cloned())
        }))
    }

    /// See the other `root_certificate`: without a TLS feature it always fails.
    ///
    /// # Errors
    ///
    /// [`Error::InvalidRequest`], always.
    #[cfg(not(any(feature = "rustls", feature = "native-tls")))]
    pub fn root_certificate(self, pem: &[u8]) -> Result<Self> {
        crate::tls::check_root_without_backend(pem).map(|()| self)
    }

    /// Whether the user gave their own HTTP client with
    /// [`http_client`](Self::http_client); the settings of the SDK's own client
    /// ([`configure_default_client`](Self::configure_default_client),
    /// [`client_identity`](Self::client_identity)) then do not apply.
    #[must_use]
    pub fn has_http_client(&self) -> bool {
        self.http.is_some()
    }

    /// See [`transport_builder_methods!`](crate::transport_builder_methods).
    pub fn http_client(mut self, client: reqwest::Client) -> Self {
        self.http = Some(client);
        self
    }

    /// See [`transport_builder_methods!`](crate::transport_builder_methods). Checked by
    /// [`build`](Self::build).
    pub fn base_url(mut self, url: impl Into<String>) -> Self {
        self.base_url = Some(url.into());
        self
    }

    /// See [`transport_builder_methods!`](crate::transport_builder_methods).
    pub fn allow_insecure_base_url(mut self, allow: bool) -> Self {
        self.allow_insecure = allow;
        self
    }

    /// See [`transport_builder_methods!`](crate::transport_builder_methods).
    pub fn retry(mut self, policy: RetryPolicy) -> Self {
        self.retry = policy;
        self
    }

    /// See [`transport_builder_methods!`](crate::transport_builder_methods).
    pub fn rate_limiter(mut self, limiter: impl RateLimiter + 'static) -> Self {
        self.limiter = Some(Arc::new(limiter));
        self
    }

    /// Checks the settings the user gave and makes the transport. The SDK's own HTTP
    /// client is built later, on the first request (see [`Transport`]).
    ///
    /// # Errors
    ///
    /// - [`Error::InvalidRequest`] if the base URL is not an absolute `http` or `https`
    ///   URL, or has a user name, password, query or fragment (for the default base
    ///   URL: a bug of the API crate).
    /// - [`Error::InsecureUrl`] for a plain `http` base URL of a host that is not
    ///   loopback, unless [`allow_insecure_base_url`](Self::allow_insecure_base_url).
    pub fn build(self) -> Result<Transport> {
        let transport = self.into_transport();
        if let Err(deferred) = &transport.inner.base_url {
            return Err(deferred.to_error());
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
        let http = match self.http {
            Some(client) => Http::Given(client),
            None => Http::Lazy {
                configure: self.configure,
                client: OnceLock::new(),
            },
        };
        Transport {
            inner: Arc::new(Inner {
                http,
                base_url,
                retry: self.retry,
                limiter: self.limiter,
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

fn default_http_client(configure: &[ConfigureClient]) -> Result<reqwest::Client> {
    let builder = reqwest::Client::builder()
        .connect_timeout(CONNECT_TIMEOUT)
        .timeout(REQUEST_TIMEOUT);
    #[cfg(feature = "native-tls")]
    let builder = builder.tls_backend_native();
    // Named, not left to reqwest's default: if another crate of the build turns on
    // reqwest's native-tls, reqwest would pick it although this crate asked for rustls.
    #[cfg(all(feature = "rustls", not(feature = "native-tls")))]
    let builder = builder.tls_backend_rustls();
    let builder = configure.iter().fold(builder, |b, f| f(b));
    // Set last, so no adjustment can turn it back on: a redirect would carry the token
    // headers to wherever it points. The APIs do not redirect; a 3xx comes back as an
    // error instead.
    builder
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(Error::transport)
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
/// [`TransportBuilder`] field. It adds `http_client`, `base_url`,
/// `allow_insecure_base_url`, `retry` and `rate_limiter`, documented for users of that
/// crate.
///
/// The pattern of every API crate: `Client::new` never fails (the HTTP client is built
/// on the first call), `builder()...build()` checks what the user configured. Who wants
/// a TLS start-up failure when the app starts, not on the first call, builds the
/// `reqwest::Client` and passes it with `Client::builder(..).http_client(..)`: then
/// nothing is lazy, and the client can share a connection pool with the rest of the app.
///
/// ```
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
///
/// // A TLS start-up failure shows up here, not on the first call.
/// let http = monobank_core::reqwest::Client::builder()
///     .redirect(monobank_core::reqwest::redirect::Policy::none())
///     .build()?;
/// let eager = Client::builder("token").http_client(http).build()?;
/// # let _ = (client, local, eager);
/// # Ok(())
/// # }
/// ```
#[doc(hidden)]
#[macro_export]
macro_rules! transport_builder_methods {
    ($field:ident) => {
        /// Uses your own HTTP client: for a proxy, other timeouts, your own TLS
        /// settings, or one connection pool for several clients.
        ///
        /// It must be the `reqwest` version this SDK uses (re-exported as
        /// `monobank_core::reqwest`). The SDK's own client has a 10 s connect timeout,
        /// a 60 s request timeout and does not follow redirects: a redirect would carry
        /// your credentials to wherever it points. Turn redirects off in yours too
        /// (`reqwest::redirect::Policy::none()`).
        ///
        /// Without it the SDK builds its own client on the first request, so a TLS
        /// start-up failure shows up on that call. Pass a client built when the app
        /// starts to see such a failure there instead; it can also share a connection
        /// pool with the rest of the app.
        pub fn http_client(mut self, client: $crate::reqwest::Client) -> Self {
            self.$field = self.$field.http_client(client);
            self
        }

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
    };
}

#[cfg(test)]
mod tests {
    use super::*;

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
