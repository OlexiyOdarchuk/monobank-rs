//! The blocking clients (`blocking` feature): the calls of Open Banking made on the
//! calling thread, on ureq.
//!
//! Each method is the async client's method of the same name, without `.await`: the
//! same checks before sending, the same request (with its own `X-Request-ID`, kept for
//! the repeats of the call), retries, rate limiting and errors. Both clients run the
//! pure calls of [`calls`], so they cannot drift apart. The statement stream is an
//! iterator here, run on the same walk ([`calls::TransactionsPager`]).
//!
//! The client certificate is presented through ureq's TLS settings, as the async
//! client presents it through reqwest's: with `rustls` (used for it whenever it is
//! compiled in) a key that does not belong to the certificate is refused by
//! [`ClientBuilder::build`]. There is no way to hand in an HTTP client of your own here
//! (the async client's `configure_reqwest_0_13`), so [`ClientBuilder::identity`] is
//! required.
//!
//! Not for async code: a call holds its thread until the answer (and its retries) are
//! in. From an async task, use the async client, or run this one in
//! `tokio::task::spawn_blocking`.
//!
//! ```no_run
//! use monobank_openbanking::blocking::Client;
//! use monobank_openbanking::{ConsentId, Environment};
//!
//! # fn run() -> Result<(), Box<dyn std::error::Error>> {
//! let client = Client::builder(Environment::Stage)
//!     .identity(
//!         std::fs::read_to_string("qwac.pem")?,
//!         std::fs::read_to_string("qwac.key")?,
//!     )
//!     .build()?;
//! let status = client.consent_status(&ConsentId::new("2409105jHHToBoHe3Lqw"))?;
//! println!("{status}");
//! # Ok(())
//! # }
//! ```

use std::collections::VecDeque;
use std::fmt;
use std::net::IpAddr;
use std::sync::Arc;

use monobank_core::blocking::{Transport, TransportBuilder};
use monobank_core::{Call, InvalidRequest, Method, NoAuth, Result, Secret};

use crate::account::{AccountDetails, Balances, Transaction, TransactionsPage, TransactionsQuery};
use crate::calls::{self, TransactionsPager};
use crate::certificate::CERTIFICATE_DESK_URL;
use crate::common::{AccountId, ConsentId, Environment, RequestId};
use crate::front::{RequestIdHeader, unknown_outcome};
use crate::identity::{Fingerprint, PemIdentity, fingerprint};

/// A blocking client of monobank's Open Banking API: the methods of the async client,
/// made on the calling thread.
///
/// Made with [`builder`](Self::builder) and [`identity`](ClientBuilder::identity): the
/// bank knows you by the certificate (QWAC) presented in the TLS handshake. Every call
/// carries a fresh `X-Request-ID` (UUID v4), the same for the repeats of that call; pin
/// your own with [`with_request_id`](Self::with_request_id).
///
/// Cheap to clone: clones share the connection pool and the rate limiter. One
/// [`IntervalLimiter`](crate::IntervalLimiter) in an `Arc` can pace this client and an
/// async one together. `Debug` shows the base URL and the certificate's SHA-256
/// fingerprint, never the key.
#[derive(Clone)]
pub struct Client {
    inner: Arc<Inner>,
    request_id: Option<RequestId>,
    psu_ip_address: Option<IpAddr>,
}

struct Inner {
    transport: Transport,
    fingerprint: Option<String>,
}

impl fmt::Debug for Client {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("blocking::Client")
            .field("transport", &self.inner.transport)
            .field(
                "certificate_sha256",
                &Fingerprint(self.inner.fingerprint.as_deref()),
            )
            .field("request_id", &self.request_id)
            .field("psu_ip_address", &self.psu_ip_address.map(|_| "***"))
            .finish()
    }
}

