//! The blocking clients (`blocking` feature): the calls of [`Client`](crate::Client),
//! [`PublicClient`](crate::PublicClient) and [`JarClient`](crate::jar::JarClient), made
//! on the calling thread, on ureq. No tokio and no reqwest.
//!
//! Each method is the async client's method of the same name, without `.await`: the
//! same checks before sending, the same request, retries, rate limiting and errors.
//! Both kinds of client run the pure calls of [`calls`], so they cannot
//! drift apart. A statement over any period is [`Client::statement_iter`], an
//! `Iterator` where the async client has a `Stream`.
//!
//! Not for async code: a call holds its thread until the answer (and its retries) are
//! in. From an async task, use the async clients, or run these in
//! `tokio::task::spawn_blocking`. The webhook receiver needs the async runtime; a
//! blocking server checks a delivery with [`webhook::verify`](crate::webhook::verify)
//! and reads it with [`webhook::parse`](crate::webhook::parse).
//!
//! These clients do not report undocumented behaviour of the bank (see
//! `monobank_core::report`): only the async clients do. An unknown value still decodes as
//! `Unknown`, and an answer of another shape is still
//! [`Error::Decode`](crate::Error::Decode).
//!
//! ```no_run
//! use monobank_personal::blocking::{Client, PublicClient};
//! use monobank_personal::{Currency, Money};
//!
//! # fn run() -> Result<(), Box<dyn std::error::Error>> {
//! let rates = PublicClient::new().rates()?;
//! println!("{}", rates.convert(Money::new(100_00, Currency::USD), Currency::UAH)?);
//!
//! let client = Client::new(std::env::var("MONO_TOKEN")?);
//! let info = client.client_info()?;
//! println!("{} accounts", info.accounts.len());
//! # Ok(())
//! # }
//! ```

use core::fmt;
use core::time::Duration;

use jiff::Timestamp;
use monobank_core::blocking::{Transport, TransportBuilder};
use monobank_core::{Call, NoAuth, Result, Secret, TokenAuth};

use crate::calls;
use crate::client::DEFAULT_STATEMENT_PACING;
use crate::client_info::AccountId;
use crate::jar::{SEND_BASE_URL, SHORT_ID_ROUTE};
use crate::pages;
use crate::public::API_BASE_URL;
use crate::redact::UrlOrigin;
use crate::statement::StatementItem;

/// A blocking client of the personal API, for the person whose token it holds: the
/// methods of the async [`Client`](crate::Client), made on the calling thread.
///
/// `new` never fails and does no I/O; `builder` changes the defaults. Cheap to clone:
/// clones share the connection pool and the rate limiter. One
/// [`IntervalLimiter`](crate::IntervalLimiter) in an `Arc` can pace this client and an
/// async one together. `Debug` does not show the token. The limits of the async client
/// hold here too: one [`client_info`](Self::client_info) and one
/// [`statement`](Self::statement) per 60 s per token across accounts. All statements
/// share the same limiter key. Give each token its own limiter.
#[derive(Clone)]
pub struct Client {
    transport: Transport,
    auth: TokenAuth,
    statement_pacing: Duration,
}

impl fmt::Debug for Client {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // The token is a `Secret` inside `TokenAuth` and prints as `***`.
        f.debug_struct("Client")
            .field("transport", &self.transport)
            .field("auth", &self.auth)
            .field("statement_pacing", &self.statement_pacing)
            .finish()
    }
}

impl Client {
    /// A client with the defaults: `https://api.monobank.ua`, a connect timeout of 10 s
    /// and 60 s for each attempt, [`RetryPolicy::default`](crate::RetryPolicy::default),
    /// no rate limiter, [`DEFAULT_STATEMENT_PACING`].
    ///
    /// A token that is blank, has whitespace at an end or that an HTTP header cannot carry
    /// is reported by the first call as [`Error::InvalidRequest`](crate::Error::InvalidRequest).
    #[must_use]
    pub fn new(token: impl Into<Secret>) -> Self {
        Self {
            transport: Transport::new(API_BASE_URL),
            auth: TokenAuth::new(token.into()),
            statement_pacing: DEFAULT_STATEMENT_PACING,
        }
    }

    /// A builder to change the defaults: timeouts, a proxy, a test server, retries,
    /// a rate limiter, the pacing of [`statement_iter`](Self::statement_iter).
    ///
    /// ```
    /// use std::time::Duration;
    ///
    /// use monobank_personal::IntervalLimiter;
    /// use monobank_personal::blocking::Client;
    ///
    /// # fn run() -> monobank_personal::Result<()> {
    /// let client = Client::builder("token")
    ///     .rate_limiter(IntervalLimiter::per_key(Duration::from_secs(60)))
    ///     .build()?;
    /// # let _ = client;
    /// # Ok(())
    /// # }
    /// # run().unwrap();
    /// ```
    pub fn builder(token: impl Into<Secret>) -> ClientBuilder {
        ClientBuilder {
            transport: Transport::builder(API_BASE_URL),
            token: token.into(),
            statement_pacing: DEFAULT_STATEMENT_PACING,
        }
    }

