//! What went wrong below HTTP: no answer, or no complete one.

use alloc::boxed::Box;
use alloc::string::String;
#[cfg(any(feature = "tokio", feature = "blocking"))]
use alloc::string::ToString as _;
use core::fmt;

use crate::error::write_found;
use crate::wire::StatusCode;

/// The error of the HTTP library, kept for the `source()` chain only.
type Source = Box<dyn core::error::Error + Send + Sync + 'static>;

/// A request that got no answer, or no complete one: DNS, connect, TLS, a timeout, a
/// connection that broke while the answer was read. Rarely: the SDK's own HTTP client,
/// built on the first request, could not be built (TLS start-up, an invalid setting).
///
/// Opaque on purpose. The HTTP library behind it is not part of the SDK's API, so it
/// can be upgraded, or another transport (blocking, a device) can report its failures
/// here, without a breaking change. Ask what kind of failure it was with
/// [`is_timeout`](Self::is_timeout), [`is_connect`](Self::is_connect),
/// [`is_request`](Self::is_request) and [`is_body`](Self::is_body); the library's own
/// error, with the details (an OS error code, a TLS alert), is
/// [`source()`](core::error::Error::source), for logs.
///
/// `Display` and `Debug` never show the URL or its query string: a URL can hold ids
/// and filters, and the library's error has its URL removed before it is kept.
///
/// The TLS handshake is part of connecting. One refusal comes later: with TLS 1.3 a host
/// that wants a client certificate says so only after the handshake, so it is
/// [`is_request`](Self::is_request), not [`is_connect`](Self::is_connect).
///
/// # Before you repeat a payment
///
/// - [`is_connect`](Self::is_connect): nothing was sent.
/// - [`is_body`](Self::is_body): the bank answered with a success status, and only its
///   answer was lost. A payment most likely **went through**. The text says so and names
///   the status.
/// - Anything else, a timeout too: whether the request reached the bank is not known, and
///   the text says that the action may have been done.
///
/// So after anything but `is_connect` read the state of a payment before you send it
/// again. The SDK has already repeated the requests that are safe to repeat (see
/// [`RetryPolicy`](crate::RetryPolicy)). An error status is not here: it is
/// [`Error::Api`](crate::Error::Api), also when its body was lost.
#[non_exhaustive]
pub struct TransportError {
    kind: Kind,
    /// The expected status that arrived before the body broke off.
    status: Option<StatusCode>,
    /// The outcome of a call that changes something is unknown: what to say about it.
    /// Boxed, as `Error` stays small.
    note: Option<Box<Note>>,
    source: Option<Source>,
}

struct Note {
    /// That the action may have been done.
    text: &'static str,
    /// The bank's code and the id of what was made, from the part of the answer that came.
    code: Option<(&'static str, String)>,
    id: Option<(&'static str, String)>,
}

/// What failed. Flags rather than one value: a connect that timed out is both.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Kind {
    timeout: bool,
    connect: bool,
    request: bool,
    body: bool,
    /// The SDK's own HTTP client could not be built; nothing was sent.
    setup: bool,
    /// The answer came from another URL than the request: not read.
    redirected: bool,
    /// Repeating the request may help (no answer arrived). Not public: the retry
    /// policy decides, and its rules may change.
    retryable: bool,
}

impl TransportError {
    /// The request, or connecting for it, took longer than the timeout.
    ///
    /// False for a call that changes something at the bank when the bank answered it with
    /// a success status and only the body did not come in time: the operation may have
    /// been done, so it is no case for sending it again. That is
    /// [`is_body`](Self::is_body), and the text says that the time ran out. A read whose
    /// body did not come in time is both.
    ///
    /// True for such a call means that no status came: the bank may still have done the
    /// work, and the text says so, unless [`is_connect`](Self::is_connect) is true too.
    #[must_use]
    pub fn is_timeout(&self) -> bool {
        self.kind.timeout && !self.answered_write()
    }

    /// A success status to a write came, its body did not.
    fn answered_write(&self) -> bool {
        self.kind.body && self.note.is_some()
    }

    /// No connection was made: the name did not resolve, the host refused or did not
    /// answer, or the TLS handshake failed. The request was not sent.
    ///
    /// When that is not certain it is false, and [`is_request`](Self::is_request) alone is
    /// true: for an "unreachable" or "refused" that comes on a connection already made, and
    /// for a call that changes something if an earlier attempt of it may have reached the
    /// bank.
    #[must_use]
    pub fn is_connect(&self) -> bool {
        // A note on a failed connect is about an earlier attempt.
        self.kind.connect && self.note.is_none()
    }

    /// Whether the attempt that failed so may have reached the bank: not if no connection
    /// was made, or no request built.
    #[cfg(any(feature = "tokio", feature = "blocking"))]
    pub(crate) fn may_have_arrived(&self) -> bool {
        !self.kind.connect && !self.kind.setup
    }

    /// The request failed before an answer began: while connecting (then
    /// [`is_connect`](Self::is_connect) is true too), sending it, or waiting for the
    /// answer's status line.
    #[must_use]
    pub fn is_request(&self) -> bool {
        self.kind.request
    }

    /// The bank answered with a success status, but the body could
    /// not be read to the end: the connection broke or the time ran out. The bank handled
    /// the request, so for a payment, or another call that changes something, **the
    /// operation may have been done**: read its state, do not send it again. The text
    /// names the status.
    ///
    /// An error status whose body was lost is [`Error::Api`](crate::Error::Api), and a
    /// call that changes something succeeds if what came is a complete JSON answer that is
    /// no refusal and, for a call that returns something, that it reads: only the end of the
    /// transfer is missing.
    #[must_use]
    pub fn is_body(&self) -> bool {
        self.kind.body
    }

