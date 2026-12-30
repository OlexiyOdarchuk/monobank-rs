//! The async Open Banking client and how its calls are sent.

use std::collections::VecDeque;
use std::fmt;
use std::net::IpAddr;
use std::sync::Arc;

use futures_util::Stream;
use monobank_core::{Call, InvalidRequest, Method, Result, Secret, Transport, TransportBuilder};

use crate::account::{AccountDetails, Balances, Transaction, TransactionsPage, TransactionsQuery};
use crate::calls::{self, TransactionsPager};
use crate::common::{AccountId, ConsentId, Environment, RequestId};
use crate::front::{RequestIdHeader, unknown_outcome};
use crate::identity::{Fingerprint, PemIdentity, fingerprint};

/// A client for monobank's Open Banking API: account-access consents, account
/// information and payment initiation, for a licensed third party (TPP).
///
/// There is no token: the bank knows you by the certificate (QWAC) your client presents
/// in the TLS handshake, so a client is made with [`builder`](Self::builder) and
/// [`identity`](ClientBuilder::identity), or (with the `reqwest-0_13` feature) by
/// presenting it from `configure_reqwest_0_13`. Every call carries a fresh `X-Request-ID`
/// (UUID v4), the same for the repeats of that call; pin your own with
/// [`with_request_id`](Self::with_request_id).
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
    /// Of the certificate given with `identity`; `None` without one (the user's
    /// `configure_reqwest_0_13` presents it).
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
    /// [`identity`](ClientBuilder::identity) (or, with the `reqwest-0_13` feature, from
    /// `configure_reqwest_0_13`), then [`build`](ClientBuilder::build).
    ///
    /// ```
    /// use monobank_openbanking::{Client, Environment};
    ///
    /// # fn run(cert_pem: String, key_pem: String) -> monobank_openbanking::Result<()> {
    /// let client = Client::builder(Environment::Production)
    ///     // Your application, before `monobank-rs/<version>` in the User-Agent.
    ///     .user_agent("myshop/2.1")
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

    /// Runs a call of [`calls`] with its `X-Request-ID`: the pinned one, or a new one,
    /// the same for the repeats of the call.
    pub(crate) async fn send<T>(&self, call: Call<T>) -> Result<T> {
        let header = RequestIdHeader::for_call(self.call.request_id.as_ref())?;
        let creates = *call.request().method() == Method::POST;
        let answer = self.inner.transport.execute_call(call, &header).await;
        answer.map_err(|error| {
            if creates {
                unknown_outcome(error)
            } else {
                error
            }
        })
    }
}

/// Changes the defaults of a [`Client`]; made by [`Client::builder`].
///
/// Setters never fail; [`build`](Self::build) checks everything at once.
#[must_use]
pub struct ClientBuilder {
    transport: TransportBuilder,
    identity: Option<PemIdentity>,
}

impl fmt::Debug for ClientBuilder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ClientBuilder")
            .field("transport", &self.transport)
            .field("identity", &self.identity)
            .finish()
    }
}

impl ClientBuilder {
    monobank_core::transport_builder_methods!(only_roots transport);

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
    /// long as the client lives; `Debug` never shows it. Read by
    /// [`build`](Self::build).
    pub fn identity(mut self, cert_pem: impl Into<String>, key_pem: impl Into<Secret>) -> Self {
        self.identity = Some(PemIdentity {
            cert_pem: cert_pem.into(),
            key_pem: key_pem.into(),
        });
        self
    }

