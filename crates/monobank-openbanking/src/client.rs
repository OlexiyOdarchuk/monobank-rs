//! The Open Banking client, its environments, and how its calls are sent.

use std::fmt;
use std::net::IpAddr;
use std::sync::Arc;

use monobank_core::reqwest::header::HeaderMap;
use monobank_core::{
    ApiRequest, ApiResponse, InvalidRequest, NoAuth, Result, Secret, Transport, TransportBuilder,
};
use serde::de::DeserializeOwned;

use crate::common::RequestId;
use crate::identity::{Fingerprint, PemIdentity, fingerprint};

/// Where the Open Banking API runs. Each needs its own certificate: a production QWAC
/// from a qualified trust service provider, or a test one for the stage.
///
/// | Environment | Base URL | What it is for |
/// |---|---|---|
/// | [`Production`](Self::Production) | `https://openbanking.mono.bank/ext` | Real customers, with your QWAC. |
/// | [`Stage`](Self::Stage) | `https://openbanking-ext.mono.st4g3.com/ext` | Tests, with a test QWAC from the [`CertificateDesk`](crate::CertificateDesk). Test account `UA973220010000026204373247216` (UAH). |
///
/// The URLs are the spec's servers (`2026.11.10`), `/ext` included; every path of the
/// spec follows it. The third server of the spec, `https://ob-ext.mono.st4g3.com/ext`,
/// is only for test certificates: [`CertificateDesk`](crate::CertificateDesk) talks to
/// it. (One example of the spec, a `Location` of a consent, points at that host; its
/// text says the stage.)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[non_exhaustive]
pub enum Environment {
    /// Real customers: `https://openbanking.mono.bank/ext`.
    #[default]
    Production,
    /// Tests with a test QWAC: `https://openbanking-ext.mono.st4g3.com/ext`.
    Stage,
}

impl Environment {
    /// The base URL of the environment, `/ext` included.
    #[must_use]
    pub fn base_url(self) -> &'static str {
        match self {
            Self::Production => "https://openbanking.mono.bank/ext",
            Self::Stage => "https://openbanking-ext.mono.st4g3.com/ext",
        }
    }
}

/// A client for monobank's Open Banking API: account-access consents, account
/// information and payment initiation, for a licensed third party (TPP).
///
/// There is no token: the bank knows you by the certificate (QWAC) your client presents
/// in the TLS handshake, so a client is made with [`builder`](Self::builder) and
/// [`identity`](ClientBuilder::identity), or with your own `reqwest::Client` that
/// presents it. Every call carries a fresh `X-Request-ID` (UUID v4), the same for the
/// repeats of that call; pin your own with [`with_request_id`](Self::with_request_id).
///
/// Cheap to clone: clones share the connection pool and the rate limiter. `Debug`
/// shows the base URL and the certificate's SHA-256 fingerprint, never the key.
///
/// ```no_run
/// use monobank_openbanking::{Client, ConsentId, Environment};
///
/// # async fn run() -> Result<(), Box<dyn std::error::Error>> {
/// let client = Client::builder(Environment::Stage)
///     .identity(
///         std::fs::read_to_string("qwac.pem")?,
///         std::fs::read_to_string("qwac.key")?,
///     )
///     .build()?;
/// let status = client.consent_status(&ConsentId::new("2409105jHHToBoHe3Lqw")).await?;
/// println!("{status}");
/// # Ok(())
/// # }
/// ```
#[derive(Clone)]
pub struct Client {
    inner: Arc<Inner>,
    call: CallHeaders,
}

struct Inner {
    transport: Transport,
    /// Of the certificate given with `identity`; `None` with the user's own client.
    fingerprint: Option<String>,
}

/// Headers pinned for the calls of one view of the client.
#[derive(Clone, Default)]
struct CallHeaders {
    request_id: Option<RequestId>,
    psu_ip_address: Option<IpAddr>,
}

impl fmt::Debug for Client {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Client")
            .field("transport", &self.inner.transport)
            .field(
                "certificate_sha256",
                &Fingerprint(self.inner.fingerprint.as_deref()),
            )
            .field("request_id", &self.call.request_id)
            .field("psu_ip_address", &self.call.psu_ip_address.map(|_| "***"))
            .finish()
    }
}