    /// The bank's id of what the call made or changed (an invoice, a payment), when the answer
    /// broke off but the part that came has it: read its state by this id before you repeat the
    /// call. Only calls whose answer names it fill it in, and only when the id is no secret.
    /// `Display` ends with it.
    #[must_use]
    pub fn id(&self) -> Option<&str> {
        let (_, id) = self.note.as_ref()?.id.as_ref()?;
        Some(id)
    }

    /// Says that the action may have been done, in the words of `note`.
    #[cfg(any(feature = "tokio", feature = "blocking"))]
    pub(crate) fn left_open(mut self, note: &'static str) -> Self {
        self.note = Some(Box::new(Note {
            text: note,
            code: None,
            id: None,
        }));
        self
    }

    /// Whether the text says that the action may have been done.
    pub(crate) fn is_left_open(&self) -> bool {
        self.note.is_some()
    }

    /// Adds what the part of the answer that came says, after [`left_open`](Self::left_open).
    #[cfg(any(feature = "tokio", feature = "blocking"))]
    pub(crate) fn with_found(
        mut self,
        code: Option<(&'static str, String)>,
        id: Option<(&'static str, String)>,
    ) -> Self {
        if let Some(note) = &mut self.note {
            (note.code, note.id) = (code, id);
        }
        self
    }

    /// Whether a front-end may repeat the request after this failure; `replay_safe`
    /// is [`ApiRequest::is_replay_safe`](crate::ApiRequest::is_replay_safe). Internal
    /// to the SDK's front-ends: the rules may change.
    #[doc(hidden)]
    #[must_use]
    pub fn is_retryable(&self, replay_safe: bool) -> bool {
        // A connect timeout carries both flags. Keep all timeouts subject to replay safety.
        self.kind.retryable && (replay_safe || (self.is_connect() && !self.is_timeout()))
    }

    /// Whether waiting cannot cure the failure: the host's certificate is refused, the TLS
    /// handshake fails for what the two sides are (not TLS at all, no common version), the
    /// request or the HTTP client could not be built, or the answer came from another URL.
    ///
    /// False for everything that may pass: a name that does not resolve now, a refused or
    /// broken connection (in the handshake too), a timeout, a body that broke off, a failure
    /// inside the server. A TLS failure that is not known for certain counts as one that
    /// may pass.
    ///
    /// Internal to the SDK's crates (the invoice poll of acquiring): the rules may change.
    #[doc(hidden)]
    #[must_use]
    pub fn is_permanent(&self) -> bool {
        let source = self.source.as_deref();
        !self.kind.body
            && !self.kind.timeout
            && (self.kind.setup
                || self.kind.redirected
                || source.is_some_and(|source| tls_failed(source)))
    }

    /// From reqwest, for a failure before the answer's status arrived (sending, or
    /// building the client). Without the URL: it can hold ids and query strings, and
    /// the `Display` of a reqwest error prints it.
    ///
    /// Hidden: for API crates that send requests of their own (the webhook relay).
    #[doc(hidden)]
    #[cfg(feature = "tokio")]
    #[must_use]
    pub fn from_reqwest(error: reqwest::Error) -> Self {
        let kind = Kind {
            timeout: error.is_timeout(),
            connect: error.is_connect(),
            // reqwest's `is_body` here is about the request's body: still sending.
            request: error.is_request() || error.is_body(),
            body: false,
            setup: error.is_builder(),
            redirected: error.is_redirect(),
            // Building the request or the client, a redirect, a status turned into an
            // error, a decode by reqwest: these fail the same way again. The SDK does
            // not use the last three; they are listed so a change cannot retry them.
            retryable: !(error.is_builder()
                || error.is_redirect()
                || error.is_status()
                || error.is_decode()),
        };
        Self {
            kind,
            status: None,
            note: None,
            source: Some(bounded(Box::new(error.without_url()))),
        }
    }

    /// The status that arrived before the body broke off.
    #[cfg(any(feature = "tokio", feature = "blocking"))]
    pub(crate) fn after_status(mut self, status: StatusCode) -> Self {
        self.status = Some(status);
        self
    }

    /// From reqwest, for a failure while the answer's body was read. reqwest reports
    /// it as a decode error around the I/O error, so its own flags do not say "body".
    /// Whether it is repeated is `front::judge`'s decision (only a read is).
    #[cfg(feature = "tokio")]
    pub(crate) fn from_reqwest_body(error: reqwest::Error) -> Self {
        Self {
            kind: Kind {
                timeout: error.is_timeout(),
                body: true,
                ..Kind::default()
            },
            status: None,
            note: None,
            source: Some(bounded(Box::new(error.without_url()))),
        }
    }

    /// From ureq (the blocking front-end), for a failure before the answer's status
    /// arrived. ureq's errors that can hold a URL (`BadUri`, `RequireHttpsOnly`) or a
    /// proxy's text are not kept as the source.
    #[cfg(feature = "blocking")]
    pub(crate) fn from_ureq(error: ureq::Error) -> Self {
        use ureq::Error as E;
        use ureq::Timeout as T;
        // The resolver's and the connector's own errors are marked `NotSent`. Refused, host
        // or network unreachable without that mark come from a connection already made,
        // maybe after the request was written (Linux returns a soft ICMP error stored on the
        // socket when the retransmission timer runs out), so they are not connect errors.
        // `AddrNotAvailable` comes only from `connect()`.
        let not_sent =
            |e: &std::io::Error| NotSent::is(e) || e.kind() == std::io::ErrorKind::AddrNotAvailable;
        // Retried (by the policy's rules): no answer arrived and a new attempt may get
        // one. Not retried: what fails the same way again (a setting, a bad URL, a
        // header the host refuses to read) and what the SDK turns off (redirects,
        // statuses as errors).
        let (kind, keep) = match &error {
            E::Timeout(t) => (
                Kind {
                    timeout: true,
                    connect: matches!(t, T::Resolve | T::Connect),
                    request: true,
                    retryable: true,
                    ..Kind::default()
                },
                true,
            ),
            E::HostNotFound | E::ConnectionFailed => (
                Kind {
                    connect: true,
                    request: true,
                    retryable: true,
                    ..Kind::default()
                },
                true,
            ),
            // The TLS handshake is part of connecting (see `is_connect`).
            E::Tls(_) => (Self::connect_kind(), true),
            #[cfg(feature = "rustls")]
            E::Rustls(_) => (Self::connect_kind(), true),
            #[cfg(feature = "native-tls")]
            E::NativeTls(_) => (Self::connect_kind(), true),
            E::ConnectProxyFailed(_) => (Self::connect_kind(), true),
            // Not `InvalidData`: rustls reports a failed handshake so, but also a TLS
            // error in the middle of an answer, after which a POST must not be repeated.
            E::Io(e) if not_sent(e) => (Self::connect_kind(), true),
            E::Io(_) | E::Protocol(_) => (
                Kind {
                    request: true,
                    retryable: true,
                    ..Kind::default()
                },
                true,
            ),
            E::TooManyRedirects | E::RedirectFailed => (
                Kind {
                    redirected: true,
                    ..Kind::default()
                },
                true,
            ),
            E::BadUri(_) | E::RequireHttpsOnly(_) => (
                Kind {
                    setup: true,
                    ..Kind::default()
                },
                false,
            ),
            E::Http(_) | E::InvalidProxyUrl | E::TlsRequired => (
                Kind {
                    setup: true,
                    ..Kind::default()
                },
                true,
            ),
            _ => (
                Kind {
                    request: true,
                    ..Kind::default()
                },
                true,
            ),
        };
        // `source()` of ureq's error is always empty: the I/O error inside it is the one that
        // leads to the cause (a certificate, the system's reason).
        let error: Source = match error {
            E::Io(inner) => Box::new(inner),
            // Its text may quote the proxy; what failed is enough.
            E::ConnectProxyFailed(_) => Box::new(Cause {
                text: "the proxy refused to connect to the host".to_string(),
                tls_failed: false,
            }),
            other => Box::new(other),
        };
        let source = keep.then(|| bounded(error));
        Self {
            kind,
            status: None,
            note: None,
            source,
        }
    }

    #[cfg(feature = "blocking")]
    fn connect_kind() -> Kind {
        Kind {
            connect: true,
            request: true,
            retryable: true,
            ..Kind::default()
        }
    }

    /// From reading the answer's body in the blocking front-end. Whether it is repeated is
    /// `front::judge`'s decision (only a read is).
    #[cfg(feature = "blocking")]
    pub(crate) fn from_ureq_body(error: std::io::Error) -> Self {
        // ureq's body reader wraps its own errors: a timeout comes as
        // `io::Error::other(ureq::Error::Timeout(..))`, whose kind is `Other`.
        let timeout = error.kind() == std::io::ErrorKind::TimedOut
            || matches!(
                error
                    .get_ref()
                    .and_then(|inner| inner.downcast_ref::<ureq::Error>()),
                Some(ureq::Error::Timeout(_))
            );
        Self {
            kind: Kind {
                timeout,
                body: true,
                ..Kind::default()
            },
            status: None,
            note: None,
            source: Some(bounded(Box::new(error))),
        }
    }

    /// The answer came from another URL than the request (the HTTP client followed a
    /// redirect). Not read and not repeated: the request reached a host.
    #[cfg(feature = "tokio")]
    pub(crate) fn redirected() -> Self {
        Self {
            kind: Kind {
                redirected: true,
                ..Kind::default()
            },
            status: None,
            note: None,
            source: None,
        }
    }

    /// A timeout after sending, as the front-ends' tests need one.
    #[cfg(test)]
    pub(crate) fn timeout_for_tests() -> Self {
        Self {
            kind: Kind {
                timeout: true,
                request: true,
                retryable: true,
                ..Kind::default()
            },
            status: None,
            note: None,
            source: None,
        }
    }

    /// The text for an answer whose status came and whose body did not.
    fn fmt_answered(&self, status: StatusCode, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "the bank answered HTTP {status}, but ")?;
        f.write_str(if self.kind.timeout {
            "reading the body of the answer timed out"
        } else {
            "the connection broke while the body of the answer was read"
        })
    }

    fn message(&self) -> &'static str {
        let k = self.kind;
        if k.redirected {
            "the answer came from another URL than the request (a redirect was followed); \
             it was not read"
        } else if k.setup {
            "could not build the HTTP client"
        } else if k.connect && k.timeout {
            "connecting to the host timed out"
        } else if k.connect {
            "could not connect"
        } else if k.body && k.timeout {
            "reading the answer timed out"
        } else if k.body {
            "the connection broke while the answer was read"
        } else if k.timeout {
            "the request timed out"
        } else if k.request {
            "the request could not be sent, or no answer came"
        } else {
            "the HTTP request failed"
        }
    }
}

impl fmt::Display for TransportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.status {
            Some(status) => self.fmt_answered(status, f)?,
            None => f.write_str(self.message())?,
        }
        if let Some(note) = &self.note {
            write!(f, "; {}", note.text)?;
            write_found(f, note.code.as_ref(), note.id.as_ref())?;
        }
        Ok(())
    }
}

