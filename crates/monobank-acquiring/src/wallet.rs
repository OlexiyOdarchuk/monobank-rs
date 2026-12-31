//! Saved cards (tokenization): list a buyer's cards, delete one, charge one; and
//! payments with an Apple Pay or Google Pay token.
//!
//! A card is saved by an invoice or payment with
//! [`SaveCardData`](crate::SaveCardData); its token then comes in
//! [`WalletData`](crate::invoice::WalletData).

use core::fmt;

use monobank_core::{ApiRequest, Secret};
use monobank_types::{Currency, Money};
use serde::{Deserialize, Serialize};

use crate::answer;
#[cfg(feature = "blocking")]
use crate::blocking;
#[cfg(feature = "tokio")]
use crate::client::Client;
use crate::common::empty;
use crate::common::{CardToken, InitiationKind, MaskedPan, PaymentType, WalletId};
use crate::common::{
    check_return_url, check_url, require_currency, require_id, require_no_verification,
    require_positive,
};
use crate::invoice::{MAY_BE_CHARGED, PaymentResult};
use crate::order::MerchantPaymInfo;
use crate::prelude::*;
use crate::redact::origin_opt;

const WALLET: &str = "/api/merchant/wallet";
const CARD: &str = "/api/merchant/wallet/card";
pub(crate) const PAYMENT: &str = "/api/merchant/wallet/payment";

/// A saved card in a wallet, from [`Client::wallet`].
///
/// `Debug` hides the token and the card mask. `Serialize` writes the token in clear, on
/// purpose, so you can store it to charge the card later; treat that JSON as a
/// credential.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
#[doc(alias = "WalletItem")]
pub struct WalletCard {
    /// The card's token (`cardToken`).
    #[serde(deserialize_with = "crate::answer::card_token")]
    pub card_token: CardToken,
    /// The masked card number (`maskedPan`).
    #[serde(deserialize_with = "crate::answer::not_blank")]
    pub masked_pan: MaskedPan,
    /// The country of the card's bank, ISO 3166-1 numeric (`country`, `"804"`).
    #[serde(
        default,
        deserialize_with = "crate::answer::text",
        skip_serializing_if = "Option::is_none"
    )]
    pub country: Option<String>,
}

#[derive(Deserialize)]
pub(crate) struct WalletBody {
    #[serde(deserialize_with = "crate::answer::null_as_default")]
    wallet: Vec<WalletCard>,
}

/// What [`Client::wallet_payment`] charges: a saved card, or a token from Apple Pay or
/// Google Pay.
///
/// `Debug` hides all three.
#[derive(Clone)]
#[non_exhaustive]
pub enum WalletPaymentSource {
    /// A saved card (`cardToken`).
    Card(CardToken),
    /// The payment token Google Pay returned (`gToken`), as the JSON text Google gave
    /// (`paymentData.paymentMethodData.tokenizationData.token`). The bank does not
    /// accept Google's test tokens: it answers `EXTERNAL_ERROR`.
    GooglePay(Secret),
    /// The encrypted payment data Apple Pay returned (`aToken`), as JSON text.
    ApplePay(Secret),
}

impl fmt::Debug for WalletPaymentSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Card(_) => "Card(***)",
            Self::GooglePay(_) => "GooglePay(***)",
            Self::ApplePay(_) => "ApplePay(***)",
        })
    }
}

