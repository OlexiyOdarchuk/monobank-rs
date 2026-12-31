//! The blocking client (`blocking` feature): the calls of [`Client`](crate::Client), made
//! on the calling thread, on ureq. No tokio and no reqwest.
//!
//! Each method is the async client's method of the same name, without `.await`: the
//! same checks before sending, the same request, retries, rate limiting, errors and
//! test-mode refusals ([`Mode`]). Both clients run the pure calls of
//! [`calls`](crate::calls) through the same settings, so they cannot drift apart.
//!
//! Not for async code: a call holds its thread until the answer (and its retries) are
//! in. From an async task, use the async client, or run this one in
//! `tokio::task::spawn_blocking`.
//!
//! ```no_run
//! use monobank_acquiring::blocking::Client;
//! use monobank_acquiring::InvoiceId;
//!
//! # fn run() -> monobank_acquiring::Result<()> {
//! let client = Client::new(std::env::var("MONO_ACQUIRING_TOKEN").unwrap_or_default());
//! let invoice = client.invoice_status(&InvoiceId::new("p2_9ZgpZVsl3"))?;
//! println!("{}: {}", invoice.invoice_id, invoice.status);
//! # Ok(())
//! # }
//! ```

use std::fmt;
use std::sync::Arc;

use monobank_core::blocking::{Transport, TransportBuilder};
use monobank_core::{Call, Result, Secret, TokenAuth};

use crate::mode::Mode;
use crate::settings::{Settings, settings_builder_methods};

/// Where the acquiring API lives (`servers` of the spec).
const API_BASE_URL: &str = "https://api.monobank.ua";

/// A blocking client for the acquiring API of one merchant: the methods of the async
/// [`Client`](crate::Client), made on the calling thread.
///
/// Every call sends the merchant's token as `X-Token` (see the async client for where
/// to get it). `new` never fails and does no I/O; `builder` changes the defaults. Cheap
/// to clone: clones share the connection pool and the rate limiter. One
/// [`IntervalLimiter`](crate::IntervalLimiter) in an `Arc` can pace this client and an
/// async one together.
#[derive(Clone)]
pub struct Client {
    inner: Arc<Inner>,
}

struct Inner {
    transport: Transport,
    auth: TokenAuth,
    settings: Settings,
}

impl fmt::Debug for Client {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // The token is a `Secret` inside `TokenAuth` and prints as `***`.
        f.debug_struct("Client")
            .field("transport", &self.inner.transport)
            .field("auth", &self.inner.auth)
            .field("settings", &self.inner.settings)
            .finish()
    }
}

impl Client {
    /// A client with the defaults: `https://api.monobank.ua`, a connect timeout of 10 s
    /// and 60 s for each attempt, [`RetryPolicy::default`](crate::RetryPolicy::default),
    /// no rate limiter, production mode.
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
                settings: Settings::production(),
            }),
        }
    }

    /// A builder to change the defaults: timeouts, a proxy, a test server, retries,
    /// a rate limiter, the CMS headers, the mode.
    ///
    /// ```
    /// use monobank_acquiring::Mode;
    /// use monobank_acquiring::blocking::Client;
    ///
    /// # fn run() -> monobank_acquiring::Result<()> {
    /// let client = Client::builder("test token").mode(Mode::Test).build()?;
    /// assert_eq!(client.mode(), Mode::Test);
    /// # Ok(())
    /// # }
    /// # run().unwrap();
    /// ```
    pub fn builder(token: impl Into<Secret>) -> ClientBuilder {
        ClientBuilder {
            transport: Transport::builder(API_BASE_URL),
            token: token.into(),
            cms: None,
            mode: Mode::Production,
            split_on_test_token: false,
        }
    }

    /// The mode the client was built with; [`Mode::Production`] unless
    /// [`ClientBuilder::mode`] said otherwise.
    #[must_use]
    pub fn mode(&self) -> Mode {
        self.inner.settings.mode()
    }

    /// Runs a call of [`calls`](crate::calls): the client's CMS headers first, then the
    /// transport. The test-mode refusals come before, in the guards below.
    pub(crate) fn send<T>(&self, call: Call<T>) -> Result<T> {
        let inner = &*self.inner;
        let call = inner.settings.prepare(call)?;
        let _span =
            tracing::info_span!("monobank.acquiring", mode = %inner.settings.mode()).entered();
        inner.transport.execute_call(call, &inner.auth)
    }

    /// The test-mode refusals, named by the guarded endpoints' `#[guard(..)]`: run
    /// before the call is built, so a refused call says so even when an argument of it
    /// is wrong too.
    pub(crate) fn guard_split(&self, method: &'static str) -> Result<()> {
        self.inner.settings.guard_split(method)
    }

    pub(crate) fn guard_split_lines(
        &self,
        method: &'static str,
        info: Option<&crate::order::MerchantPaymInfo>,
    ) -> Result<()> {
        self.inner.settings.guard_split_lines(method, info)
    }

    pub(crate) fn guard_receipt(&self, method: &'static str) -> Result<()> {
        self.inner.settings.guard_receipt(method)
    }
}

/// Changes the defaults of a blocking [`Client`]; made by [`Client::builder`].
///
/// Only [`build`](Self::build) can fail, for a base URL that is invalid or plain `http`
/// to another machine, a root certificate or proxy URL that does not parse, or CMS
/// names a header cannot carry.
#[derive(Debug, Clone)]
#[must_use]
pub struct ClientBuilder {
    transport: TransportBuilder,
    token: Secret,
    cms: Option<(String, String)>,
    mode: Mode,
    split_on_test_token: bool,
}

impl ClientBuilder {
    monobank_core::transport_builder_methods!(blocking transport);

    settings_builder_methods!();

    /// Makes the client.
    ///
    /// # Errors
    ///
    /// - [`Error::InvalidRequest`](crate::Error::InvalidRequest) if the base URL is not
    ///   an absolute `http` or `https` URL, or has a user name, password, query or
    ///   fragment; if a root certificate or the proxy URL does not parse; or if a CMS
    ///   name or version is empty (the name) or has characters a header cannot carry.
    /// - [`Error::InsecureUrl`](crate::Error::InsecureUrl) if the base URL is plain
    ///   `http` to a host other than this machine, without
    ///   [`allow_insecure_base_url`](Self::allow_insecure_base_url).
    /// - [`Error::InvalidRequest`](crate::Error::InvalidRequest) if the application name
    ///   given to [`user_agent`](Self::user_agent) is empty or has anything but visible
    ///   ASCII and spaces.
    /// - [`Error::InvalidRequest`](crate::Error::InvalidRequest) if the token is empty or blank,
    ///   has whitespace at its start or end, or has characters a header cannot carry.
    pub fn build(self) -> Result<Client> {
        let settings = Settings::new(self.cms, self.mode, self.split_on_test_token)?;
        Ok(Client {
            inner: Arc::new(Inner {
                transport: self.transport.build()?,
                auth: TokenAuth::checked(self.token)?,
                settings,
            }),
        })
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
}