impl fmt::Debug for TransportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let k = self.kind;
        f.debug_struct("TransportError")
            .field("timeout", &self.is_timeout())
            .field("connect", &self.is_connect())
            .field("request", &k.request)
            .field("body", &k.body)
            .field("status", &self.status)
            .field("setup", &k.setup)
            .field("redirected", &k.redirected)
            .field("id", &self.id())
            // The library's error without its URL (see `from_reqwest`).
            .field("source", &self.source)
            .finish()
    }
}

impl core::error::Error for TransportError {
    fn source(&self) -> Option<&(dyn core::error::Error + 'static)> {
        let source: &(dyn core::error::Error + 'static) = self.source.as_deref()?;
        Some(source)
    }
}

/// The most bytes the texts of a cause may have, its own causes included.
#[cfg(any(feature = "tokio", feature = "blocking"))]
const MAX_CAUSE: usize = 1024;

/// `source` as it is, unless what it prints is too long for a log or quotes a `Location`: a
/// library's error may hold what the host sent. Then its text alone, cut.
#[cfg(any(feature = "tokio", feature = "blocking"))]
fn bounded(source: Source) -> Source {
    let mut text = String::new();
    let mut next: Option<&(dyn core::error::Error + 'static)> = Some(&*source);
    while let Some(error) = next {
        if !text.is_empty() {
            text.push_str(": ");
        }
        text.push_str(&error.to_string());
        next = error.source();
    }
    if text.to_ascii_lowercase().contains("location header") {
        return Box::new(Cause {
            text: "the Location header cannot be read".to_string(),
            tls_failed: false,
        });
    }
    if text.len() <= MAX_CAUSE {
        return source;
    }
    let end = (0..=MAX_CAUSE)
        .rev()
        .find(|at| text.is_char_boundary(*at))
        .unwrap_or_default();
    text.truncate(end);
    text.push('…');
    Box::new(Cause {
        text,
        tls_failed: tls_failed(&*source),
    })
}

/// The text of a library's error in its place.
#[cfg(any(feature = "tokio", feature = "blocking"))]
#[derive(Debug)]
struct Cause {
    text: String,
    /// What [`tls_failed`] said of the error.
    tls_failed: bool,
}

#[cfg(any(feature = "tokio", feature = "blocking"))]
impl fmt::Display for Cause {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.text)
    }
}

