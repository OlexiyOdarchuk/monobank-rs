//! The client for the endpoints of the personal API that need no token.

use monobank_core::ApiRequest;

#[cfg(feature = "blocking")]
use crate::blocking;

use crate::rates::Rates;
use crate::server_key::ServerKey;
#[cfg(feature = "tokio")]
pub use with_tokio::{PublicClient, PublicClientBuilder};

/// Where the personal API lives (`servers` of the spec).
#[cfg(any(feature = "tokio", feature = "blocking"))]
pub(crate) const API_BASE_URL: &str = "https://api.monobank.ua";

monobank_core::endpoints! {
    /// The pure forms of [`PublicClient`]'s endpoints, gathered in [`calls`](crate::calls).
    pub(crate) mod public_calls;
    #[cfg(feature = "tokio")]
    impl PublicClient via send;
    impl blocking::PublicClient via send;

    /// The bank's exchange rates: a [`Rate`](crate::Rate) row per currency pair.
    ///
    /// `GET /bank/currency`, no token.
    /// [Official docs](https://api.monobank.ua/docs/index.html#tag/Publichni-dani/paths/~1bank~1currency/get).
    ///
    /// The bank caches the table and updates it at most once in 5 minutes (the spec),
    /// and answers frequent calls with HTTP 429: keep the [`Rates`] for 5 minutes
    /// instead of calling again. The corporate spec v261113, for the same endpoint,
    /// states the limit: 1 request per minute per IP address, with a 429 body of
    /// `{"errCode", "errText"}`. Use [`Rates::convert`] to convert amounts. Retried
    /// after a temporary failure (it only reads).
    ///
    /// # Errors
    ///
    /// - [`Error::Api`](crate::Error::Api): HTTP 429 when called too often
    ///   ([`is_rate_limited`](crate::ApiError::is_rate_limited)); an HTML 403 when the
    ///   bank's edge blocked the IP address
    ///   ([`is_edge_block`](crate::ApiError::is_edge_block)). The spec lists no other
    ///   error.
    /// - [`Error::Transport`](crate::Error::Transport): no answer (network, TLS,
    ///   timeout).
    /// - [`Error::Decode`](crate::Error::Decode): the answer is not a rate table.
    /// - [`Error::ResponseTooLarge`](crate::Error::ResponseTooLarge): the answer is past
    ///   the size limit the SDK reads (a proxy or a wrong base URL, not the bank).
    ///
    /// # Examples
    ///
    /// ```
    /// use monobank_personal::calls;
    ///
    /// # fn main() -> monobank_personal::Result<()> {
    /// // The async client sends it: `let rates = PublicClient::new().rates().await?;`,
    /// // then `rates.pair(Currency::USD, Currency::UAH)` or `rates.convert(..)`.
    /// let call = calls::rates()?;
    /// assert_eq!(call.request().path_and_query()?, "/bank/currency");
    /// # Ok(())
    /// # }
    /// ```
    #[doc(alias = "/bank/currency")]
    #[doc(alias = "currency")]
    pub fn rates(&self) -> Rates {
        ApiRequest::get("/bank/currency")
    }

    /// The bank's current public key, its id, and the bank's clock.
    ///
    /// `GET /bank/sync`, no token.
    /// [Official docs](https://api.monobank.ua/docs/index.html#tag/Publichni-dani/paths/~1bank~1sync/get).
    ///
    /// The bank signs the webhooks of the personal API with this key and names it in
    /// their `X-Key-Id` header. The signature format is documented for corporate
    /// webhooks by the corporate spec v261113 (`/bank/sync`): `X-Sign` is base64 of 64
    /// bytes, raw `r‖s` of an ECDSA secp256k1 signature over the SHA-256 of the body.
    /// The personal spec `v261218` does not document webhook signatures; the personal
    /// API's events were observed to be signed the same way. The key changes rarely: keep it, and fetch it again when a webhook
    /// names another [`key_id`](ServerKey::key_id). Retried after a temporary failure
    /// (it only reads).
    ///
    /// # Errors
    ///
    /// - [`Error::Api`](crate::Error::Api): HTTP 429 when called too often; an HTML
    ///   403 when the bank's edge blocked the IP address. The spec lists no other
    ///   error.
    /// - [`Error::Transport`](crate::Error::Transport): no answer.
    /// - [`Error::Decode`](crate::Error::Decode): the answer has another shape, or its
    ///   `serverPubKey` is not base64 of a valid secp256k1 point.
    /// - [`Error::ResponseTooLarge`](crate::Error::ResponseTooLarge): the answer is past
    ///   the size limit the SDK reads (a proxy or a wrong base URL, not the bank).
    ///
    /// # Examples
    ///
    /// ```
    /// use monobank_personal::calls;
    ///
    /// # fn main() -> monobank_personal::Result<()> {
    /// // The async client sends it: `PublicClient::new().server_key().await?`.
    /// let call = calls::server_key()?;
    /// assert_eq!(call.request().path_and_query()?, "/bank/sync");
    /// # Ok(())
    /// # }
    /// ```
    #[doc(alias = "/bank/sync")]
    #[doc(alias = "serverPubKey")]
    pub fn server_key(&self) -> ServerKey {
        ApiRequest::get("/bank/sync")
    }
}