/// A charge of a saved card or of an Apple Pay or Google Pay token: what
/// [`Client::wallet_payment`] sends.
///
/// ```
/// use monobank_acquiring::wallet::{WalletPaymentRequest, WalletPaymentSource};
/// use monobank_acquiring::{CardToken, Currency, InitiationKind, Money};
///
/// let request = WalletPaymentRequest::new(
///     WalletPaymentSource::Card(CardToken::new("67XZtXdR4NpKU3")),
///     Money::new(99_00, Currency::UAH),
///     InitiationKind::Merchant,
/// )
/// .webhook_url("https://shop.example/webhooks/monobank/acquiring/secret-from-config");
/// # let _ = request;
/// ```
///
/// `Debug` hides the card token, shows only the origin of each URL, and the order data
/// as [`MerchantPaymInfo`]'s `Debug` does.
#[derive(Clone)]
#[must_use]
#[doc(alias = "MerchantWalletPaymentRequest")]
pub struct WalletPaymentRequest {
    source: WalletPaymentSource,
    amount: Money,
    initiation_kind: InitiationKind,
    merchant_paym_info: Option<MerchantPaymInfo>,
    redirect_url: Option<String>,
    webhook_url: Option<String>,
    payment_type: Option<PaymentType>,
}

impl fmt::Debug for WalletPaymentRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WalletPaymentRequest")
            .field("source", &self.source)
            .field("amount", &self.amount)
            .field("initiation_kind", &self.initiation_kind)
            .field("merchant_paym_info", &self.merchant_paym_info)
            .field("redirect_url", &origin_opt(self.redirect_url.as_ref()))
            .field("webhook_url", &origin_opt(self.webhook_url.as_ref()))
            .field("payment_type", &self.payment_type)
            .finish()
    }
}

impl WalletPaymentRequest {
    /// Charges `amount` (`amount`, `ccy`) from `source`, started by `kind`
    /// (`initiationKind`).
    pub fn new(source: WalletPaymentSource, amount: Money, kind: InitiationKind) -> Self {
        Self {
            source,
            amount,
            initiation_kind: kind,
            merchant_paym_info: None,
            redirect_url: None,
            webhook_url: None,
            payment_type: None,
        }
    }

    /// The order behind the payment (`merchantPaymInfo`).
    pub fn merchant_paym_info(mut self, info: MerchantPaymInfo) -> Self {
        self.merchant_paym_info = Some(info);
        self
    }

    /// Where the buyer goes after 3-D Secure (`redirectUrl`).
    ///
    /// Written as `scheme://host/path`: `https://shop.ua/paid`, or your app's own
    /// `myshop://paid`. Without the `//`, or with a space, it is refused before sending.
    pub fn redirect_url(mut self, url: impl Into<String>) -> Self {
        self.redirect_url = Some(url.into());
        self
    }

    /// Where the bank posts the invoice at each change (`webHookUrl`).
    pub fn webhook_url(mut self, url: impl Into<String>) -> Self {
        self.webhook_url = Some(url.into());
        self
    }

    /// Debit (the default) or hold (`paymentType`).
    /// [`wallet_payment`](Client::wallet_payment) refuses
    /// [`PaymentType::Verification`].
    pub fn payment_type(mut self, payment_type: PaymentType) -> Self {
        self.payment_type = Some(payment_type);
        self
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct WalletPaymentBody<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    card_token: Option<&'a CardToken>,
    #[serde(
        rename = "gToken",
        serialize_with = "crate::common::expose_opt",
        skip_serializing_if = "Option::is_none"
    )]
    g_token: Option<&'a Secret>,
    #[serde(
        rename = "aToken",
        serialize_with = "crate::common::expose_opt",
        skip_serializing_if = "Option::is_none"
    )]
    a_token: Option<&'a Secret>,
    amount: i64,
    ccy: Currency,
    initiation_kind: &'a InitiationKind,
    #[serde(skip_serializing_if = "Option::is_none")]
    merchant_paym_info: Option<&'a MerchantPaymInfo>,
    #[serde(skip_serializing_if = "Option::is_none")]
    redirect_url: Option<&'a str>,
    #[serde(rename = "webHookUrl", skip_serializing_if = "Option::is_none")]
    webhook_url: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    payment_type: Option<&'a PaymentType>,
}