#[cfg(any(feature = "tokio", feature = "blocking"))]
impl core::error::Error for Cause {}

/// Whether a TLS error that a wait cannot cure is among the causes of `error`.
fn tls_failed(error: &(dyn core::error::Error + 'static)) -> bool {
    core::iter::successors(Some(error), |error| cause(*error)).any(|error| {
        #[cfg(any(feature = "tokio", feature = "blocking"))]
        if let Some(cut) = error.downcast_ref::<Cause>() {
            return cut.tls_failed;
        }
        #[cfg(feature = "rustls")]
        if let Some(error) = error.downcast_ref::<rustls::Error>() {
            return rustls_failed(error);
        }
        #[cfg(all(feature = "native-tls", feature = "std"))]
        if let Some(error) = error.downcast_ref::<native_tls::Error>() {
            return if cfg!(any(windows, target_vendor = "apple")) {
                system_tls_failed(&std::format!("{error:?}"))
            } else {
                openssl_failed(&std::format!("{error}"))
            };
        }
        // ureq's own words: a host name or a setting TLS does not take.
        #[cfg(feature = "blocking")]
        if let Some(ureq::Error::Tls(_)) = error.downcast_ref::<ureq::Error>() {
            return true;
        }
        let _ = error;
        false
    })
}

/// OpenSSL's reasons (`ssl/ssl_err.c`, in the words of 1.1 and 3) that come from what the
/// two sides are. Only what is listed counts: a broken connection, a server that ended the
/// handshake and a reason not known here may pass.
#[cfg(all(feature = "native-tls", feature = "std"))]
fn openssl_failed(text: &str) -> bool {
    const REASONS: [&str; 25] = [
        "certificate verify failed",
        "wrong version number",
        "unknown protocol",
        "unsupported protocol",
        "http request",
        "packet length too long",
        "no protocols available",
        "no ciphers available",
        "alert handshake failure",
        "alert protocol version",
        "alert insufficient security",
        "alert no certificate",
        "alert bad certificate",
        "alert unsupported certificate",
        "alert certificate revoked",
        "alert certificate expired",
        "alert certificate unknown",
        "alert certificate required",
        "alert unknown ca",
        "alert access denied",
        "alert unrecognized name",
        "alert missing extension",
        "alert unsupported extension",
        "alert no application protocol",
        "alert no renegotiation",
    ];
    let text = text.to_ascii_lowercase();
    // `tlsv1 unrecognized name` and a few others have no `alert` in 1.1.
    let text = text
        .replace("tlsv1 alert ", "alert ")
        .replace("tlsv1 ", "alert ");
    REASONS.iter().any(|reason| text.contains(reason))
}

/// The codes of Windows (`SChannel`) and macOS (Secure Transport) that come from what the
/// two sides are. Read from the `Debug` text (`code: -9807`): native-tls gives them no
/// other way, and the messages are in the user's language. Only what is listed counts, as
/// in [`openssl_failed`].
#[cfg(all(feature = "native-tls", feature = "std"))]
fn system_tls_failed(debug: &str) -> bool {
    let code = debug.split_once("code: ").and_then(|(_, rest)| {
        let end = rest
            .find(|c: char| c != '-' && !c.is_ascii_digit())
            .unwrap_or(rest.len());
        rest.get(..end)?.parse::<i32>().ok()
    });
    let Some(code) = code else { return false };
    match code {
        // Secure Transport (`SecureTransport.h`): not TLS or no common version; the
        // server's certificate; the server's alerts about ours, the version or a cipher.
        -9801..=-9800
        | -9808..=-9807
        | -9815..=-9812
        | -9829..=-9824
        | -9832..=-9831
        | -9837..=-9836
        | -9843
        // What it says of an answer in plain HTTP: errSSLPeerRecordOverflow.
        | -9847
        // The verdict on the certificate (`SecBase.h`): host name, expired, not yet valid,
        // revoked, not trusted.
        | -67602
        | -67820..=-67818
        | -67843
        // Too long a validity; no issuer among the trusted roots.
        | -67901
        | -25318 => true,
        // The bits of an `HRESULT` (`winerror.h`).
        _ => matches!(
            code.cast_unsigned(),
            // SEC_E_UNSUPPORTED_FUNCTION (no common version), INVALID_TOKEN (not TLS),
            // WRONG_PRINCIPAL, UNTRUSTED_ROOT, CERT_UNKNOWN, CERT_EXPIRED,
            // ALGORITHM_MISMATCH, CERT_WRONG_USAGE. Not ILLEGAL_MESSAGE: it stands for the
            // alert user_canceled as well as for handshake_failure.
            0x8009_0302
                | 0x8009_0308
                | 0x8009_0322
                | 0x8009_0325
                | 0x8009_0327..=0x8009_0328
                | 0x8009_0331
                | 0x8009_0349
                // CRYPT_E_REVOKED, and the CERT_E_* verdicts.
                | 0x8009_2010
                | 0x800B_0101..=0x800B_0114
        ),
    }
}

/// The next error in the chain. `source()` of an `io::Error` and of ureq's skips the error
/// inside it, which is the one that says what failed.
fn cause<'a>(
    error: &'a (dyn core::error::Error + 'static),
) -> Option<&'a (dyn core::error::Error + 'static)> {
    #[cfg(feature = "std")]
    if let Some(inner) = error
        .downcast_ref::<std::io::Error>()
        .and_then(std::io::Error::get_ref)
    {
        return Some(inner);
    }
    #[cfg(feature = "blocking")]
    match error.downcast_ref::<ureq::Error>() {
        Some(ureq::Error::Io(inner)) => return Some(inner),
        #[cfg(feature = "rustls")]
        Some(ureq::Error::Rustls(inner)) => return Some(inner),
        #[cfg(feature = "native-tls")]
        Some(ureq::Error::NativeTls(inner)) => return Some(inner),
        _ => {}
    }
    error.source()
}