impl Client {
    /// A builder for `environment`: give it the certificate with
    /// [`identity`](ClientBuilder::identity) (or your own client with
    /// [`http_client`](ClientBuilder::http_client)), then [`build`](ClientBuilder::build).
    ///
    /// ```
    /// use monobank_openbanking::{Client, Environment};
    ///
    /// # fn run(cert_pem: String, key_pem: String) -> monobank_openbanking::Result<()> {
    /// let client = Client::builder(Environment::Production)
    ///     .identity(cert_pem, key_pem)
    ///     .build()?;
    /// # let _ = client;
    /// # Ok(())
    /// # }
    /// ```
    pub fn builder(environment: Environment) -> ClientBuilder {
        ClientBuilder {
            transport: Transport::builder(Environment::Production.base_url())
                .base_url(environment.base_url()),
            identity: None,
            roots: Vec::new(),
        }
    }

    /// A view of this client whose calls send `id` as `X-Request-ID`, to find a call in
    /// your logs or in a support ticket. Make it for one call, where you make the call:
    /// the spec wants the id unique per call, and every call of the view sends it.
    ///
    /// The id must be a UUID (`8-4-4-4-12` hexadecimal digits); calls of the view fail
    /// with [`Error::InvalidRequest`](crate::Error::InvalidRequest) otherwise, and send
    /// nothing.
    ///
    /// ```no_run
    /// # async fn run(client: monobank_openbanking::Client) -> monobank_openbanking::Result<()> {
    /// use monobank_openbanking::{ConsentId, RequestId};
    ///
    /// let id = RequestId::random()?;
    /// tracing_like_log(&id);
    /// let status = client
    ///     .with_request_id(id)
    ///     .consent_status(&ConsentId::new("2409105jHHToBoHe3Lqw"))
    ///     .await?;
    /// # let _ = status;
    /// # Ok(())
    /// # }
    /// # fn tracing_like_log(_: &monobank_openbanking::RequestId) {}
    /// ```
    #[must_use]
    pub fn with_request_id(&self, id: RequestId) -> Self {
        let mut view = self.clone();
        view.call.request_id = Some(id);
        view
    }

    /// This client with no pinned request id: each call gets its own.
    pub(crate) fn without_request_id(&self) -> Self {
        let mut view = self.clone();
        view.call.request_id = None;
        view
    }

    /// A view of this client whose account calls ([`accounts`](Self::accounts),
    /// [`balances`](Self::balances), [`transactions`](Self::transactions)) send
    /// `PSU-IP-Address`: the customer is there, in front of your app, and this is
    /// *their* address. Leave it out for a refresh in the background.
    ///
    /// The other calls take the customer's address in their request
    /// ([`Psu`](crate::Psu)), where the spec requires it. As there, it must be IPv4
    /// (or IPv4-mapped IPv6): an IPv6 address makes the account calls fail with
    /// [`Error::InvalidRequest`](crate::Error::InvalidRequest), nothing sent.
    #[must_use]
    pub fn with_psu_ip_address(&self, ip_address: IpAddr) -> Self {
        let mut view = self.clone();
        view.call.psu_ip_address = Some(ip_address);
        view
    }

    /// The customer's address pinned with
    /// [`with_psu_ip_address`](Self::with_psu_ip_address).
    pub(crate) fn psu_ip_address(&self) -> Option<IpAddr> {
        self.call.psu_ip_address
    }

    /// Sends `request` with its `X-Request-ID` and decodes the answer.
    pub(crate) async fn send<T: DeserializeOwned>(
        &self,
        request: ApiRequest,
    ) -> Result<ApiResponse<T>> {
        let id = match &self.call.request_id {
            Some(id) if id.is_uuid() => id.clone(),
            Some(_) => {
                return Err(InvalidRequest::new("the X-Request-ID must be a UUID").into());
            }
            None => RequestId::random()?,
        };
        // In the request's own headers, not in an authorizer: a repeat of the call
        // carries the same id.
        let request = request.try_header(REQUEST_ID, id.as_str())?;
        self.inner.transport.execute(request, &NoAuth).await
    }
}

/// The request id header.
const REQUEST_ID: &str = "X-Request-ID";

/// A response header as text, if it is there and is text.
pub(crate) fn header_text(headers: &HeaderMap, name: &str) -> Option<String> {
    headers
        .get(name)
        .and_then(|v| v.to_str().ok())
        .filter(|v| !v.is_empty())
        .map(str::to_owned)
}

/// Changes the defaults of a [`Client`]; made by [`Client::builder`].
///
/// Setters never fail; [`build`](Self::build) checks everything at once.
#[must_use]
pub struct ClientBuilder {
    transport: TransportBuilder,
    identity: Option<PemIdentity>,
    roots: Vec<String>,
}

