//! The blocking client (`blocking` feature): the calls of the installment API made on
//! the calling thread, on ureq. No tokio and no reqwest, once the default features are off:
//! `features = ["blocking", "rustls"]` (or `native-tls`; `https` needs one of them).
//!
//! Each method is the async client's method of the same name, without `.await`: the
//! same checks before sending, the same signed request, retries, rate limiting and
//! errors. Both clients run the pure calls of [`calls`](crate::calls), so they cannot drift apart.
//!
//! Two things differ:
//!
//! - `guarantee_letter_pdf` returns the PDF as `Vec<u8>`, where the async client returns
//!   `bytes::Bytes`;
//! - undocumented behaviour of the API (an unknown value, an answer the SDK cannot read)
//!   is not logged at `warn` and `autoreport` sends nothing: only the async client
//!   reports it. An answer the SDK cannot read is still an
//!   [`Error::Decode`](crate::Error::Decode).
//!
//! Not for async code: a call holds its thread until the answer (and its retries) are
//! in. From an async task, use the async client, or run this one in
//! `tokio::task::spawn_blocking`.
//!
//! ```no_run
//! use monobank_installment::blocking::Client;
//! use monobank_installment::{Environment, Phone};
//!
//! # fn run() -> monobank_installment::Result<()> {
//! let client = Client::builder("test_store_with_confirm", "secret_98765432--123-123")
//!     .environment(Environment::Sandbox)
//!     .build()?;
//! if client.validate_client(&Phone::new("+380501234561"))? {
//!     println!("offer installments");
//! }
//! # Ok(())
//! # }
//! ```

use std::fmt;
use std::sync::Arc;

use monobank_core::blocking::{Transport, TransportBuilder};
use monobank_core::{Call, Result, Secret};

use crate::Environment;
use crate::sign::StoreAuth;

/// A blocking client of the installment API for one store: the methods of the async
/// client, made on the calling thread.
///
/// Every call is signed with the store's secret, as the async client documents. `new`
/// talks to production and never fails or does I/O; `builder` picks another
/// [`Environment`] or changes the defaults. A store id or secret that cannot be sent
/// fails each call with [`Error::InvalidRequest`](crate::Error::InvalidRequest) and
/// sends nothing. Cheap to clone: clones share the connection pool and the rate
/// limiter. `Debug` shows the store id, never the secret.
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
    /// A client of production (`https://u2.monobank.com.ua`) with the defaults:
    /// [`RetryPolicy::default`](crate::RetryPolicy::default), no rate limiter.
    #[must_use]
    pub fn new(store_id: impl Into<String>, secret: impl Into<Secret>) -> Self {
        Self {
            inner: Arc::new(Inner {
                transport: Transport::new(Environment::Production.base_url()),
                auth: StoreAuth::new(store_id.into(), secret.into()),
            }),
        }
    }

    /// A builder to pick the environment and change the defaults: timeouts, a proxy, a
    /// test server, retries, a rate limiter.
    ///
    /// ```
    /// use monobank_installment::Environment;
    /// use monobank_installment::blocking::Client;
    ///
    /// # fn run() -> monobank_installment::Result<()> {
    /// let client = Client::builder("COMFY", "sign_key")
    ///     .environment(Environment::Stage)
    ///     .build()?;
    /// # let _ = client;
    /// # Ok(())
    /// # }
    /// # run().unwrap();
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

    /// Checks that `signature` (a callback's `signature` header) is
    /// `base64(HMAC-SHA256(secret, body))` of this client's store secret over the exact
    /// `body` received, in constant time: the blocking client's form of the async
    /// client's `verify_callback`, which says what a valid signature does and does not
    /// prove. After it, read the body as an [`OrderStateInfo`](crate::OrderStateInfo)
    /// with `serde_json`.
    ///
    /// # Errors
    ///
    /// - [`Error::Signature`](crate::Error::Signature) with
    ///   [`SignatureError::Malformed`](crate::SignatureError::Malformed): `signature`
    ///   is not base64 of 32 bytes.
    /// - [`Error::Signature`](crate::Error::Signature) with
    ///   [`SignatureError::Mismatch`](crate::SignatureError::Mismatch): not this body's
    ///   signature with this secret.
    /// - [`Error::InvalidRequest`](crate::Error::InvalidRequest): the client's secret
    ///   is empty, which would let anyone sign.
    #[doc(alias = "signature")]
    pub fn verify_callback(&self, body: &[u8], signature: &str) -> Result<()> {
        self.inner.auth.verify_callback(body, signature)
    }

    /// Runs a call of [`calls`](crate::calls) through the transport.
    pub(crate) fn send<T>(&self, call: Call<T>) -> Result<T> {
        let inner = &*self.inner;
        inner.transport.execute_call(call, &inner.auth)
    }
}

/// Changes the defaults of a blocking [`Client`]; made by [`Client::builder`].
#[derive(Debug, Clone)]
#[must_use]
pub struct ClientBuilder {
    transport: TransportBuilder,
    store_id: String,
    secret: Secret,
}

impl ClientBuilder {
    monobank_core::transport_builder_methods!(blocking transport);

    /// Sends the requests to `environment` (default: [`Environment::Production`]).
    ///
    /// The same as [`base_url`](Self::base_url) with [`Environment::base_url`]:
    /// whichever of the two is called last wins.
    pub fn environment(mut self, environment: Environment) -> Self {
        self.transport = self.transport.base_url(environment.base_url());
        self
    }

    /// Makes the client.
    ///
    /// # Errors
    ///
    /// - [`Error::InvalidRequest`](crate::Error::InvalidRequest) if the store id is
    ///   blank or has characters not allowed in an HTTP header.
    /// - [`Error::InvalidRequest`](crate::Error::InvalidRequest) if the base URL is not
    ///   an absolute `http` or `https` URL, or has a user name, password, query or
    ///   fragment; or if a root certificate or the proxy URL does not parse.
    /// - [`Error::InsecureUrl`](crate::Error::InsecureUrl) if the base URL is plain
    ///   `http` to a host other than this machine, without
    ///   [`allow_insecure_base_url`](Self::allow_insecure_base_url): the body and its
    ///   signature together are a valid request, so they travel only encrypted.
    pub fn build(self) -> Result<Client> {
        let auth = StoreAuth::new(self.store_id, self.secret);
        auth.store_id_header()?;
        Ok(Client {
            inner: Arc::new(Inner {
                transport: self.transport.build()?,
                auth,
            }),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
                .environment(Environment::Sandbox)
                .base_url("http://127.0.0.1:9000")
                .build()
                .is_ok()
        );
    }

    #[test]
    fn verify_callback_checks_the_signature() {
        let client = Client::new("test_store_with_confirm", "secret_98765432--123-123");
        let body = br#"{"order_id":"fa4a8249-336e-4e6d-9b85-79bc8be62377","state":"IN_PROCESS","order_sub_state":"WAITING_FOR_STORE_CONFIRM"}"#;
        assert!(
            client
                .verify_callback(body, "CE1ALTdJn2dCaK6XWvxgcsOwVx8l5eB9n9gwnpwV4Bs=")
                .is_ok()
        );
        assert!(matches!(
            client.verify_callback(b"{}", "CE1ALTdJn2dCaK6XWvxgcsOwVx8l5eB9n9gwnpwV4Bs="),
            Err(crate::Error::Signature(crate::SignatureError::Mismatch))
        ));
    }

    #[test]
    fn client_is_clone_send_sync_static() {
        fn check<T: Clone + Send + Sync + 'static>() {}
        check::<Client>();
    }
}