    /// Runs a call of this client: the blocking front-end of [`calls`].
    pub(crate) fn send<T>(&self, call: Call<T>) -> Result<T> {
        self.transport.execute_call(call, &self.auth)
    }

    /// The transactions of an account or jar from `from` to `to`, at most 31 days and
    /// 1 hour (2 682 000 s), as one call returns them: the blocking form of
    /// [`Client::statement`](crate::Client::statement), which documents the call, its
    /// limits and its errors. For longer periods, or more than 500 rows, use
    /// [`statement_iter`](Self::statement_iter).
    ///
    /// `GET /personal/statement/{account}/{from}/{to}`.
    /// [Official docs](https://api.monobank.ua/docs/index.html#tag/Kliyentski-personalni-dani/paths/~1personal~1statement~1{account}~1{from}~1{to}/get).
    ///
    /// `to = None` leaves `{to}` out, which the bank reads as now; the period is
    /// checked against this machine's clock.
    ///
    /// # Errors
    ///
    /// As [`Client::statement`](crate::Client::statement):
    /// [`Error::InvalidRequest`](crate::Error::InvalidRequest) for a period the bank
    /// does not take (nothing is sent), [`Error::Api`](crate::Error::Api),
    /// [`Error::Transport`](crate::Error::Transport),
    /// [`Error::Decode`](crate::Error::Decode),
    /// [`Error::ResponseTooLarge`](crate::Error::ResponseTooLarge).
    ///
    /// ```no_run
    /// use jiff::{SignedDuration, Timestamp};
    /// use monobank_personal::AccountId;
    /// use monobank_personal::blocking::Client;
    ///
    /// # fn run() -> Result<(), Box<dyn std::error::Error>> {
    /// let client = Client::new("token");
    /// let week_ago = Timestamp::now() - SignedDuration::from_hours(7 * 24);
    /// for row in client.statement(&AccountId::default_account(), week_ago, None)? {
    ///     println!("{} {}", row.time, row.amount);
    /// }
    /// # Ok(())
    /// # }
    /// ```
    #[doc(alias = "/personal/statement/{account}/{from}/{to}")]
    pub fn statement(
        &self,
        account: &AccountId,
        from: Timestamp,
        to: Option<Timestamp>,
    ) -> Result<Vec<StatementItem>> {
        self.send(calls::statement(account, from, to, Timestamp::now())?)
    }

    /// Every transaction of an account or jar from `from` to `to`, over any period, one
    /// at a time, newest first: the blocking form of
    /// [`Client::statement_stream`](crate::Client::statement_stream), which documents
    /// how the period is walked, as an `Iterator`.
    ///
    /// Calls `GET /personal/statement/{account}/{from}/{to}` (see
    /// [`statement`](Self::statement)) as often as needed, in windows of at most 31
    /// days, the newest first, and past the bank's 500-row answers. Between its own
    /// calls it sleeps the client's [`statement_pacing`](ClientBuilder::statement_pacing)
    /// (60 s by default) on the calling thread, so a year takes 12 calls or more and at
    /// least 11 minutes. `to = None` means the moment of the first `next`; a `to` more
    /// than an hour after that moment is cut to that hour. Nothing is fetched until the
    /// first `next`, at most one answer (500 rows) is held in memory, and dropping the
    /// iterator stops it.
    ///
    /// To go on later, start the next walk at `to`, or at the time just before the first
    /// `next` if that is earlier or `to` is `None`; not at the second after it, as a row
    /// may still come in that second. Skip the rows you already have.
    /// If your clock may be ahead of the bank's, start a little earlier: you skip the
    /// rows you already have anyway.
    ///
    /// # Errors
    ///
    /// The rows given are correct. An error is the iterator's last item, and a new iterator
    /// can go on from the time of the last row; but for
    /// [`Error::Row`](crate::Error::Row): one row cannot be read, and the iterator goes on.
    /// The other rows are then not the whole statement: do not reconcile them, and do not
    /// move your mark of how far you have read past that row. The errors are those of
    /// [`Client::statement_stream`](crate::Client::statement_stream):
    /// [`Error::InvalidRequest`](crate::Error::InvalidRequest) (a `from` at or before
    /// 1970-01-01T00:00:00Z too), [`Error::PageOverflow`](crate::Error::PageOverflow) (500
    /// or more rows in one second), and those of [`statement`](Self::statement). A 400
    /// `Value field 'to' out of bounds` after the rows means that the walk reached the time
    /// before the account was opened, so all its rows were given.
    ///
    /// ```no_run
    /// use jiff::{SignedDuration, Timestamp};
    /// use monobank_personal::AccountId;
    /// use monobank_personal::blocking::Client;
    ///
    /// # fn run() -> Result<(), Box<dyn std::error::Error>> {
    /// let client = Client::new("token");
    /// let from = Timestamp::now() - SignedDuration::from_hours(90 * 24);
    /// for row in client.statement_iter(&AccountId::default_account(), from, None) {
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
        account: &AccountId,
        from: Timestamp,
        to: Option<Timestamp>,
    ) -> impl Iterator<Item = Result<StatementItem>> + Send + 'static {
        let client = self.clone();
        let account = account.clone();
        pages::statement_rows_blocking(
            from.as_second(),
            to.map(Timestamp::as_second),
            self.statement_pacing,
            move |from, to| client.send(calls::statement_window(&account, from, to)),
        )
    }
}

