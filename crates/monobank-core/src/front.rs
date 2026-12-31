//! What the SDK's front-ends with an operating system (async on tokio, blocking on ureq)
//! share: base URLs, the headers every request gets, and what an answer means for the
//! call. One copy, so the front-ends cannot drift apart; each only does its own I/O.

use std::borrow::Cow;
use std::time::Duration;

use url::{Host, Url};

use crate::call::Answer;
use crate::error::{ApiError, Error, Result};
use crate::request::{ApiRequest, Repeat404, RetryClass};
use crate::retry::Attempt;
use crate::transport_error::TransportError;
use crate::url_text::{ensure_explicit_host, has_explicit_host};
use crate::wire::{HeaderValue, Headers, StatusCode};

/// The SDK's part of the `User-Agent`: the whole header by default, and its end when the
/// application adds its own part with a builder's `user_agent`. A request that sets the
/// header itself replaces it.
pub const USER_AGENT: &str = concat!("monobank-rs/", env!("CARGO_PKG_VERSION"));

/// The `User-Agent` of a client: [`USER_AGENT`], with the application's own part
/// before it when one is set (`myshop/2.1 monobank-rs/<version>`, #361).
///
/// Spaces and tabs around the part are dropped. What is left must not be empty and may
/// hold only visible ASCII and spaces (0x20 to 0x7E): no tab, line break or other
/// control character, no C1 control, no U+2028 or U+2029, no other non-ASCII. That is
/// stricter than a header value has to be, but a product name never needs more, and a
/// proxy or log line can then not be confused by it. The error names the header, never
/// the value.
pub(crate) fn user_agent_value(app: Option<&str>) -> Result<HeaderValue> {
    let Some(app) = app else {
        return Ok(HeaderValue::from_static(USER_AGENT));
    };
    let app = app.trim_matches([' ', '\t']);
    if app.is_empty() {
        return Err(Error::invalid(
            "the application part of the user-agent header is empty",
        ));
    }
    if !app.bytes().all(|b| (0x20..=0x7e).contains(&b)) {
        return Err(Error::invalid(
            "the application part of the user-agent header may hold only visible ASCII \
             and spaces",
        ));
    }
    Ok(HeaderValue::from(format!("{app} {USER_AGENT}")))
}

pub(crate) const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
pub(crate) const REQUEST_TIMEOUT: Duration = Duration::from_secs(60);

/// A configuration error kept for the first call. `Error` is not `Clone`.
#[derive(Clone)]
pub(crate) enum Deferred {
    Invalid(Cow<'static, str>),
    Insecure(String),
}

impl Deferred {
    pub(crate) fn from_error(error: Error) -> Self {
        match error {
            Error::InsecureUrl(origin) => Self::Insecure(origin),
            Error::InvalidRequest(e) => Self::Invalid(Cow::Owned(e.message().to_owned())),
            _ => Self::Invalid(Cow::Borrowed("the base URL is invalid")),
        }
    }

