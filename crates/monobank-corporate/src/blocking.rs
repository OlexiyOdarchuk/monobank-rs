//! The blocking client (`blocking` feature): the calls of the providers API made on the
//! calling thread, on ureq.
//!
//! Each method is the async client's method of the same name, without `.await`: the
//! same checks before sending, the same request, signature, retries, rate limiting and
//! errors. Both clients run the pure calls of [`calls`], so they cannot drift apart.
//! The async client's `statement_stream` is an iterator here, [`Client::statement_iter`],
//! on the same walk.
//!
//! This client does not report undocumented behaviour of the bank (see
//! `monobank_core::report`): only the async client does.
//!
//! Not for async code: a call holds its thread until the answer (and its retries) are
//! in. From an async task, use the async client, or run this one in
//! `tokio::task::spawn_blocking`.
//!
//! ```no_run
//! use monobank_corporate::blocking::Client;
//! use monobank_corporate::CorporateKey;
//!
//! # fn run() -> Result<(), Box<dyn std::error::Error>> {
//! let client = Client::new(CorporateKey::from_pem_file("private.pem")?);
//! let settings = client.settings()?;
//! println!("{}: {:?}", settings.name, settings.status);
//! # Ok(())
//! # }
//! ```

use std::collections::VecDeque;
use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use monobank_core::blocking::{Transport, TransportBuilder};
use monobank_core::{Call, Result};
use monobank_personal::__private::statement_rows_blocking;
use monobank_personal::{AccountId, StatementItem};

#[allow(unused_imports, reason = "doc links")]
use crate::Error;
use crate::access::RequestId;
use crate::auth::CorporateAuth;
#[allow(unused_imports, reason = "doc links")]
use crate::client_info::ClientInfo;
use crate::company::{Registration, RegistrationState, RegistrationStatus};
use crate::key::CorporateKey;
use crate::{GrantInfo, Timestamp, calls, endpoints};

/// The API's address (the spec's only server).
const API_BASE_URL: &str = "https://api.monobank.ua";

/// A blocking client of the providers API (`api.monobank.ua`, corporate), for one
/// company and its key: the methods of the async client, made on the calling thread.
///
/// Every request is signed with the company's [`CorporateKey`] on every attempt, as the
/// async client does (see it for the headers); keep the machine's clock synchronised.
/// `new` never fails and does no I/O; `builder` changes the defaults. Cheap to clone:
/// clones share the connection pool, the rate limiter and the key. One
/// [`IntervalLimiter`](crate::IntervalLimiter) in an `Arc` can pace this client and an
/// async one together. `Debug` shows only the key's id.
#[derive(Clone)]
pub struct Client {
    inner: Arc<Inner>,
}

struct Inner {
    transport: Transport,
    auth: CorporateAuth,
    key: Arc<CorporateKey>,
    statement_pacing: Duration,
}

impl fmt::Debug for Client {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // The key's `Debug` shows only its id.
        f.debug_struct("Client")
            .field("transport", &self.inner.transport)
            .field("key", &self.inner.key)
            .field("statement_pacing", &self.inner.statement_pacing)
            .finish()
    }
}

impl Client {
    /// A client with the defaults: `https://api.monobank.ua`,
    /// [`RetryPolicy::default`](crate::RetryPolicy::default), no rate limiter, no
    /// pacing of statement streams.
    #[must_use]
    pub fn new(key: CorporateKey) -> Self {
        Self::from_parts(Transport::new(API_BASE_URL), key, Duration::ZERO)
    }

    /// A builder to change the defaults: timeouts, a proxy, a test server, retries,
    /// a rate limiter, the pacing of statement streams.
    ///
    /// ```
    /// use monobank_corporate::blocking::Client;
    /// use monobank_corporate::{CorporateKey, RetryPolicy};
    ///
    /// # fn run(key: CorporateKey) -> monobank_corporate::Result<()> {
    /// let client = Client::builder(key)
    ///     .retry(RetryPolicy::default().max_attempts(2))
    ///     .build()?;
    /// # let _ = client;
    /// # Ok(())
    /// # }
    /// ```
    pub fn builder(key: CorporateKey) -> ClientBuilder {
        ClientBuilder {
            transport: Transport::builder(API_BASE_URL),
            key,
            statement_pacing: Duration::ZERO,
        }
    }