    /// Makes the client. Its HTTP client is built on the first call, with the
    /// certificate. With `rustls`, a key that does not belong to the certificate is
    /// refused here; with `native-tls` alone it cannot be checked and shows up on the
    /// first call, as [`Error::Transport`](crate::Error::Transport). With
    /// `configure_reqwest_0_13`
    /// (`reqwest-0_13` feature) it is built here instead.
    ///
    /// # Errors
    ///
    /// - [`Error::InvalidRequest`](crate::Error::InvalidRequest): no
    ///   [`identity`](Self::identity) and no `configure_reqwest_0_13` (the bank would
    ///   only drop the connection); a certificate or key that is missing, encrypted, of
    ///   a kind the TLS feature does not read, or does not parse; a key that does not
    ///   belong to the certificate (`rustls`); no TLS feature on. The message never
    ///   quotes the key.
    /// - [`Error::InvalidRequest`](crate::Error::InvalidRequest) if a
    ///   [`trust_only_root_certificate`](Self::trust_only_root_certificate) does not parse, or the
    ///   [`proxy`](Self::proxy) URL is not `http` or `https`.
    /// - [`Error::Transport`](crate::Error::Transport) if `configure_reqwest_0_13` was
    ///   given and the HTTP client cannot be built.
    /// - [`Error::InvalidRequest`](crate::Error::InvalidRequest) if the base URL is not
    ///   an absolute `http` or `https` URL, or has a user name, password, query or
    ///   fragment.
    /// - [`Error::InsecureUrl`](crate::Error::InsecureUrl) if the base URL is plain
    ///   `http` to a host other than this machine, without
    ///   [`allow_insecure_base_url`](Self::allow_insecure_base_url).
    /// - [`Error::InvalidRequest`](crate::Error::InvalidRequest) if the application name
    ///   given to [`user_agent`](Self::user_agent) is empty or has anything but visible
    ///   ASCII and spaces.
    pub fn build(self) -> Result<Client> {
        let Self {
            mut transport,
            identity,
        } = self;
        let fingerprint = match identity {
            Some(identity) => {
                transport = transport.client_identity(
                    identity.cert_pem.as_bytes(),
                    identity.key_pem.expose_secret().as_bytes(),
                )?;
                fingerprint(&identity.cert_pem)
            }
            // The user's adjustment of the HTTP client may present it.
            None if transport.has_custom_client() => None,
            None => {
                return Err(InvalidRequest::new(
                    "Open Banking needs a client certificate (QWAC): \
                     call identity(cert_pem, key_pem), or present it from \
                     configure_reqwest_0_13() (feature reqwest-0_13)",
                )
                .into());
            }
        };
        Ok(Client {
            inner: Arc::new(Inner {
                transport: transport.build()?,
                fingerprint,
            }),
            call: CallHeaders::default(),
        })
    }
}

impl Client {
    /// The accounts `consent` covers.
    ///
    /// `GET /v2/accounts`, with `Consent-ID`.
    /// [Official docs](https://ob.mono.bank/#tag/Informaciya-pro-rahunki/paths/~1v2~1accounts/get).
    ///
    /// [`AccountDetails::resource_id`] is what [`balances`](Self::balances) and
    /// [`transactions`](Self::transactions) take. Repeated after a temporary failure.
    ///
    /// # Errors
    ///
    /// - [`Error::Api`](crate::Error::Api): 400, 401 (the certificate, or a consent
    ///   that is not valid), 500.
    /// - [`Error::InvalidRequest`](crate::Error::InvalidRequest): `consent` is blank;
    ///   nothing sent.
    /// - [`Error::Transport`](crate::Error::Transport),
    ///   [`Error::Decode`](crate::Error::Decode),
    ///   [`Error::ResponseTooLarge`](crate::Error::ResponseTooLarge).
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use monobank_openbanking::account::{BookingStatus, TransactionsQuery};
    /// use monobank_openbanking::{Client, ConsentId};
    ///
    /// # async fn run(client: Client) -> monobank_openbanking::Result<()> {
    /// let consent = ConsentId::new("2409105jHHToBoHe3Lqw");
    /// for account in client.accounts(&consent).await? {
    ///     let balances = client.balances(&consent, &account.resource_id).await?;
    ///     let page = client
    ///         .transactions(&consent, &account.resource_id, &TransactionsQuery::new(BookingStatus::Booked))
    ///         .await?;
    ///     println!("{} balances, {} rows", balances.balances.len(), page.rows().count());
    /// }
    /// # Ok(())
    /// # }
    /// ```
    #[doc(alias = "/v2/accounts")]
    #[doc(alias = "getAccountList")]
    pub async fn accounts(&self, consent: &ConsentId) -> Result<Vec<AccountDetails>> {
        self.send(calls::accounts(consent, self.psu_ip_address())?)
            .await
    }

