//! The installment client, its environments, and how its calls are sent.

use std::fmt;
use std::sync::Arc;

use bytes::Bytes;
use monobank_core::{ApiRequest, ApiResponse, Result, Secret, Transport, TransportBuilder};
use serde::de::DeserializeOwned;

use crate::sign::StoreAuth;

/// Where the installment API runs: the bank's three hosts, each with its own store
/// ids and secrets.
///
/// | Environment | Host | What it is for |
/// |---|---|---|
/// | [`Production`](Self::Production) | `https://u2.monobank.com.ua` | Real orders, with the store id and secret the bank gave you. |
/// | [`Sandbox`](Self::Sandbox) | `https://u2-demo-ext.mono.st4g3.com` | First tests: no app, the answer depends on the last digit of the phone (`…1` approved, `…2` waits for the client, `…3` over the limit, `…4` waits for the store). Public test store: `test_store_with_confirm`, secret `secret_98765432--123-123`. |
/// | [`Stage`](Self::Stage) | `https://u2-ext.mono.st4g3.com` | Pre-production with the real monobank app, store `COMFY`, secret `sign_key`, and test QR codes (see the [QR cart docs](crate::qr)). |
///
/// The hosts come from the docs' "Середовища" section and go-monobank-sdk.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[non_exhaustive]
pub enum Environment {
    /// Real orders: `https://u2.monobank.com.ua`.
    #[default]
    Production,
    /// The sandbox: `https://u2-demo-ext.mono.st4g3.com`.
    Sandbox,
    /// Pre-production with the real app: `https://u2-ext.mono.st4g3.com`.
    Stage,
}

impl Environment {
    /// The base URL of the environment.
    #[must_use]
    pub fn base_url(self) -> &'static str {
        match self {
            Self::Production => "https://u2.monobank.com.ua",
            Self::Sandbox => "https://u2-demo-ext.mono.st4g3.com",
            Self::Stage => "https://u2-ext.mono.st4g3.com",
        }
    }
}

/// A client for the installment API (Покупка частинами) of one store.
///
/// Every call is a `POST` with a JSON body, signed with the store's secret: the
/// `store-id` header names the store and `signature` is
/// `base64(HMAC-SHA256(secret, body))` over the exact bytes sent. The bank gives the
/// store id and secret when it connects the store; the sandbox and stage have public
/// ones (see [`Environment`]). The same secret signs the bank's callbacks, which
/// [`receive_callback`](Self::receive_callback) checks.
///
/// [`new`](Self::new) talks to production; [`builder`](Self::builder) picks another
/// environment or changes the defaults. `new` never fails and does no I/O; a store id
/// or secret that cannot be sent (empty, or a line break in the id) fails each call with
/// [`Error::InvalidRequest`](crate::Error::InvalidRequest) and sends nothing. Cheap to
/// clone: clones share the connection pool and the rate limiter. `Debug` shows the
/// store id, never the secret.
///
/// ```no_run
/// use monobank_installment::{Client, Environment, Phone};
///
/// # async fn run() -> monobank_installment::Result<()> {
/// let client = Client::builder("test_store_with_confirm", "secret_98765432--123-123")
///     .environment(Environment::Sandbox)
///     .build()?;
/// let found = client.validate_client(&Phone::new("+380501234561")).await?;
/// println!("monobank client: {found}");
/// # Ok(())
/// # }
/// ```
#[derive(Clone)]
pub struct Client {
    inner: Arc<Inner>,
}

struct Inner {
    transport: Transport,
    auth: StoreAuth,
}

impl fmt::Debug for Client {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Client")
            .field("transport", &self.inner.transport)
            .field("auth", &self.inner.auth)
            .finish()
    }
}

impl Client {
    /// How the reports of undocumented behaviour of a receiver built on this client
    /// leave: through its proxy, held back by its test settings.
    pub(crate) fn report_via(&self) -> &monobank_core::report::Via {
        self.inner.transport.report_via()
    }

    /// A client of production (`https://u2.monobank.com.ua`) with the defaults: the
    /// SDK's own HTTP client (built on the first call),
    /// [`RetryPolicy::default`](crate::RetryPolicy::default), no rate limiter.
    ///
    /// For the sandbox or stage, use [`builder`](Self::builder) with
    /// [`environment`](ClientBuilder::environment): sandbox secrets do not work in
    /// production and the other way round, so a mix-up fails with HTTP 401.
    #[must_use]
    pub fn new(store_id: impl Into<String>, secret: impl Into<Secret>) -> Self {
        Self {
            inner: Arc::new(Inner {
                transport: Transport::new(Environment::Production.base_url()),
                auth: StoreAuth::new(store_id.into(), secret.into()),
            }),
        }
    }