    fn from_parts(transport: Transport, key: CorporateKey, statement_pacing: Duration) -> Self {
        let key = Arc::new(key);
        Self {
            inner: Arc::new(Inner {
                transport,
                auth: CorporateAuth::new(Arc::clone(&key)),
                key,
                statement_pacing,
            }),
        }
    }

    /// The company's key.
    #[must_use]
    pub fn key(&self) -> &CorporateKey {
        &self.inner.key
    }

    /// Runs a call of [`calls`] through the transport, signed on every attempt.
    pub(crate) fn send<T>(&self, call: Call<T>) -> Result<T> {
        let inner = &*self.inner;
        inner.transport.execute_call(call, &inner.auth)
    }

    // ---- Registration: the pure forms take the key -------------------------------

    /// Applies to use the API with this client's key (its public half goes in
    /// `pubkey`).
    ///
    /// `POST /personal/auth/registration`.
    /// [Official docs](https://api.monobank.ua/docs/corporate.html#tag/Korporativne-API:-avtorizaciya-ta-nalashtuvannya-kompaniyi/paths/~1personal~1auth~1registration/post).
    ///
    /// The application is created as [`RegistrationStatus::Draft`]: finish it in the
    /// cabinet at <https://api.monobank.ua/> as the monobank client whose phone it
    /// names, and sign the agreement (as a sole proprietor or a company director).
    /// The bank then reviews it by hand, usually within 3 working days; follow it with
    /// [`registration_status`](Self::registration_status). Applying in the cabinet is
    /// easier (the spec). Sent without `X-Key-Id`: the bank checks the signature with
    /// `pubkey`. Not repeated.
    ///
    /// # Errors
    ///
    /// - [`Error::InvalidRequest`]: a field breaks the spec's limits (see
    ///   [`Registration`]); nothing is sent.
    /// - [`Error::Api`]: 400 for a field the bank refuses, `duplicate by email` (an
    ///   application with this e-mail is under review), `duplicate by name`, `key
    ///   already exist`; 403 `Invalid header 'X-Sign'`; 429 too many requests from the
    ///   IP; 500 for a public key the bank cannot read. Also an answer with HTTP 200
    ///   and status `FAILED` (an application with this key exists already), returned
    ///   as an `ApiError` with status 200.
    /// - [`Error::Transport`], [`Error::Decode`], [`Error::ResponseTooLarge`].
    #[doc(alias = "/personal/auth/registration")]
    #[doc(alias = "RegistrationKeyRequest")]
    pub fn register(&self, registration: &Registration) -> Result<RegistrationStatus> {
        self.send(calls::register(registration, self.key())?)
    }

    /// The state of the application made with this client's key.
    ///
    /// `POST /personal/auth/registration/status` with the key's `pubkey`.
    /// [Official docs](https://api.monobank.ua/docs/corporate.html#tag/Korporativne-API:-avtorizaciya-ta-nalashtuvannya-kompaniyi/paths/~1personal~1auth~1registration~1status/post).
    ///
    /// Once [`Approved`](RegistrationStatus::Approved), `key_id` is the key's id (the
    /// same as [`CorporateKey::key_id`]). The review is by hand, so polling once an
    /// hour is plenty; stop when [`RegistrationStatus::is_final`]. Sent without
    /// `X-Key-Id`. Repeated after a temporary failure: it only reads, although it is a
    /// `POST`.
    ///
    /// # Errors
    ///
    /// - [`Error::Api`]: 404 `key not found` (no application with this key); 400, 403,
    ///   429, 500 as for [`register`](Self::register).
    /// - [`Error::Transport`], [`Error::Decode`], [`Error::ResponseTooLarge`].
    #[doc(alias = "/personal/auth/registration/status")]
    pub fn registration_status(&self) -> Result<RegistrationState> {
        self.send(calls::registration_status(self.key())?)
    }