/// The errors of rustls that come from what the two sides are. Not among them: a record
/// damaged on the way, an alert about a failure inside the server.
#[cfg(feature = "rustls")]
fn rustls_failed(error: &rustls::Error) -> bool {
    use rustls::AlertDescription as A;
    use rustls::Error as E;
    match error {
        E::InvalidCertificate(_)
        | E::NoCertificatesPresented
        | E::UnsupportedNameType
        | E::InvalidMessage(_)
        | E::InappropriateMessage { .. }
        | E::InappropriateHandshakeMessage { .. }
        | E::PeerIncompatible(_)
        | E::NoApplicationProtocol => true,
        E::AlertReceived(alert) => matches!(
            alert,
            A::HandshakeFailure
                | A::NoCertificate
                | A::BadCertificate
                | A::UnsupportedCertificate
                | A::CertificateRevoked
                | A::CertificateExpired
                | A::CertificateUnknown
                | A::UnknownCA
                | A::AccessDenied
                | A::ProtocolVersion
                | A::InsufficientSecurity
                | A::MissingExtension
                | A::UnsupportedExtension
                | A::UnrecognisedName
                | A::CertificateRequired
                | A::NoApplicationProtocol
        ),
        _ => false,
    }
}

/// The error of looking up a host name or of connecting, inside the `io::Error` ureq
/// carries it in, so [`TransportError::from_ureq`] knows that nothing was sent.
#[cfg(feature = "blocking")]
#[derive(Debug)]
pub(crate) struct NotSent {
    what: &'static str,
    source: std::io::Error,
}

#[cfg(feature = "blocking")]
impl NotSent {
    pub(crate) fn lookup(source: std::io::Error) -> std::io::Error {
        Self::wrap("could not look up the host name", source)
    }

    pub(crate) fn connect(source: std::io::Error) -> std::io::Error {
        Self::wrap("could not connect", source)
    }

    fn wrap(what: &'static str, source: std::io::Error) -> std::io::Error {
        std::io::Error::new(source.kind(), Self { what, source })
    }

    pub(crate) fn is(error: &std::io::Error) -> bool {
        matches!(error.get_ref(), Some(inner) if inner.is::<Self>())
    }
}

/// The error of a connection already made that ureq would take for the end of a body that
/// has no length (a reset or aborted connection, TLS closed without `close_notify`), under a
/// kind it does not. The error itself is inside.
#[cfg(feature = "blocking")]
pub(crate) fn not_an_end(error: std::io::Error) -> std::io::Error {
    use std::io::ErrorKind;
    match error.kind() {
        ErrorKind::ConnectionReset | ErrorKind::ConnectionAborted | ErrorKind::UnexpectedEof => {
            std::io::Error::other(error)
        }
        _ => error,
    }
}