impl fmt::Debug for ClientBuilder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ClientBuilder")
            .field("transport", &self.transport)
            .field("identity", &self.identity)
            .field("root_certificates", &self.roots.len())
            .finish()
    }
}

impl ClientBuilder {
    monobank_core::transport_builder_methods!(transport);

    /// Sends the requests to `environment`.
    ///
    /// The same as [`base_url`](Self::base_url) with [`Environment::base_url`]:
    /// whichever of the two is called last wins. A base URL of your own (a proxy, a
    /// test server) must end in what the bank's paths follow: `/ext` for the bank's
    /// hosts.
    pub fn environment(mut self, environment: Environment) -> Self {
        self.transport = self.transport.base_url(environment.base_url());
        self
    }

    /// The certificate (QWAC) the client presents in the TLS handshake, and its
    /// private key, both PEM.
    ///
    /// `cert_pem` is the certificate chain, the leaf first and then the
    /// intermediates: the bank checks the chain up to the trust service provider that
    /// issued it. `key_pem` is the leaf's private key, unencrypted. Which keys work
    /// depends on the TLS feature:
    ///
    /// - `rustls` (default; used for this client whenever it is compiled in, also next
    ///   to `native-tls`): PKCS#8 (`-----BEGIN PRIVATE KEY-----`), SEC1 EC
    ///   (`-----BEGIN EC PRIVATE KEY-----`, what `openssl ecparam -genkey` writes) and
    ///   PKCS#1 RSA.
    /// - `native-tls` alone: PKCS#8 only; convert with
    ///   `openssl pkcs8 -topk8 -nocrypt -in key.pem -out key-pkcs8.pem`. On macOS only
    ///   RSA keys (the test desk issues ECDSA certificates). On Windows schannel cannot
    ///   present a certificate given as PEM ("The credentials supplied to the package
    ///   were not recognized" at the handshake), so [`build`](Self::build) refuses it
    ///   and asks for the `rustls` feature.
    ///
    /// The key is held as a [`Secret`] and then by the TLS library, which keeps it as
    /// long as the client lives; `Debug` never shows it. Read by [`build`](Self::build), which refuses it together with
    /// [`http_client`](Self::http_client): add the identity to your own client
    /// yourself then.
    pub fn identity(mut self, cert_pem: impl Into<String>, key_pem: impl Into<Secret>) -> Self {
        self.identity = Some(PemIdentity {
            cert_pem: cert_pem.into(),
            key_pem: key_pem.into(),
        });
        self
    }

    /// Trusts the CA certificates of `pem` (one or more `CERTIFICATE` blocks) for the
    /// bank's server certificate, besides the system's roots: for a test host served by
    /// a private CA. Production needs none. Several calls add several roots; a
    /// certificate that does not parse is refused by [`build`](Self::build). Refused by [`build`](Self::build) together with
    /// [`http_client`](Self::http_client).
    pub fn root_certificate(mut self, pem: impl Into<String>) -> Self {
        self.roots.push(pem.into());
        self
    }

