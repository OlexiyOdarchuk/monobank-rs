//! The blocking front-end: runs [`Call`]s on the calling thread, over ureq 3.
//!
//! The decisions are the async front-end's (`front`, `retry`,
//! [`IntervalLimiter`](crate::IntervalLimiter)); only the I/O differs: ureq instead of
//! reqwest, `std::thread::sleep` instead of tokio's timers. No tokio, no reqwest.

use std::fmt;
use std::io::Read;
use std::sync::Arc;
use std::time::Duration;

use ureq::unversioned::resolver::{DefaultResolver, ResolvedSocketAddrs, Resolver};
use ureq::unversioned::transport::{
    Buffers, ConnectionDetails, Connector, DefaultConnector, NextTimeout, Transport as Connection,
};
use url::Url;

use crate::auth::{Authorizer, SignableRequest};
use crate::call::Call;
use crate::error::{Error, Result};
use crate::front::{
    BodyEnd, CONNECT_TIMEOUT, Deferred, REQUEST_TIMEOUT, Verdict, after_repeat,
    announced_too_large, answer, broken_answer, check_max_response_size, check_proxy_url,
    checked_base_url, is_loopback, judge, record_attempt, record_outcome, request_headers,
    request_span, request_url, transport_failure, unread, url_origin, user_agent_value,
};
use crate::limit::{BlockingRateLimiter, RateLimitContext};
use crate::proxy_env::{EnvProxy, proxy_for};
use crate::request::{ApiRequest, DEFAULT_MAX_BODY, may_have_been_done};
use crate::retry::{Attempt, RetryPolicy, run_blocking};
use crate::secret::Secret;
use crate::transport_error::{NotSent, TransportError, not_an_end};
use crate::wire::{HeaderValue, Headers, Method, StatusCode};

/// Sends requests for an API crate's blocking client: base URL, retries, rate limit,
/// errors, tracing, as the async [`Transport`](crate::Transport) does, on the calling
/// thread.
///
/// Cheap to clone (an `Arc` inside); clones share the connection pool and the rate
/// limiter. Making one never fails and does no I/O.
#[doc(hidden)]
#[derive(Clone)]
pub struct Transport {
    inner: Arc<Inner>,
}

struct Inner {
    agent: ureq::Agent,
    /// A default base URL that does not parse is a bug of the API crate; `new` cannot
    /// fail, so it is reported by every call instead.
    base_url: std::result::Result<Url, Deferred>,
    retry: RetryPolicy,
    limiter: Option<Arc<dyn BlockingRateLimiter>>,
    max_response_size: usize,
    /// The environment's proxy cannot be used. `new` cannot fail, so every call says it.
    unusable_proxy: Option<Deferred>,
    /// `monobank-rs/<version>`, after the application's part if it set one.
    user_agent: HeaderValue,
}

impl Inner {
    /// The base URL, if requests can be sent to it.
    fn base_url(&self) -> Result<&Url> {
        let base_url = self.base_url.as_ref().map_err(Deferred::to_error)?;
        match &self.unusable_proxy {
            Some(deferred) => Err(deferred.to_error()),
            None => Ok(base_url),
        }
    }
}

