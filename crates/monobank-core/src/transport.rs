//! The one HTTP path of every API crate.

use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use reqwest::Url;
use reqwest::header::{ACCEPT, HeaderName, HeaderValue, USER_AGENT as USER_AGENT_HEADER};
use serde::de::DeserializeOwned;
use tracing::Instrument;
use tracing::field::Empty;
use url::Host;

use crate::auth::{Authorizer, SignableRequest};
use crate::error::{ApiError, DecodeError, Error, Result};
use crate::limit::{RateLimitContext, RateLimiter};
use crate::request::{ApiRequest, ApiResponse, RetryClass};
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
/// limiter. Built with [`TransportBuilder`].
#[doc(hidden)]
#[derive(Clone)]
pub struct Transport {
    inner: Arc<Inner>,
}

struct Inner {
    http: reqwest::Client,
    base_url: Url,
    retry: RetryPolicy,
    limiter: Option<Arc<dyn RateLimiter>>,
}

impl fmt::Debug for Transport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Transport")
            .field("base_url", &self.inner.base_url.as_str())
            .field("retry", &self.inner.retry)
            .field("rate_limiter", &self.inner.limiter.is_some())
            .finish_non_exhaustive()
    }
}

impl Transport {
    /// A builder whose base URL is `default_base_url` unless the user sets another.
    pub fn builder(default_base_url: &'static str) -> TransportBuilder {
        TransportBuilder::new(default_base_url)
    }