    /// A builder to pick the environment and change the defaults: your own HTTP
    /// client, a test server, retries, a rate limiter.
    ///
    /// ```
    /// use monobank_installment::{Client, Environment};
    ///
    /// # fn run() -> monobank_installment::Result<()> {
    /// let client = Client::builder("COMFY", "sign_key")
    ///     // Your application, before `monobank-rs/<version>` in the User-Agent.
    ///     .user_agent("myshop/2.1")
    ///     .environment(Environment::Stage)
    ///     .build()?;
    /// # let _ = client;
    /// # Ok(())
    /// # }
    /// ```
    pub fn builder(store_id: impl Into<String>, secret: impl Into<Secret>) -> ClientBuilder {
        ClientBuilder {
            transport: Transport::builder(Environment::Production.base_url()),
            store_id: store_id.into(),
            secret: secret.into(),
        }
    }

    /// The store id the client sends (`store-id`).
    #[must_use]
    pub fn store_id(&self) -> &str {
        self.inner.auth.store_id()
    }

    pub(crate) fn secret(&self) -> &Secret {
        self.inner.auth.secret()
    }

    /// Sends `request` and decodes the answer.
    pub(crate) async fn send<T: DeserializeOwned>(&self, request: ApiRequest) -> Result<T> {
        let inner = &*self.inner;
        Ok(inner.transport.execute(request, &inner.auth).await?.body)
    }

    /// Sends `request` and returns the answer with its body as is.
    pub(crate) async fn send_bytes(&self, request: ApiRequest) -> Result<ApiResponse<Bytes>> {
        let inner = &*self.inner;
        inner.transport.execute_bytes(request, &inner.auth).await
    }
}

/// Changes the defaults of a [`Client`]; made by [`Client::builder`].
///
/// Only [`build`](Self::build) can fail, for a base URL that is invalid or plain
/// `http` to another machine.
#[derive(Debug, Clone)]
#[must_use]
pub struct ClientBuilder {
    transport: TransportBuilder,
    store_id: String,
    secret: Secret,
}

impl ClientBuilder {
    monobank_core::transport_builder_methods!(transport);

    /// Sends the requests to `environment` (default: [`Environment::Production`]).
    ///
    /// The same as [`base_url`](Self::base_url) with
    /// [`Environment::base_url`]: whichever of the two is called last wins.
    pub fn environment(mut self, environment: Environment) -> Self {
        self.transport = self.transport.base_url(environment.base_url());
        self
    }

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
    ///   [`allow_insecure_base_url`](Self::allow_insecure_base_url): the body and its
    ///   signature together are a valid request, so they travel only encrypted.
    /// - [`Error::InvalidRequest`](crate::Error::InvalidRequest) if the application name
    ///   given to [`user_agent`](Self::user_agent) is empty or has anything but visible
    ///   ASCII and spaces.
    pub fn build(self) -> Result<Client> {
        Ok(Client {
            inner: Arc::new(Inner {
                transport: self.transport.build()?,
                auth: StoreAuth::new(self.store_id, self.secret),
            }),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn environments_have_the_documented_hosts() {
        assert_eq!(Environment::default(), Environment::Production);
        assert_eq!(
            Environment::Production.base_url(),
            "https://u2.monobank.com.ua"
        );
        assert_eq!(
            Environment::Sandbox.base_url(),
            "https://u2-demo-ext.mono.st4g3.com"
        );
        assert_eq!(
            Environment::Stage.base_url(),
            "https://u2-ext.mono.st4g3.com"
        );
        for env in [
            Environment::Production,
            Environment::Sandbox,
            Environment::Stage,
        ] {
            assert!(Client::builder("s", "k").environment(env).build().is_ok());
        }
    }

    #[test]
    fn debug_shows_the_store_not_the_secret() {
        let client = Client::new("my-store", "secret-value-123");
        let debug = format!("{client:?}");
        assert!(debug.contains("my-store"), "{debug}");
        assert!(!debug.contains("secret-value-123"), "{debug}");
        let builder = Client::builder("my-store", "secret-value-123");
        assert!(!format!("{builder:?}").contains("secret-value-123"));
        assert_eq!(client.store_id(), "my-store");
    }

    #[test]
    fn plain_http_is_refused_except_loopback() {
        assert!(matches!(
            Client::builder("s", "k")
                .base_url("http://example.com")
                .build(),
            Err(crate::Error::InsecureUrl(_))
        ));
        assert!(
            Client::builder("s", "k")
                .base_url("http://127.0.0.1:9000")
                .build()
                .is_ok()
        );
    }

    #[test]
    fn client_is_clone_send_sync_static() {
        fn check<T: Clone + Send + Sync + 'static>() {}
        check::<Client>();
    }
}
