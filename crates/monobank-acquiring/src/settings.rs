//! What a client adds to the pure calls from its own settings: the test-mode refusals
//! and the CMS headers. Both clients refuse through the same checks (each guarded
//! endpoint names one with `#[guard(..)]`, run before the endpoint's own argument
//! checks) and send every call through [`Settings::prepare`], so they refuse the same
//! calls and send the same headers.
//!
//! A pure call ([`crate::calls`]) has no client, so it has neither.

use core::fmt;

use monobank_core::{ApiRequest, Call, Error, InvalidRequest, Method, Result};

use crate::mode::{Mode, RECEIPT, SPLIT, refuse};
use crate::order::MerchantPaymInfo;
use crate::prelude::*;

/// The CMS headers, the mode and the split opt-out of one client.
#[derive(Clone)]
pub(crate) struct Settings {
    /// `X-Cms` and `X-Cms-Version` (`None` when the version is empty), checked by
    /// [`Settings::new`].
    cms: Option<(String, Option<String>)>,
    mode: Mode,
    /// Whether a test client may send the split calls it would otherwise refuse.
    split_on_test_token: bool,
}

impl fmt::Debug for Settings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Settings")
            .field("cms", &self.cms.is_some())
            .field("mode", &self.mode)
            .field("split_on_test_token", &self.split_on_test_token)
            .finish()
    }
}

impl Settings {
    /// The settings of [`Client::new`](crate::Client::new): production, no CMS headers.
    pub(crate) const fn production() -> Self {
        Self {
            cms: None,
            mode: Mode::Production,
            split_on_test_token: false,
        }
    }

    /// The settings a builder collected.
    ///
    /// # Errors
    ///
    /// [`Error::InvalidRequest`] for a CMS name that is empty, or a name or version with
    /// characters a header cannot carry.
    pub(crate) fn new(
        cms: Option<(String, String)>,
        mode: Mode,
        split_on_test_token: bool,
    ) -> Result<Self> {
        let cms = match cms {
            None => None,
            Some((name, version)) => Some(cms_headers(name, version)?),
        };
        Ok(Self {
            cms,
            mode,
            split_on_test_token,
        })
    }

    pub(crate) fn mode(&self) -> Mode {
        self.mode
    }

    /// Refuses `method`, a call that uses split payments, on a client that is not
    /// production (so a mode added later is guarded until it says otherwise) and did not
    /// opt out with `allow_split_on_test_token`.
    pub(crate) fn guard_split(&self, method: &'static str) -> Result<()> {
        if !matches!(self.mode, Mode::Production) && !self.split_on_test_token {
            Err(refuse(method, &SPLIT))
        } else {
            Ok(())
        }
    }

    /// As [`guard_split`](Self::guard_split), for a call that uses split payments only
    /// when a line of the basket names a receiver. A blank id counts: it is sent.
    pub(crate) fn guard_split_lines(
        &self,
        method: &'static str,
        info: Option<&MerchantPaymInfo>,
    ) -> Result<()> {
        let splits = info.is_some_and(|info| {
            info.basket_order
                .iter()
                .any(|line| line.split_receiver_id.is_some())
        });
        if splits {
            self.guard_split(method)
        } else {
            Ok(())
        }
    }

    /// Refuses `method`, a receipt call, on a client that is not production. No opt-out.
    pub(crate) fn guard_receipt(&self, method: &'static str) -> Result<()> {
        if matches!(self.mode, Mode::Production) {
            Ok(())
        } else {
            Err(refuse(method, &RECEIPT))
        }
    }

    /// Adds the CMS headers to a call whose spec lists them (the calls that create a
    /// payment).
    ///
    /// # Errors
    ///
    /// None yet; a `Result` so a later setting can refuse a call here.
    pub(crate) fn prepare<T>(&self, call: Call<T>) -> Result<Call<T>> {
        let request = call.request();
        match &self.cms {
            Some((name, version)) if takes_cms(request) => Ok(call.map_request(|request| {
                let request = request.header("x-cms", name.clone());
                match version {
                    Some(version) => request.header("x-cms-version", version.clone()),
                    None => request,
                }
            })),
            _ => Ok(call),
        }
    }
}

