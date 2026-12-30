//! The corp-api client and how its calls are sent.

use std::fmt;
use std::sync::Arc;

use monobank_core::{
    ApiRequest, IdempotencyKey, Result, Secret, TokenAuth, Transport, TransportBuilder,
};
use serde::de::DeserializeOwned;

use crate::common::{invalid, is_uuid};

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
/// ```no_run
/// use monobank_business::Client;
///
/// # async fn run() -> monobank_business::Result<()> {
/// let client = Client::new(std::env::var("MONO_BUSINESS_TOKEN").unwrap_or_default());
/// for account in client.accounts().await? {
///     println!("{:?} {} {}", account.iban, account.balance, account.currency);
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

    /// Sends `request` and decodes the answer. An empty body is a decode error for
    /// every `T` but `()`-like ones, so an empty 200 never reads as a success with
    /// empty fields.
    pub(crate) async fn send<T: DeserializeOwned>(&self, request: ApiRequest) -> Result<T> {
        let inner = &*self.inner;
        Ok(inner.transport.execute(request, &inner.auth).await?.body)
    }

    /// Sends `request` and ignores the body of a success: the calls whose answer the
    /// spec documents as empty or as `{}`.
    pub(crate) async fn send_empty(&self, request: ApiRequest) -> Result<()> {
        let inner = &*self.inner;
        inner.transport.execute_bytes(request, &inner.auth).await?;
        Ok(())
    }

    /// Sends `request` and returns the body as is (PDF documents).
    pub(crate) async fn send_bytes(&self, request: ApiRequest) -> Result<Vec<u8>> {
        let inner = &*self.inner;
        Ok(inner
            .transport
            .execute_bytes(request, &inner.auth)
            .await?
            .body
            .to_vec())
    }
}

/// Refuses an idempotency key that is not a UUID, for the endpoints whose spec types
/// `idempotency-key` as `format: uuid` (the salary registries).
pub(crate) fn require_uuid_key(key: &IdempotencyKey) -> Result<()> {
    if is_uuid(key.as_str()) {
        Ok(())
    } else {
        Err(invalid(
            "the salary registry endpoints take a UUID as the idempotency key: \
             use IdempotencyKey::new()",
        ))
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
    pub fn build(self) -> Result<Client> {
        Ok(Client {
            inner: Arc::new(Inner {
                transport: self.transport.build()?,
                auth: TokenAuth::new(self.token),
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

    #[test]
    fn registry_keys_must_be_uuids() {
        assert!(require_uuid_key(&IdempotencyKey::new().unwrap()).is_ok());
        assert!(require_uuid_key(&"order-1042".parse().unwrap()).is_err());
    }
}