    /// The accounts `consent` covers, each with its balances (`withBalance=true`): one
    /// call instead of one more per account.
    ///
    /// `GET /v2/accounts?withBalance=true`, with `Consent-ID`.
    /// [Official docs](https://ob.mono.bank/#tag/Informaciya-pro-rahunki/paths/~1v2~1accounts/get).
    ///
    /// The spec does not say how this goes with the consent's rights: an account may
    /// come without balances. Repeated after a temporary failure.
    ///
    /// # Errors
    ///
    /// As [`accounts`](Self::accounts).
    #[doc(alias = "/v2/accounts")]
    #[doc(alias = "withBalance")]
    pub async fn accounts_with_balances(&self, consent: &ConsentId) -> Result<Vec<AccountDetails>> {
        self.send(calls::accounts_with_balances(
            consent,
            self.psu_ip_address(),
        )?)
        .await
    }

    /// The balances of one account.
    ///
    /// `GET /v2/accounts/{accountId}/balances`, with `Consent-ID`.
    /// [Official docs](https://ob.mono.bank/#tag/Informaciya-pro-rahunki/paths/~1v2~1accounts~1{accountId}~1balances/get).
    ///
    /// The consent must grant [`AccessRight::Balances`](crate::consent::AccessRight)
    /// on the account. Repeated after a temporary failure.
    ///
    /// # Errors
    ///
    /// - [`Error::Api`](crate::Error::Api): 400, 401, 500.
    /// - [`Error::InvalidRequest`](crate::Error::InvalidRequest): `consent` or
    ///   `account` is blank; nothing sent.
    /// - [`Error::Transport`](crate::Error::Transport),
    ///   [`Error::Decode`](crate::Error::Decode),
    ///   [`Error::ResponseTooLarge`](crate::Error::ResponseTooLarge).
    #[doc(alias = "/v2/accounts/{accountId}/balances")]
    #[doc(alias = "getBalances")]
    pub async fn balances(&self, consent: &ConsentId, account: &AccountId) -> Result<Balances> {
        self.send(calls::balances(consent, account, self.psu_ip_address())?)
            .await
    }

    /// One page of an account's statement.
    ///
    /// `GET /v2/accounts/{accountId}/transactions`, with `Consent-ID`, `bookingStatus`
    /// and optionally `dateFrom`, `dateTo`, `pageId`.
    /// [Official docs](https://ob.mono.bank/#tag/Informaciya-pro-rahunki/paths/~1v2~1accounts~1{accountId}~1transactions/get).
    ///
    /// The consent must grant [`AccessRight::Transactions`](crate::consent::AccessRight)
    /// on the account. For the next page, ask again with
    /// [`TransactionsQuery::page`] and [`TransactionsPage::next_page`], or let
    /// [`transactions_stream`](Self::transactions_stream) do it. Repeated after a
    /// temporary failure.
    ///
    /// # Errors
    ///
    /// - [`Error::Api`](crate::Error::Api): the spec lists no error answers for this
    ///   call; expect those of the others (400, 401, 500).
    /// - [`Error::InvalidRequest`](crate::Error::InvalidRequest): `consent` or
    ///   `account` is blank; nothing sent.
    /// - [`Error::Transport`](crate::Error::Transport),
    ///   [`Error::Decode`](crate::Error::Decode),
    ///   [`Error::ResponseTooLarge`](crate::Error::ResponseTooLarge).
    #[doc(alias = "/v2/accounts/{accountId}/transactions")]
    #[doc(alias = "getTransactionList")]
    pub async fn transactions(
        &self,
        consent: &ConsentId,
        account: &AccountId,
        query: &TransactionsQuery,
    ) -> Result<TransactionsPage> {
        self.send(calls::transactions(
            consent,
            account,
            query,
            self.psu_ip_address(),
        )?)
        .await
    }

