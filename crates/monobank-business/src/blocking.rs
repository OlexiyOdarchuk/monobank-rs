//! The blocking client (`blocking` feature): the calls of corp-api made on the calling
//! thread, on ureq. No tokio and no reqwest, once the default features are off:
//! `features = ["blocking", "rustls"]` (or `native-tls`; `https` needs one of them).
//!
//! Each method is the async client's method of the same name, without `.await`: the
//! same checks before sending, the same request, retries, rate limiting and errors.
//! Both clients run the pure calls of [`calls`], so they cannot drift
//! apart. The streams of the async client are iterators here, run on the same machines
//! ([`calls::StatementPager`] for the statement).
//!
//! Undocumented behaviour of the API (an unknown value, an answer the SDK cannot read) is
//! not logged at `warn` here and `autoreport` sends nothing: only the async client
//! reports it. An answer the SDK cannot read is still an
//! [`Error::Decode`](crate::Error::Decode).
//!
//! Not for async code: a call holds its thread until the answer (and its retries) are
//! in. From an async task, use the async client, or run this one in
//! `tokio::task::spawn_blocking`.
//!
//! ```no_run
//! use monobank_business::blocking::Client;
//!
//! # fn run() -> monobank_business::Result<()> {
//! let client = Client::new(std::env::var("MONO_BUSINESS_TOKEN").unwrap_or_default());
//! for account in client.accounts()? {
//!     match account.currency {
//!         Some(currency) => println!("{:?} {} {currency}", account.iban, account.balance),
//!         None => println!("{:?} {} (unknown currency)", account.iban, account.balance),
//!     }
//! }
//! # Ok(())
//! # }
//! ```

use std::fmt;
use std::sync::Arc;

use monobank_core::blocking::{Transport, TransportBuilder};
use monobank_core::{Call, Result, Rows, Secret, TokenAuth};

use crate::common::{Iban, Page};
use crate::pages::ContactWalk;
use crate::salary::{
    CONTACTS, CONTACTS_SEARCH, SalaryContact, SalaryContactPage, contacts_page, search_page,
};
use crate::statement::StatementItem;
use crate::{Timestamp, calls};

/// Where corp-api lives (`servers` of the spec).
const API_BASE_URL: &str = "https://corp-api.monobank.ua";

/// A blocking client of corp-api for one company: the methods of the async client, made
/// on the calling thread.
///
/// Every call sends the company's token as `X-Token` (see the async client for where
/// to get it). `new` never fails and does no I/O; `builder` changes the defaults. Cheap
/// to clone: clones share the connection pool and the rate limiter. One
/// [`IntervalLimiter`](crate::IntervalLimiter) in an `Arc` can pace this client and an
/// async one together. `Debug` does not show the token.
#[derive(Clone)]
pub struct Client {
    inner: Arc<Inner>,
}

struct Inner {
    transport: Transport,
    auth: TokenAuth,
}

impl fmt::Debug for Client {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // The token is a `Secret` inside `TokenAuth` and prints as `***`.
        f.debug_struct("Client")
            .field("transport", &self.inner.transport)
            .field("auth", &self.inner.auth)
            .finish()
    }
}