impl Client {
    /// A builder for `environment`: give it the certificate with
    /// [`identity`](ClientBuilder::identity), then [`build`](ClientBuilder::build).
    pub fn builder(environment: Environment) -> ClientBuilder {
        ClientBuilder {
            transport: Transport::builder(Environment::Production.base_url())
                .base_url(environment.base_url()),
            identity: None,
        }
    }

    /// A view of this client whose calls send `id` as `X-Request-ID`. As the async
    /// client's `with_request_id`: make it for one call; the id must be a UUID, or the
    /// calls of the view fail with
    /// [`Error::InvalidRequest`](crate::Error::InvalidRequest) and send nothing.
    #[must_use]
    pub fn with_request_id(&self, id: RequestId) -> Self {
        let mut view = self.clone();
        view.request_id = Some(id);
        view
    }

    /// A view of this client whose account calls send `PSU-IP-Address`: the customer
    /// is in front of your app, and this is *their* address (IPv4). As the async
    /// client's `with_psu_ip_address`.
    #[must_use]
    pub fn with_psu_ip_address(&self, ip_address: IpAddr) -> Self {
        let mut view = self.clone();
        view.psu_ip_address = Some(ip_address);
        view
    }

    /// Runs a call of [`calls`] with its `X-Request-ID`: the pinned one, or a new one,
    /// the same for the repeats of the call.
    pub(crate) fn send<T>(&self, call: Call<T>) -> Result<T> {
        let header = RequestIdHeader::for_call(self.request_id.as_ref())?;
        let creates = *call.request().method() == Method::POST;
        let answer = self.inner.transport.execute_call(call, &header);
        answer.map_err(|error| {
            if creates {
                unknown_outcome(error)
            } else {
                error
            }
        })
    }

    /// The accounts `consent` covers.
    ///
    /// `GET /v2/accounts`, with `Consent-ID`.
    /// [Official docs](https://ob.mono.bank/#tag/Informaciya-pro-rahunki/paths/~1v2~1accounts/get).
    ///
    /// The blocking form of the async client's `accounts`; the pure form is
    /// [`calls::accounts`]. Repeated after a temporary failure.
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
    #[doc(alias = "/v2/accounts")]
    #[doc(alias = "getAccountList")]
    pub fn accounts(&self, consent: &ConsentId) -> Result<Vec<AccountDetails>> {
        self.send(calls::accounts(consent, self.psu_ip_address)?)
    }

    /// The accounts `consent` covers, each with its balances (`withBalance=true`).
    ///
    /// `GET /v2/accounts?withBalance=true`, with `Consent-ID`.
    /// [Official docs](https://ob.mono.bank/#tag/Informaciya-pro-rahunki/paths/~1v2~1accounts/get).
    ///
    /// The blocking form of the async client's `accounts_with_balances`.
    ///
    /// # Errors
    ///
    /// As [`accounts`](Self::accounts).
    #[doc(alias = "/v2/accounts")]
    #[doc(alias = "withBalance")]
    pub fn accounts_with_balances(&self, consent: &ConsentId) -> Result<Vec<AccountDetails>> {
        self.send(calls::accounts_with_balances(consent, self.psu_ip_address)?)
    }

    /// The balances of one account.
    ///
    /// `GET /v2/accounts/{accountId}/balances`, with `Consent-ID`.
    /// [Official docs](https://ob.mono.bank/#tag/Informaciya-pro-rahunki/paths/~1v2~1accounts~1{accountId}~1balances/get).
    ///
    /// The blocking form of the async client's `balances`.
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
    pub fn balances(&self, consent: &ConsentId, account: &AccountId) -> Result<Balances> {
        self.send(calls::balances(consent, account, self.psu_ip_address)?)
    }