    /// Cancels the application made with this client's key, while it is not decided
    /// (`Draft`, `WaitSigner`, `WaitSignAs`, `WaitSign`, `New`). Returns
    /// [`RegistrationStatus::Canceled`].
    ///
    /// `POST /personal/auth/registration/cancel` (new in `v261113`).
    /// [Official docs](https://api.monobank.ua/docs/corporate.html#tag/Korporativne-API:-avtorizaciya-ta-nalashtuvannya-kompaniyi/paths/~1personal~1auth~1registration~1cancel/post).
    /// Sent without `X-Key-Id`. Not repeated: read
    /// [`registration_status`](Self::registration_status) after a failure.
    ///
    /// # Errors
    ///
    /// - [`Error::Api`]: 400 when the application cannot be cancelled in its state
    ///   (approved or closed); 404 `key not found`; 403, 429, 500 as for
    ///   [`register`](Self::register).
    /// - [`Error::Transport`], [`Error::Decode`], [`Error::ResponseTooLarge`].
    #[doc(alias = "/personal/auth/registration/cancel")]
    pub fn cancel_registration(&self) -> Result<RegistrationStatus> {
        self.send(calls::cancel_registration(self.key())?)
    }

    // ---- All grants: the walk over the pages --------------------------------------

    /// Every active grant of the company, newest first, page after page: the async
    /// client's `grants_stream` as an iterator, with the same walk, errors and limit of
    /// 10 requests a minute per key.
    ///
    /// `GET /personal/corp/grants`.
    /// [Official docs](https://api.monobank.ua/docs/corporate.html#tag/Korporativne-API:-avtorizaciya-ta-nalashtuvannya-kompaniyi/paths/~1personal~1corp~1grants/get).
    ///
    /// # Errors
    ///
    /// A row that cannot be read is an [`Error::Row`] item that says which one it is, and
    /// the iterator goes on; the grants are then not the whole list. Any other error is its
    /// last item. The grants given are correct.
    ///
    /// - [`Error::InvalidRequest`] for a limit outside 1..=100; nothing is sent.
    /// - [`Error::Api`], [`Error::Transport`], [`Error::ResponseTooLarge`]: as
    ///   [`grants`](Self::grants).
    /// - [`Error::Decode`]: an unreadable page; or, after that page's grants, a
    ///   `nextCursor` the bank has given before, or a walk of 100 000 pages.
    #[doc(alias = "/personal/corp/grants")]
    #[doc(alias = "grants_stream")]
    pub fn grants_iter(
        &self,
        limit: Option<u8>,
    ) -> impl Iterator<Item = Result<GrantInfo>> + Send + 'static {
        let (pager, failure) = match calls::GrantsPager::new(limit) {
            Ok(pager) => (Some(pager), None),
            Err(error) => (None, Some(error)),
        };
        GrantRows {
            client: self.clone(),
            pager,
            failure,
            grants: VecDeque::new(),
        }
    }

    // ---- A client's statement: the pure forms take the time ------------------------

    /// A client's transactions on an account or jar from `from` to `to`, at most 31 days
    /// and 1 hour (2 682 000 s), as one call returns them. For longer periods, or more
    /// than 500 rows, use [`statement_iter`](Self::statement_iter).
    ///
    /// `GET /personal/statement/{account}/{from}/{to}` with `X-Request-Id`.
    /// [Official docs](https://api.monobank.ua/docs/corporate.html#tag/Korporativne-API:-kliyentski-personalni-dani/paths/~1personal~1statement~1{account}~1{from}~1{to}/get).
    ///
    /// - `account`: an id of [`ClientInfo::accounts`] or [`ClientInfo::jars`], or
    ///   `"0"`, the client's default hryvnia account.
    /// - `from`, `to`: both included, in whole seconds. `to = None` leaves `{to}` out,
    ///   which the bank reads as now.
    ///
    /// At most 500 rows, no pagination. Needs `s`, `f` or `j` for the kind of account.
    /// No rate limit is documented. Repeated after a temporary failure.
    /// A per-key limiter shares one bucket across all windows of the same
    /// access and account. Different accesses have independent buckets even
    /// for the default account (`"0"`). `"0"` and the real id of the default account
    /// are two buckets: the SDK cannot tell that they are one account. Treat the key
    /// as opaque.
    ///
    /// # Errors
    ///
    /// - [`Error::InvalidRequest`]: `to` (with `None`, this machine's clock) is not
    ///   after `from` or more than 2 682 000 s after it, or `request_id` is empty or has
    ///   spaces at its ends; nothing is sent.
    /// - [`Error::Api`]: 400 `invalid 'account'`, `Value 'from' must be before current
    ///   time`, `Value field 'to' out of bounds` (before the account was opened); 401
    ///   ([`AccessDenied`](crate::AccessDenied), including `Permission denied` for a
    ///   kind of account the access does not cover); 404; 403
    ///   ([`KeyRefused`](crate::KeyRefused)).
    /// - [`Error::Transport`], [`Error::Decode`], [`Error::ResponseTooLarge`].
    #[doc(alias = "/personal/statement/{account}/{from}/{to}")]
    pub fn statement(
        &self,
        request_id: &RequestId,
        account: &AccountId,
        from: Timestamp,
        to: Option<Timestamp>,
    ) -> Result<Vec<StatementItem>> {
        self.send(calls::statement(
            request_id,
            account,
            from,
            to,
            Timestamp::now(),
        )?)
    }

    /// Every transaction of a client's account or jar from `from` to `to`, one at a
    /// time: the blocking form of the async client's `statement_stream`, which
    /// documents the walk (windows of 31 days from `to` back to `from`, a full answer
    /// asked again up to its oldest second). The calls go out as the iterator is
    /// advanced, spaced by [`statement_pacing`](ClientBuilder::statement_pacing) and
    /// through the client's rate limiter; dropping it stops the walk.
    ///
    /// `GET /personal/statement/{account}/{from}/{to}` with `X-Request-Id`, as often
    /// as needed.
    /// [Official docs](https://api.monobank.ua/docs/corporate.html#tag/Korporativne-API:-kliyentski-personalni-dani/paths/~1personal~1statement~1{account}~1{from}~1{to}/get).
    ///
    /// `to = None` means the moment of the first call to `next`. A `to` more than an
    /// hour after it is cut to that hour.
    ///
    /// To go on later, start the next walk at `to`, or at the time just before the first
    /// `next` if that is earlier or `to` is `None`; not at the second after it, as a row
    /// may still come in that second. Skip the rows you already have.
    /// If your clock may be ahead of the bank's, start a little earlier: you skip the
    /// rows you already have anyway.
    ///
    /// # Errors
    ///
    /// The rows given are correct. An error is the iterator's last item, but for
    /// [`Error::Row`]: one row cannot be read, and the iterator goes on. The other rows are
    /// then not the whole statement: do not reconcile them, and do not move your mark of how
    /// far you have read past that row.
    ///
    /// - [`Error::InvalidRequest`]: `request_id` is empty or has spaces at its ends,
    ///   `from` is at or before 1970-01-01T00:00:00Z, `to` is before `from`, or `from` is
    ///   after the end of the walk; nothing was sent.
    /// - [`Error::Api`] with 400 `Value field 'to' out of bounds` after the rows: the walk
    ///   reached the time before the account was opened, so all its rows were given. To
    ///   avoid it, start `from` no earlier than the opening.
    /// - [`Error::PageOverflow`]: 500 or more rows share one second, so some rows of
    ///   that second may be missing.
    /// - [`Error::Decode`]: an answer that is no list; or, after its rows, a full one that
    ///   does not say where the next would start, as rows in it have no time that can be read.
    /// - The errors of [`statement`](Self::statement), from any of its calls.
    ///
    /// ```no_run
    /// use monobank_corporate::blocking::Client;
    /// use monobank_corporate::{AccountId, CorporateKey, RequestId, Timestamp};
    ///
    /// # fn run(key: CorporateKey, id: RequestId) -> Result<(), Box<dyn std::error::Error>> {
    /// let client = Client::new(key);
    /// let from = Timestamp::from_second(1_764_633_600)?;
    /// for row in client.statement_iter(&id, &AccountId::default_account(), from, None) {
    ///     let row = row?;
    ///     println!("{} {}", row.time, row.amount);
    /// }
    /// # Ok(())
    /// # }
    /// ```
    #[doc(alias = "/personal/statement/{account}/{from}/{to}")]
    #[doc(alias = "statement_stream")]
    pub fn statement_iter(
        &self,
        request_id: &RequestId,
        account: &AccountId,
        from: Timestamp,
        to: Option<Timestamp>,
    ) -> impl Iterator<Item = Result<StatementItem>> + Send + 'static {
        let client = self.clone();
        let request_id = request_id.clone();
        let account = account.clone();
        // personal's walk, through its blocking loop; each window is this crate's
        // call, with `X-Request-Id`.
        statement_rows_blocking(
            from.as_second(),
            to.map(Timestamp::as_second),
            self.inner.statement_pacing,
            move |from, to| {
                client.send(endpoints::statement_window(
                    &request_id,
                    &account,
                    from,
                    to,
                )?)
            },
        )
    }
}