    /// The base URL requests go to.
    #[must_use]
    pub fn base_url(&self) -> &Url {
        &self.inner.base_url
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
    /// # Errors
    ///
    /// - [`Error::InvalidRequest`] if the route or a header is invalid, or `auth`
    ///   refuses; nothing is sent.
    /// - [`Error::RateLimiter`] if the rate limiter fails; nothing is sent.
    /// - [`Error::Transport`] if the last attempt got no answer.
    /// - [`Error::Api`] if the last answer had a status `request` does not expect.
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
        let target = request.target(&inner.base_url)?;
        let ApiRequest {
            method,
            route,
            mut headers,
            body,
            retry,
            expect,
            limiter_key,
            ..
        } = request;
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
            let mut builder = inner
                .http
                .request(method.clone(), target.url.clone())
                .headers(attempt_headers);
            if let Some(body) = body {
                builder = builder.body(body.clone());
            }
            let outcome = match builder.send().await {
                Ok(response) => {
                    let status = response.status();
                    let headers = response.headers().clone();
                    response.bytes().await.map(|body| (status, headers, body))
                }
                Err(e) => Err(e),
            };
            let (status, response_headers, response_body) = match outcome {
                Ok(parts) => parts,
                Err(e) => {
                    let retryable = is_retryable_transport(&e);
                    let error = Error::transport(e);
                    return if retryable {
                        Attempt::Retry {
                            error,
                            status: None,
                            hint: None,
                        }
                    } else {
                        Attempt::Done(Err(error))
                    };
                }
            };
            span.record("status", status.as_u16());
            if expect.contains(&status) {
                return Attempt::Done(Ok(ApiResponse {
                    status,
                    headers: response_headers,
                    body: response_body,
                }));
            }
            let error = ApiError::from_response(
                method.clone(),
                route,
                &target.path,
                status,
                &response_headers,
                &response_body,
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

/// The settings of a [`Transport`], shared by the `Client::builder` of every API crate
/// (see [`transport_builder_methods!`](crate::transport_builder_methods)).
#[doc(hidden)]
#[must_use]
pub struct TransportBuilder {
    default_base_url: &'static str,
    base_url: Option<Url>,
    allow_insecure: bool,
    http: Option<reqwest::Client>,
    configure: Vec<ConfigureClient>,
    retry: RetryPolicy,
    limiter: Option<Arc<dyn RateLimiter>>,
}

type ConfigureClient =
    Box<dyn FnOnce(reqwest::ClientBuilder) -> reqwest::ClientBuilder + Send + Sync>;

impl fmt::Debug for TransportBuilder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TransportBuilder")
            .field("default_base_url", &self.default_base_url)
            .field("base_url", &self.base_url.as_ref().map(Url::as_str))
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
    pub fn configure_default_client(
        mut self,
        configure: impl FnOnce(reqwest::ClientBuilder) -> reqwest::ClientBuilder + Send + Sync + 'static,
    ) -> Self {
        self.configure.push(Box::new(configure));
        self
    }

    /// See [`transport_builder_methods!`](crate::transport_builder_methods).
    pub fn http_client(mut self, client: reqwest::Client) -> Self {
        self.http = Some(client);
        self
    }

    /// See [`transport_builder_methods!`](crate::transport_builder_methods).
    ///
    /// # Errors
    ///
    /// [`Error::InvalidRequest`] if `url` is not an absolute `http` or `https` URL
    /// without user name, password, query or fragment.
    pub fn base_url(mut self, url: &str) -> Result<Self> {
        self.base_url = Some(parse_base_url(url)?);
        Ok(self)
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

    /// Checks the settings and builds the transport.
    ///
    /// # Errors
    ///
    /// - [`Error::InsecureUrl`] for a plain `http` base URL of a host that is not
    ///   loopback, unless [`allow_insecure_base_url`](Self::allow_insecure_base_url).
    /// - [`Error::InvalidRequest`] if the default base URL is invalid (a bug of the
    ///   API crate).
    /// - [`Error::Transport`] if the default HTTP client cannot be built (the TLS
    ///   backend failed to start).
    pub fn build(self) -> Result<Transport> {
        let base_url = match self.base_url {
            Some(url) => url,
            None => parse_base_url(self.default_base_url)?,
        };
        // Checked here, not in `base_url`, so the order of the builder calls does not
        // matter.
        ensure_secure_url(&base_url, self.allow_insecure)?;
        let http = match self.http {
            Some(client) => client,
            None => default_http_client(self.configure)?,
        };
        Ok(Transport {
            inner: Arc::new(Inner {
                http,
                base_url,
                retry: self.retry,
                limiter: self.limiter,
            }),
        })
    }
}

fn default_http_client(configure: Vec<ConfigureClient>) -> Result<reqwest::Client> {
    let builder = reqwest::Client::builder()
        .connect_timeout(CONNECT_TIMEOUT)
        .timeout(REQUEST_TIMEOUT);
    #[cfg(feature = "native-tls")]
    let builder = builder.tls_backend_native();
    let builder = configure.into_iter().fold(builder, |b, f| f(b));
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
/// ```
/// use monobank_core::{Result, Transport, TransportBuilder};
///
/// pub struct ClientBuilder {
///     transport: TransportBuilder,
/// }
///
/// impl ClientBuilder {
///     monobank_core::transport_builder_methods!(transport);
///
///     pub fn build(self) -> Result<Transport> {
///         self.transport.build()
///     }
/// }
///
/// # fn main() -> Result<()> {
/// let transport = ClientBuilder { transport: Transport::builder("https://api.monobank.ua") }
///     .base_url("http://127.0.0.1:9000")?
///     .build()?;
/// # let _ = transport;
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
        pub fn http_client(mut self, client: $crate::reqwest::Client) -> Self {
            self.$field = self.$field.http_client(client);
            self
        }

        /// Sends requests to another address: a test server, a proxy, a mock.
        ///
        /// A path in the URL is kept as a prefix of every request path. Plain `http://`
        /// is accepted only for this machine (`localhost`, `127.0.0.0/8`, `::1`), unless
        /// [`allow_insecure_base_url`](Self::allow_insecure_base_url) is set: the build
        /// fails otherwise, so credentials do not travel unencrypted by mistake.
        ///
        /// # Errors
        ///
        /// `Error::InvalidRequest` if `url` is not an absolute `http` or `https` URL,
        /// or has a user name, password, query or fragment.
        pub fn base_url(mut self, url: &str) -> $crate::Result<Self> {
            self.$field = self.$field.base_url(url)?;
            Ok(self)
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
            .unwrap()
            .allow_insecure_base_url(true)
            .build();
        assert!(built.is_ok());
        let refused = Transport::builder("https://api.monobank.ua")
            .base_url("http://example.com")
            .unwrap()
            .build();
        assert!(matches!(refused, Err(Error::InsecureUrl(_))));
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