impl fmt::Debug for Transport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("blocking::Transport")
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
        TransportBuilder::new(default_base_url).into_transport(
            None,
            &[],
            None,
            HeaderValue::from_static(crate::front::USER_AGENT),
        )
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

    /// Runs `call` on this thread: makes up to the retry policy's attempts if the request
    /// may be repeated (before each it waits for the rate limiter and then calls `auth`),
    /// and reads the answer with the call's own step. The blocking front-end of the
    /// `calls` layer.
    ///
    /// The body is read only up to a limit: the builder's `max_response_size` (8 MiB) for
    /// an expected status unless the request sets [`max_body`](ApiRequest::max_body),
    /// 64 KiB for any other.
    ///
    /// # Errors
    ///
    /// - [`Error::InvalidRequest`] if the route or a header is invalid, or `auth`
    ///   refuses; nothing is sent.
    /// - [`Error::RateLimiter`] if the rate limiter fails before the first attempt;
    ///   nothing is sent. If it fails before a repeat, the error is that of the attempt
    ///   before.
    /// - [`Error::Transport`] if the last attempt got no answer, or an expected status
    ///   whose body the call needs and it could not be read to its end.
    /// - [`Error::Api`] if the last answer had a status the request does not expect.
    /// - [`Error::ResponseTooLarge`] if the body of an expected answer is past the
    ///   limit. Not repeated.
    /// - What the call's step returns for the body ([`Error::Decode`] for JSON of
    ///   another shape).
    pub fn execute_call<T>(&self, mut call: Call<T>, auth: &dyn Authorizer) -> Result<T> {
        call.request_mut()
            .set_default_max_body(self.inner.max_response_size);
        let span = request_span(call.request());
        let _entered = span.enter();
        let result = self.run_call(call, auth, &span);
        record_outcome(&span, &result);
        result
    }

    fn run_call<T>(&self, call: Call<T>, auth: &dyn Authorizer, span: &tracing::Span) -> Result<T> {
        let (status, headers, body, lost) =
            self.send_attempts(call.request(), call.data_beside_code(), auth, span)?;
        // The time, as for an unexpected status: an API that answers some errors with an
        // expected status may send a `Retry-After` date in them (`Call::new_at`).
        let read = call.parse_at(
            &answer(status, &headers, &body),
            Some(jiff::Timestamp::now()),
        );
        read.map_err(|error| unread(error, lost))
    }

    /// Sends the attempts; returns the expected answer, with the error of
    /// [`Verdict::Expected`] if its end was lost.
    fn send_attempts(
        &self,
        request: &ApiRequest,
        data_beside_code: bool,
        auth: &dyn Authorizer,
        span: &tracing::Span,
    ) -> Result<(StatusCode, Headers, Vec<u8>, Option<Error>)> {
        let inner = &*self.inner;
        let base_url = inner.base_url()?;
        let url = request_url(base_url, request)?;
        let uri = http::Uri::try_from(url.as_str())
            .map_err(|_| Error::invalid("the request URL is not valid"))?;
        let path = request.path()?;
        let query_string = request.query_string();
        let method = *request.method();
        let headers = request_headers(request, &inner.user_agent)?;
        let slot = RateLimitContext::new(&method, request.route(), request.limiter_key_str());
        let admit = || match &inner.limiter {
            Some(limiter) => limiter.acquire_blocking(slot),
            None => Ok(()),
        };
        let body = request.body_bytes().unwrap_or_default();

        // Whether an earlier attempt may have reached the bank: a later 404 then says less.
        let mut went_out = false;
        run_blocking(&inner.retry, admit, |attempt| {
            record_attempt(span, attempt);
            let mut attempt_headers = headers.clone();
            if let Err(e) = auth.authorize(&mut SignableRequest::new(
                &method,
                &path,
                query_string.as_deref(),
                body,
                &mut attempt_headers,
            )) {
                return Attempt::NotSent(e);
            }
            let mut builder = http::Request::builder()
                .method(http::Method::from(method))
                .uri(uri.clone());
            match (
                builder.headers_mut(),
                http::HeaderMap::try_from(&attempt_headers),
            ) {
                (Some(slot), Ok(map)) => *slot = map,
                (_, Err(e)) => return Attempt::NotSent(e),
                (None, Ok(_)) => {
                    return Attempt::NotSent(Error::invalid("the request could not be built"));
                }
            }
            // A POST, PUT or PATCH without a body goes with `Content-Length: 0`: ureq
            // would send it as an empty chunked body, which some servers refuse.
            let sized = request.body_bytes().is_some()
                || [Method::POST, Method::PUT, Method::PATCH].contains(&method);
            let sent = if sized {
                builder.body(body).map(|r| unlogged(|| inner.agent.run(r)))
            } else {
                builder.body(()).map(|r| unlogged(|| inner.agent.run(r)))
            };
            let response = match sent {
                Ok(Ok(response)) => response,
                Ok(Err(e)) => {
                    let error = TransportError::from_ureq(e);
                    went_out |= error.may_have_arrived();
                    return transport_failure(request, error, went_out);
                }
                Err(_) => {
                    return Attempt::Done(Err(Error::invalid("the request could not be built")));
                }
            };
            let status = StatusCode::from(response.status());
            let response_headers = Headers::from(response.headers());
            let (_, mut response_body) = response.into_parts();
            if announced_too_large(request, status, response_body.content_length()) {
                span.record("status", status.as_u16());
                return Attempt::Done(Err(request.too_large(status)));
            }
            let limit = request.read_limit(status);
            let (body, end) = unlogged(|| read_capped(response_body.as_reader(), limit));
            span.record("status", status.as_u16());
            let whole = matches!(end, BodyEnd::Whole);
            let mut verdict = judge(
                request,
                data_beside_code,
                status,
                &response_headers,
                &body,
                end,
                Some(jiff::Timestamp::now()),
            );
            if went_out {
                verdict = after_repeat(request, status, &body, whole, verdict);
            }
            went_out |= may_have_been_done(status);
            match verdict {
                Verdict::Expected(lost) => {
                    Attempt::Done(Ok((status, response_headers, body, lost)))
                }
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
                // Reports of undocumented behaviour are the async front-end's (they
                // need its HTTP client); the error is the same.
                Verdict::Failed { error, .. } => Attempt::Done(Err(Error::Api(error))),
            }
        })
    }
}

