//! The acquiring client and how its calls are sent.

use std::fmt;
use std::sync::Arc;

use http::header::{HeaderName, HeaderValue};
use monobank_core::{
    ApiRequest, Error, InvalidRequest, Result, Secret, TokenAuth, Transport, TransportBuilder,
};
use serde::de::DeserializeOwned;

/// Where the acquiring API lives (`servers` of the spec).
pub(crate) const API_BASE_URL: &str = "https://api.monobank.ua";

const X_CMS: HeaderName = HeaderName::from_static("x-cms");
const X_CMS_VERSION: HeaderName = HeaderName::from_static("x-cms-version");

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
/// 2026-12-17). Try split payments on a test token you can spare.
///
/// `new` never fails and does no I/O; `builder` changes the defaults (see
/// [`ClientBuilder`]). Cheap to clone: clones share the connection pool and the rate
/// limiter. The calls are grouped by the bank's sections: invoices and holds, merchant
/// data and statements, QR cash desks, saved cards, subscriptions, monopay keys, split
/// receivers, terminals in a smartphone (T2P) and POS refunds; the [crate docs](crate)
/// list them.
///
/// ```no_run
/// use monobank_acquiring::Client;
///
/// # async fn run() -> monobank_acquiring::Result<()> {
/// let client = Client::new(std::env::var("MONO_ACQUIRING_TOKEN").unwrap_or_default());
/// let me = client.merchant_details().await?;
/// println!("{} ({})", me.merchant_name, me.merchant_id);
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
    cms: Option<(HeaderValue, Option<HeaderValue>)>,
}

impl fmt::Debug for Client {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // The token is a `Secret` inside `TokenAuth` and prints as `***`.
        f.debug_struct("Client")
            .field("transport", &self.inner.transport)
            .field("auth", &self.inner.auth)
            .field("cms", &self.inner.cms.is_some())
            .finish()
    }
}

impl Client {
    /// A client with the defaults: `https://api.monobank.ua`, the SDK's own HTTP client
    /// (built on the first call), [`RetryPolicy::default`](crate::RetryPolicy::default),
    /// no rate limiter.
    ///
    /// A token a header cannot carry (an empty one, one with a line break) is not
    /// refused here: each call returns [`Error::InvalidRequest`] and sends nothing.
    #[must_use]
    pub fn new(token: impl Into<Secret>) -> Self {
        Self {
            inner: Arc::new(Inner {
                transport: Transport::new(API_BASE_URL),
                auth: TokenAuth::new(token.into()),
                cms: None,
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
        }
    }

    /// Sends `request` and decodes the answer.
    pub(crate) async fn send<T: DeserializeOwned>(&self, request: ApiRequest) -> Result<T> {
        let inner = &*self.inner;
        Ok(inner.transport.execute(request, &inner.auth).await?.body)
    }

    /// Sends `request` and ignores the body of a success: the calls whose answer the
    /// spec documents as empty.
    pub(crate) async fn send_empty(&self, request: ApiRequest) -> Result<()> {
        let inner = &*self.inner;
        inner.transport.execute_bytes(request, &inner.auth).await?;
        Ok(())
    }

    /// Adds `X-Cms` and `X-Cms-Version`, if the client has them, to a call whose spec
    /// lists them: the ones that create a payment.
    pub(crate) fn with_cms(&self, mut request: ApiRequest) -> ApiRequest {
        if let Some((name, version)) = &self.inner.cms {
            request = request.header(X_CMS, name.clone());
            if let Some(version) = version {
                request = request.header(X_CMS_VERSION, version.clone());
            }
        }
        request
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
}

impl ClientBuilder {
    monobank_core::transport_builder_methods!(transport);

    /// Sends `X-Cms: <name>` and `X-Cms-Version: <version>` with the calls whose spec
    /// lists them ([`create_invoice`](Client::create_invoice),
    /// [`payment_direct`](Client::payment_direct),
    /// [`wallet_payment`](Client::wallet_payment),
    /// [`sync_payment`](Client::sync_payment)). The bank asks for them when you build a
    /// payment module for a CMS (`WooCommerce`, `OpenCart`, ...). An empty version is not
    /// sent.
    #[doc(alias = "X-Cms")]
    #[doc(alias = "X-Cms-Version")]
    pub fn cms(mut self, name: impl Into<String>, version: impl Into<String>) -> Self {
        self.cms = Some((name.into(), version.into()));
        self
    }

    /// Makes the client. Its HTTP client is built on the first call, or here with
    /// `configure_reqwest_0_13` (`reqwest-0_13` feature).
    ///
    /// # Errors
    ///
    /// - [`Error::InvalidRequest`] if the base URL is not an absolute `http` or `https`
    ///   URL, or has a user name, password, query or fragment; or if a CMS name or
    ///   version is empty (the name) or has characters a header cannot carry.
    /// - [`Error::InsecureUrl`] if the base URL is plain `http` to a host other than
    ///   this machine, without
    ///   [`allow_insecure_base_url`](Self::allow_insecure_base_url).
    pub fn build(self) -> Result<Client> {
        let cms = match self.cms {
            None => None,
            Some((name, version)) => Some(cms_headers(&name, &version)?),
        };
        Ok(Client {
            inner: Arc::new(Inner {
                transport: self.transport.build()?,
                auth: TokenAuth::new(self.token),
                cms,
            }),
        })
    }
}

fn cms_headers(name: &str, version: &str) -> Result<(HeaderValue, Option<HeaderValue>)> {
    if name.trim().is_empty() {
        return Err(InvalidRequest::new("the CMS name is empty").into());
    }
    let value = |text: &str, what: &'static str| {
        HeaderValue::from_str(text).map_err(|_| -> Error { InvalidRequest::new(what).into() })
    };
    let name = value(name, "the CMS name has characters not allowed in a header")?;
    let version = if version.is_empty() {
        None
    } else {
        Some(value(
            version,
            "the CMS version has characters not allowed in a header",
        )?)
    };
    Ok((name, version))
}

/// Refuses an id that is empty or blank before anything is sent: in a query string the
/// transport would send it as is, and the bank would answer a vague 400.
pub(crate) fn require_id(value: &str, what: &'static str) -> Result<()> {
    if value.trim().is_empty() {
        Err(InvalidRequest::new(what).into())
    } else {
        Ok(())
    }
}

/// Refuses an amount that is not positive: the bank's endpoints that take one move that
/// much money, and zero or less is a bug of the caller, not a request.
pub(crate) fn require_positive(amount: i64, what: &'static str) -> Result<()> {
    if amount > 0 {
        Ok(())
    } else {
        Err(InvalidRequest::new(what).into())
    }
}

#[cfg(test)]
mod tests {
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

    #[test]
    fn checks() {
        assert!(require_id("a", "x").is_ok());
        assert!(require_id(" ", "x").is_err());
        assert!(require_positive(1, "x").is_ok());
        assert!(require_positive(0, "x").is_err());
        assert!(require_positive(-1, "x").is_err());
    }
}