impl Client {
    /// Execute a [business call](crate::calls) and keep the successful
    /// answer's `X-Rate-Limit-Remaining` alongside the decoded value.
    ///
    /// Only a successful answer gives a count: an error does not carry one, even when
    /// the bank sent it. After a 429, [`ApiError::retry_after`](crate::ApiError::retry_after)
    /// says how long to wait.
    ///
    /// The statement and contact streams give no counts. To see them, ask the pages
    /// yourself: run each call of [`calls::StatementPager`],
    /// or [`calls::salary_contacts`] page by page, with
    /// this method.
    ///
    /// # Errors
    ///
    /// Returns the same transport, API and decoding errors as the ordinary call.
    ///
    /// ```
    /// use monobank_business::calls;
    ///
    /// # fn run(client: &monobank_business::blocking::Client) -> monobank_business::Result<()> {
    /// let response = client.execute_with_metadata(calls::accounts()?)?;
    /// if let Some(left) = response.rate_limit_remaining {
    ///     println!("{left} requests remaining");
    /// }
    /// let accounts = response.value;
    /// # Ok(())
    /// # }
    /// ```
    pub fn execute_with_metadata<T: 'static>(&self, call: Call<T>) -> Result<calls::Response<T>> {
        self.send(calls::with_metadata(call))
    }

    /// A client with the defaults: `https://corp-api.monobank.ua`,
    /// [`RetryPolicy::default`](crate::RetryPolicy::default), no rate limiter.
    ///
    /// A token a header cannot carry (an empty one, one with a line break) is not
    /// refused here: each call returns
    /// [`Error::InvalidRequest`](crate::Error::InvalidRequest) and sends nothing.
    #[must_use]
    pub fn new(token: impl Into<Secret>) -> Self {
        Self {
            inner: Arc::new(Inner {
                transport: Transport::new(API_BASE_URL),
                auth: TokenAuth::new(token.into()),
            }),
        }
    }

    /// A builder to change the defaults: timeouts, a proxy, a test server, retries,
    /// a rate limiter.
    ///
    /// ```
    /// use std::time::Duration;
    ///
    /// use monobank_business::IntervalLimiter;
    /// use monobank_business::blocking::Client;
    ///
    /// # fn run() -> monobank_business::Result<()> {
    /// let client = Client::builder("token")
    ///     .rate_limiter(IntervalLimiter::new(Duration::from_millis(200)))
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
        }
    }

    /// Runs a call of [`calls`] through the transport.
    pub(crate) fn send<T>(&self, call: Call<T>) -> Result<T> {
        let inner = &*self.inner;
        inner.transport.execute_call(call, &inner.auth)
    }

    /// Every operation of an account from `from` to `to`, one at a time: the blocking
    /// form of the async client's `statement_stream`, which documents the walk (parts
    /// of 31 days, the bank's order read from its answers, a full answer asked again
    /// from the second where it was cut). The calls go out as the iterator is advanced,
    /// through the client's rate limiter; dropping it stops the walk.
    ///
    /// `GET /ext/v1/statement/{account}/{from}/{to}?limit=500`, as often as needed.
    /// [Official docs](https://corp-api.monobank.ua/docs/#tag/statement-operations/operation/get-statement).
    ///
    /// `to = None` means the moment of the first call to `next`. A `to` more than an
    /// hour after it is cut to that hour.
    ///
    /// To go on later, start the next walk at `to`, or at the time just before the first
    /// `next` if that is earlier or `to` is `None`; not at the second after it, as an
    /// operation may still come in that second. Skip the operations you already have.
    /// If your clock may be ahead of the bank's, start a little earlier: you skip the
    /// rows you already have anyway.
    ///
    /// # Errors
    ///
    /// The operations given are correct. An error is the iterator's last item, but for
    /// [`Error::Row`](crate::Error::Row): one operation cannot be read, and the iterator goes
    /// on. The others are then not the whole statement: do not reconcile them, and do not
    /// move your mark of how far you have read past that one.
    ///
    /// - [`Error::InvalidRequest`](crate::Error::InvalidRequest): `account` is empty,
    ///   `from` is before 1970, `to` is before `from`, or `from` is more than an hour
    ///   in the future (in the future with `to = None`); nothing was sent.
    /// - [`Error::PageOverflow`](crate::Error::PageOverflow): 500 or more operations
    ///   share one second, so some of them may be missing; every operation of every
    ///   other second came before it.
    /// - [`Error::Decode`](crate::Error::Decode): an answer is not sorted by time or
    ///   has an operation outside the period asked, or a full one has operations without a
    ///   time that can be read.
    /// - The errors of [`statement`](Self::statement), from any of its calls.
    ///
    /// ```no_run
    /// use monobank_business::blocking::Client;
    /// use monobank_business::{Iban, Timestamp};
    ///
    /// # fn run() -> Result<(), Box<dyn std::error::Error>> {
    /// let client = Client::new("token");
    /// let iban = Iban::new("UA293220010000026000000000001");
    /// let from = Timestamp::from_second(1_764_633_600)?;
    /// for row in client.statement_stream(&iban, from, None) {
    ///     let row = row?;
    ///     println!("{} {:?}", row.time, row.amount());
    /// }
    /// # Ok(())
    /// # }
    /// ```
    #[doc(alias = "/ext/v1/statement/{account}/{from}/{to}")]
    pub fn statement_stream(
        &self,
        account: &Iban,
        from: Timestamp,
        to: Option<Timestamp>,
    ) -> impl Iterator<Item = Result<StatementItem>> + Send + 'static {
        StatementRows {
            client: self.clone(),
            account: account.clone(),
            from,
            to,
            pager: None,
            rows: Vec::new().into_iter(),
            done: false,
        }
    }

    /// Every salary contact, one at a time: the blocking form of the async client's
    /// `salary_contacts_stream`. Calls `GET /ext/v1/salary-contacts` with the most
    /// rows the spec allows per page (500) as the iterator is advanced, while the bank
    /// says there are more; a contact that comes twice is given once.
    ///
    /// `GET /ext/v1/salary-contacts?limit=500&offset=..`, as often as needed.
    /// [Official docs](https://corp-api.monobank.ua/docs/#tag/salary-contacts/operation/get-salary-contacts).
    ///
    /// # Errors
    ///
    /// A contact that cannot be read is an [`Error::Row`](crate::Error::Row) item, and the
    /// iterator goes on; the contacts are then not the whole list. Any other error, one of
    /// [`salary_contacts`](Self::salary_contacts), is the last item.
    #[doc(alias = "/ext/v1/salary-contacts")]
    pub fn salary_contacts_stream(
        &self,
    ) -> impl Iterator<Item = Result<SalaryContact>> + Send + 'static {
        let client = self.clone();
        contact_rows(CONTACTS, move |page| client.send(contacts_page(page)?))
    }

    /// The salary contacts that match `query`, one at a time: the blocking form of the
    /// async client's `search_salary_contacts_stream`. Calls
    /// `GET /ext/v1/salary-contacts/search` page by page, as
    /// [`salary_contacts_stream`](Self::salary_contacts_stream) does.
    ///
    /// `GET /ext/v1/salary-contacts/search?query=..&limit=500&offset=..`, as often as
    /// needed.
    /// [Official docs](https://corp-api.monobank.ua/docs/#tag/salary-contacts/operation/search-salary-contacts).
    ///
    /// # Errors
    ///
    /// An [`Error::Row`](crate::Error::Row) for a contact that cannot be read; the iterator
    /// goes on. Any other error, one of
    /// [`search_salary_contacts`](Self::search_salary_contacts), is the last item.
    #[doc(alias = "/ext/v1/salary-contacts/search")]
    pub fn search_salary_contacts_stream(
        &self,
        query: &str,
    ) -> impl Iterator<Item = Result<SalaryContact>> + Send + 'static {
        let client = self.clone();
        let query = query.to_owned();
        contact_rows(CONTACTS_SEARCH, move |page| {
            client.send(search_page(&query, page)?)
        })
    }
}