/// Reads at most `limit` bytes and one more, to know whether there was more; returns what
/// was read (at most `limit` bytes) and how it ended. The rest is not read: ureq then
/// closes the connection instead of reusing it.
fn read_capped(reader: impl Read, limit: usize) -> (Vec<u8>, BodyEnd) {
    let mut body = Vec::new();
    let cap = u64::try_from(limit).unwrap_or(u64::MAX).saturating_add(1);
    // What came before an error stays in `body`.
    let result = reader.take(cap).read_to_end(&mut body);
    let end = if body.len() > limit {
        body.truncate(limit);
        BodyEnd::Exceeded
    } else {
        match result {
            Ok(_) => BodyEnd::Whole,
            Err(e) => BodyEnd::Broken(TransportError::from_ureq_body(e)),
        }
    };
    (body, end)
}

/// The settings of a blocking [`Transport`], shared by the blocking `Client::builder`
/// of every API crate (see
/// [`transport_builder_methods!`](crate::transport_builder_methods), `blocking` form).
#[doc(hidden)]
#[derive(Clone)]
#[must_use]
pub struct TransportBuilder {
    default_base_url: &'static str,
    /// As the user gave it: checked by `build`, so setting it cannot fail.
    base_url: Option<String>,
    allow_insecure: bool,
    connect_timeout: Option<Duration>,
    timeout: Option<Duration>,
    /// May hold the proxy's password; checked by `build`.
    proxy: Option<Secret>,
    /// PEM, as the user gave it; parsed by `build`.
    roots: Vec<Vec<u8>>,
    /// Checked by `client_identity`.
    identity: Option<crate::tls::UreqIdentity>,
    retry: RetryPolicy,
    limiter: Option<Arc<dyn BlockingRateLimiter>>,
    max_response_size: usize,
    /// The application's part of the `User-Agent`; checked by `build`.
    user_agent: Option<String>,
}