/// The iterator of [`Client::grants_iter`].
struct GrantRows {
    client: Client,
    /// `None` once the walk has given its error.
    pager: Option<calls::GrantsPager>,
    failure: Option<monobank_core::Error>,
    grants: VecDeque<Result<GrantInfo>>,
}

impl Iterator for GrantRows {
    type Item = Result<GrantInfo>;

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            if let Some(grant) = self.grants.pop_front() {
                return Some(grant);
            }
            if let Some(error) = self.failure.take() {
                return Some(Err(error));
            }
            let pager = self.pager.as_mut()?;
            match pager.next_call()?.and_then(|call| self.client.send(call)) {
                Ok(page) => self.grants.extend(pager.take(page)),
                Err(error) => {
                    self.pager = None;
                    return Some(Err(error));
                }
            }
        }
    }
}

/// Changes the defaults of a blocking [`Client`]; made by [`Client::builder`].
///
/// Only [`build`](Self::build) can fail, for a base URL that is invalid, has a path or
/// is plain `http` to another machine, or a root certificate or proxy URL that does not
/// parse. `Debug` shows only the key's id.
#[derive(Debug, Clone)]
#[must_use]
pub struct ClientBuilder {
    transport: TransportBuilder,
    key: CorporateKey,
    statement_pacing: Duration,
}