    pub(crate) fn to_error(&self) -> Error {
        match self {
            Self::Invalid(message) => Error::invalid(message.clone()),
            Self::Insecure(origin) => Error::InsecureUrl(origin.clone()),
        }
    }
}

/// The base URL a transport sends to, checked: `default` unless the user gave one.
pub(crate) fn checked_base_url(
    user: Option<&str>,
    default: &'static str,
    allow_insecure: bool,
) -> std::result::Result<Url, Deferred> {
    parse_base_url(user.unwrap_or(default))
        // Checked here, not when the URL is set, so the order of the builder calls does
        // not matter.
        .and_then(|url| ensure_secure_url(&url, allow_insecure).map(|()| url))
        .map_err(Deferred::from_error)
}

/// The URL of a request: the base URL's path, then the API path, then the query.
pub(crate) fn join_url(base: &Url, path: &str, query: Option<&str>) -> Url {
    let mut url = base.clone();
    let prefix = base.path().trim_end_matches('/');
    url.set_path(&format!("{prefix}{path}"));
    // Form-encoded already: only ASCII letters, digits, `*-._+%=&`, which the URL keeps.
    url.set_query(query);
    url
}

/// The URL `request` goes to from `base`.
pub(crate) fn request_url(base: &Url, request: &ApiRequest) -> Result<Url> {
    let path = request.path()?;
    Ok(join_url(base, &path, request.query_string().as_deref()))
}

/// The headers of `request` plus what every request carries (`Accept`, the client's
/// `User-Agent`), checked: a header a header cannot carry fails the call before the
/// limiter is asked. A `User-Agent` the request sets itself wins.
pub(crate) fn request_headers(request: &ApiRequest, user_agent: &HeaderValue) -> Result<Headers> {
    let mut headers = request.headers().into_owned();
    headers.entry_or_insert("accept", HeaderValue::from_static("application/json"));
    headers.entry_or_insert("user-agent", user_agent.clone());
    headers.check()?;
    Ok(headers)
}

/// The span of one call. Only the template of the path: the filled path holds ids, the
/// query holds more, and the body and headers hold personal data and credentials.
pub(crate) fn request_span(request: &ApiRequest) -> tracing::Span {
    tracing::info_span!(
        "monobank.request",
        method = %request.method(),
        path = request.route(),
        status = tracing::field::Empty,
        attempt = tracing::field::Empty,
    )
}

/// Whether the length the host announces for an answer already puts its body past the
/// limit, so nothing needs reading. Only for an expected status: an error body is read
/// up to its own small limit and cut there. A host can lie (or send no length), so the
/// read counts too.
pub(crate) fn announced_too_large(
    request: &ApiRequest,
    status: StatusCode,
    content_length: Option<u64>,
) -> bool {
    request.expects(status)
        && content_length
            .is_some_and(|len| len > u64::try_from(request.read_limit(status)).unwrap_or(u64::MAX))
}

/// What an answer means for the call, once its body was read up to
/// [`ApiRequest::read_limit`].
#[derive(Debug)]
pub(crate) enum Verdict {
    /// An expected status with the whole body: the call's step reads it.
    Expected,
    /// An expected status whose body went past the limit: not repeated.
    TooLarge(Error),
    /// A temporary failure: repeated if the policy has attempts left.
    Retry {
        error: Error,
        status: StatusCode,
        hint: Option<Duration>,
    },
    /// The final answer with a status the request does not expect. `whole` is false for
    /// a body cut at the limit, which is not looked at (for a message or a report).
    Failed {
        error: ApiError,
        // The async front-end's report reads it; the blocking one has no reports.
        #[cfg_attr(not(feature = "tokio"), allow(dead_code))]
        whole: bool,
    },
}

/// Whether an answer with `status` leaves open that the attempt reached the bank and was
/// carried out: 408 or 5xx. A 429 or any other 4xx is a refusal.
pub(crate) fn may_have_arrived(status: StatusCode) -> bool {
    status == StatusCode::REQUEST_TIMEOUT || status.is_server_error()
}

/// Whether the bank deduplicates `request` by a key.
fn is_keyed(request: &ApiRequest) -> bool {
    matches!(request.retry, RetryClass::Idempotent(_))
}

/// Whether a `status` on a repeated attempt has a meaning of its own for `request`
/// ([`after_repeat`]), even when its body is lost.
pub(crate) fn repeat_says(request: &ApiRequest, status: StatusCode) -> bool {
    status.is_client_error() && (request.repeat_404.is_some() || is_keyed(request))
}

/// The verdict on an answer with `status` to an attempt of `request`, given that an
/// earlier one may have reached the bank. For a request whose crate said what that means
/// ([`ApiRequest::gone_if_repeated`], [`ApiRequest::unknown_if_repeated`]): a 404 with an
/// empty body or a JSON object says the object of a single delete is gone; any other 404 may come
/// from a gateway, and any other 4xx may only mean that the earlier attempt worked, so
/// the error says so. A 4xx to a call with an idempotency key says so too: a caller who
/// reads it as a clean refusal could pay again with a new key. `whole` is `false` for a
/// body cut or lost.
pub(crate) fn after_repeat(
    request: &ApiRequest,
    status: StatusCode,
    body: &[u8],
    whole: bool,
    verdict: Verdict,
) -> Verdict {
    let note = if status == StatusCode::NOT_FOUND
        && let Some(meaning) = request.repeat_404
    {
        // A gateway may answer `null` or `"Not Found"`, so only an object is the bank's.
        let body = body.trim_ascii();
        let banks = whole
            && (body.is_empty()
                || body.starts_with(b"{")
                    && serde_json::from_slice::<serde::de::IgnoredAny>(body).is_ok());
        match meaning {
            Repeat404::Gone if banks => return Verdict::Expected,
            Repeat404::Gone => {
                "an earlier attempt may have been carried out, so the outcome is unknown: \
                 read the state before you try again"
            }
            Repeat404::Unknown(note) => note,
        }
    } else if status.is_client_error() && is_keyed(request) {
        "an earlier attempt may have been carried out: repeat it only with the same \
         idempotency key"
    } else if status.is_client_error() && request.repeat_404.is_some() {
        "an earlier attempt may have been carried out: read the state before you try again"
    } else {
        return verdict;
    };
    match verdict {
        Verdict::Failed { error, whole } => Verdict::Failed {
            error: error.with_note(note),
            whole,
        },
        Verdict::Retry {
            error: Error::Api(error),
            status,
            hint,
        } => Verdict::Retry {
            error: Error::Api(error.with_note(note)),
            status,
            hint,
        },
        verdict => verdict,
    }
}

/// Judges an answer with `status`, `headers` and `body` (at most the read limit;
/// `exceeded` if there was more). `now` reads a `Retry-After` given as a date.
pub(crate) fn judge(
    request: &ApiRequest,
    status: StatusCode,
    headers: &Headers,
    body: &[u8],
    exceeded: bool,
    now: Option<jiff::Timestamp>,
) -> Verdict {
    if request.expects(status) {
        return if exceeded {
            Verdict::TooLarge(request.too_large(status))
        } else {
            Verdict::Expected
        };
    }
    // An error body cut at the limit is not parsed for a message (`ApiError` skips any
    // that reaches it: a short object followed by blanks would still parse); the status
    // classifies it, as it does any other.
    let error = request.error(&answer(status, headers, body), now);
    if request.should_retry(&error) {
        let hint = error.retry_after();
        Verdict::Retry {
            error: Error::Api(error),
            status,
            hint,
        }
    } else {
        Verdict::Failed {
            error,
            whole: !exceeded,
        }
    }
}

/// A transport failure: repeated if the failure is temporary and the request allows it.
pub(crate) fn transport_failure<T>(error: TransportError, replay_safe: bool) -> Attempt<T> {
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

/// The scheme, host and port of `url`, the scheme alone (`myapp://***`) if it has no
/// origin, or `<invalid>`: what a `Debug` of a base URL that is not checked yet may show.
///
/// The same check as `UrlOrigin` of the API crates: parsing alone can turn a path into a
/// host (`https:/x`) or lift a nested origin out of a `blob:` URL, so the text itself
/// must have the host (`has_explicit_host`).
pub(crate) fn url_origin(url: &str) -> String {
    if let Ok(parsed) = Url::parse(url)
        && has_explicit_host(url)
    {
        let origin = parsed.origin();
        if origin.is_tuple() {
            origin.ascii_serialization()
        } else {
            format!("{}://***", parsed.scheme())
        }
    } else {
        "<invalid>".to_owned()
    }
}

/// A proxy URL: `http://` or `https://` with a host, user name and password allowed.
/// The messages never quote it: it may hold the password.
pub(crate) fn check_proxy_url(url: &str) -> Result<Url> {
    ensure_explicit_host(url, "the proxy URL")?;
    let parsed =
        Url::parse(url).map_err(|_| Error::invalid("the proxy URL is not a valid absolute URL"))?;
    if !matches!(parsed.scheme(), "http" | "https") || parsed.host().is_none() {
        return Err(Error::invalid(
            "the proxy URL must be http:// or https:// with a host",
        ));
    }
    Ok(parsed)
}

/// Parses a base URL: absolute, `http` or `https`, with a host, and nothing that would
/// be sent along by accident (credentials, query, fragment).
pub(crate) fn parse_base_url(url: &str) -> Result<Url> {
    ensure_explicit_host(url, "the base URL")?;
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

/// The answer as the call's step and [`ApiRequest::error`] read it.
pub(crate) fn answer<'a>(status: StatusCode, headers: &'a Headers, body: &'a [u8]) -> Answer<'a> {
    Answer::new(status, headers, body)
}

/// Adds the transport settings to the `Client` builder of an API crate.
///
/// Write it inside `impl ClientBuilder { ... }`, naming the builder's
/// [`TransportBuilder`] field. It adds `user_agent`, `base_url`, `allow_insecure_base_url`,
/// `retry`, `rate_limiter`, `timeout`, `connect_timeout`, `proxy` and `root_certificate`, and
/// with the `reqwest-0_13` feature `configure_reqwest_0_13`, documented for users of
/// that crate. None of them names a type of the HTTP library.
///
/// The pattern of every API crate: `Client::new` never fails (the HTTP client is built
/// on the first call), `builder()...build()` checks what the user configured.
///
/// `transport_builder_methods!(blocking transport)` writes the same methods for the
/// builder of a blocking client, around a `blocking::TransportBuilder`:
/// `rate_limiter` takes a `BlockingRateLimiter`, `root_certificate` trusts the roots
/// instead of the system's (ureq cannot add one to the platform's verifier), and there
/// is no `configure_reqwest_0_13`.
///
/// With `only_roots` before the field (`only_roots transport`,
/// `blocking only_roots transport`), `trust_only_root_certificate` is there instead of
/// `root_certificate`: the given roots replace the system's in both clients.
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
    (blocking only_roots $field:ident) => {
        $crate::__transport_builder_methods!($field, $crate::BlockingRateLimiter);
        $crate::__only_root_certificate_method!($field);
    };
    (blocking $field:ident) => {
        $crate::__transport_builder_methods!($field, $crate::BlockingRateLimiter);
        $crate::__root_certificate_method!(
            $field,
            "instead of the system's roots (the blocking client cannot add a root to the \
             platform's verifier, so with one set only the roots given here are trusted)"
        );
    };
    (only_roots $field:ident) => {
        $crate::__transport_builder_methods!($field, $crate::RateLimiter);
        $crate::__only_root_certificate_method!($field);
        $crate::__reqwest_0_13_builder_method!($field);
    };
    ($field:ident) => {
        $crate::__transport_builder_methods!($field, $crate::RateLimiter);
        $crate::__root_certificate_method!($field, "besides the system's roots");
        $crate::__reqwest_0_13_builder_method!($field);
    };
}

/// The methods of [`transport_builder_methods!`], for either kind of builder.
#[doc(hidden)]
#[macro_export]
macro_rules! __transport_builder_methods {
    ($field:ident, $limiter:path) => {
        /// Names your application in the `User-Agent` of every request:
        /// `myshop/2.1` makes it `myshop/2.1 monobank-rs/<version>` (by default it is
        /// `monobank-rs/<version>` alone). Give a name and a version, as RFC 9110 writes
        /// a product; it is sent to the bank with every request, so it must not hold a
        /// secret or personal data. A comment in parentheses may follow
        /// (`myshop/2.1 (+https://shop.example)`); keep the parentheses paired, as the
        /// SDK does not check them. Spaces and tabs around the value are dropped.
        ///
        /// `build` refuses, with `Error::InvalidRequest` and without quoting it, an
        /// empty value or one with anything but visible ASCII and spaces (0x20 to
        /// 0x7E): a tab inside, a line break or other control character, or any
        /// non-ASCII character. A `User-Agent` a single request sets still wins.
        pub fn user_agent(mut self, app: impl ::std::convert::Into<::std::string::String>) -> Self {
            self.$field = self.$field.user_agent(app);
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
        /// `IntervalLimiter::per_key(Duration::from_secs(60))`. Pass an `Arc` of a limiter
        /// to share it between clients.
        ///
        /// Asked before every attempt, so the client's own repeats keep the limit too, and
        /// a call that is repeated takes longer, up to (attempts − 1) × interval: with 60 s
        /// and the default three attempts, two minutes. `RetryPolicy::none()` turns the
        /// repeats off; do that when the interval is long.
        pub fn rate_limiter(mut self, limiter: impl $limiter + 'static) -> Self {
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
        /// (default: 10 s). The blocking client gives resolving the host name a budget
        /// of the same length of its own, so there the worst case is twice this.
        pub fn connect_timeout(mut self, timeout: ::std::time::Duration) -> Self {
            self.$field = self.$field.connect_timeout(timeout);
            self
        }

        /// Sends every request through this proxy: `http://host:port` or
        /// `https://host:port`, with `user:password@` if it needs them (sent as basic
        /// authentication). HTTPS to the bank is tunnelled through it, so the proxy does
        /// not see the requests.
        ///
        /// Without it the proxy of the environment is used, by the rules of reqwest
        /// (hyper-util), which both clients follow: `HTTPS_PROXY` for an `https` base
        /// URL, `HTTP_PROXY` for an `http` one, `ALL_PROXY` when that value is not a
        /// proxy (unset, empty, or a scheme other than `http`, `https` and SOCKS; no
        /// scheme means `http`), and no proxy for a host that `NO_PROXY` names. Of each
        /// name the upper case one is read first, and if it is set, even empty, the
        /// lower case one is not. In a CGI script (`REQUEST_METHOD` is set) none of them
        /// is read: a request header can set `HTTP_PROXY` there. The blocking client
        /// cannot use a SOCKS proxy and connects directly instead; the same for a proxy
        /// URL its HTTP library refuses (a user name or password that is not UTF-8 once
        /// decoded), with a warning in the log. An `@` in a user name or password must
        /// be written `%40`: left as it is, the blocking client splits the URL at the
        /// last `@` and the async one at the first. `build` checks the URL and
        /// refuses one that is not `http` or `https` with `Error::InvalidRequest`,
        /// without quoting it (it may hold a password); `Debug` of the builder does not
        /// show it either.
        pub fn proxy(mut self, url: impl ::std::convert::Into<::std::string::String>) -> Self {
            self.$field = self.$field.proxy(url);
            self
        }
    };
}

/// `root_certificate` of [`transport_builder_methods!`].
#[doc(hidden)]
#[macro_export]
macro_rules! __root_certificate_method {
    ($field:ident, $roots:literal) => {
        #[doc = concat!(
                    "Trusts the CA certificates of `pem` (one or more ",
                    "`-----BEGIN CERTIFICATE-----` blocks) for the server's certificate, ",
                    $roots,
                    ": for a test host or a TLS-inspecting proxy with a private CA. The bank's ",
                    "hosts need none. Several calls add several roots."
                )]
        ///
        /// A TLS-inspecting proxy decrypts the traffic: it sees the token, every request
        /// and every answer. Trust its CA only for a proxy you control and trust with
        /// your credentials.
        ///
        /// `build` refuses a certificate that does not parse, and any root when no TLS
        /// feature (`rustls`, `native-tls`) is on, with `Error::InvalidRequest`. With
        /// `native-tls` alone the blocking client cannot try a root first: one that is
        /// framed as PEM but is no certificate then fails the connections instead.
        pub fn root_certificate(mut self, pem: impl ::std::convert::AsRef<[u8]>) -> Self {
            self.$field = self.$field.root_certificate(pem);
            self
        }
    };
}

/// `trust_only_root_certificate` of [`transport_builder_methods!`] with `only_roots`.
#[doc(hidden)]
#[macro_export]
macro_rules! __only_root_certificate_method {
    ($field:ident) => {
        /// Trusts for the server's certificate only the CA certificates of `pem` (one or
        /// more `-----BEGIN CERTIFICATE-----` blocks): they replace the system's roots,
        /// so a host signed by one of those is refused. For a test host or a
        /// TLS-inspecting proxy with a private CA. The bank's hosts need none. Several
        /// calls add several roots.
        ///
        /// A TLS-inspecting proxy decrypts the traffic: it sees the token, every request
        /// and every answer. Trust its CA only for a proxy you control and trust with
        /// your credentials.
        ///
        /// `build` refuses a certificate that does not parse, and any root when no TLS
        /// feature (`rustls`, `native-tls`) is on, with `Error::InvalidRequest`. With
        /// `native-tls` alone the blocking client cannot try a root first: one that is
        /// framed as PEM but is no certificate then fails the connections instead.
        pub fn trust_only_root_certificate(
            mut self,
            pem: impl ::std::convert::AsRef<[u8]>,
        ) -> Self {
            self.$field = self.$field.trust_only_root_certificate(pem);
            self
        }
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_proxy_url_without_two_slashes_is_refused_unquoted() {
        for bad in [
            "http:/s3cret:3128",
            "http:///s3cret:3128",
            "http:s3cret:3128",
            "https:/ivan:s3cret@proxy",
            "https:///s3cret/v1",
            "https:s3cret/x",
            "https:\\s3cret\\x",
        ] {
            let error = check_proxy_url(bad).unwrap_err();
            assert!(matches!(error, Error::InvalidRequest(_)), "{bad}");
            let text = format!("{error} {error:?}");
            assert!(
                text.contains("the proxy URL") && !text.contains("s3cret"),
                "{text}"
            );
        }
        for ok in [
            "http://proxy:3128",
            "HTTPS://ivan:s3cret@Proxy.example:8080",
            "http://[::1]:3128",
            "http://127.0.0.1:3128",
        ] {
            assert!(check_proxy_url(ok).is_ok(), "{ok}");
        }
    }

    /// The cases of `UrlOrigin` in the API crates, in this function's form.
    #[test]
    fn url_origin_cases() {
        for (url, shown) in [
            (
                "https://e.example:8443/s3cret?o=1#x",
                "https://e.example:8443",
            ),
            ("http://ivan:secret@e.example/p", "http://e.example"),
            ("HTTPS://Shop.Example:443/x", "https://shop.example"),
            ("", "<invalid>"),
            ("not a url", "<invalid>"),
            ("mailto:ivan@e.example", "<invalid>"),
            ("https:x", "<invalid>"),
            ("https:/secret/x", "<invalid>"),
            ("https:///secret/x", "<invalid>"),
            ("https:\\\\secret\\x", "<invalid>"),
            ("https://\\secret/x", "<invalid>"),
            ("blob:https://h/x", "<invalid>"),
            ("file:///etc/passwd", "<invalid>"),
            ("myapp://shop/x", "myapp://***"),
            ("myapp:done", "<invalid>"),
            ("ivan:secret@host.example", "<invalid>"),
        ] {
            assert_eq!(url_origin(url), shown, "{url}");
        }
    }
    use crate::IdempotencyKey;

    /// 2026-01-01T00:00:00Z.
    fn now() -> Option<jiff::Timestamp> {
        jiff::Timestamp::from_second(1_767_225_600).ok()
    }

    fn headers(pairs: &[(&'static str, &'static str)]) -> Headers {
        let mut h = Headers::new();
        for (name, value) in pairs {
            h.insert(*name, *value);
        }
        h
    }

    const ERROR_BODY: &[u8] = br#"{"errCode":"X","errText":"no"}"#;

    fn user_agent(app: Option<&str>) -> Result<String> {
        user_agent_value(app).map(|value| value.to_str().unwrap().to_owned())
    }

    #[test]
    fn the_user_agent_is_the_sdks_alone_by_default() {
        let expected = concat!("monobank-rs/", env!("CARGO_PKG_VERSION"));
        assert_eq!(user_agent(None).unwrap(), expected);
    }

    #[test]
    fn an_application_part_goes_before_the_sdks() {
        let sdk = concat!("monobank-rs/", env!("CARGO_PKG_VERSION"));
        assert_eq!(
            user_agent(Some("myshop/2.1")).unwrap(),
            format!("myshop/2.1 {sdk}")
        );
        // Products and comments as RFC 9110 writes them, kept as given.
        assert_eq!(
            user_agent(Some("myshop/2.1 (+https://shop.example)")).unwrap(),
            format!("myshop/2.1 (+https://shop.example) {sdk}")
        );
        // Spaces around the part would make a double space or a leading one.
        assert_eq!(
            user_agent(Some("  myshop/2.1 \t")).unwrap(),
            format!("myshop/2.1 {sdk}")
        );
    }

    #[test]
    fn an_empty_or_broken_application_part_is_refused_without_quoting_it() {
        let cases = [
            "",
            "   ",
            "\t",
            "shop\r\nX-Injected: secret-value",
            "shop\nsecret-value",
            "shop\u{0}secret-value",
            "shop\u{7f}secret-value",
            "shop\u{1b}[31msecret-value",
            // C1 controls, line and paragraph separators, any other non-ASCII, and a tab
            // inside: only visible ASCII and spaces pass.
            "shop\u{85}secret-value",
            "shop\u{9b}31msecret-value",
            "shop\u{2028}secret-value",
            "shop\u{2029}secret-value",
            "магазин/2.1 secret-value",
            "shop\u{a0}secret-value",
            "shop\tsecret-value",
        ];
        for app in cases {
            let error = user_agent(Some(app)).unwrap_err();
            assert!(
                matches!(error, Error::InvalidRequest(_)),
                "{app:?}: {error:?}"
            );
            let text = format!("{error} {error:?}");
            assert!(!text.contains("secret-value"), "{app:?}: {text}");
            assert!(
                text.contains("user-agent") || text.contains("User-Agent"),
                "{text}"
            );
        }
    }

    // The rules, from RetryPolicy's docs and ARCHITECTURE.md ("Retries and rate
    // limits"): an expected status is read by the call; past the limit it is
    // `ResponseTooLarge` and not repeated; 429/500/502/503/504 of a request that may be
    // repeated are temporary (with the bank's `Retry-After` as the hint); any other
    // unexpected status, or one of a request that may not be repeated, is the answer.
    #[test]
    fn an_expected_status_is_for_the_call() {
        let get = ApiRequest::get("/bank/currency");
        let none = Headers::new();
        assert!(matches!(
            judge(&get, StatusCode::OK, &none, b"[]", false, now()),
            Verdict::Expected
        ));
        assert!(matches!(
            judge(&get, StatusCode::OK, &none, b"[", true, now()),
            Verdict::TooLarge(Error::ResponseTooLarge(_))
        ));
        let created = ApiRequest::post("/x").expect(&[StatusCode::CREATED]);
        assert!(matches!(
            judge(&created, StatusCode::CREATED, &none, b"", false, now()),
            Verdict::Expected
        ));
        // 200 is not expected by this request: an error, not a success.
        assert!(matches!(
            judge(&created, StatusCode::OK, &none, b"{}", false, now()),
            Verdict::Failed { .. }
        ));
    }

    #[test]
    fn temporary_statuses_of_a_repeatable_request_are_retried() {
        let get = ApiRequest::get("/bank/currency");
        for status in [429u16, 500, 502, 503, 504] {
            let status = StatusCode::from_u16(status).unwrap();
            match judge(&get, status, &Headers::new(), ERROR_BODY, false, now()) {
                Verdict::Retry {
                    error,
                    status: s,
                    hint,
                } => {
                    assert_eq!(s, status);
                    assert_eq!(hint, None);
                    assert_eq!(error.api_error().map(ApiError::status), Some(status));
                }
                other => panic!("{status}: {other:?}"),
            }
        }
        let hinted = headers(&[("retry-after", "7")]);
        match judge(
            &get,
            StatusCode::TOO_MANY_REQUESTS,
            &hinted,
            b"",
            false,
            now(),
        ) {
            Verdict::Retry { hint, .. } => assert_eq!(hint, Some(Duration::from_secs(7))),
            other => panic!("{other:?}"),
        }
        // A date 100 s after `now`.
        let dated = headers(&[("retry-after", "Thu, 01 Jan 2026 00:01:40 GMT")]);
        match judge(
            &get,
            StatusCode::SERVICE_UNAVAILABLE,
            &dated,
            b"",
            false,
            now(),
        ) {
            Verdict::Retry { hint, .. } => assert_eq!(hint, Some(Duration::from_secs(100))),
            other => panic!("{other:?}"),
        }
        // A key makes a POST repeatable.
        let keyed =
            ApiRequest::post("/x").idempotency_key(IdempotencyKey::from_random_bytes([1; 16]));
        assert!(matches!(
            judge(
                &keyed,
                StatusCode::BAD_GATEWAY,
                &Headers::new(),
                b"",
                false,
                now()
            ),
            Verdict::Retry { .. }
        ));
    }

    #[test]
    fn other_answers_are_final() {
        let get = ApiRequest::get("/bank/currency");
        let post = ApiRequest::post("/api/merchant/invoice/create");
        let none = Headers::new();
        for (request, status) in [
            (&get, StatusCode::BAD_REQUEST),
            (&get, StatusCode::NOT_FOUND),
            (&get, StatusCode::UNAUTHORIZED),
            // A plain POST may have done its work before the 503.
            (&post, StatusCode::SERVICE_UNAVAILABLE),
            (&post, StatusCode::TOO_MANY_REQUESTS),
        ] {
            match judge(request, status, &none, ERROR_BODY, false, now()) {
                Verdict::Failed { error, whole } => {
                    assert_eq!(error.status(), status);
                    assert_eq!(error.code(), Some("X"));
                    assert!(whole);
                }
                other => panic!("{status}: {other:?}"),
            }
        }
        // A body cut at the limit (64 KiB for an error) is not read for a message, even
        // when what was read is JSON followed by blanks.
        let mut cut = ERROR_BODY.to_vec();
        cut.resize(get.read_limit(StatusCode::BAD_REQUEST), b' ');
        match judge(&get, StatusCode::BAD_REQUEST, &none, &cut, true, now()) {
            Verdict::Failed { error, whole } => {
                assert_eq!(error.code(), None);
                assert!(!whole);
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn an_announced_length_past_the_limit_is_too_large() {
        let get = ApiRequest::get("/x").max_body(10);
        assert!(!announced_too_large(&get, StatusCode::OK, Some(10)));
        assert!(announced_too_large(&get, StatusCode::OK, Some(11)));
        assert!(!announced_too_large(&get, StatusCode::OK, None));
        // An error body is read up to its own limit and cut, whatever its length.
        assert!(!announced_too_large(
            &get,
            StatusCode::BAD_REQUEST,
            Some(u64::MAX)
        ));
    }

    #[test]
    fn a_transport_failure_is_retried_only_when_it_may_be() {
        let timeout = || TransportError::timeout_for_tests();
        assert!(matches!(
            transport_failure::<()>(timeout(), true),
            Attempt::Retry {
                status: None,
                hint: None,
                ..
            }
        ));
        assert!(matches!(
            transport_failure::<()>(timeout(), false),
            Attempt::Done(Err(Error::Transport(_)))
        ));
    }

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
}