/// Changes the defaults of a blocking [`Client`]; made by [`Client::builder`].
///
/// Only [`build`](Self::build) can fail, for a base URL that is invalid or plain
/// `http` to another machine, or a proxy or root certificate that does not parse.
/// `Debug` does not show the token.
#[derive(Debug, Clone)]
#[must_use]
pub struct ClientBuilder {
    transport: TransportBuilder,
    token: Secret,
    statement_pacing: Duration,
}

impl ClientBuilder {
    monobank_core::transport_builder_methods!(blocking transport);

    /// How long [`Client::statement_iter`] sleeps between its own calls (default
    /// [`DEFAULT_STATEMENT_PACING`], 60 s: the bank's
    /// limit). `Duration::ZERO` turns the wait off, for a test server or when the rate
    /// limiter already spaces the calls.
    pub fn statement_pacing(mut self, pacing: Duration) -> Self {
        self.statement_pacing = pacing;
        self
    }

    /// Makes the client.
    ///
    /// # Errors
    ///
    /// - [`Error::InvalidRequest`](crate::Error::InvalidRequest) if the base URL is not
    ///   an absolute `http` or `https` URL, or has a user name, password, query or
    ///   fragment; or if a root certificate or the proxy URL does not parse.
    /// - [`Error::InsecureUrl`](crate::Error::InsecureUrl) if the base URL is plain
    ///   `http` to a host other than this machine, without
    ///   [`allow_insecure_base_url`](Self::allow_insecure_base_url).
    /// - [`Error::InvalidRequest`](crate::Error::InvalidRequest) if the application name
    ///   given to [`user_agent`](Self::user_agent) is empty or has anything but visible
    ///   ASCII and spaces.
    /// - [`Error::InvalidRequest`](crate::Error::InvalidRequest) if the token is empty or blank,
    ///   has whitespace at its start or end, or has characters a header cannot carry.
    pub fn build(self) -> Result<Client> {
        Ok(Client {
            transport: self.transport.build()?,
            auth: TokenAuth::checked(self.token)?,
            statement_pacing: self.statement_pacing,
        })
    }
}

/// A blocking client for the public endpoints of the personal API: the methods of the
/// async [`PublicClient`](crate::PublicClient) (exchange rates, the bank's public key),
/// made on the calling thread. No token and no account are needed.
///
/// `new` never fails and does no I/O; `builder` changes the defaults. Cheap to clone.
#[derive(Debug, Clone)]
pub struct PublicClient {
    transport: Transport,
}

impl Default for PublicClient {
    fn default() -> Self {
        Self::new()
    }
}

impl PublicClient {
    /// A client with the defaults: `https://api.monobank.ua`, a connect timeout of 10 s
    /// and 60 s for each attempt, [`RetryPolicy::default`](crate::RetryPolicy::default),
    /// no rate limiter.
    #[must_use]
    pub fn new() -> Self {
        Self {
            transport: Transport::new(API_BASE_URL),
        }
    }

    /// A builder to change the defaults: timeouts, a proxy, a test server, retries,
    /// a rate limiter.
    pub fn builder() -> PublicClientBuilder {
        PublicClientBuilder {
            transport: Transport::builder(API_BASE_URL),
        }
    }

    /// Runs a call of this client: the blocking front-end of [`calls`].
    pub(crate) fn send<T>(&self, call: Call<T>) -> Result<T> {
        self.transport.execute_call(call, &NoAuth)
    }
}

/// Changes the defaults of a blocking [`PublicClient`]; made by
/// [`PublicClient::builder`].
///
/// Only [`build`](Self::build) can fail, for a base URL that is invalid or plain
/// `http` to another machine, or a proxy or root certificate that does not parse.
#[derive(Debug, Clone)]
#[must_use]
pub struct PublicClientBuilder {
    transport: TransportBuilder,
}

impl PublicClientBuilder {
    monobank_core::transport_builder_methods!(blocking transport);