/// The calls whose spec lists `X-Cms` and `X-Cms-Version`.
fn takes_cms(request: &ApiRequest) -> bool {
    *request.method() == Method::POST
        && [
            crate::invoice::CREATE,
            crate::invoice::PAYMENT_DIRECT,
            crate::invoice::SYNC_PAYMENT,
            crate::wallet::PAYMENT,
        ]
        .contains(&request.route())
}

fn cms_headers(name: String, version: String) -> Result<(String, Option<String>)> {
    if name.trim().is_empty() {
        return Err(InvalidRequest::new("the CMS name is empty").into());
    }
    let check = |text: &str, what: &'static str| -> Result<()> {
        http::HeaderValue::from_str(text)
            .map(|_| ())
            .map_err(|_| -> Error { InvalidRequest::new(what).into() })
    };
    check(&name, "the CMS name has characters not allowed in a header")?;
    if version.is_empty() {
        return Ok((name, None));
    }
    check(
        &version,
        "the CMS version has characters not allowed in a header",
    )?;
    Ok((name, Some(version)))
}

/// The builder methods for the settings, the same on both clients' builders. The
/// builder has the fields `cms`, `mode` and `split_on_test_token`.
macro_rules! settings_builder_methods {
    () => {
        /// Sends `X-Cms: <name>` and `X-Cms-Version: <version>` with the calls whose
        /// spec lists them (`create_invoice`, `payment_direct`, `wallet_payment`,
        /// `sync_payment`). The bank asks for them when you build a payment module for
        /// a CMS (`WooCommerce`, `OpenCart`, ...). An empty version is not sent. The
        /// pure calls ([`calls`](crate::calls)) do not have them: add them to the
        /// request yourself.
        #[doc(alias = "X-Cms")]
        #[doc(alias = "X-Cms-Version")]
        pub fn cms(
            mut self,
            name: impl ::core::convert::Into<String>,
            version: impl ::core::convert::Into<String>,
        ) -> Self {
            self.cms = Some((name.into(), version.into()));
            self
        }

        /// Declares what kind of token this is: [`Mode::Test`](crate::Mode::Test) for a
        /// test token from <https://api.monobank.ua/>. The default is
        /// [`Mode::Production`](crate::Mode::Production).
        ///
        /// Nothing changes on the wire: the bank tells a test payment from a real one by
        /// the token alone, and the SDK cannot check your declaration. A test client
        /// refuses, before sending, the split calls and the receipt calls, with
        /// [`Error::InvalidRequest`](crate::Error::InvalidRequest); see
        /// [`Mode`](crate::Mode) for the list and the reasons. A production token
        /// declared `Test` still moves real money.
        pub fn mode(mut self, mode: crate::Mode) -> Self {
            self.mode = mode;
            self
        }

        /// Lets a [`Mode::Test`](crate::Mode::Test) client send the split calls it
        /// refuses otherwise (`split_receivers`, `split_receiver`, and an invoice or
        /// payment whose basket has a split receiver).
        ///
        /// Split mode cannot be switched off on a test token: after one split invoice,
        /// or one call of `split-receiver/list`, every later invoice needs
        /// `basketOrder`, and a new test token does not reset it (reported in
        /// monobank's developer chat; the bank documents nothing). Use this only with a
        /// test token you can spare. It does not allow `receipt` or `send_receipt`, and
        /// it changes nothing on a [`Mode::Production`](crate::Mode::Production)
        /// client, which refuses nothing. The order of the builder calls does not
        /// matter.
        pub fn allow_split_on_test_token(mut self) -> Self {
            self.split_on_test_token = true;
            self
        }
    };
}
pub(crate) use settings_builder_methods;

