//! The client of the providers API: every call, signed with the company's key.

use std::collections::VecDeque;
use std::sync::Arc;
use std::time::Duration;

use futures_util::Stream;
use monobank_core::{Call, Result, Transport, TransportBuilder};
use monobank_personal::__private::statement_rows;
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
pub(crate) const API_BASE_URL: &str = "https://api.monobank.ua";

/// A client of the providers API (`api.monobank.ua`, corporate), for one company and
/// its key.
///
/// Every request is signed with the company's [`CorporateKey`]: `X-Key-Id`, `X-Time`
/// (Unix seconds) and `X-Sign`, base64 of a DER ECDSA signature (secp256k1) of
/// SHA-256 over `X-Time` + `X-Request-Id` or `X-Permissions` (when sent) + the path,
/// with no separators. A repeated request is signed again with a new `X-Time`; the
/// bank refuses an `X-Time` more than 10 minutes off its clock (400 `Invalid header
/// 'X-Time'`), so keep the machine's clock synchronised.
///
/// `new` never fails and does no I/O; `builder` changes the defaults. Cheap to clone:
/// clones share the connection pool, the rate limiter and the key. `Debug` shows only
/// the key's id.
///
/// ```no_run
/// use monobank_corporate::{AccessRequest, AuthStatus, Client, CorporateKey, Permission};
///
/// # async fn run() -> Result<(), Box<dyn std::error::Error>> {
/// let key = CorporateKey::from_pem_file("private.pem")?;
/// let client = Client::new(key);
///
/// let access = client
///     .request_access(&AccessRequest::new().permissions([Permission::PersonalAccounts]))
///     .await?;
/// println!("show the client {}", access.accept_url);
///
/// // Later (the request lives 24 hours):
/// if let AuthStatus::Granted(_) = client.access_status(&access.request_id).await? {
///     let info = client.client_info(&access.request_id).await?;
///     println!("{} accounts", info.accounts.len());
/// }
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Clone)]
pub struct Client {
    transport: Transport,
    auth: CorporateAuth,
    key: Arc<CorporateKey>,
    statement_pacing: Duration,
}

impl Client {
    /// A client with the defaults: `https://api.monobank.ua`, the SDK's own HTTP client
    /// (built on the first call), [`RetryPolicy::default`](crate::RetryPolicy::default),
    /// no rate limiter, no pacing of statement streams.
    #[must_use]
    pub fn new(key: CorporateKey) -> Self {
        Self::from_parts(Transport::new(API_BASE_URL), key, Duration::ZERO)
    }