    /// Makes the client.
    ///
    /// # Errors
    ///
    /// As [`ClientBuilder::build`].
    pub fn build(self) -> Result<PublicClient> {
        Ok(PublicClient {
            transport: self.transport.build()?,
        })
    }
}

/// A blocking client for public jars: the methods of the async
/// [`JarClient`](crate::jar::JarClient), made on the calling thread. No token is
/// needed.
///
/// It talks to two hosts: `https://api.monobank.ua`
/// ([`by_long_id`](Self::by_long_id)) and `https://send.monobank.ua`
/// ([`by_short_id`](Self::by_short_id)). `new` never fails and does no I/O; `builder`
/// changes the defaults. Cheap to clone.
#[derive(Debug, Clone)]
pub struct JarClient {
    api: Transport,
    send: Transport,
}

impl Default for JarClient {
    fn default() -> Self {
        Self::new()
    }
}

impl JarClient {
    /// A client with the defaults: the bank's two hosts, a connect timeout of 10 s and
    /// 60 s for each attempt, [`RetryPolicy::default`](crate::RetryPolicy::default), no
    /// rate limiter.
    #[must_use]
    pub fn new() -> Self {
        Self {
            api: Transport::new(API_BASE_URL),
            send: Transport::new(SEND_BASE_URL),
        }
    }

    /// A builder to change the defaults: timeouts, a proxy, test servers, retries, a
    /// rate limiter.
    pub fn builder() -> JarClientBuilder {
        JarClientBuilder {
            transport: Transport::builder(API_BASE_URL),
            send_base_url: None,
        }
    }

    /// Runs a call of this client: [`by_short_id`](Self::by_short_id)'s on
    /// `send.monobank.ua`, the others on `api.monobank.ua`.
    pub(crate) fn send<T>(&self, call: Call<T>) -> Result<T> {
        let transport = if call.request().route() == SHORT_ID_ROUTE {
            &self.send
        } else {
            &self.api
        };
        transport.execute_call(call, &NoAuth)
    }
}

/// Changes the defaults of a blocking [`JarClient`]; made by [`JarClient::builder`].
///
/// The settings apply to both hosts, except the addresses: [`base_url`](Self::base_url)
/// replaces `https://api.monobank.ua` and [`send_base_url`](Self::send_base_url)
/// replaces `https://send.monobank.ua`. Both hosts share one rate limiter, keyed by
/// the jar's id, as in the async [`JarClientBuilder`](crate::jar::JarClientBuilder).
#[derive(Clone)]
#[must_use]
pub struct JarClientBuilder {
    transport: TransportBuilder,
    send_base_url: Option<String>,
}

impl fmt::Debug for JarClientBuilder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Only the origin: the text is not checked yet and may hold a password or a
        // query string.
        let send_origin = self.send_base_url.as_deref().map(UrlOrigin);
        f.debug_struct("JarClientBuilder")
            .field("transport", &self.transport)
            .field("send_base_url", &send_origin)
            .finish()
    }
}

impl JarClientBuilder {
    monobank_core::transport_builder_methods!(blocking transport);

    /// Sends [`JarClient::by_short_id`] to another address instead of
    /// `https://send.monobank.ua`: a test server, a proxy. `build` checks it by the
    /// same rules as [`base_url`](Self::base_url).
    pub fn send_base_url(mut self, url: impl Into<String>) -> Self {
        self.send_base_url = Some(url.into());
        self
    }

    /// Makes the client.
    ///
    /// # Errors
    ///
    /// As [`ClientBuilder::build`], for either base URL.
    pub fn build(self) -> Result<JarClient> {
        let send_url = self
            .send_base_url
            .unwrap_or_else(|| SEND_BASE_URL.to_owned());
        // A clone shares the rate limiter; each transport has its own connections.
        let send = self.transport.clone().base_url(send_url).build()?;
        let api = self.transport.build()?;
        Ok(JarClient { api, send })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debug_hides_the_token() {
        let client = Client::new("secret-token-123");
        assert!(!format!("{client:?}").contains("secret-token-123"));
        let builder = Client::builder("secret-token-123");
        assert!(!format!("{builder:?}").contains("secret-token-123"));
    }

    #[test]
    fn the_jar_builder_shows_only_the_origin() {
        let builder = JarClient::builder().send_base_url("http://user:pw@127.0.0.1:9/s3cret?k=v");
        let text = format!("{builder:?}");
        assert!(text.contains("http://127.0.0.1:9"), "{text}");
        assert!(!text.contains("s3cret") && !text.contains("pw"), "{text}");
        for url in ["https:/s3cret/x", "https:///s3cret/x", "myapp://s3cret/x"] {
            let text = format!("{:?}", JarClient::builder().send_base_url(url));
            assert!(!text.contains("s3cret") && !text.contains("null"), "{text}");
        }
    }
}