/// The statement iterator: a [`calls::StatementPager`] made at the first `next` (that
/// is when "now" is read), its calls sent by the client.
struct StatementRows {
    client: Client,
    account: Iban,
    from: Timestamp,
    to: Option<Timestamp>,
    pager: Option<calls::StatementPager>,
    rows: std::vec::IntoIter<Result<StatementItem>>,
    done: bool,
}

impl StatementRows {
    /// The next answer's rows, or the error that ends the walk; `None` at its end.
    fn read_more(&mut self) -> Option<Result<()>> {
        let pager = match &mut self.pager {
            Some(pager) => pager,
            None => match calls::StatementPager::new(
                &self.account,
                self.from,
                self.to,
                Timestamp::now(),
            ) {
                Ok(pager) => self.pager.insert(pager),
                Err(e) => return Some(Err(e)),
            },
        };
        let call = match pager.next_call()? {
            Ok(call) => call,
            Err(e) => return Some(Err(e)),
        };
        let answer = self.client.send(call);
        Some(answer.map(|answer| self.rows = pager.take(answer).into_iter()))
    }
}

impl Iterator for StatementRows {
    type Item = Result<StatementItem>;

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            if let Some(row) = self.rows.next() {
                return Some(row);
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

/// Every contact, fetched page by page with `fetch` as a [`ContactWalk`] says.
fn contact_rows<F>(
    route: &'static str,
    mut fetch: F,
) -> impl Iterator<Item = Result<SalaryContact>> + Send + 'static
where
    F: FnMut(Page) -> Result<Rows<SalaryContactPage>> + Send + 'static,
{
    let mut walk = ContactWalk::new(Page::MAX_LIMIT, route);
    let mut rows = Vec::new().into_iter();
    std::iter::from_fn(move || {
        loop {
            if let Some(row) = rows.next() {
                return Some(row);
            }
            let page = walk.next_page()?;
            match fetch(page).and_then(|answer| walk.take(answer)) {
                Ok(new) => rows = new.into_iter(),
                Err(e) => {
                    walk.stop();
                    return Some(Err(e));
                }
            }
        }
    })
}

/// Changes the defaults of a blocking [`Client`]; made by [`Client::builder`].
///
/// Only [`build`](Self::build) can fail, for a base URL that is invalid or plain `http`
/// to another machine, or a root certificate or proxy URL that does not parse. `Debug`
/// does not show the token.
#[derive(Debug, Clone)]
#[must_use]
pub struct ClientBuilder {
    transport: TransportBuilder,
    token: Secret,
}

impl ClientBuilder {
    monobank_core::transport_builder_methods!(blocking transport);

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
    /// - [`Error::InvalidRequest`](crate::Error::InvalidRequest) if the token is empty or blank,
    ///   has whitespace at its start or end, or has characters a header cannot carry.
    pub fn build(self) -> Result<Client> {
        Ok(Client {
            inner: Arc::new(Inner {
                transport: self.transport.build()?,
                auth: TokenAuth::checked(self.token)?,
            }),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debug_hides_the_token() {
        let client = Client::new("SECRET-TOKEN-123");
        assert!(!format!("{client:?}").contains("SECRET-TOKEN-123"));
        let builder = Client::builder("SECRET-TOKEN-123");
        assert!(!format!("{builder:?}").contains("SECRET-TOKEN-123"));
        let built = builder.build().unwrap();
        assert!(!format!("{built:#?}").contains("SECRET-TOKEN-123"));
    }

    #[test]
    fn statement_stream_refuses_an_empty_account_without_a_call() {
        let client = Client::new("token");
        let from = Timestamp::from_second(1_764_633_600).unwrap();
        let mut rows = client.statement_stream(&Iban::new(""), from, None);
        assert!(matches!(
            rows.next(),
            Some(Err(crate::Error::InvalidRequest(_)))
        ));
        assert!(rows.next().is_none());
    }
}