    /// A builder to change the defaults: timeouts, a proxy, a test server, retries,
    /// a rate limiter, the pacing of statement streams.
    ///
    /// ```
    /// use monobank_corporate::{Client, CorporateKey, RetryPolicy};
    ///
    /// # fn run(key: CorporateKey) -> monobank_corporate::Result<()> {
    /// let client = Client::builder(key)
    ///     // Your application, before `monobank-rs/<version>` in the User-Agent.
    ///     .user_agent("myshop/2.1")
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
            transport,
            auth: CorporateAuth::new(Arc::clone(&key)),
            key,
            statement_pacing,
        }
    }

    /// The company's key.
    #[must_use]
    pub fn key(&self) -> &CorporateKey {
        &self.key
    }

    /// Runs a call of [`calls`] through the transport, signed on every attempt.
    pub(crate) async fn send<T>(&self, call: Call<T>) -> Result<T> {
        self.transport.execute_call(call, &self.auth).await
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
    pub async fn register(&self, registration: &Registration) -> Result<RegistrationStatus> {
        self.send(calls::register(registration, &self.key)?).await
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
    pub async fn registration_status(&self) -> Result<RegistrationState> {
        self.send(calls::registration_status(&self.key)?).await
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
    pub async fn cancel_registration(&self) -> Result<RegistrationStatus> {
        self.send(calls::cancel_registration(&self.key)?).await
    }

    // ---- All grants: the walk over the pages --------------------------------------

    /// Every active grant of the company, newest first: the pages of
    /// [`grants`](Self::grants) one after another, `limit` grants a page (1 to 100;
    /// `None` for the bank's 100).
    ///
    /// `GET /personal/corp/grants`.
    /// [Official docs](https://api.monobank.ua/docs/corporate.html#tag/Korporativne-API:-avtorizaciya-ta-nalashtuvannya-kompaniyi/paths/~1personal~1corp~1grants/get).
    /// Lazy: a page is asked for when its grants are needed; dropping the stream stops
    /// it. The bank allows 10 requests a minute per key and the SDK does not pace them:
    /// for more than ten pages, give the client a
    /// [`RateLimiter`](monobank_core::RateLimiter). Each page is repeated after a
    /// temporary failure, as [`grants`](Self::grants) is. The pages are not a snapshot:
    /// a grant given or revoked during the walk can change what it sees.
    ///
    /// # Errors
    ///
    /// A row that cannot be read is an [`Error::Row`] item that says which one it is, and
    /// the stream goes on: the other grants and the next pages still come, but they are not
    /// the whole list, so do not take a client it lacks for one who took the access back.
    /// (`try_collect` and `?` stop there.) Any other error is the stream's last item.
    /// The grants given are correct.
    ///
    /// - [`Error::InvalidRequest`] for a limit outside 1..=100; nothing is sent.
    /// - [`Error::Api`], [`Error::Transport`], [`Error::ResponseTooLarge`]: as
    ///   [`grants`](Self::grants).
    /// - [`Error::Decode`]: an unreadable page; or, after that page's grants, a
    ///   `nextCursor` the bank has given before, or a walk of 100 000 pages.
    ///
    /// ```no_run
    /// use futures_util::TryStreamExt as _;
    /// use monobank_corporate::Client;
    ///
    /// # async fn run(client: Client) -> monobank_corporate::Result<()> {
    /// let grants: Vec<_> = client.grants_stream(None).try_collect().await?;
    /// println!("{} active grants", grants.len());
    /// # Ok(())
    /// # }
    /// ```
    #[doc(alias = "/personal/corp/grants")]
    pub fn grants_stream(
        &self,
        limit: Option<u8>,
    ) -> impl Stream<Item = Result<GrantInfo>> + Send + 'static {
        // The pager of a bad limit is its error, given once.
        let (pager, failure) = match calls::GrantsPager::new(limit) {
            Ok(pager) => (Some(pager), None),
            Err(error) => (None, Some(error)),
        };
        let state = (
            self.clone(),
            pager,
            failure,
            VecDeque::<Result<GrantInfo>>::new(),
        );
        futures_util::stream::unfold(
            state,
            |(client, mut pager, mut failure, mut grants)| async move {
                loop {
                    if let Some(grant) = grants.pop_front() {
                        return Some((grant, (client, pager, failure, grants)));
                    }
                    if let Some(error) = failure.take() {
                        return Some((Err(error), (client, None, None, grants)));
                    }
                    let page = match pager.as_mut()?.next_call()? {
                        Ok(call) => client.send(call).await,
                        Err(error) => Err(error),
                    };
                    match (page, pager.as_mut()) {
                        (Ok(page), Some(walk)) => grants.extend(walk.take(page)),
                        (Err(error), _) => {
                            return Some((Err(error), (client, None, None, grants)));
                        }
                        (Ok(_), None) => return None,
                    }
                }
            },
        )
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
    pub async fn statement(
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
        .await
    }

    /// Every transaction of a client's account or jar from `from` to `to`, over any
    /// period, one at a time, newest first.
    ///
    /// Calls `GET /personal/statement/{account}/{from}/{to}` (see
    /// [`statement`](Self::statement)) as often as needed, the way the personal API's
    /// stream does: windows of at most 31 days, the newest first; when an answer is
    /// full (500 rows) the window is asked again up to the oldest row's second, and the
    /// rows already given at that second are dropped: one for each given, with the same
    /// id and amount or (a hold that closed) another amount of the same sign, or 0. If the
    /// answer has more such rows than were given, one is new and nothing says which: they all
    /// come, a row twice rather than a row lost. It relies on the bank keeping the newest rows of a full
    /// answer (observed on the personal API; the spec says to repeat with `to` at the
    /// oldest row's time). The order of rows inside an answer is not relied on.
    ///
    /// [Official docs](https://api.monobank.ua/docs/corporate.html#tag/Korporativne-API:-kliyentski-personalni-dani/paths/~1personal~1statement~1{account}~1{from}~1{to}/get).
    ///
    /// No rate limit is documented for statements, so the calls are not spaced unless the
    /// client was built with [`statement_pacing`](ClientBuilder::statement_pacing); the
    /// client's rate limiter applies. `to = None` means the moment the stream is first
    /// polled. A `to` more than an hour after that moment is cut to that hour: the walk
    /// starts at `to`, and the bank refuses a window that starts in the future (400
    /// `Value 'from' must be before current time`). If this machine's clock is behind
    /// by more than the hour, newer rows are left out without an error. Nothing is
    /// fetched until it is polled, and dropping it stops it.
    ///
    /// To go on later, start the next stream at `to`, or at the time just before the
    /// first poll if that is earlier or `to` is `None`; not at the second after it, as a
    /// row may still come in that second. Skip the rows you already have.
    /// If your clock may be ahead of the bank's, start a little earlier: you skip the
    /// rows you already have anyway.
    ///
    /// # Errors
    ///
    /// The rows given are correct. An error is the stream's last item, but for
    /// [`Error::Row`]: one row cannot be read, and the stream goes on. The other rows are then
    /// not the whole statement: do not reconcile them, and do not move your mark of how far
    /// you have read past that row. (`try_next().await?` and `try_collect` stop there.)
    ///
    /// - [`Error::InvalidRequest`]: `from` is at or before 1970-01-01T00:00:00Z, `to` is
    ///   before `from`, or `from` is after the end of the walk (`to`, now with `to = None`,
    ///   at most an hour after now).
    /// - [`Error::Api`] with 400 `Value field 'to' out of bounds` after the rows: the walk
    ///   reached the time before the account was opened, so all its rows were given. To
    ///   avoid it, start `from` no earlier than the opening.
    /// - [`Error::PageOverflow`]: 500 or more rows share one second, so some rows of
    ///   that second may be missing.
    /// - [`Error::Decode`]: an answer that is no list; or, after its rows, a full one that
    ///   does not say where the next would start, as rows in it have no time that can be read.
    /// - The errors of [`statement`](Self::statement), from any of its calls.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use futures_util::TryStreamExt;
    /// use jiff::{SignedDuration, Timestamp};
    /// use monobank_corporate::{AccountId, Client, RequestId};
    ///
    /// # async fn run(client: Client, id: RequestId) -> Result<(), Box<dyn std::error::Error>> {
    /// let from = Timestamp::now() - SignedDuration::from_hours(90 * 24);
    /// let rows = client.statement_stream(&id, &AccountId::default_account(), from, None);
    /// let mut rows = std::pin::pin!(rows);
    /// while let Some(row) = rows.try_next().await? {
    ///     println!("{} {}", row.time, row.amount);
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
    ) -> impl Stream<Item = Result<StatementItem>> + Send + 'static {
        let client = self.clone();
        let request_id = request_id.clone();
        let account = account.clone();
        // personal's walk, through its async loop; each window is this crate's call,
        // with `X-Request-Id`.
        statement_rows(
            from.as_second(),
            to.map(Timestamp::as_second),
            self.statement_pacing,
            move |from, to| {
                let client = client.clone();
                let call = endpoints::statement_window(&request_id, &account, from, to);
                async move { client.send(call?).await }
            },
        )
    }
}

/// Changes the defaults of a [`Client`]; made by [`Client::builder`].
///
/// Only [`build`](Self::build) can fail, for a base URL that is invalid or plain
/// `http` to another machine. `Debug` shows only the key's id.
#[derive(Debug, Clone)]
#[must_use]
pub struct ClientBuilder {
    transport: TransportBuilder,
    key: CorporateKey,
    statement_pacing: Duration,
}

impl ClientBuilder {
    monobank_core::transport_builder_methods!(transport);

    /// How long [`Client::statement_stream`] waits between its own calls (default
    /// none: the bank documents no limit for statements).
    pub fn statement_pacing(mut self, pacing: Duration) -> Self {
        self.statement_pacing = pacing;
        self
    }

    /// Makes the client. Its HTTP client is built on the first call, or here with
    /// `configure_reqwest_0_13` (`reqwest-0_13` feature).
    ///
    /// # Errors
    ///
    /// - [`Error::InvalidRequest`] if the base URL is not an absolute `http` or
    ///   `https` URL, or has a path (`https://proxy.example/mono`: a proxy must serve
    ///   the API at the root of its host, because the signature covers the path), a
    ///   user name, password, query or fragment.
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
