//! The corp-api client and how its calls are sent.

use std::fmt;
use std::sync::Arc;

use monobank_core::{Call, Result, Secret, TokenAuth, Transport, TransportBuilder};

/// Where corp-api lives (`servers` of the spec).
pub(crate) const API_BASE_URL: &str = "https://corp-api.monobank.ua";

/// A client of corp-api for one company: its accounts, statements, payments, salary
/// contacts and registries, payslips and webhook.
///
/// Every call sends the company's token as `X-Token`. Get it in the business cabinet,
/// <https://web.monobank.ua/?modal=tokens>, for the chosen company; it is neither a
/// personal token nor an acquiring one. The bank limits requests per company (per
/// bank support, 2026-12-24: 5000 read and 100 write requests an hour) and answers
/// more with HTTP 429 and `X-Rate-Limit-Retry-After-Seconds`, which the client's
/// retries honour.
///
/// `new` never fails and does no I/O; `builder` changes the defaults (see
/// [`ClientBuilder`]). Cheap to clone: clones share the connection pool and the rate
/// limiter. `Debug` does not show the token. The [crate docs](crate) list the calls.
///
/// A client belongs to one tokio runtime, the one that serves its open connections: a call from
/// another runtime can wait on them until it times out. Make a client for each runtime, also in
/// tests (each `#[tokio::test]` has its own).
///
/// ```no_run
/// use monobank_business::Client;
///
/// # async fn run() -> monobank_business::Result<()> {
/// let client = Client::new(std::env::var("MONO_BUSINESS_TOKEN").unwrap_or_default());
/// for account in client.accounts().await? {
///     match account.currency {
///         Some(currency) => println!("{:?} {} {currency}", account.iban, account.balance),
///         None => println!("{:?} {} (unknown currency)", account.iban, account.balance),
///     }
/// }
/// # Ok(())
/// # }
/// ```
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
    /// yourself: run each call of [`calls::StatementPager`](crate::calls::StatementPager),
    /// or [`calls::salary_contacts`](crate::calls::salary_contacts) page by page, with
    /// this method.
    ///
    /// # Errors
    ///
    /// Returns the same transport, API and decoding errors as the ordinary call.
    ///
    /// ```
    /// use monobank_business::calls;
    ///
    /// # async fn run(client: &monobank_business::Client) -> monobank_business::Result<()> {
    /// let response = client.execute_with_metadata(calls::accounts()?).await?;
    /// if let Some(left) = response.rate_limit_remaining {
    ///     println!("{left} requests remaining");
    /// }
    /// let accounts = response.value;
    /// # Ok(())
    /// # }
    /// ```
    pub async fn execute_with_metadata<T: 'static>(
        &self,
        call: Call<T>,
    ) -> Result<crate::calls::Response<T>> {
        self.send(crate::calls::with_metadata(call)).await
    }

    /// A client with the defaults: `https://corp-api.monobank.ua`, the SDK's own HTTP
    /// client (built on the first call),
    /// [`RetryPolicy::default`](crate::RetryPolicy::default), no rate limiter.
    ///
    /// A token a header cannot carry (an empty one, one with a line break) is not
    /// refused here: each call returns [`Error::InvalidRequest`](crate::Error::InvalidRequest)
    /// and sends nothing.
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
    /// use monobank_business::{Client, IntervalLimiter};
    ///
    /// # fn run() -> monobank_business::Result<()> {
    /// let client = Client::builder("token")
    ///     // Your application, before `monobank-rs/<version>` in the User-Agent.
    ///     .user_agent("myshop/2.1")
    ///     .rate_limiter(IntervalLimiter::new(Duration::from_millis(200)))
    ///     .build()?;
    /// # let _ = client;
    /// # Ok(())
    /// # }
    /// ```
    pub fn builder(token: impl Into<Secret>) -> ClientBuilder {
        ClientBuilder {
            transport: Transport::builder(API_BASE_URL),
            token: token.into(),
        }
    }

    /// Sends `call` and reads its answer: the async front-end of [`calls`](crate::calls).
    pub(crate) async fn send<T>(&self, call: Call<T>) -> Result<T> {
        let inner = &*self.inner;
        inner.transport.execute_call(call, &inner.auth).await
    }
}

/// Changes the defaults of a [`Client`]; made by [`Client::builder`].
///
/// Only [`build`](Self::build) can fail, for a base URL that is invalid or plain `http`
/// to another machine. `Debug` does not show the token.
#[derive(Debug, Clone)]
#[must_use]
pub struct ClientBuilder {
    transport: TransportBuilder,
    token: Secret,
}

impl ClientBuilder {
    monobank_core::transport_builder_methods!(transport);

    /// Makes the client. Its HTTP client is built on the first call, or here with
    /// `configure_reqwest_0_13` (`reqwest-0_13` feature).
    ///
    /// # Errors
    ///
    /// - [`Error::InvalidRequest`](crate::Error::InvalidRequest) if the base URL is
    ///   not an absolute `http` or `https` URL, or has a user name, password, query or
    ///   fragment.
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
        let debug = format!("{client:?}");
        assert!(!debug.contains("SECRET-TOKEN-123"), "{debug}");
        let builder = Client::builder("SECRET-TOKEN-123");
        assert!(!format!("{builder:?}").contains("SECRET-TOKEN-123"));
        let built = builder.build().unwrap();
        assert!(!format!("{built:#?}").contains("SECRET-TOKEN-123"));
    }
}