impl fmt::Debug for TransportBuilder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("blocking::TransportBuilder")
            .field("default_base_url", &self.default_base_url)
            // Only the origin: the text is not checked yet and may hold a password or
            // a query string.
            .field("base_url", &self.base_url.as_deref().map(url_origin))
            .field("allow_insecure", &self.allow_insecure)
            .field("connect_timeout", &self.connect_timeout)
            .field("timeout", &self.timeout)
            // The proxy URL may hold a password.
            .field("proxy", &self.proxy.is_some())
            .field("root_certificates", &self.roots.len())
            // Never the key.
            .field("client_identity", &self.identity.is_some())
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
    /// Defaults: `default_base_url`, a 10 s connect timeout, a 60 s timeout per
    /// attempt, no redirects, the proxy of the environment, [`RetryPolicy::default`],
    /// no rate limiter.
    pub fn new(default_base_url: &'static str) -> Self {
        Self {
            default_base_url,
            base_url: None,
            allow_insecure: false,
            connect_timeout: None,
            timeout: None,
            proxy: None,
            roots: Vec::new(),
            identity: None,
            retry: RetryPolicy::default(),
            limiter: None,
            max_response_size: DEFAULT_MAX_BODY,
            user_agent: None,
        }
    }

    /// The certificate (and its private key, both PEM) the client presents in the TLS
    /// handshake, for an API that knows the client by it (Open Banking). As the async
    /// client's: `cert_pem` the chain, leaf first; `key_pem` the leaf's key,
    /// unencrypted. With `rustls` (used for this client whenever it is compiled in) the
    /// key may be PKCS#8, SEC1 or PKCS#1, and one that does not belong to the
    /// certificate is refused here; with `native-tls` alone it must be PKCS#8, a key
    /// that does not belong fails the first request, and Windows refuses it here.
    ///
    /// # Errors
    ///
    /// [`Error::InvalidRequest`]: a certificate or key that is missing, encrypted, of a
    /// kind the TLS feature does not read, does not parse or (rustls) does not belong
    /// to the certificate; no TLS feature on. The message never quotes the key.
    #[doc(hidden)]
    #[cfg(any(feature = "rustls", feature = "native-tls"))]
    pub fn client_identity(mut self, cert_pem: &[u8], key_pem: &[u8]) -> Result<Self> {
        self.identity = Some(crate::tls::ureq_identity(cert_pem, key_pem)?);
        Ok(self)
    }

    /// See the other `client_identity`: without a TLS feature it always fails.
    ///
    /// # Errors
    ///
    /// [`Error::InvalidRequest`], always.
    #[doc(hidden)]
    #[cfg(not(any(feature = "rustls", feature = "native-tls")))]
    pub fn client_identity(self, cert_pem: &[u8], key_pem: &[u8]) -> Result<Self> {
        crate::tls::check_without_backend(cert_pem, key_pem).map(|()| self)
    }

    /// See [`transport_builder_methods!`](crate::transport_builder_methods). Checked by
    /// [`build`](Self::build).
    pub fn user_agent(mut self, app: impl Into<String>) -> Self {
        self.user_agent = Some(app.into());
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
    pub fn rate_limiter(mut self, limiter: impl BlockingRateLimiter + 'static) -> Self {
        self.limiter = Some(Arc::new(limiter));
        self
    }

    /// See [`transport_builder_methods!`](crate::transport_builder_methods). Checked by
    /// [`build`](Self::build).
    pub fn max_response_size(mut self, bytes: usize) -> Self {
        self.max_response_size = bytes;
        self
    }

    /// See [`transport_builder_methods!`](crate::transport_builder_methods).
    pub fn connect_timeout(mut self, timeout: Duration) -> Self {
        self.connect_timeout = Some(timeout);
        self
    }

    /// See [`transport_builder_methods!`](crate::transport_builder_methods).
    pub fn timeout(mut self, timeout: Duration) -> Self {
        self.timeout = Some(timeout);
        self
    }

    /// See [`transport_builder_methods!`](crate::transport_builder_methods). Checked by
    /// [`build`](Self::build).
    pub fn proxy(mut self, url: impl Into<String>) -> Self {
        self.proxy = Some(Secret::new(url));
        self
    }

    /// See [`transport_builder_methods!`](crate::transport_builder_methods). Checked by
    /// [`build`](Self::build). The blocking client trusts these roots **instead of** the
    /// system's: ureq cannot add a root to the platform's verifier.
    pub fn root_certificate(mut self, pem: impl AsRef<[u8]>) -> Self {
        self.roots.push(pem.as_ref().to_vec());
        self
    }

    /// The same as [`root_certificate`](Self::root_certificate) here: the blocking
    /// client's roots always replace the system's. It exists for the builders that
    /// promise that of both clients.
    pub fn trust_only_root_certificate(self, pem: impl AsRef<[u8]>) -> Self {
        self.root_certificate(pem)
    }

    /// Checks the settings the user gave and makes the transport.
    ///
    /// # Errors
    ///
    /// - [`Error::InvalidRequest`] if the base URL is not an absolute `http` or `https`
    ///   URL, or has a user name, password, query or fragment.
    /// - [`Error::InsecureUrl`] for a plain `http` base URL of a host that is not
    ///   loopback, unless [`allow_insecure_base_url`](Self::allow_insecure_base_url).
    /// - [`Error::InvalidRequest`] if a root certificate has no PEM block or does not
    ///   parse, or no TLS feature is on to use it; if the proxy URL is not an `http` or
    ///   `https` URL (the message does not quote it: it may hold a password).
    /// - [`Error::InvalidRequest`] if the environment names a proxy for the base URL that
    ///   ureq cannot use (SOCKS, or a login that is not UTF-8 once decoded) and no proxy is
    ///   set here.
    /// - [`Error::InvalidRequest`] for a [`max_response_size`](Self::max_response_size) of 0.
    /// - [`Error::InvalidRequest`] if the application name given to [`user_agent`](Self::user_agent)
    ///   is empty or has anything but visible ASCII and spaces (the message does not
    ///   quote it).
    pub fn build(mut self) -> Result<Transport> {
        let user_agent = user_agent_value(self.user_agent.as_deref())?;
        check_max_response_size(self.max_response_size)?;
        let proxy = self.proxy.take().map(|url| parse_proxy(&url)).transpose()?;
        let mut roots = Vec::new();
        for pem in std::mem::take(&mut self.roots) {
            roots.extend(crate::tls::ureq_roots(&pem)?);
        }
        let identity = self.identity.take();
        let transport = self.into_transport(proxy, &roots, identity.as_ref(), user_agent);
        transport.inner.base_url()?;
        Ok(transport)
    }

    fn into_transport(
        self,
        proxy: Option<ureq::Proxy>,
        roots: &[Root],
        identity: Option<&crate::tls::UreqIdentity>,
        user_agent: HeaderValue,
    ) -> Transport {
        let base_url = checked_base_url(
            self.base_url.as_deref(),
            self.default_base_url,
            self.allow_insecure,
        );
        let connect = self.connect_timeout.unwrap_or(CONNECT_TIMEOUT);
        let mut config = ureq::Agent::config_builder()
            // Statuses are the SDK's to judge, as with the async client.
            .http_status_as_error(false)
            // A redirect would carry the credential headers to wherever it points. The
            // APIs do not redirect; a 3xx comes back as an error instead.
            .max_redirects(0)
            // Resolving the name is bounded too. ureq gives it a budget of its own, so
            // the worst case is twice the connect timeout before a byte is sent.
            .timeout_resolve(Some(connect))
            .timeout_connect(Some(connect))
            .timeout_global(Some(self.timeout.unwrap_or(REQUEST_TIMEOUT)));
        config = crate::tls::ureq_tls(config, roots, identity);
        // Without one, the proxy of the environment, by the async client's rules
        // (`proxy_env`), not ureq's own reading of it, which would also take a SOCKS
        // proxy and then panic on every request. Not for this machine.
        let mut unusable_proxy = None;
        let proxy = proxy.or_else(|| {
            let base = base_url.as_ref().ok().filter(|url| !is_loopback(url))?;
            let is_cgi = std::env::var_os("REQUEST_METHOD").is_some();
            let url = match proxy_for(base, is_cgi, |name| std::env::var(name).ok())? {
                EnvProxy::Url(url) => url,
                // Someone who set one does not expect a direct connection.
                EnvProxy::Socks => {
                    unusable_proxy = Some(Deferred::Invalid(SOCKS_PROXY.into()));
                    return None;
                }
            };
            // ureq refuses some URLs that hyper-util uses, such as a password that is
            // not UTF-8 once decoded. The error does not quote the URL: it may hold the
            // password.
            ureq::Proxy::new(&url)
                .inspect_err(|_| {
                    unusable_proxy = Some(Deferred::Invalid(UNUSABLE_PROXY.into()));
                })
                .ok()
        });
        config = config.proxy(proxy);
        Transport {
            inner: Arc::new(Inner {
                agent: ureq::Agent::with_parts(
                    config.build(),
                    ConnectErrors(DefaultConnector::default()),
                    LookupErrors(DefaultResolver::default()),
                ),
                base_url,
                retry: self.retry,
                limiter: self.limiter,
                max_response_size: self.max_response_size,
                unusable_proxy,
                user_agent,
            }),
        }
    }
}