#[cfg(test)]
mod tests {
    use monobank_core::ApiRequest;

    use super::*;

    fn post(route: &'static str, body: &serde_json::Value) -> Call<serde_json::Value> {
        ApiRequest::post(route).json(body).unwrap().into()
    }

    #[test]
    fn cms_values_are_checked() {
        let cms =
            |n: &str, v: &str| Settings::new(Some((n.into(), v.into())), Mode::Production, false);
        assert!(cms("Woo", "8.9").is_ok());
        assert!(cms("Woo", "").is_ok());
        for (name, version) in [("", "1"), (" ", "1"), ("a\nb", "1"), ("a", "1\r\n")] {
            let err = cms(name, version).unwrap_err();
            assert!(
                matches!(err, Error::InvalidRequest(_)),
                "{name:?} {version:?}"
            );
        }
    }

    #[test]
    fn cms_headers_go_only_on_the_payment_calls() {
        let settings =
            Settings::new(Some(("Woo".into(), "8.9".into())), Mode::Production, false).unwrap();
        let body = serde_json::json!({});
        for route in [
            crate::invoice::CREATE,
            crate::invoice::PAYMENT_DIRECT,
            crate::invoice::SYNC_PAYMENT,
            crate::wallet::PAYMENT,
        ] {
            let call = settings.prepare(post(route, &body)).unwrap();
            let headers = call.request().headers();
            assert_eq!(headers.get_str("x-cms"), Some("Woo"), "{route}");
            assert_eq!(headers.get_str("x-cms-version"), Some("8.9"), "{route}");
        }
        let call = settings
            .prepare(post("/api/merchant/invoice/cancel", &body))
            .unwrap();
        assert_eq!(call.request().headers().get_str("x-cms"), None);
        let no_version =
            Settings::new(Some(("Woo".into(), String::new())), Mode::Production, false).unwrap();
        let call = no_version
            .prepare(post(crate::invoice::CREATE, &body))
            .unwrap();
        assert_eq!(call.request().headers().get_str("x-cms-version"), None);
    }

    fn info(receiver: Option<&str>) -> MerchantPaymInfo {
        let line = crate::order::BasketItem::new("a", crate::common::Decimal::from(1), 100, "a-1");
        let line = match receiver {
            Some(id) => line.split_receiver(crate::common::SplitReceiverId::new(id)),
            None => line,
        };
        MerchantPaymInfo::new().basket_item(line)
    }

    #[test]
    fn the_basket_decides_whether_a_payment_splits() {
        let test = Settings::new(None, Mode::Test, false).unwrap();
        let split = info(Some("r"));
        // A blank id is sent, so it splits.
        let blank = info(Some(""));
        let plain = info(None);
        assert!(test.guard_split_lines("m", Some(&split)).is_err());
        assert!(test.guard_split_lines("m", Some(&blank)).is_err());
        assert!(test.guard_split_lines("m", Some(&plain)).is_ok());
        assert!(test.guard_split_lines("m", None).is_ok());
        let allowed = Settings::new(None, Mode::Test, true).unwrap();
        assert!(allowed.guard_split_lines("m", Some(&split)).is_ok());
        assert!(allowed.guard_split("m").is_ok());
        let production = Settings::production();
        assert!(production.guard_split_lines("m", Some(&split)).is_ok());
        assert!(production.guard_receipt("m").is_ok());
    }

    #[test]
    fn a_refusal_names_the_method_and_receipts_have_no_opt_out() {
        let allowed = Settings::new(None, Mode::Test, true).unwrap();
        let err = allowed.guard_receipt("send_receipt").unwrap_err();
        assert!(matches!(err, Error::InvalidRequest(_)));
        assert!(err.to_string().contains("send_receipt refused"), "{err}");
        let strict = Settings::new(None, Mode::Test, false).unwrap();
        let err = strict
            .guard_split("split_receivers")
            .unwrap_err()
            .to_string();
        assert!(err.contains("split_receivers refused"), "{err}");
    }
}