#[cfg(feature = "blocking")]
impl fmt::Display for NotSent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.what)
    }
}

#[cfg(feature = "blocking")]
impl std::error::Error for NotSent {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.source)
    }
}

#[cfg(test)]
mod tests {
    use std::error::Error as _;

    use super::*;

    /// The kinds that ureq takes for the end of a body without a length.
    #[cfg(feature = "blocking")]
    #[test]
    fn a_broken_connection_has_no_kind_that_ends_a_body() {
        use std::io::{Error, ErrorKind};
        let ends = [
            ErrorKind::ConnectionReset,
            ErrorKind::ConnectionAborted,
            ErrorKind::UnexpectedEof,
        ];
        for kind in ends {
            let error = not_an_end(Error::new(kind, "cut"));
            assert!(!ends.contains(&error.kind()), "{kind:?}");
            assert_eq!(error.to_string(), "cut");
        }
        let timeout = not_an_end(Error::new(ErrorKind::TimedOut, "late"));
        assert_eq!(timeout.kind(), ErrorKind::TimedOut);
    }

    // A refused or unreachable error may come after the request was written (a soft
    // ICMP error when the retransmission timer runs out). Only one that the connector
    // marked is a connect error.
    #[cfg(feature = "blocking")]
    #[test]
    fn a_connect_error_is_one_only_from_the_connector() {
        use std::io::{Error as IoError, ErrorKind};
        let of = |error| TransportError::from_ureq(ureq::Error::Io(error));
        for kind in [
            ErrorKind::ConnectionRefused,
            ErrorKind::HostUnreachable,
            ErrorKind::NetworkUnreachable,
        ] {
            let later = of(IoError::from(kind));
            assert!(!later.is_connect() && later.is_request(), "{kind:?}");
            assert!(later.may_have_arrived(), "{kind:?}");
            assert!(later.is_retryable(true) && !later.is_retryable(false));
            let marked = of(NotSent::connect(IoError::from(kind)));
            assert!(marked.is_connect() && marked.is_request(), "{kind:?}");
            assert!(!marked.may_have_arrived(), "{kind:?}");
            assert!(marked.is_retryable(false), "{kind:?}");
        }
        // Only `connect()` returns this one.
        let error = of(IoError::from(ErrorKind::AddrNotAvailable));
        assert!(error.is_connect() && error.is_retryable(false));
        // ureq's own connect failures name their phase.
        let error = TransportError::from_ureq(ureq::Error::ConnectionFailed);
        assert!(error.is_connect() && error.is_retryable(false));
    }

    #[tokio::test]
    async fn a_refused_connection_is_connect_and_hides_the_url() {
        // A port that refuses connections: the listener's, after it is gone, while a connection
        // it accepted is open. No `bind(0)` or `connect` is given the port meanwhile.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let client = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
        let server = listener.accept().unwrap().0;
        drop(listener);
        let _held = (client, server);
        let url = format!("http://127.0.0.1:{port}/personal/statement/0?token=SECRET");
        let error = reqwest::Client::new().get(&url).send().await.unwrap_err();
        let error = TransportError::from_reqwest(error);
        assert!(error.is_connect() && error.is_request(), "{error:?}");
        assert!(!error.is_body() && !error.is_timeout());
        assert!(error.is_retryable(true));
        assert!(error.is_retryable(false));
        let all = format!("{error} {error:?} {:?}", error.source());
        // The address (IP and port) may show; the URL, its path and query never.
        for hidden in ["SECRET", "token", "/personal"] {
            assert!(!all.contains(hidden), "{hidden} in {all}");
        }
        assert!(error.to_string().contains("connect"), "{error}");
    }

    #[test]
    fn a_connect_timeout_still_requires_a_repeatable_request() {
        let error = TransportError {
            kind: Kind {
                connect: true,
                timeout: true,
                request: true,
                retryable: true,
                ..Kind::default()
            },
            status: None,
            note: None,
            source: None,
        };
        assert!(!error.is_retryable(false));
        assert!(error.is_retryable(true));
    }

    // What a host or a proxy sent may be quoted in the library's error, at any length.
    // A certificate for many names makes a long text; a wait cures it no more than a short one.
    #[cfg(all(feature = "blocking", feature = "rustls"))]
    #[test]
    fn a_cut_cause_is_still_permanent() {
        let presented = vec!["DnsName(\"shop.example.com\")".to_owned(); 100];
        let expected = rustls::pki_types::ServerName::try_from("api.monobank.ua").unwrap();
        let refused = rustls::CertificateError::NotValidForNameContext {
            expected,
            presented,
        };
        let error = ureq::Error::Rustls(rustls::Error::InvalidCertificate(refused));
        let error = TransportError::from_ureq(error);
        assert!(error.source().unwrap().is::<Cause>(), "{error:?}");
        assert!(error.is_permanent(), "{error:?}");
        let long = ureq::Error::Io(std::io::Error::other("a".repeat(2000)));
        assert!(!TransportError::from_ureq(long).is_permanent());
    }