const SOCKS_PROXY: &str = "the environment names a SOCKS proxy (HTTPS_PROXY, HTTP_PROXY or \
     ALL_PROXY), which the blocking client cannot use: set an http:// or https:// proxy with \
     proxy(..) on the builder, add the host to NO_PROXY to connect directly, or use the async \
     client";

const UNUSABLE_PROXY: &str = "the environment names a proxy (HTTPS_PROXY, HTTP_PROXY or \
     ALL_PROXY) that the blocking client cannot use, for example with a user name or password \
     that is not UTF-8 once decoded: set a proxy with proxy(..) on the builder, or add the host \
     to NO_PROXY to connect directly";

/// Runs `io`, a step of ureq, with nothing of what the HTTP library logs meanwhile reaching
/// `tracing`: at `trace` ureq writes the bytes of the request and of the answer, the token
/// included, to `log`, which `tracing-subscriber` passes on. A logger of `log` itself is the
/// application's: the docs say what to turn off there.
fn unlogged<T>(io: impl FnOnce() -> T) -> T {
    tracing::dispatcher::with_default(&tracing::Dispatch::none(), io)
}

/// ureq's resolver, whose I/O errors say that they come from the lookup: ureq gives them
/// as it gives those of a connection already in use, after which a payment must not be
/// repeated.
#[derive(Debug)]
struct LookupErrors(DefaultResolver);