    /// Makes the client. Without your own HTTP client, the SDK's is built on the first
    /// call, with the certificate; a key that does not belong to the certificate shows
    /// up there, as [`Error::Transport`](crate::Error::Transport).
    ///
    /// # Errors
    ///
    /// - [`Error::InvalidRequest`](crate::Error::InvalidRequest): no
    ///   [`identity`](Self::identity) and no [`http_client`](Self::http_client) (the
    ///   bank would only drop the connection); both of them, or
    ///   [`root_certificate`](Self::root_certificate) with `http_client`; a certificate
    ///   or key that is missing, encrypted, of a kind the TLS feature does not read, or
    ///   does not parse; no TLS feature on. The message never quotes the key.
    /// - [`Error::InvalidRequest`](crate::Error::InvalidRequest) if the base URL is not
    ///   an absolute `http` or `https` URL, or has a user name, password, query or
    ///   fragment.
    /// - [`Error::InsecureUrl`](crate::Error::InsecureUrl) if the base URL is plain
    ///   `http` to a host other than this machine, without
    ///   [`allow_insecure_base_url`](Self::allow_insecure_base_url).
    pub fn build(self) -> Result<Client> {
        let Self {
            mut transport,
            identity,
            roots,
        } = self;
        let own_client = transport.has_http_client();
        let fingerprint = match (identity, own_client) {
            (Some(_), true) => {
                return Err(InvalidRequest::new(
                    "identity() and http_client() were both given: \
                     add the certificate to your own client instead",
                )
                .into());
            }
            (None, false) => {
                return Err(InvalidRequest::new(
                    "Open Banking needs a client certificate (QWAC): \
                     call identity(cert_pem, key_pem), or give a client that presents it \
                     with http_client()",
                )
                .into());
            }
            (Some(identity), false) => {
                transport = transport.client_identity(
                    identity.cert_pem.as_bytes(),
                    identity.key_pem.expose_secret().as_bytes(),
                )?;
                fingerprint(&identity.cert_pem)
            }
            (None, true) => None,
        };
        if own_client && !roots.is_empty() {
            return Err(InvalidRequest::new(
                "root_certificate() and http_client() were both given: \
                 add the root to your own client instead",
            )
            .into());
        }
        for root in &roots {
            transport = transport.root_certificate(root.as_bytes())?;
        }
        Ok(Client {
            inner: Arc::new(Inner {
                transport: transport.build()?,
                fingerprint,
            }),
            call: CallHeaders::default(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn own() -> monobank_core::reqwest::Client {
        monobank_core::reqwest::Client::builder()
            .redirect(monobank_core::reqwest::redirect::Policy::none())
            .build()
            .unwrap()
    }

    #[test]
    fn environments_are_the_spec_servers() {
        assert_eq!(Environment::default(), Environment::Production);
        assert_eq!(
            Environment::Production.base_url(),
            "https://openbanking.mono.bank/ext"
        );
        assert_eq!(
            Environment::Stage.base_url(),
            "https://openbanking-ext.mono.st4g3.com/ext"
        );
        for env in [Environment::Production, Environment::Stage] {
            assert!(Client::builder(env).http_client(own()).build().is_ok());
        }
    }

    #[test]
    fn a_certificate_or_an_own_client_is_required() {
        let err = Client::builder(Environment::Stage).build().unwrap_err();
        assert!(err.to_string().contains("client certificate"), "{err}");
        let err = Client::builder(Environment::Stage)
            .identity("cert", "key")
            .http_client(own())
            .build()
            .unwrap_err();
        assert!(err.to_string().contains("both"), "{err}");
        let err = Client::builder(Environment::Stage)
            .root_certificate("root")
            .http_client(own())
            .build()
            .unwrap_err();
        assert!(err.to_string().contains("root"), "{err}");
        // Not PEM at all: refused by build, without quoting the key.
        let err = Client::builder(Environment::Stage)
            .identity("not a certificate", "SECRET-KEY-TEXT")
            .build()
            .unwrap_err();
        assert!(matches!(err, crate::Error::InvalidRequest(_)), "{err:?}");
        assert!(!format!("{err} {err:?}").contains("SECRET-KEY-TEXT"));
    }

    #[cfg(not(any(feature = "rustls", feature = "native-tls")))]
    #[test]
    fn without_a_tls_backend_build_says_so() {
        let err = Client::builder(Environment::Stage)
            .identity(
                "-----BEGIN CERTIFICATE-----\nAAEC\n-----END CERTIFICATE-----",
                "-----BEGIN PRIVATE KEY-----\nAAEC\n-----END PRIVATE KEY-----",
            )
            .build()
            .unwrap_err();
        assert!(err.to_string().contains("rustls or native-tls"), "{err}");
    }

    #[test]
    fn debug_shows_no_key_and_no_address() {
        let builder = Client::builder(Environment::Stage).identity(
            "-----BEGIN CERTIFICATE-----\nAAEC\n-----END CERTIFICATE-----",
            "-----BEGIN PRIVATE KEY-----\nSECRETKEY\n-----END PRIVATE KEY-----",
        );
        let debug = format!("{builder:?}");
        assert!(!debug.contains("SECRETKEY"), "{debug}");
        assert!(debug.contains("sha256"), "{debug}");
        let client = Client::builder(Environment::Stage)
            .http_client(own())
            .build()
            .unwrap()
            .with_psu_ip_address("203.0.113.7".parse().unwrap());
        let debug = format!("{client:?}");
        assert!(!debug.contains("203.0.113.7"), "{debug}");
        assert!(debug.contains("<no certificate>"), "{debug}");
    }

    #[test]
    fn plain_http_is_refused_except_loopback() {
        assert!(matches!(
            Client::builder(Environment::Stage)
                .http_client(own())
                .base_url("http://example.com/ext")
                .build(),
            Err(crate::Error::InsecureUrl(_))
        ));
    }

    #[test]
    fn client_is_clone_send_sync_static() {
        fn check<T: Clone + Send + Sync + 'static>() {}
        check::<Client>();
    }
}