    #[cfg(feature = "blocking")]
    #[test]
    fn the_text_of_the_cause_is_bounded_and_quotes_no_location() {
        let all = |error: &TransportError| {
            let mut text = format!("{error} {error:?}");
            let mut cause = error.source();
            while let Some(error) = cause {
                fmt::Write::write_fmt(&mut text, format_args!(" {error} {error:?}")).unwrap();
                cause = error.source();
            }
            text
        };
        let long = "я".repeat(100_000);
        let nested = std::io::Error::other(std::io::Error::other(long.clone()));
        for error in [
            TransportError::from_ureq(ureq::Error::Io(std::io::Error::other(long))),
            TransportError::from_ureq_body(nested),
        ] {
            let text = all(&error);
            assert!(text.len() < 10_000, "{}", text.len());
            assert!(text.contains("яяя") && text.contains('…'), "{text}");
        }
        // A short one stays as it is.
        let short = std::io::Error::from(std::io::ErrorKind::ConnectionReset);
        let error = TransportError::from_ureq_body(short);
        assert!(error.source().unwrap().is::<std::io::Error>());

        let location = std::io::Error::other("location header is malformed: /SECRET");
        let error = TransportError::from_ureq(ureq::Error::Io(location));
        assert!(!all(&error).contains("SECRET"), "{}", all(&error));
        assert!(all(&error).contains("Location"), "{}", all(&error));
    }

    /// OpenSSL's own words, of 1.1 and 3.
    #[cfg(feature = "native-tls")]
    #[test]
    fn an_openssl_failure_is_permanent_only_when_it_is_known() {
        for text in [
            "error:1416F086:SSL routines:tls_process_server_certificate:certificate verify failed:ssl/statem/statem_clnt.c:1919: (self signed certificate)",
            "error:0A00010B:SSL routines:ssl3_get_record:wrong version number:ssl/record/ssl3_record.c:354:",
            "error:0A000410:SSL routines:ssl3_read_bytes:sslv3 alert handshake failure:ssl/record/rec_layer_s3.c:1605:SSL alert number 40",
            "error:0A000410:SSL routines:ssl3_read_bytes:ssl/tls alert handshake failure:ssl/record/rec_layer_s3.c:909:SSL alert number 40",
            "error:14094458:SSL routines:ssl3_read_bytes:tlsv1 unrecognized name:ssl/record/rec_layer_s3.c:1544:SSL alert number 112",
        ] {
            assert!(openssl_failed(text), "{text}");
        }
        for text in [
            "unexpected EOF",
            "error:0A000126:SSL routines:ssl3_read_n:unexpected eof while reading:ssl/record/rec_layer_s3.c:303:",
            "the SSL session has been shut down",
            "error:14094438:SSL routines:ssl3_read_bytes:tlsv1 alert internal error:ssl/record/rec_layer_s3.c:1544:SSL alert number 80",
            "error:1409445A:SSL routines:ssl3_read_bytes:tlsv1 alert user cancelled:ssl/record/rec_layer_s3.c:1544:SSL alert number 90",
            "Connection reset by peer (os error 104)",
            "something new",
        ] {
            assert!(!openssl_failed(text), "{text}");
        }
    }

    /// The values of `SecureTransport.h`, `SecBase.h` and `winerror.h`.
    #[cfg(feature = "native-tls")]
    #[test]
    fn a_failure_of_the_system_s_tls_is_permanent_only_when_it_is_known() {
        for code in [
            -9800,          // errSSLProtocol
            -9807,          // errSSLXCertChainInvalid
            -9824,          // errSSLPeerHandshakeFail
            -9843,          // errSSLHostNameMismatch
            -9847,          // errSSLPeerRecordOverflow
            -67_843,        // errSecNotTrusted
            -67_901,        // the validity period exceeds the maximum
            -25_318,        // errSecCreateChainFailed
            -2_146_893_048, // SEC_E_INVALID_TOKEN
            -2_146_893_019, // SEC_E_UNTRUSTED_ROOT
            -2_146_762_487, // CERT_E_UNTRUSTEDROOT
        ] {
            assert!(system_tls_failed(&format!(
                "Error {{ code: {code}, message: \"x\" }}"
            )));
        }
        for code in [
            -9805,          // errSSLClosedGraceful
            -9806,          // errSSLClosedAbort
            -9816,          // errSSLClosedNoNotify
            -9838,          // errSSLPeerInternalError
            -9839,          // errSSLPeerUserCancelled
            -2_146_893_052, // SEC_E_INTERNAL_ERROR
            -2_146_893_018, // SEC_E_ILLEGAL_MESSAGE
            10_054,         // WSAECONNRESET
        ] {
            assert!(!system_tls_failed(&format!(
                "Os {{ code: {code}, kind: Other }}"
            )));
        }
        assert!(!system_tls_failed("Custom { kind: UnexpectedEof }"));
    }