    /// Every row of an account's statement, page after page from `query`'s page (or
    /// the first), as a stream: booked rows, then pending ones, of each page.
    ///
    /// Calls `GET /v2/accounts/{accountId}/transactions`, with `Consent-ID`.
    /// [Official docs](https://ob.mono.bank/#tag/Informaciya-pro-rahunki/paths/~1v2~1accounts~1{accountId}~1transactions/get).
    ///
    /// Each page is one [`transactions`](Self::transactions) call, made when the
    /// stream needs it; dropping the stream stops. An error ends the stream after the
    /// rows before it. A page whose next cursor was already read (the bank looping),
    /// or whose next link has no `pageId`, ends it, after that page's rows, with
    /// [`Error::Decode`](crate::Error::Decode). Each page gets its own `X-Request-ID`: one pinned with
    /// [`with_request_id`](Self::with_request_id) is not used here, as it would name
    /// several requests.
    ///
    /// # Errors
    ///
    /// An error is the stream's last item; the rows before it are correct.
    ///
    /// - [`Error::Decode`](crate::Error::Decode): the bank gave a next-page cursor that
    ///   was already followed, or a next link without a `pageId`.
    /// - The errors of [`transactions`](Self::transactions), from any of its calls.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use futures_util::TryStreamExt;
    /// use monobank_openbanking::account::{BookingStatus, TransactionsQuery};
    /// use monobank_openbanking::{AccountId, Client, ConsentId};
    ///
    /// # async fn run(client: Client) -> monobank_openbanking::Result<()> {
    /// let rows: Vec<_> = client
    ///     .transactions_stream(
    ///         ConsentId::new("2409105jHHToBoHe3Lqw"),
    ///         AccountId::new("hH1eKFyoPmfLkhAuMB0ynA"),
    ///         TransactionsQuery::new(BookingStatus::Booked),
    ///     )
    ///     .try_collect()
    ///     .await?;
    /// println!("{} rows", rows.len());
    /// # Ok(())
    /// # }
    /// ```
    #[doc(alias = "/v2/accounts/{accountId}/transactions")]
    pub fn transactions_stream(
        &self,
        consent: ConsentId,
        account: AccountId,
        query: TransactionsQuery,
    ) -> impl Stream<Item = Result<Transaction>> + Send + 'static {
        // Each page gets its own `X-Request-ID`: a pinned one would name several requests.
        let client = self.without_request_id();
        let pager = TransactionsPager::new(consent, account, query, self.psu_ip_address());
        let state = (client, pager, VecDeque::<Transaction>::new());
        futures_util::stream::unfold(state, |(client, mut pager, mut rows)| async move {
            loop {
                if let Some(row) = rows.pop_front() {
                    return Some((Ok(row), (client, pager, rows)));
                }
                let call = match pager.next_call()? {
                    Ok(call) => call,
                    Err(e) => return Some((Err(e), (client, pager, rows))),
                };
                match client.send(call).await {
                    Ok(page) => rows.extend(pager.take(page)),
                    // The pager has nothing left to ask once a call failed.
                    Err(e) => return Some((Err(e), (client, pager, rows))),
                }
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An adjustment of the HTTP client that changes nothing: a client with no
    /// certificate of the SDK's.
    #[cfg(feature = "reqwest-0_13")]
    fn own(builder: reqwest::ClientBuilder) -> reqwest::ClientBuilder {
        builder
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
    }

    #[cfg(feature = "reqwest-0_13")]
    #[test]
    fn every_environment_builds() {
        for env in [Environment::Production, Environment::Stage] {
            assert!(
                Client::builder(env)
                    .configure_reqwest_0_13(own)
                    .build()
                    .is_ok()
            );
        }
    }

    #[cfg(feature = "reqwest-0_13")]
    #[test]
    fn a_certificate_or_an_own_client_is_required() {
        let err = Client::builder(Environment::Stage).build().unwrap_err();
        assert!(err.to_string().contains("client certificate"), "{err}");
        // The adjustment does not skip the checks of the certificate and the roots.
        let err = Client::builder(Environment::Stage)
            .identity("cert", "key")
            .configure_reqwest_0_13(own)
            .build()
            .unwrap_err();
        assert!(err.to_string().contains("CERTIFICATE"), "{err}");
        let err = Client::builder(Environment::Stage)
            .trust_only_root_certificate("root")
            .configure_reqwest_0_13(own)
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
    }

    #[cfg(feature = "reqwest-0_13")]
    #[test]
    fn debug_hides_the_customers_address() {
        let client = Client::builder(Environment::Stage)
            .configure_reqwest_0_13(own)
            .build()
            .unwrap()
            .with_psu_ip_address("203.0.113.7".parse().unwrap());
        let debug = format!("{client:?}");
        assert!(!debug.contains("203.0.113.7"), "{debug}");
        assert!(debug.contains("<no certificate>"), "{debug}");
    }

    #[cfg(feature = "reqwest-0_13")]
    #[test]
    fn plain_http_is_refused_except_loopback() {
        assert!(matches!(
            Client::builder(Environment::Stage)
                .configure_reqwest_0_13(own)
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