/// The async client (`tokio` feature).
#[cfg(feature = "tokio")]
mod with_tokio {
    use monobank_core::{Call, NoAuth, Result, Transport, TransportBuilder};

    use super::API_BASE_URL;

    /// A client for the public endpoints of the personal API: exchange rates and the bank's
    /// public key. No token and no account are needed.
    ///
    /// `new` never fails and does no I/O; `builder` changes the defaults (see
    /// [`PublicClientBuilder`]). Cheap to clone: clones share the connection pool and the
    /// rate limiter.
    ///
    /// A client belongs to one tokio runtime, the one that serves its open connections: a call
    /// from another runtime can wait on them until it times out. Make a client for each
    /// runtime, also in tests (each `#[tokio::test]` has its own).
    ///
    /// ```no_run
    /// use monobank_personal::PublicClient;
    ///
    /// # async fn run() -> monobank_personal::Result<()> {
    /// let client = PublicClient::new();
    /// let rates = client.rates().await?;
    /// println!("{} rates", rates.len());
    /// # Ok(())
    /// # }
    /// ```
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
        /// How the reports of undocumented behaviour of a receiver built on this client
        /// leave: through its proxy, held back by its test settings.
        pub(crate) fn report_via(&self) -> &monobank_core::report::Via {
            self.transport.report_via()
        }

        /// A client with the defaults: `https://api.monobank.ua`, the SDK's own HTTP client
        /// (built on the first call), [`RetryPolicy::default`](crate::RetryPolicy::default),
        /// no rate limiter.
        #[must_use]
        pub fn new() -> Self {
            Self {
                transport: Transport::new(API_BASE_URL),
            }
        }

        /// A builder to change the defaults: timeouts, a proxy, a test server, retries,
        /// a rate limiter.
        ///
        /// ```
        /// use std::time::Duration;
        ///
        /// use monobank_personal::{IntervalLimiter, PublicClient};
        ///
        /// # fn run() -> monobank_personal::Result<()> {
        /// let client = PublicClient::builder()
        ///     // Your application, before `monobank-rs/<version>` in the User-Agent.
        ///     .user_agent("myshop/2.1")
        ///     .rate_limiter(IntervalLimiter::new(Duration::from_secs(60)))
        ///     .build()?;
        /// # let _ = client;
        /// # Ok(())
        /// # }
        /// ```
        pub fn builder() -> PublicClientBuilder {
            PublicClientBuilder {
                transport: Transport::builder(API_BASE_URL),
            }
        }

        /// The same client without its rate limiter, for the webhook receiver's key
        /// fetch, which the receiver's key cache limits.
        pub(crate) fn without_rate_limiter(&self) -> Self {
            Self {
                transport: self.transport.without_rate_limiter(),
            }
        }

        /// Runs a call of this client: the front-end of [`calls`](crate::calls).
        pub(crate) async fn send<T>(&self, call: Call<T>) -> Result<T> {
            self.transport.execute_call(call, &NoAuth).await
        }
    }

    /// Changes the defaults of a [`PublicClient`]; made by [`PublicClient::builder`].
    ///
    /// Only [`build`](Self::build) can fail, for a base URL that is invalid or plain
    /// `http` to another machine.
    #[derive(Debug, Clone)]
    #[must_use]
    pub struct PublicClientBuilder {
        transport: TransportBuilder,
    }

    impl PublicClientBuilder {
        monobank_core::transport_builder_methods!(transport);

        /// Makes the client. Its HTTP client is built on the first call, or here with
        /// `configure_reqwest_0_13` (`reqwest-0_13` feature).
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
        pub fn build(self) -> Result<PublicClient> {
            Ok(PublicClient {
                transport: self.transport.build()?,
            })
        }
    }
}