impl ClientBuilder {
    monobank_core::transport_builder_methods!(blocking transport);

    /// How long [`Client::statement_iter`] waits between its own calls (default
    /// none: the bank documents no limit for statements).
    pub fn statement_pacing(mut self, pacing: Duration) -> Self {
        self.statement_pacing = pacing;
        self
    }

    /// Makes the client.
    ///
    /// # Errors
    ///
    /// - [`Error::InvalidRequest`] if the base URL is not an absolute `http` or
    ///   `https` URL, or has a path (`https://proxy.example/mono`: a proxy must serve
    ///   the API at the root of its host, because the signature covers the path), a
    ///   user name, password, query or fragment; or if a root certificate or the proxy
    ///   URL does not parse.
    /// - [`Error::InsecureUrl`] if the base URL is plain `http` to a host other than
    ///   this machine, without
    ///   [`allow_insecure_base_url`](Self::allow_insecure_base_url).
    /// - [`Error::InvalidRequest`] if the application name given to
    ///   [`user_agent`](Self::user_agent) is empty or has anything but visible ASCII and
    ///   spaces.
    pub fn build(self) -> Result<Client> {
        let transport = self.transport.build()?;
        crate::check::base_url_path(transport.base_url().map(url::Url::path))?;
        Ok(Client::from_parts(
            transport,
            self.key,
            self.statement_pacing,
        ))
    }
}