    /// One page of an account's statement.
    ///
    /// `GET /v2/accounts/{accountId}/transactions`, with `Consent-ID`, `bookingStatus`
    /// and optionally `dateFrom`, `dateTo`, `pageId`.
    /// [Official docs](https://ob.mono.bank/#tag/Informaciya-pro-rahunki/paths/~1v2~1accounts~1{accountId}~1transactions/get).
    ///
    /// The blocking form of the async client's `transactions`;
    /// [`transactions_stream`](Self::transactions_stream) walks the pages.
    ///
    /// # Errors
    ///
    /// As [`balances`](Self::balances).
    #[doc(alias = "/v2/accounts/{accountId}/transactions")]
    #[doc(alias = "getTransactionList")]
    pub fn transactions(
        &self,
        consent: &ConsentId,
        account: &AccountId,
        query: &TransactionsQuery,
    ) -> Result<TransactionsPage> {
        self.send(calls::transactions(
            consent,
            account,
            query,
            self.psu_ip_address,
        )?)
    }

    /// Every row of an account's statement, page after page from `query`'s page (or the
    /// first), as an iterator: booked rows, then pending ones, of each page.
    ///
    /// Calls `GET /v2/accounts/{accountId}/transactions`, with `Consent-ID`.
    /// [Official docs](https://ob.mono.bank/#tag/Informaciya-pro-rahunki/paths/~1v2~1accounts~1{accountId}~1transactions/get).
    ///
    /// Each page is one call, made when the iterator needs it; dropping it stops. An
    /// error ends it after the rows before it. A page whose next cursor was already
    /// read (the bank looping), or whose next link has no `pageId`, ends it, after
    /// that page's rows, with [`Error::Decode`](crate::Error::Decode). Each page gets
    /// its own `X-Request-ID`.
    ///
    /// # Errors
    ///
    /// An error is the iterator's last item; the rows before it are correct.
    #[doc(alias = "/v2/accounts/{accountId}/transactions")]
    pub fn transactions_stream(
        &self,
        consent: ConsentId,
        account: AccountId,
        query: TransactionsQuery,
    ) -> impl Iterator<Item = Result<Transaction>> + Send + 'static {
        // A pinned id would name several requests.
        let mut client = self.clone();
        client.request_id = None;
        TransactionRows {
            pager: TransactionsPager::new(consent, account, query, self.psu_ip_address),
            client,
            rows: VecDeque::new(),
        }
    }
}

/// The iterator of [`Client::transactions_stream`].
struct TransactionRows {
    client: Client,
    pager: TransactionsPager,
    rows: VecDeque<Transaction>,
}

impl Iterator for TransactionRows {
    type Item = Result<Transaction>;

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            if let Some(row) = self.rows.pop_front() {
                return Some(Ok(row));
            }
            let call = match self.pager.next_call()? {
                Ok(call) => call,
                Err(e) => return Some(Err(e)),
            };
            match self.client.send(call) {
                Ok(page) => self.rows.extend(self.pager.take(page)),
                // The pager has nothing left to ask once a call failed.
                Err(e) => return Some(Err(e)),
            }
        }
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
        f.debug_struct("blocking::ClientBuilder")
            .field("transport", &self.transport)
            .field("identity", &self.identity)
            .finish()
    }
}

impl ClientBuilder {
    monobank_core::transport_builder_methods!(blocking only_roots transport);

    /// Sends the requests to `environment`; as the async builder's `environment`.
    pub fn environment(mut self, environment: Environment) -> Self {
        self.transport = self.transport.base_url(environment.base_url());
        self
    }

    /// The certificate (QWAC) the client presents in the TLS handshake, and its
    /// private key, both PEM: the chain, leaf first, and the leaf's unencrypted key.
    ///
    /// - `rustls` (default; used for this client whenever it is compiled in): PKCS#8,
    ///   SEC1 EC and PKCS#1 RSA keys. [`build`](Self::build) refuses a key that does
    ///   not belong to the certificate.
    /// - `native-tls` alone: PKCS#8 only; a key that does not belong to the
    ///   certificate (or, on macOS, one that is not RSA) fails the first call with
    ///   [`Error::Transport`](crate::Error::Transport). Windows refuses the certificate
    ///   at [`build`](Self::build) (schannel cannot present it given as PEM).
    ///
    /// The key is held as a [`Secret`] and then by the TLS library, which keeps it as
    /// long as the client lives; `Debug` never shows it.
    pub fn identity(mut self, cert_pem: impl Into<String>, key_pem: impl Into<Secret>) -> Self {
        self.identity = Some(PemIdentity {
            cert_pem: cert_pem.into(),
            key_pem: key_pem.into(),
        });
        self
    }