    /// Real handshakes against a server that reads the `ClientHello` and answers with raw
    /// bytes, with each TLS library in both HTTP clients.
    #[cfg(any(feature = "rustls", feature = "native-tls"))]
    #[tokio::test(flavor = "multi_thread")]
    async fn a_handshake_that_ends_early_is_permanent_only_for_a_reason_that_stays() {
        use std::io::{Read as _, Write as _};

        // An alert record: its type, the version, the length, the level, the code.
        let alert = |level, code| Some(vec![21, 3, 3, 0, 2, level, code]);
        for (what, answer, permanent) in [
            (
                "plain HTTP",
                Some(b"HTTP/1.1 400 Bad Request\r\n\r\n".to_vec()),
                true,
            ),
            ("handshake_failure", alert(2, 40), true),
            ("internal_error", alert(2, 80), false),
            ("user_canceled", alert(2, 90), false),
            ("close_notify", alert(1, 0), false),
            ("closed", None, false),
        ] {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let url = format!("https://{}/", listener.local_addr().unwrap());
            std::thread::spawn(move || {
                for stream in listener.incoming() {
                    let Ok(mut stream) = stream else { return };
                    let _ = stream.set_read_timeout(Some(core::time::Duration::from_millis(500)));
                    // All of the hello, so that closing does not reset the connection.
                    let mut head = [0; 5];
                    if stream.read_exact(&mut head).is_err() {
                        continue;
                    }
                    let mut hello = vec![0; usize::from(head[3]) << 8 | usize::from(head[4])];
                    let _ = stream.read_exact(&mut hello);
                    if let Some(answer) = &answer {
                        let _ = stream.write_all(answer);
                    }
                    let _ = stream.shutdown(std::net::Shutdown::Write);
                    let _ = stream.read(&mut head);
                }
            });
            let builder = || reqwest::Client::builder().no_proxy();
            let clients = [
                #[cfg(feature = "rustls")]
                ("rustls", builder().tls_backend_rustls()),
                #[cfg(feature = "native-tls")]
                ("native-tls", builder().tls_backend_native()),
            ];
            // Windows has one code for this alert and for user_canceled.
            let in_doubt = cfg!(windows) && what == "handshake_failure";
            for (tls, client) in clients {
                let permanent = permanent && !(in_doubt && tls == "native-tls");
                let error = client.build().unwrap().get(&url).send().await.unwrap_err();
                let error = TransportError::from_reqwest(error);
                assert_eq!(error.is_permanent(), permanent, "{what}, {tls}: {error:?}");
            }
            #[cfg(feature = "blocking")]
            {
                use ureq::tls::{RootCerts, TlsConfig, TlsProvider};
                let providers = [
                    #[cfg(feature = "rustls")]
                    TlsProvider::Rustls,
                    #[cfg(feature = "native-tls")]
                    TlsProvider::NativeTls,
                ];
                for provider in providers {
                    let permanent =
                        permanent && !(in_doubt && matches!(provider, TlsProvider::NativeTls));
                    let url = url.clone();
                    let error = tokio::task::spawn_blocking(move || {
                        let agent = ureq::Agent::config_builder()
                            .proxy(None)
                            .tls_config(
                                TlsConfig::builder()
                                    .provider(provider)
                                    .root_certs(RootCerts::PlatformVerifier)
                                    .build(),
                            )
                            .build()
                            .new_agent();
                        agent.get(&url).call().unwrap_err()
                    })
                    .await
                    .unwrap();
                    let error = TransportError::from_ureq(error);
                    assert_eq!(
                        error.is_permanent(),
                        permanent,
                        "{what}, {provider:?}: {error:?}"
                    );
                }
            }
        }
    }

    /// Each as the two HTTP libraries carry it: inside an `io::Error`.
    #[cfg(all(feature = "blocking", feature = "rustls"))]
    #[test]
    fn a_tls_failure_is_permanent_unless_the_connection_broke() {
        use rustls::{AlertDescription, CertificateError, Error as Tls, InvalidMessage};
        use std::io::{Error as Io, ErrorKind};
        let of = |tls: Tls| {
            let error = Io::new(ErrorKind::InvalidData, tls);
            TransportError::from_ureq(ureq::Error::Io(error)).is_permanent()
        };
        for tls in [
            Tls::InvalidCertificate(CertificateError::UnknownIssuer),
            Tls::InvalidCertificate(CertificateError::Expired),
            Tls::InvalidMessage(InvalidMessage::InvalidContentType),
            Tls::AlertReceived(AlertDescription::ProtocolVersion),
            Tls::AlertReceived(AlertDescription::HandshakeFailure),
        ] {
            assert!(of(tls.clone()), "{tls:?}");
            assert!(TransportError::from_ureq(ureq::Error::Rustls(tls)).is_permanent());
        }
        for tls in [
            Tls::AlertReceived(AlertDescription::InternalError),
            Tls::DecryptError,
        ] {
            assert!(!of(tls.clone()), "{tls:?}");
        }
        // The same failure while a body was read: the host was fine before it.
        let tls = Tls::InvalidMessage(InvalidMessage::InvalidContentType);
        let body = TransportError::from_ureq_body(Io::new(ErrorKind::InvalidData, tls));
        assert!(!body.is_permanent());
    }

    #[cfg(feature = "blocking")]
    #[test]
    fn what_may_pass_is_not_permanent_and_what_cannot_be_sent_is() {
        use std::io::{Error as Io, ErrorKind};
        let of = |error| TransportError::from_ureq(error).is_permanent();
        for kind in [
            ErrorKind::ConnectionRefused,
            ErrorKind::ConnectionReset,
            ErrorKind::UnexpectedEof,
            ErrorKind::TimedOut,
        ] {
            assert!(!of(ureq::Error::Io(Io::from(kind))), "{kind:?}");
            let marked = NotSent::connect(Io::from(kind));
            assert!(!of(ureq::Error::Io(marked)), "{kind:?}");
        }
        assert!(!of(ureq::Error::HostNotFound));
        assert!(!of(ureq::Error::ConnectionFailed));
        assert!(!of(ureq::Error::Timeout(ureq::Timeout::Connect)));
        assert!(of(ureq::Error::BadUri("x".to_owned())));
        assert!(of(ureq::Error::Tls("not a host name")));
    }

    #[tokio::test]
    async fn a_url_that_no_request_can_have_is_permanent() {
        let error = reqwest::Client::new().get("no url").send().await;
        let error = TransportError::from_reqwest(error.unwrap_err());
        assert!(error.is_permanent(), "{error:?}");
    }

    #[test]
    fn is_an_error_and_send_sync() {
        fn check<T: std::error::Error + Send + Sync + 'static>() {}
        check::<TransportError>();
    }
}