monobank_core::endpoints! {
    pub(crate) mod calls;
    #[cfg(feature = "tokio")]
    impl Client via send;
    impl blocking::Client via send;
    /// The saved cards in a buyer's wallet.
    ///
    /// `GET /api/merchant/wallet?walletId=...`.
    /// [Official docs](https://monobank.ua/api-docs/acquiring/extras/tokens/get--api--merchant--wallet).
    ///
    /// The spec does not require `walletId`, nor say what the bank answers without
    /// it: an empty `wallet` is left out of the query. Retried after a temporary
    /// failure (it only reads). The wallet id goes in the query string, which the SDK
    /// never writes to logs or errors.
    ///
    /// # Errors
    ///
    /// - [`Error::Api`](crate::Error::Api): 400 `BAD_REQUEST`; 403 `FORBIDDEN`; 429
    ///   `TMR`; 500 `INTERNAL_ERROR`.
    /// - [`Error::Transport`](crate::Error::Transport),
    ///   [`Error::Decode`](crate::Error::Decode),
    ///   [`Error::ResponseTooLarge`](crate::Error::ResponseTooLarge).
    #[doc(alias = "/api/merchant/wallet")]
    pub fn wallet(&self, wallet: &WalletId) -> Vec<WalletCard> {
        let id = wallet.as_str();
        let api = ApiRequest::get(WALLET).query_opt("walletId", (!id.is_empty()).then_some(id));
        answer::json(api).map(|body: WalletBody| body.wallet)
    }

    /// Deletes a saved card.
    ///
    /// `DELETE /api/merchant/wallet/card?cardToken=...`.
    /// [Official docs](https://monobank.ua/api-docs/acquiring/extras/tokens/delete--api--merchant--wallet--card).
    ///
    /// Sent once. The token goes in the query string, which the SDK never writes to logs
    /// or errors.
    ///
    /// # Unknown outcome
    ///
    /// After [`Error::Transport`](crate::Error::Transport),
    /// [`Error::ResponseTooLarge`](crate::Error::ResponseTooLarge), or
    /// [`Error::Api`](crate::Error::Api) with a 3xx, 408, a 5xx or a 200 (an `errCode` in it),
    /// the card may be deleted: list the wallet ([`wallet`](Client::wallet)) to see whether it
    /// is gone.
    ///
    /// # Errors
    ///
    /// - [`Error::Api`](crate::Error::Api): 400 `BAD_REQUEST` (the token is wrong or
    ///   unknown); 403 `FORBIDDEN`; 429 `TMR`; 500 `INTERNAL_ERROR`.
    /// - [`Error::InvalidRequest`](crate::Error::InvalidRequest): `card` is blank;
    ///   nothing was sent.
    /// - [`Error::Transport`](crate::Error::Transport),
    ///   [`Error::ResponseTooLarge`](crate::Error::ResponseTooLarge).
    #[doc(alias = "/api/merchant/wallet/card")]
    pub fn delete_card(&self, card: &CardToken) -> () {
        require_id(card.expose_secret(), "the card token is empty")?;
        let api = ApiRequest::delete(CARD).query("cardToken", card.expose_secret());
        empty(
            api,
            "the card may be deleted: read the wallet before you repeat the call",
        )
    }

    /// Charges a saved card, or an Apple Pay or Google Pay token.
    ///
    /// `POST /api/merchant/wallet/payment`.
    /// [Official docs](https://monobank.ua/api-docs/acquiring/extras/tokens/post--api--merchant--wallet--payment).
    ///
    /// If the answer has a [`tds_url`](PaymentResult::tds_url), send the buyer there.
    /// Sends the CMS headers if the client has them. Not retried: a repeat could charge
    /// twice.
    ///
    /// A client in [`Mode::Test`](crate::Mode::Test) refuses this call when a line of
    /// the basket has a split receiver, unless it opted out with
    /// [`allow_split_on_test_token`](crate::ClientBuilder::allow_split_on_test_token);
    /// see [`Mode`](crate::Mode).
    ///
    /// # Unknown outcome
    ///
    /// After [`Error::Transport`](crate::Error::Transport),
    /// [`Error::Decode`](crate::Error::Decode),
    /// [`Error::ResponseTooLarge`](crate::Error::ResponseTooLarge), or
    /// [`Error::Api`](crate::Error::Api) with a 3xx, 408, a 5xx or a 200 (an `errCode` in it),
    /// the card may have been charged: do not call it again. Look for the attempt by its
    /// `reference` in the [`statement`](Client::statement), and charge again only when it is
    /// known to have failed. An id in the error
    /// ([`DecodeError::id`](crate::DecodeError::id), [`ApiError::id`](crate::ApiError::id))
    /// names the invoice to read instead. The guide has [the whole
    /// rule](https://monobank.ishawyha.dev/rust/en/guides/acquiring/accept-payment/#5-a-new-attempt).
    ///
    /// # Errors
    ///
    /// - [`Error::Api`](crate::Error::Api): 400 `BAD_REQUEST`, `TOKEN_NOT_FOUND`,
    ///   `INVALID_MERCHANT_PAYM_INFO` (the order data is wrong), `EXTERNAL_ERROR`
    ///   (Google Pay could not be decrypted); 403 `FORBIDDEN`; 429 `TMR`; 500
    ///   `INTERNAL_ERROR`.
    /// - [`Error::InvalidRequest`](crate::Error::InvalidRequest): the token is blank,
    ///   the amount is 0 or less, the currency is 0, the payment type is `verification` (the bank takes
    ///   `debit` and `hold` here), order data against the spec v2412, a wrong basket line or
    ///   address (as for [`create_invoice`](Self::create_invoice)), or the client is in
    ///   test mode and the basket has a split receiver; nothing was sent.
    /// - [`Error::Transport`](crate::Error::Transport): no answer; the card may have
    ///   been charged.
    /// - [`Error::Decode`](crate::Error::Decode),
    ///   [`Error::ResponseTooLarge`](crate::Error::ResponseTooLarge): the bank answered
    ///   with a success status, but not with an `invoiceId` and a `status`; the
    ///   money may have moved.
    #[guard(guard_split_lines("wallet_payment", request.merchant_paym_info.as_ref()))]
    #[doc(alias = "/api/merchant/wallet/payment")]
    pub fn wallet_payment(&self, request: &WalletPaymentRequest) -> PaymentResult {
        // Before the amount: a verification has none, and the type is what is wrong.
        require_no_verification(request.payment_type.as_ref())?;
        require_positive(request.amount.minor(), "the amount must be positive")?;
        require_currency(request.amount.currency())?;
        if let Some(info) = &request.merchant_paym_info {
            info.check()?;
        }
        check_return_url(request.redirect_url.as_deref(), "redirectUrl")?;
        check_url(request.webhook_url.as_deref(), "webHookUrl")?;
        let (mut card_token, mut g_token, mut a_token) = (None, None, None);
        match &request.source {
            WalletPaymentSource::Card(token) => {
                require_id(token.expose_secret(), "the card token is empty")?;
                card_token = Some(token);
            }
            WalletPaymentSource::GooglePay(token) => {
                require_id(token.expose_secret(), "the Google Pay token is empty")?;
                g_token = Some(token);
            }
            WalletPaymentSource::ApplePay(token) => {
                require_id(token.expose_secret(), "the Apple Pay token is empty")?;
                a_token = Some(token);
            }
        }
        let body = WalletPaymentBody {
            card_token,
            g_token,
            a_token,
            amount: request.amount.minor(),
            ccy: request.amount.currency(),
            initiation_kind: &request.initiation_kind,
            merchant_paym_info: request.merchant_paym_info.as_ref(),
            redirect_url: request.redirect_url.as_deref(),
            webhook_url: request.webhook_url.as_deref(),
            payment_type: request.payment_type.as_ref(),
        };
        answer::of_payment(ApiRequest::post(PAYMENT).json(&body)?, MAY_BE_CHARGED)
    }
}
