//! The blocking client (`blocking` feature): the calls of the providers API made on the
//! calling thread, on ureq.
//!
//! Each method is the async client's method of the same name, without `.await`: the
//! same checks before sending, the same request, signature, retries, rate limiting and
//! errors. Both clients run the pure calls of [`calls`], so they cannot drift apart.
//! The statement stream is an iterator here, run on the same walk
//! ([`calls::StatementPager`]).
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

use std::fmt;
use std::sync::Arc;
use std::time::{Duration, Instant};

use monobank_core::blocking::{Transport, TransportBuilder};
use monobank_core::{Call, Result};
use monobank_personal::{AccountId, StatementItem};

#[allow(unused_imports, reason = "doc links")]
use crate::Error;
use crate::access::RequestId;
use crate::auth::CorporateAuth;
#[allow(unused_imports, reason = "doc links")]
use crate::client_info::ClientInfo;
use crate::company::{Registration, RegistrationState, RegistrationStatus};
use crate::key::CorporateKey;
use crate::{Timestamp, calls};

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

    // ---- A client's statement: the pure forms take the time ------------------------

    /// A client's transactions on an account or jar from `from` to `to`, at most 31 days
    /// and 1 hour (2 682 000 s), as one call returns them. For longer periods, or more
    /// than 500 rows, use [`statement_stream`](Self::statement_stream).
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
    /// No rate limit is documented. The account id is the limiter key. Repeated after
    /// a temporary failure.
    ///
    /// The client's rate limiter sees only the account as the key of this call, so
    /// `"0"` (the default account) of different accesses shares one `per_key` bucket.
    /// To space accesses apart, give each its own [`Client`] with its own limiter.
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
    /// # Errors
    ///
    /// An error is the iterator's last item; the rows before it are correct.
    ///
    /// - [`Error::InvalidRequest`]: `request_id` is empty or has spaces at its ends,
    ///   `to` is before `from`, or `from` is after the end of the walk; nothing was
    ///   sent.
    /// - [`Error::PageOverflow`]: 500 or more rows share one second, so some rows of
    ///   that second may be missing.
    /// - The errors of [`statement`](Self::statement), from any of its calls.
    ///
    /// ```no_run
    /// use monobank_corporate::blocking::Client;
    /// use monobank_corporate::{AccountId, CorporateKey, RequestId, Timestamp};
    ///
    /// # fn run(key: CorporateKey, id: RequestId) -> Result<(), Box<dyn std::error::Error>> {
    /// let client = Client::new(key);
    /// let from = Timestamp::from_second(1_764_633_600)?;
    /// for row in client.statement_stream(&id, &AccountId::default_account(), from, None) {
    ///     let row = row?;
    ///     println!("{} {}", row.time, row.operation_amount());
    /// }
    /// # Ok(())
    /// # }
    /// ```
    #[doc(alias = "/personal/statement/{account}/{from}/{to}")]
    pub fn statement_stream(
        &self,
        request_id: &RequestId,
        account: &AccountId,
        from: Timestamp,
        to: Option<Timestamp>,
    ) -> impl Iterator<Item = Result<StatementItem>> + Send + 'static {
        StatementRows {
            client: self.clone(),
            request_id: request_id.clone(),
            account: account.clone(),
            from,
            to,
            pager: None,
            rows: Vec::new().into_iter(),
            last_call: None,
            done: false,
        }
    }
}

/// The statement iterator: a [`calls::StatementPager`] made at the first `next` (that
/// is when "now" is read), its calls sent by the client.
struct StatementRows {
    client: Client,
    request_id: RequestId,
    account: AccountId,
    from: Timestamp,
    to: Option<Timestamp>,
    pager: Option<calls::StatementPager>,
    rows: std::vec::IntoIter<StatementItem>,
    /// When the last call ended, for the pacing.
    last_call: Option<Instant>,
    done: bool,
}

impl StatementRows {
    /// The next answer's rows, or the error that ends the walk; `None` at its end.
    fn read_more(&mut self) -> Option<Result<()>> {
        let pager = match &mut self.pager {
            Some(pager) => pager,
            None => match calls::StatementPager::new(
                &self.request_id,
                &self.account,
                self.from,
                self.to,
                Timestamp::now(),
            ) {
                Ok(pager) => self.pager.insert(pager),
                Err(e) => return Some(Err(e)),
            },
        };
        let call = pager.next_call()?;
        if let Some(last) = self.last_call {
            let left = self
                .client
                .inner
                .statement_pacing
                .saturating_sub(last.elapsed());
            if !left.is_zero() {
                std::thread::sleep(left);
            }
        }
        let answer = self.client.send(call);
        self.last_call = Some(Instant::now());
        let rows = answer.and_then(|answer| pager.take(answer));
        Some(rows.map(|rows| self.rows = rows.into_iter()))
    }
}

impl Iterator for StatementRows {
    type Item = Result<StatementItem>;

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            if let Some(row) = self.rows.next() {
                return Some(Ok(row));
            }
            if self.done {
                return None;
            }
            match self.read_more() {
                None => self.done = true,
                Some(Ok(())) => {}
                Some(Err(e)) => {
                    self.done = true;
                    return Some(Err(e));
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

    /// How long [`Client::statement_stream`] waits between its own calls (default
    /// none: this API documents no rate limit).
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
    pub fn build(self) -> Result<Client> {
        let transport = self.transport.build()?;
        crate::check::base_url_path(transport.base_url().map(|url| url.path()))?;
        Ok(Client::from_parts(
            transport,
            self.key,
            self.statement_pacing,
        ))
    }
}