    /// Makes the client.
    ///
    /// # Errors
    ///
    /// - [`Error::InvalidRequest`](crate::Error::InvalidRequest): no
    ///   [`identity`](Self::identity) (the bank would only drop the connection); a
    ///   certificate or key that is missing, encrypted, of a kind the TLS feature does
    ///   not read, does not parse, or (`rustls`) does not belong to the certificate; no
    ///   TLS feature on. The message never quotes the key.
    /// - [`Error::InvalidRequest`](crate::Error::InvalidRequest) if a root
    ///   certificate does not parse, or the proxy URL is not `http` or `https`.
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
        let Some(identity) = self.identity else {
            return Err(InvalidRequest::new(
                "Open Banking needs a client certificate (QWAC): call identity(cert_pem, key_pem)",
            )
            .into());
        };
        let transport = self.transport.client_identity(
            identity.cert_pem.as_bytes(),
            identity.key_pem.expose_secret().as_bytes(),
        )?;
        Ok(Client {
            inner: Arc::new(Inner {
                transport: transport.build()?,
                fingerprint: fingerprint(&identity.cert_pem),
            }),
            request_id: None,
            psu_ip_address: None,
        })
    }
}

/// A blocking client of the test-certificate desk (`https://ob-ext.mono.st4g3.com/ext`):
/// the methods of the async `CertificateDesk`, made on the calling thread. It needs no
/// certificate: it is where you get one. See the [`certificate`](crate::certificate)
/// module.
#[derive(Debug, Clone)]
pub struct CertificateDesk {
    transport: Transport,
}

impl Default for CertificateDesk {
    fn default() -> Self {
        Self::new()
    }
}

impl CertificateDesk {
    /// A client of the desk with the defaults. Never fails and does no I/O.
    #[must_use]
    pub fn new() -> Self {
        Self {
            transport: Transport::new(CERTIFICATE_DESK_URL),
        }
    }

    /// A builder to change the defaults: timeouts, a proxy, a test server, retries.
    pub fn builder() -> CertificateDeskBuilder {
        CertificateDeskBuilder {
            transport: Transport::builder(CERTIFICATE_DESK_URL),
        }
    }

    /// Runs a call of [`calls`]: the desk takes no credentials and no `X-Request-ID`.
    pub(crate) fn send<T>(&self, call: Call<T>) -> Result<T> {
        self.transport.execute_call(call, &NoAuth)
    }
}

/// Changes the defaults of a [`CertificateDesk`]; made by [`CertificateDesk::builder`].
#[derive(Debug)]
#[must_use]
pub struct CertificateDeskBuilder {
    transport: TransportBuilder,
}

impl CertificateDeskBuilder {
    monobank_core::transport_builder_methods!(blocking only_roots transport);

    /// Makes the client.
    ///
    /// # Errors
    ///
    /// - [`Error::InvalidRequest`](crate::Error::InvalidRequest) if the base URL is not
    ///   an absolute `http` or `https` URL, or has a user name, password, query or
    ///   fragment.
    /// - [`Error::InsecureUrl`](crate::Error::InsecureUrl) if the base URL is plain
    ///   `http` to a host other than this machine, without
    ///   [`allow_insecure_base_url`](Self::allow_insecure_base_url).
    /// - [`Error::InvalidRequest`](crate::Error::InvalidRequest) if the application name
    ///   given to [`user_agent`](Self::user_agent) is empty or has anything but visible
    ///   ASCII and spaces.
    pub fn build(self) -> Result<CertificateDesk> {
        Ok(CertificateDesk {
            transport: self.transport.build()?,
        })
    }
}
