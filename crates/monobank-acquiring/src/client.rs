//! The acquiring client and how its calls are sent.

use std::fmt;
use std::sync::Arc;

use monobank_core::{Call, Result, Secret, TokenAuth, Transport, TransportBuilder};
use tracing::Instrument;

use crate::mode::Mode;
use crate::settings::{Settings, settings_builder_methods};

/// Where the acquiring API lives (`servers` of the spec).
pub(crate) const API_BASE_URL: &str = "https://api.monobank.ua";

/// A client for the acquiring API (`/api/merchant/*`) of one merchant.
///
/// Every call sends the merchant's token as `X-Token`. Take it from the business
/// cabinet at <https://web.monobank.ua/>; it is not the token of the personal API or of
/// corp-api. A test token, which makes invoices that take no real money, is at
/// <https://api.monobank.ua/>; that one is also the token of the personal API.
///
/// Split payments on the test token cannot be switched off: once split mode is on,
/// every later invoice needs `basketOrder`, and making a new test token does not reset
/// it (reported by several developers in monobank's developer chat; noted
/// 2026-12-17). The SDK cannot tell a test token from a production one, so you declare
/// it: `Client::builder(token).mode(Mode::Test)` makes a client that refuses the split
/// calls and the receipt calls before sending them (see [`Mode`]).
///
/// `new` never fails and does no I/O; `builder` changes the defaults (see
/// [`ClientBuilder`]). Cheap to clone: clones share the connection pool and the rate
/// limiter. The calls are grouped by the bank's sections: invoices and holds, merchant
/// data and statements, QR cash desks, saved cards, subscriptions, monopay keys, split
/// receivers, terminals in a smartphone (T2P) and POS refunds; the [crate docs](crate)
/// list them.
///
/// A client belongs to one tokio runtime, the one that serves its open connections: a call from
/// another runtime can wait on them until it times out. Make a client for each runtime, also in
/// tests (each `#[tokio::test]` has its own).
///
/// ```no_run
/// use monobank_acquiring::Client;
///
/// # async fn run() -> monobank_acquiring::Result<()> {
/// let client = Client::new(std::env::var("MONO_ACQUIRING_TOKEN").unwrap_or_default());
/// let me = client.merchant_details().await?;
/// println!("merchant {}", me.merchant_id);
/// # Ok(())
/// # }
/// ```
#[derive(Clone)]
pub struct Client {
    inner: Arc<Inner>,
}

#[derive(Clone)]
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
    /// How the reports of undocumented behaviour of a receiver built on this client
    /// leave: through its proxy, held back by its test settings.
    pub(crate) fn report_via(&self) -> &monobank_core::report::Via {
        self.inner.transport.report_via()
    }

    /// A client with the defaults: `https://api.monobank.ua`, the SDK's own HTTP client
    /// (built on the first call), [`RetryPolicy::default`](crate::RetryPolicy::default),
    /// no rate limiter.
    ///
    /// A token a header cannot carry (an empty one, one with a line break) is not
    /// refused here: each call returns [`Error::InvalidRequest`](crate::Error::InvalidRequest) and sends nothing.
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
    /// a rate limiter, the CMS headers.
    ///
    /// ```
    /// use monobank_acquiring::Client;
    ///
    /// # fn run() -> monobank_acquiring::Result<()> {
    /// let client = Client::builder("token")
    ///     // Your application, before `monobank-rs/<version>` in the User-Agent.
    ///     .user_agent("myshop/2.1")
    ///     .cms("WooCommerce", "8.9")
    ///     .build()?;
    /// # let _ = client;
    /// # Ok(())
    /// # }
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

    /// The same client without its rate limiter, for the webhook receiver's key fetch,
    /// which the receiver's key cache limits.
    pub(crate) fn without_rate_limiter(&self) -> Self {
        let mut inner = Inner::clone(&self.inner);
        inner.transport = inner.transport.without_rate_limiter();
        Self {
            inner: Arc::new(inner),
        }
    }

    /// Runs a call of [`calls`](crate::calls): the client's CMS headers first, then the
    /// transport. The test-mode refusals come before, in the guards below.
    pub(crate) async fn send<T>(&self, call: Call<T>) -> Result<T> {
        let inner = &*self.inner;
        let call = inner.settings.prepare(call)?;
        let run = inner.transport.execute_call(call, &inner.auth);
        run.instrument(self.span()).await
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

    /// The span of one call, parent of the transport's `monobank.request`: it carries
    /// the mode, so a log line of a test call says so. Nothing else, and never the token.
    fn span(&self) -> tracing::Span {
        tracing::info_span!("monobank.acquiring", mode = %self.inner.settings.mode())
    }

    /// The mode the client was built with; [`Mode::Production`] unless
    /// [`ClientBuilder::mode`] said otherwise. See [`Mode`] for what a test client
    /// refuses.
    ///
    /// ```
    /// use monobank_acquiring::{Client, Mode};
    ///
    /// assert_eq!(Client::new("token").mode(), Mode::Production);
    /// ```
    #[must_use]
    pub fn mode(&self) -> Mode {
        self.inner.settings.mode()
    }
}

/// Changes the defaults of a [`Client`]; made by [`Client::builder`].
///
/// Only [`build`](Self::build) can fail, for a base URL that is invalid or plain `http`
/// to another machine, or CMS names a header cannot carry.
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
    monobank_core::transport_builder_methods!(transport);

    settings_builder_methods!();

    /// Makes the client. Its HTTP client is built on the first call, or here with
    /// `configure_reqwest_0_13` (`reqwest-0_13` feature).
    ///
    /// # Errors
    ///
    /// - [`Error::InvalidRequest`](crate::Error::InvalidRequest) if the base URL is not an absolute `http` or `https`
    ///   URL, or has a user name, password, query or fragment; or if a CMS name or
    ///   version is empty (the name) or has characters a header cannot carry.
    /// - [`Error::InsecureUrl`](crate::Error::InsecureUrl) if the base URL is plain `http` to a host other than
    ///   this machine, without
    ///   [`allow_insecure_base_url`](Self::allow_insecure_base_url).
    /// - [`Error::InvalidRequest`](crate::Error::InvalidRequest) if the application name given to
    ///   [`user_agent`](Self::user_agent) is empty or has anything but visible ASCII and
    ///   spaces.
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
    use monobank_core::Error;

    use super::*;

    #[test]
    fn cms_values_are_checked_by_build() {
        assert!(Client::builder("t").cms("Woo", "8.9").build().is_ok());
        assert!(Client::builder("t").cms("Woo", "").build().is_ok());
        for (name, version) in [("", "1"), (" ", "1"), ("a\nb", "1"), ("a", "1\r\n")] {
            let err = Client::builder("t").cms(name, version).build().unwrap_err();
            assert!(
                matches!(err, Error::InvalidRequest(_)),
                "{name:?} {version:?}"
            );
        }
    }

    #[test]
    fn debug_hides_the_token() {
        let client = Client::new("secret-token-123");
        let debug = format!("{client:?}");
        assert!(!debug.contains("secret-token-123"), "{debug}");
        let builder = Client::builder("secret-token-123");
        assert!(!format!("{builder:?}").contains("secret-token-123"));
    }
}