impl Resolver for LookupErrors {
    fn resolve(
        &self,
        uri: &http::Uri,
        config: &ureq::config::Config,
        timeout: NextTimeout,
    ) -> std::result::Result<ResolvedSocketAddrs, ureq::Error> {
        self.0
            .resolve(uri, config, timeout)
            .map_err(|error| match error {
                ureq::Error::Io(e) => ureq::Error::Io(NotSent::lookup(e)),
                other => other,
            })
    }
}

/// ureq's connector, whose I/O errors say that no connection was made. ureq calls it before
/// it writes the request, and not for a connection from its pool. The connections it makes
/// are [`Unbroken`].
#[derive(Debug)]
struct ConnectErrors(DefaultConnector);

impl Connector for ConnectErrors {
    type Out = Box<dyn Connection>;

    fn connect(
        &self,
        details: &ConnectionDetails<'_>,
        chained: Option<()>,
    ) -> std::result::Result<Option<Self::Out>, ureq::Error> {
        self.0
            .connect(details, chained)
            .map(|made| made.map(|connection| -> Self::Out { Box::new(Unbroken(connection)) }))
            .map_err(|error| match error {
                // Through a proxy ureq connects by this connector again: marked already.
                ureq::Error::Io(e) if !NotSent::is(&e) => ureq::Error::Io(NotSent::connect(e)),
                other => other,
            })
    }
}

/// A connection that breaks with an error. ureq takes three kinds of them for the normal end
/// of an answer that has no length ([`not_an_end`]), so a cut one would read as whole. A
/// connection the server closed as it should is no error, and stays the end.
///
/// One difference from the async client is left: ureq takes a chunked body that ends after
/// `0\r\n`, without the empty line, as whole. All of its data came.
#[derive(Debug)]
struct Unbroken(Box<dyn Connection>);

impl Unbroken {
    fn told<T>(result: std::result::Result<T, ureq::Error>) -> std::result::Result<T, ureq::Error> {
        result.map_err(|error| match error {
            ureq::Error::Io(e) => ureq::Error::Io(not_an_end(e)),
            other => other,
        })
    }
}

impl Connection for Unbroken {
    fn buffers(&mut self) -> &mut dyn Buffers {
        self.0.buffers()
    }

    fn transmit_output(
        &mut self,
        amount: usize,
        timeout: NextTimeout,
    ) -> std::result::Result<(), ureq::Error> {
        Self::told(self.0.transmit_output(amount, timeout))
    }

    fn maybe_await_input(
        &mut self,
        timeout: NextTimeout,
    ) -> std::result::Result<bool, ureq::Error> {
        Self::told(self.0.maybe_await_input(timeout))
    }

    fn await_input(&mut self, timeout: NextTimeout) -> std::result::Result<bool, ureq::Error> {
        Self::told(self.0.await_input(timeout))
    }

    fn is_open(&mut self) -> bool {
        self.0.is_open()
    }

    fn is_tls(&self) -> bool {
        self.0.is_tls()
    }
}

/// The roots the user gave, as the TLS backend of this build takes them.
#[cfg(any(feature = "rustls", feature = "native-tls"))]
type Root = ureq::tls::Certificate<'static>;
#[cfg(not(any(feature = "rustls", feature = "native-tls")))]
type Root = core::convert::Infallible;

/// A proxy for all requests: `http://` or `https://`, user name and password allowed.
/// The messages never quote the URL, which may hold the password.
fn parse_proxy(url: &Secret) -> Result<ureq::Proxy> {
    let parsed = check_proxy_url(url.expose_secret())?;
    ureq::Proxy::new(parsed.as_str()).map_err(|_| Error::invalid("the proxy URL is not valid"))
}
