//! Invoices and holds: create, read, refund, capture, cancel; payments with card data;
//! receipts and fiscal checks.
//!
//! The usual flow: [`Client::create_invoice`] gives a payment page; the buyer pays
//! there; the bank sends a webhook to `webHookUrl` with the body of
//! [`Client::invoice_status`] at each change. A paid invoice is refunded with
//! [`Client::cancel_invoice`]; a hold is captured with [`Client::finalize_invoice`]; an
//! unpaid one is closed with [`Client::remove_invoice`].

use core::time::Duration;

use jiff::Timestamp;
use monobank_core::{ApiRequest, InvalidRequest, Result, RetryClass, Secret};
use monobank_types::{Currency, Money};
use serde::{Deserialize, Serialize};

use crate::answer;
use crate::basket::check_items;
#[cfg(feature = "blocking")]
use crate::blocking;
#[cfg(feature = "tokio")]
use crate::client::Client;
use crate::common::empty;
use crate::common::{
    CardToken, Decimal, Email, InitiationKind, InvoiceId, MaskedPan, PaymentType, Rrn,
    SaveCardData, SplitReceiverId, SubmerchantCode, WalletId,
};
use crate::common::{
    check_return_url, check_url, require_currency, require_id, require_no_verification,
    require_positive,
};
use crate::prelude::*;
// Deprecated, but the SDK still sends and reads tips while the bank takes them.
#[allow(deprecated)]
use crate::common::EmployeeId;
use crate::order::{FiscalItem, MerchantPaymInfo};
use crate::qr::QrId;
use crate::redact::{Len, PanMask, Redacted, UrlOrigin, origin_opt, redact_opt};
use crate::webhook::BodyDigest;

pub(crate) const CREATE: &str = "/api/merchant/invoice/create";
const STATUS: &str = "/api/merchant/invoice/status";
const CANCEL: &str = "/api/merchant/invoice/cancel";
const FINALIZE: &str = "/api/merchant/invoice/finalize";
const REMOVE: &str = "/api/merchant/invoice/remove";
pub(crate) const PAYMENT_DIRECT: &str = "/api/merchant/invoice/payment-direct";
pub(crate) const SYNC_PAYMENT: &str = "/api/merchant/invoice/sync-payment";
pub(crate) const RECEIPT: &str = "/api/merchant/invoice/receipt";
const FISCAL_CHECKS: &str = "/api/merchant/invoice/fiscal-checks";

/// What the errors of the calls that move money say when their outcome is unknown.
const MAY_BE_CREATED: &str = "the invoice may exist: make a new one only if this one had no qr_id";
const MAY_BE_REFUNDED: &str = "the refund may have been accepted: look for its ext_ref in the \
     invoice's cancel_list, and send no refund of this invoice until it is known";
const MAY_BE_CAPTURED: &str =
    "the hold may have been captured: read the invoice before you repeat it";
pub(crate) const MAY_BE_CHARGED: &str = "the card may have been charged: look for the payment by \
     its reference in the statement, and do not charge again until it is known";

monobank_core::string_enum! {
    /// Where an invoice is in its life (`status`).
    ///
    /// `created` → `processing` → `success` or `failure`; a hold stops at `hold` until
    /// it is captured or expires; a refunded payment becomes `reversed`. An invoice
    /// nobody paid becomes `expired`.
    ///
    /// The bank's docs for `invoice/create` promise a webhook with `expired` in two
    /// cases only: a hold not finalized in time (a `processing` webhook comes before it),
    /// and an invoice created with `saveCardData` whose term ended unpaid (the webhook may
    /// be up to 30 s late). For other unpaid invoices none is sent, and the docs for
    /// `payment-direct` and `wallet/payment` promise none: [`Client::invoice_status`] or
    /// [`Client::poll_invoice`] shows `expired` there.
    #[doc(alias = "status")]
    pub enum InvoiceStatus {
        /// Created; waiting for the buyer.
        Created = "created",
        /// The payment is being processed.
        Processing = "processing",
        /// The money is blocked on the card (a hold), waiting for
        /// [`Client::finalize_invoice`].
        Hold = "hold",
        /// Paid.
        Success = "success",
        /// The payment failed; see [`Invoice::failure_reason`] and [`Invoice::err_code`].
        Failure = "failure",
        /// The payment went back after it succeeded. The bank does not document whether a
        /// partial refund gives this status too: add up [`Invoice::cancel_list`].
        Reversed = "reversed",
        /// Not paid in time.
        Expired = "expired",
    }
}

impl InvoiceStatus {
    /// Whether the invoice can no longer change by itself: `success`, `failure`,
    /// `reversed` or `expired`. `created`, `processing` and `hold` still change, and so
    /// may a status this version does not know ([`Unknown`](Self::Unknown)), which is
    /// therefore not terminal.
    ///
    /// A `success` can still turn into `reversed` when you refund it.
    #[must_use]
    pub fn is_terminal(&self) -> bool {
        matches!(
            self,
            Self::Success | Self::Failure | Self::Reversed | Self::Expired
        )
    }
}

monobank_core::string_enum! {
    /// How the payment page is shown (`displayType`).
    #[doc(alias = "displayType")]
    pub enum DisplayType {
        /// A link for an iframe with the payment widget.
        Iframe = "iframe",
    }
}

/// A new invoice: what [`Client::create_invoice`] sends.
///
/// The amount and its currency are required; everything else is optional and set with
/// the methods below. The currency is always sent (`ccy`), so a hryvnia amount is not
/// taken for another currency's.
///
/// ```
/// use std::time::Duration;
///
/// use monobank_acquiring::invoice::InvoiceRequest;
/// use monobank_acquiring::order::MerchantPaymInfo;
/// use monobank_acquiring::{Currency, Money};
///
/// let request = InvoiceRequest::new(Money::new(42_00, Currency::UAH))
///     .merchant_paym_info(MerchantPaymInfo::new().reference("order-1042"))
///     .redirect_url("https://shop.example/orders/1042")
///     // A secret path segment (see `webhook`), here a stand-in.
///     .webhook_url("https://shop.example/webhooks/monobank/acquiring/secret-from-config")
///     .validity(Duration::from_secs(3600));
/// # let _ = request;
/// ```
///
/// `Debug` shows only the origin of each URL (`https://shop.example/***`), and the
/// order data as [`MerchantPaymInfo`]'s `Debug` does.
#[allow(deprecated)] // `tipsEmployeeId` is still sent while the bank takes it
#[derive(Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
#[must_use]
#[doc(alias = "InvoiceCreateRequest")]
pub struct InvoiceRequest {
    amount: i64,
    ccy: Currency,
    #[serde(skip_serializing_if = "Option::is_none")]
    merchant_paym_info: Option<MerchantPaymInfo>,
    #[serde(skip_serializing_if = "Option::is_none")]
    redirect_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    success_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    fail_url: Option<String>,
    #[serde(rename = "webHookUrl", skip_serializing_if = "Option::is_none")]
    webhook_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    validity: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    payment_type: Option<PaymentType>,
    #[serde(skip_serializing_if = "Option::is_none")]
    qr_id: Option<QrId>,
    #[serde(skip_serializing_if = "Option::is_none")]
    code: Option<SubmerchantCode>,
    #[serde(skip_serializing_if = "Option::is_none")]
    save_card_data: Option<SaveCardData>,
    #[serde(skip_serializing_if = "Option::is_none")]
    agent_fee_percent: Option<Decimal>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tips_employee_id: Option<EmployeeId>,
    #[serde(skip_serializing_if = "Option::is_none")]
    display_type: Option<DisplayType>,
    #[serde(skip_serializing_if = "core::ops::Not::not")]
    with_app_url: bool,
}

impl core::fmt::Debug for InvoiceRequest {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("InvoiceRequest")
            .field("amount", &self.amount)
            .field("ccy", &self.ccy)
            .field("merchant_paym_info", &self.merchant_paym_info)
            .field("redirect_url", &origin_opt(self.redirect_url.as_ref()))
            .field("success_url", &origin_opt(self.success_url.as_ref()))
            .field("fail_url", &origin_opt(self.fail_url.as_ref()))
            .field("webhook_url", &origin_opt(self.webhook_url.as_ref()))
            .field("validity", &self.validity)
            .field("payment_type", &self.payment_type)
            .field("qr_id", &self.qr_id)
            .field("code", &self.code)
            .field("save_card_data", &self.save_card_data)
            .field("agent_fee_percent", &self.agent_fee_percent)
            .field("tips_employee_id", &self.tips_employee_id)
            .field("display_type", &self.display_type)
            .field("with_app_url", &self.with_app_url)
            .finish()
    }
}

impl InvoiceRequest {
    /// An invoice for `amount` (`amount` in minor units and `ccy`).
    pub fn new(amount: Money) -> Self {
        Self {
            amount: amount.minor(),
            ccy: amount.currency(),
            merchant_paym_info: None,
            redirect_url: None,
            success_url: None,
            fail_url: None,
            webhook_url: None,
            validity: None,
            payment_type: None,
            qr_id: None,
            code: None,
            save_card_data: None,
            agent_fee_percent: None,
            tips_employee_id: None,
            display_type: None,
            with_app_url: false,
        }
    }

    /// The order behind the payment (`merchantPaymInfo`); required with a connected
    /// cash register (ПРРО).
    pub fn merchant_paym_info(mut self, info: MerchantPaymInfo) -> Self {
        self.merchant_paym_info = Some(info);
        self
    }

    /// Where the buyer's browser goes after the payment, success or not (`redirectUrl`).
    ///
    /// Written as `scheme://host/path`: `https://shop.ua/paid`, or your app's own
    /// `myshop://paid`. Without the `//`, or with a space, it is refused before sending.
    pub fn redirect_url(mut self, url: impl Into<String>) -> Self {
        self.redirect_url = Some(url.into());
        self
    }

    /// Where the buyer goes after a successful payment (`successUrl`). Off by default:
    /// monobank's support turns it on for a merchant.
    pub fn success_url(mut self, url: impl Into<String>) -> Self {
        self.success_url = Some(url.into());
        self
    }

    /// Where the buyer goes after a failed payment (`failUrl`). Off by default, like
    /// [`success_url`](Self::success_url).
    pub fn fail_url(mut self, url: impl Into<String>) -> Self {
        self.fail_url = Some(url.into());
        self
    }

    /// Where the bank posts the invoice at each change of status (`webHookUrl`): the
    /// body of [`Client::invoice_status`]. Webhooks may come out of order: the one with
    /// the later `modifiedDate` is the current one.
    #[doc(alias = "webHookUrl")]
    pub fn webhook_url(mut self, url: impl Into<String>) -> Self {
        self.webhook_url = Some(url.into());
        self
    }

    /// How long the invoice can be paid (`validity`, whole seconds; default 24 hours,
    /// at most 30 days: the bank cuts a longer one to 30 days).
    pub fn validity(mut self, validity: Duration) -> Self {
        self.validity = Some(validity.as_secs());
        self
    }

    /// Debit (the default), hold or card verification (`paymentType`). The amount must
    /// fit it: above 0 for debit and hold, 0 for verification; see
    /// [`Client::create_invoice`].
    ///
    /// [`PaymentType::Verification`] needs [`save_card`](Self::save_card) with
    /// `saveCard: true`; the SDK refuses it otherwise. The spec v2412 also says a hold
    /// works only in UAH (`ccy` 980); that one is left to the bank, which may extend it.
    pub fn payment_type(mut self, payment_type: PaymentType) -> Self {
        self.payment_type = Some(payment_type);
        self
    }

    /// Puts the amount on an existing QR cash desk (`qrId`). The portal says QR cash
    /// desks take `debit` only; the SDK leaves that to the bank, which may extend it.
    pub fn qr_id(mut self, qr: QrId) -> Self {
        self.qr_id = Some(qr);
        self
    }

    /// The submerchant's terminal to pay to (`code`); for the few merchants who were
    /// told they need it.
    pub fn submerchant(mut self, code: SubmerchantCode) -> Self {
        self.code = Some(code);
        self
    }

    /// Saves the card after the payment (`saveCardData`).
    pub fn save_card(mut self, data: SaveCardData) -> Self {
        self.save_card_data = Some(data);
        self
    }

    /// The agent's own fee in percent (`agentFeePercent`, `1.42`).
    pub fn agent_fee_percent(mut self, percent: Decimal) -> Self {
        self.agent_fee_percent = Some(percent);
        self
    }

    /// An employee who may get tips (`tipsEmployeeId`), from
    /// [`Client::employees`]. In the `ReDoc` spec `v2410` only; the portal no longer
    /// lists it.
    #[deprecated(
        since = "1.0.0",
        note = "gone from monobank's current acquiring docs (spec v2412 and the portal); \
                may stop working"
    )]
    #[allow(deprecated)] // it names the deprecated `EmployeeId`
    pub fn tips_employee(mut self, employee: EmployeeId) -> Self {
        self.tips_employee_id = Some(employee);
        self
    }

    /// How the payment page is shown (`displayType`).
    pub fn display_type(mut self, display: DisplayType) -> Self {
        self.display_type = Some(display);
        self
    }

    /// Asks for [`CreatedInvoice::app_url`] too (`withAppUrl`): a link that opens the
    /// payment in the monobank app, for your own "pay with mono" button. The spec v2412
    /// says it is not supported for QR payments ([`qr_id`](Self::qr_id)) or card
    /// verification; the SDK leaves that to the bank, which may extend it.
    pub fn with_app_url(mut self) -> Self {
        self.with_app_url = true;
        self
    }
}

/// A new invoice, as [`Client::create_invoice`] returns it. `Debug` shows the links as
/// their origin.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
#[doc(alias = "InvoiceCreateResponse")]
pub struct CreatedInvoice {
    /// The invoice's id (`invoiceId`).
    #[serde(deserialize_with = "crate::answer::id")]
    pub invoice_id: InvoiceId,
    /// The payment page to send the buyer to (`pageUrl`).
    #[serde(deserialize_with = "crate::answer::not_blank")]
    pub page_url: String,
    /// A link that opens the payment in the monobank app (`appUrl`), if asked for with
    /// [`InvoiceRequest::with_app_url`]. The docs call it a `monobank://` link;
    /// go-monobank-sdk saw `https://mbnk.app/...` links.
    #[serde(
        default,
        deserialize_with = "crate::answer::text",
        skip_serializing_if = "Option::is_none"
    )]
    pub app_url: Option<String>,
}

impl core::fmt::Debug for CreatedInvoice {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("CreatedInvoice")
            .field("invoice_id", &self.invoice_id)
            .field("page_url", &UrlOrigin(&self.page_url))
            .field("app_url", &origin_opt(self.app_url.as_ref()))
            .finish()
    }
}

monobank_core::string_enum! {
    /// The card's payment system (`paymentSystem`).
    pub enum PaymentSystem {
        /// Visa.
        Visa = "visa",
        /// Mastercard.
        Mastercard = "mastercard",
    }
}

monobank_core::string_enum! {
    /// How the invoice was paid (`paymentMethod`).
    pub enum PaymentMethod {
        /// A card number typed in.
        Pan = "pan",
        /// Apple Pay.
        Apple = "apple",
        /// Google Pay.
        Google = "google",
        /// The monobank app.
        Monobank = "monobank",
        /// A saved card.
        Wallet = "wallet",
        /// Card data sent by the merchant ([`Client::payment_direct`]).
        Direct = "direct",
    }
}

/// The card side of a payment (`paymentInfo`), present from `processing` on.
///
/// The spec marks `maskedPan`, `terminal`, `paymentSystem` and `paymentMethod` as
/// required; here they are optional, so an answer or webhook without one still decodes.
/// Amounts are in minor units of the invoice's currency (see [`Invoice::fee`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
pub struct PaymentInfo {
    /// The masked card number (`maskedPan`).
    #[serde(
        default,
        deserialize_with = "crate::answer::text",
        skip_serializing_if = "Option::is_none"
    )]
    pub masked_pan: Option<MaskedPan>,
    /// The authorization code (`approvalCode`).
    #[serde(
        default,
        deserialize_with = "crate::answer::text",
        skip_serializing_if = "Option::is_none"
    )]
    pub approval_code: Option<String>,
    /// The transaction id in the payment system (`rrn`).
    #[serde(
        default,
        deserialize_with = "crate::answer::text",
        skip_serializing_if = "Option::is_none"
    )]
    pub rrn: Option<Rrn>,
    /// The transaction id (`tranId`).
    #[serde(
        default,
        deserialize_with = "crate::answer::text",
        skip_serializing_if = "Option::is_none"
    )]
    pub tran_id: Option<String>,
    /// The terminal that took the payment (`terminal`).
    #[serde(
        default,
        deserialize_with = "crate::answer::text",
        skip_serializing_if = "Option::is_none"
    )]
    pub terminal: Option<String>,
    /// The bank of the card (`bank`).
    #[serde(
        default,
        deserialize_with = "crate::answer::text",
        skip_serializing_if = "Option::is_none"
    )]
    pub bank: Option<String>,
    /// Visa or Mastercard (`paymentSystem`).
    #[serde(
        default,
        deserialize_with = "crate::answer::lenient",
        skip_serializing_if = "Option::is_none"
    )]
    pub payment_system: Option<PaymentSystem>,
    /// How it was paid (`paymentMethod`).
    #[serde(
        default,
        deserialize_with = "crate::answer::lenient",
        skip_serializing_if = "Option::is_none"
    )]
    pub payment_method: Option<PaymentMethod>,
    /// The acquiring fee in minor units (`fee`).
    #[serde(
        default,
        deserialize_with = "crate::answer::lenient",
        skip_serializing_if = "Option::is_none"
    )]
    pub fee: Option<i64>,
    /// The country of the card's bank, ISO 3166-1 numeric (`country`, `"804"`).
    #[serde(
        default,
        deserialize_with = "crate::answer::text",
        skip_serializing_if = "Option::is_none"
    )]
    pub country: Option<String>,
    /// The agent's fee in minor units (`agentFee`).
    #[serde(
        default,
        deserialize_with = "crate::answer::lenient",
        skip_serializing_if = "Option::is_none"
    )]
    pub agent_fee: Option<i64>,
}

monobank_core::string_enum! {
    /// Where a refund is (`cancelList[].status`, the status of
    /// [`Client::cancel_invoice`]).
    pub enum CancelStatus {
        /// Being processed.
        Processing = "processing",
        /// Done.
        Success = "success",
        /// Failed.
        Failure = "failure",
    }
}

/// A refund of the invoice (`cancelList[]`).
///
/// `Debug` hides the free text of `extRef`, as of `reference`.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
#[doc(alias = "CancelListItem")]
pub struct CancelOperation {
    /// Where the refund is (`status`).
    #[serde(deserialize_with = "crate::answer::not_blank")]
    pub status: CancelStatus,
    /// The refunded amount in minor units (`amount`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub amount: Option<i64>,
    /// Its currency (`ccy`).
    #[serde(
        default,
        deserialize_with = "crate::answer::optional_currency",
        skip_serializing_if = "Option::is_none"
    )]
    pub ccy: Option<Currency>,
    /// When the refund was asked for (`createdDate`); `None` if missing or unreadable.
    #[serde(
        default,
        deserialize_with = "crate::answer::date",
        skip_serializing_if = "Option::is_none"
    )]
    pub created_date: Option<Timestamp>,
    /// When it last changed (`modifiedDate`); `None` if missing or unreadable.
    #[serde(
        default,
        deserialize_with = "crate::answer::date",
        skip_serializing_if = "Option::is_none"
    )]
    pub modified_date: Option<Timestamp>,
    /// The authorization code (`approvalCode`).
    #[serde(
        default,
        deserialize_with = "crate::answer::text",
        skip_serializing_if = "Option::is_none"
    )]
    pub approval_code: Option<String>,
    /// The transaction id in the payment system (`rrn`).
    #[serde(
        default,
        deserialize_with = "crate::answer::text",
        skip_serializing_if = "Option::is_none"
    )]
    pub rrn: Option<Rrn>,
    /// Your reference of the refund (`extRef`), as given to
    /// [`CancelRequest::ext_ref`].
    #[serde(
        default,
        deserialize_with = "crate::answer::text",
        skip_serializing_if = "Option::is_none"
    )]
    pub ext_ref: Option<String>,
}

impl core::fmt::Debug for CancelOperation {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("CancelOperation")
            .field("status", &self.status)
            .field("amount", &self.amount)
            .field("ccy", &self.ccy)
            .field("created_date", &self.created_date)
            .field("modified_date", &self.modified_date)
            .field("approval_code", &self.approval_code)
            .field("rrn", &self.rrn)
            .field("ext_ref", &redact_opt(self.ext_ref.as_ref()))
            .finish()
    }
}

impl CancelOperation {
    /// The refunded amount as [`Money`], if the bank gave both amount and currency.
    #[must_use]
    pub fn amount(&self) -> Option<Money> {
        Some(Money::new(self.amount?, self.ccy?))
    }
}

monobank_core::string_enum! {
    /// Where saving a card is (`walletData.status`).
    pub enum WalletStatus {
        /// Asked for; the wallet id may still change.
        New = "new",
        /// Saved; the wallet id is final.
        Created = "created",
        /// Not saved.
        Failed = "failed",
    }
}

/// The saved card of an invoice that asked to save it (`walletData`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
pub struct WalletData {
    /// The card's token (`cardToken`), for [`Client::wallet_payment`]. `None` when the
    /// bank sends none, as it likely does when saving the card failed.
    #[serde(
        default,
        deserialize_with = "crate::answer::lenient",
        skip_serializing_if = "Option::is_none"
    )]
    pub card_token: Option<CardToken>,
    /// The wallet (`walletId`): keep this one once [`status`](Self::status) is
    /// `created`, not the one you sent.
    #[serde(deserialize_with = "crate::answer::id")]
    pub wallet_id: WalletId,
    /// Where saving the card is (`status`).
    #[serde(deserialize_with = "crate::answer::not_blank")]
    pub status: WalletStatus,
}

/// Tips paid with the invoice (`tipsInfo`; `ReDoc` spec `v2410` only).
#[allow(deprecated)] // the derived impls name the deprecated types
#[deprecated(
    since = "1.0.0",
    note = "gone from monobank's current acquiring docs (spec v2412 and the portal); \
            may stop working"
)]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
pub struct TipsInfo {
    /// Who gets the tips (`employeeId`).
    pub employee_id: EmployeeId,
    /// The tips paid, in minor units of the invoice's currency (`amount`); `None` if no
    /// tips were paid.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub amount: Option<i64>,
}

/// An invoice as [`Client::invoice_status`] returns it, and as the bank posts it to
/// `webHookUrl` at each change.
///
/// `Debug` hides the card mask and the card token, and the free text of `reference`
/// and `destination`, which may name the buyer. `Serialize` writes the SDK's JSON
/// form, which `Deserialize` reads back; it writes the card token in clear, on purpose,
/// so you can store it to charge the card later. Treat that JSON as a credential.
#[allow(deprecated)] // `tipsInfo` is still read while the bank may send it
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
#[doc(alias = "InvoiceStatusResponse")]
pub struct Invoice {
    /// The invoice's id (`invoiceId`).
    #[serde(deserialize_with = "crate::answer::id")]
    pub invoice_id: InvoiceId,
    /// Where the invoice is (`status`).
    #[serde(deserialize_with = "crate::answer::not_blank")]
    pub status: InvoiceStatus,
    /// Why the payment failed, for people (`failureReason`).
    #[serde(
        default,
        deserialize_with = "crate::answer::text",
        skip_serializing_if = "Option::is_none"
    )]
    pub failure_reason: Option<String>,
    /// The code of a payment error (`errCode`, such as `59`); the portal's "Помилки в
    /// процесі оплати" page says what each means.
    #[serde(
        default,
        deserialize_with = "crate::answer::text",
        skip_serializing_if = "Option::is_none"
    )]
    pub err_code: Option<String>,
    /// The amount in minor units (`amount`); see [`amount()`](Self::amount).
    pub amount: i64,
    /// The currency (`ccy`). For an invoice made in EUR or USD the amounts here are
    /// in UAH, as the bank settles it (see [`Client::create_invoice`]).
    #[serde(deserialize_with = "crate::answer::currency")]
    pub ccy: Currency,
    /// The amount after payment and refunds, in minor units (`finalAmount`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub final_amount: Option<i64>,
    /// When the invoice was created (`createdDate`); `None` if missing or unreadable.
    #[serde(
        default,
        deserialize_with = "crate::answer::date",
        skip_serializing_if = "Option::is_none"
    )]
    pub created_date: Option<Timestamp>,
    /// When it last changed (`modifiedDate`): of two webhooks, the later one is current;
    /// `None` if missing or unreadable.
    #[serde(
        default,
        deserialize_with = "crate::answer::date",
        skip_serializing_if = "Option::is_none"
    )]
    pub modified_date: Option<Timestamp>,
    /// Your reference (`reference`).
    #[serde(
        default,
        deserialize_with = "crate::answer::text",
        skip_serializing_if = "Option::is_none"
    )]
    pub reference: Option<String>,
    /// The purpose of the payment (`destination`).
    #[serde(
        default,
        deserialize_with = "crate::answer::text",
        skip_serializing_if = "Option::is_none"
    )]
    pub destination: Option<String>,
    /// The refunds (`cancelList`).
    #[serde(default, deserialize_with = "crate::answer::null_as_default")]
    pub cancel_list: Vec<CancelOperation>,
    /// The card side of the payment (`paymentInfo`).
    #[serde(
        default,
        deserialize_with = "crate::answer::nested",
        skip_serializing_if = "Option::is_none"
    )]
    pub payment_info: Option<PaymentInfo>,
    /// The saved card, if the invoice asked to save it (`walletData`).
    #[serde(
        default,
        deserialize_with = "crate::answer::nested",
        skip_serializing_if = "Option::is_none"
    )]
    pub wallet_data: Option<WalletData>,
    /// Tips (`tipsInfo`).
    #[deprecated(
        since = "1.0.0",
        note = "gone from monobank's current acquiring docs (spec v2412 and the portal); \
                may stop working"
    )]
    #[serde(
        default,
        deserialize_with = "crate::answer::nested",
        skip_serializing_if = "Option::is_none"
    )]
    pub tips_info: Option<TipsInfo>,
    /// The SHA-256 of the webhook body the invoice was read from, set by
    /// [`webhook::parse`](crate::webhook::parse) only: the dedup key needs it. Not part
    /// of the invoice's value (never serialized, ignored by `==`).
    #[serde(skip)]
    pub(crate) body_digest: BodyDigest,
}

impl core::fmt::Debug for Invoice {
    #[allow(deprecated)] // `Debug` still shows every field
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Invoice")
            .field("invoice_id", &self.invoice_id)
            .field("status", &self.status)
            .field("failure_reason", &self.failure_reason)
            .field("err_code", &self.err_code)
            .field("amount", &self.amount)
            .field("ccy", &self.ccy)
            .field("final_amount", &self.final_amount)
            .field("created_date", &self.created_date)
            .field("modified_date", &self.modified_date)
            .field("reference", &redact_opt(self.reference.as_ref()))
            .field("destination", &redact_opt(self.destination.as_ref()))
            .field("cancel_list", &self.cancel_list)
            .field("payment_info", &self.payment_info)
            .field("wallet_data", &self.wallet_data)
            .field("tips_info", &self.tips_info)
            .finish()
    }
}

impl Invoice {
    /// The amount as [`Money`].
    #[must_use]
    pub fn amount(&self) -> Money {
        Money::new(self.amount, self.ccy)
    }

    /// The amount after payment and refunds as [`Money`].
    #[must_use]
    pub fn final_amount(&self) -> Option<Money> {
        Some(Money::new(self.final_amount?, self.ccy))
    }

    /// The acquiring fee as [`Money`].
    #[must_use]
    pub fn fee(&self) -> Option<Money> {
        Some(Money::new(self.payment_info.as_ref()?.fee?, self.ccy))
    }

    /// The agent's fee as [`Money`].
    #[must_use]
    pub fn agent_fee(&self) -> Option<Money> {
        Some(Money::new(self.payment_info.as_ref()?.agent_fee?, self.ccy))
    }

    /// The tips paid as [`Money`].
    #[must_use]
    #[deprecated(
        since = "1.0.0",
        note = "gone from monobank's current acquiring docs (spec v2412 and the portal); \
                may stop working"
    )]
    #[allow(deprecated)] // it reads the deprecated `tips_info`
    pub fn tips(&self) -> Option<Money> {
        Some(Money::new(self.tips_info.as_ref()?.amount?, self.ccy))
    }
}

/// A refund: what [`Client::cancel_invoice`] sends.
///
/// Full or partial is chosen by the constructor, never by an amount: an amount that
/// came out as 0 is refused, not taken for "refund all" (the bank refunds everything
/// when the amount is missing).
///
/// ```
/// use monobank_acquiring::InvoiceId;
/// use monobank_acquiring::invoice::CancelRequest;
///
/// let all = CancelRequest::full(InvoiceId::new("p2_9ZgpZVsl3"));
/// let part = CancelRequest::partial(InvoiceId::new("p2_9ZgpZVsl3"), 50_00).ext_ref("refund-7");
/// # let _ = (all, part);
/// ```
///
/// `Debug` hides the free text of `extRef`, and of the goods' `header` and `footer`.
#[derive(Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
#[must_use]
#[doc(alias = "InvoiceCancelRequest")]
pub struct CancelRequest {
    invoice_id: InvoiceId,
    #[serde(skip_serializing_if = "Option::is_none")]
    ext_ref: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    amount: Option<i64>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    items: Vec<FiscalItem>,
}

impl core::fmt::Debug for CancelRequest {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("CancelRequest")
            .field("invoice_id", &self.invoice_id)
            .field("ext_ref", &redact_opt(self.ext_ref.as_ref()))
            .field("amount", &self.amount)
            .field("items", &self.items)
            .finish()
    }
}

impl CancelRequest {
    /// Refunds the whole payment (no `amount` is sent).
    pub fn full(invoice: InvoiceId) -> Self {
        Self {
            invoice_id: invoice,
            ext_ref: None,
            amount: None,
            items: Vec::new(),
        }
    }

    /// Refunds `amount` minor units of the invoice's currency (`amount`). It must be
    /// positive: [`Client::cancel_invoice`] refuses 0 or less without sending.
    pub fn partial(invoice: InvoiceId, amount: i64) -> Self {
        Self {
            amount: Some(amount),
            ..Self::full(invoice)
        }
    }

    /// Your reference of the refund (`extRef`), returned in
    /// [`CancelOperation::ext_ref`].
    pub fn ext_ref(mut self, ext_ref: impl Into<String>) -> Self {
        self.ext_ref = Some(ext_ref.into());
        self
    }

    /// Adds goods to the fiscal receipt of the refund (`items`); required when the
    /// merchant has a cash register (ПРРО) connected, and with `splitReceiverId` in a
    /// partial refund of a split payment. Checked as a line of a basket is: a name, a
    /// quantity above 0, a price that is not negative.
    pub fn item(mut self, item: FiscalItem) -> Self {
        self.items.push(item);
        self
    }
}

/// What [`Client::cancel_invoice`] returns: where the refund is by now. Look at
/// [`status`](Self::status): a refund the bank refused comes as a value too, not as an
/// error.
///
/// - `success`: the money goes back.
/// - `processing`: not known yet; its outcome comes in the invoice's
///   [`cancel_list`](Invoice::cancel_list).
/// - `failure`: the refund was not made.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
#[must_use = "a refund the bank refused is a value too: look at `status`"]
#[doc(alias = "InvoiceCancelResponse")]
pub struct CancelResult {
    /// Where the refund is (`status`).
    #[serde(deserialize_with = "crate::answer::not_blank")]
    pub status: CancelStatus,
    /// When it was asked for (`createdDate`); `None` if missing or unreadable.
    #[serde(
        default,
        deserialize_with = "crate::answer::date",
        skip_serializing_if = "Option::is_none"
    )]
    pub created_date: Option<Timestamp>,
    /// When it last changed (`modifiedDate`); `None` if missing or unreadable.
    #[serde(
        default,
        deserialize_with = "crate::answer::date",
        skip_serializing_if = "Option::is_none"
    )]
    pub modified_date: Option<Timestamp>,
}

/// Captures a hold: what [`Client::finalize_invoice`] sends.
///
/// The amount is required: the portal and spec `v2412` make it so. The older `ReDoc`
/// spec (`v2410`) requires only `invoiceId`, and neither spec says what the bank does
/// without an amount. To capture the whole hold, pass the held amount.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
#[must_use]
#[doc(alias = "InvoiceFinalizeRequest")]
pub struct FinalizeRequest {
    invoice_id: InvoiceId,
    amount: i64,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    items: Vec<FiscalItem>,
}

impl FinalizeRequest {
    /// Captures `amount` minor units of the hold; the rest is released. It must be
    /// positive: [`Client::finalize_invoice`] refuses 0 or less without sending.
    pub fn new(invoice: InvoiceId, amount: i64) -> Self {
        Self {
            invoice_id: invoice,
            amount,
            items: Vec::new(),
        }
    }

    /// Adds goods to the fiscal receipt (`items`), for a capture of less than the
    /// payment. Checked as those of [`CancelRequest::item`].
    pub fn item(mut self, item: FiscalItem) -> Self {
        self.items.push(item);
        self
    }
}

monobank_core::string_enum! {
    /// The answer of [`Client::finalize_invoice`] (`status`).
    pub enum FinalizeStatus {
        /// The capture was accepted (not yet done: the invoice's status says when).
        Success = "success",
    }
}

/// What [`Client::finalize_invoice`] returns. Only `success` says that the bank accepted the
/// capture: the spec names no other [`status`](Self::status), so another one is a capture
/// that is not known to be accepted.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
#[must_use = "only `success` means that the capture was accepted: look at `status`"]
#[doc(alias = "InvoiceFinalizeResponse")]
pub struct FinalizeResult {
    /// `success`: the capture was accepted, not yet done (`status`).
    #[serde(deserialize_with = "crate::answer::not_blank")]
    pub status: FinalizeStatus,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct InvoiceIdBody<'a> {
    invoice_id: &'a InvoiceId,
}

/// Card data typed in by the buyer, for [`Client::payment_direct`]: number, expiry
/// (`MMYY`) and CVV.
///
/// Only a merchant with a PCI DSS certificate may handle it. `Debug` shows the last four
/// digits of the number and nothing else; there is no `Serialize`: the data goes only
/// into the request body.
#[derive(Clone)]
#[doc(alias = "cardData")]
pub struct CardData {
    pan: Secret,
    exp: Secret,
    cvv: Secret,
}

impl CardData {
    /// The card number (`pan`), its expiry as `MMYY` (`exp`) and its CVV2 (`cvv`).
    ///
    /// Digits only, without spaces: 12 to 19 in the number, 4 in the expiry, 3 or 4 in the CVV2.
    /// [`Client::payment_direct`] refuses anything else before sending, so values in the
    /// wrong order never leave.
    #[must_use]
    pub fn new(pan: impl Into<Secret>, exp: impl Into<Secret>, cvv: impl Into<Secret>) -> Self {
        Self {
            pan: pan.into(),
            exp: exp.into(),
            cvv: cvv.into(),
        }
    }

    fn check(&self) -> Result<()> {
        check_pan(&self.pan)?;
        check_expiry(&self.exp)?;
        check_cvv(&self.cvv)
    }
}

impl core::fmt::Debug for CardData {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("CardData")
            .field("pan", &PanMask(self.pan.expose_secret()))
            .field("exp", &Redacted)
            .field("cvv", &Redacted)
            .finish()
    }
}

/// Whether `text` is digits only, as many as `len` allows. The checks below never show the
/// value.
fn is_digits(text: &str, len: core::ops::RangeInclusive<usize>) -> bool {
    len.contains(&text.len()) && text.bytes().all(|b| b.is_ascii_digit())
}

/// A card number has 12 to 19 digits (ISO/IEC 7812).
fn check_pan(pan: &Secret) -> Result<()> {
    if is_digits(pan.expose_secret(), 12..=19) {
        Ok(())
    } else {
        Err(InvalidRequest::new("pan must be the card number: 12 to 19 digits, no spaces").into())
    }
}

/// `MMYY`. Whether the card has expired is the bank's to say.
fn check_expiry(exp: &Secret) -> Result<()> {
    let exp = exp.expose_secret();
    let month = exp.get(..2).and_then(|month| month.parse::<u8>().ok());
    if is_digits(exp, 4..=4) && month.is_some_and(|month| (1..=12).contains(&month)) {
        Ok(())
    } else {
        Err(InvalidRequest::new("exp must be the expiry as MMYY, the month from 01 to 12").into())
    }
}

/// 3 digits, 4 on an American Express card. Which cards the merchant takes is the bank's to
/// say.
fn check_cvv(cvv: &Secret) -> Result<()> {
    if is_digits(cvv.expose_secret(), 3..=4) {
        Ok(())
    } else {
        Err(InvalidRequest::new("cvv must be 3 or 4 digits").into())
    }
}

/// 2 digits, or 3 as Mastercard also writes it; never the 4 of an expiry. Empty passes: a
/// wallet may give none, and the spec requires the field, not a value in it.
fn check_eci(eci: &str) -> Result<()> {
    if eci.is_empty() || is_digits(eci, 1..=3) {
        Ok(())
    } else {
        Err(
            InvalidRequest::new("eciIndicator must be 1 to 3 digits, or empty if there is none")
                .into(),
        )
    }
}

/// A payment with card data: what [`Client::payment_direct`] sends.
///
/// `Debug` masks the card data, shows only the origin of each URL, and the order data
/// as [`MerchantPaymInfo`]'s `Debug` does.
#[derive(Clone)]
#[must_use]
#[doc(alias = "PaymentDirectRequest")]
pub struct DirectPaymentRequest {
    amount: Money,
    card: CardData,
    merchant_paym_info: Option<MerchantPaymInfo>,
    webhook_url: Option<String>,
    payment_type: Option<PaymentType>,
    save_card_data: Option<SaveCardData>,
    redirect_url: Option<String>,
    initiation_kind: Option<InitiationKind>,
}

impl core::fmt::Debug for DirectPaymentRequest {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("DirectPaymentRequest")
            .field("amount", &self.amount)
            .field("card", &self.card)
            .field("merchant_paym_info", &self.merchant_paym_info)
            .field("webhook_url", &origin_opt(self.webhook_url.as_ref()))
            .field("payment_type", &self.payment_type)
            .field("save_card_data", &self.save_card_data)
            .field("redirect_url", &origin_opt(self.redirect_url.as_ref()))
            .field("initiation_kind", &self.initiation_kind)
            .finish()
    }
}

impl DirectPaymentRequest {
    /// Pays `amount` with `card`.
    pub fn new(amount: Money, card: CardData) -> Self {
        Self {
            amount,
            card,
            merchant_paym_info: None,
            webhook_url: None,
            payment_type: None,
            save_card_data: None,
            redirect_url: None,
            initiation_kind: None,
        }
    }

    /// The order behind the payment (`merchantPaymInfo`).
    pub fn merchant_paym_info(mut self, info: MerchantPaymInfo) -> Self {
        self.merchant_paym_info = Some(info);
        self
    }

    /// Where the bank posts the invoice at each change (`webHookUrl`).
    pub fn webhook_url(mut self, url: impl Into<String>) -> Self {
        self.webhook_url = Some(url.into());
        self
    }

    /// Debit (the default) or hold (`paymentType`).
    /// [`payment_direct`](Client::payment_direct) refuses
    /// [`PaymentType::Verification`].
    pub fn payment_type(mut self, payment_type: PaymentType) -> Self {
        self.payment_type = Some(payment_type);
        self
    }

    /// Saves the card (`saveCardData`).
    pub fn save_card(mut self, data: SaveCardData) -> Self {
        self.save_card_data = Some(data);
        self
    }

    /// Where the buyer goes after 3-D Secure (`redirectUrl`); required with
    /// [`InitiationKind::Client`] (the SDK refuses the payment without it).
    ///
    /// Written as `scheme://host/path`: `https://shop.ua/paid`, or your app's own
    /// `myshop://paid`. Without the `//`, or with a space, it is refused before sending.
    pub fn redirect_url(mut self, url: impl Into<String>) -> Self {
        self.redirect_url = Some(url.into());
        self
    }

    /// Who starts the payment (`initiationKind`).
    pub fn initiation_kind(mut self, kind: InitiationKind) -> Self {
        self.initiation_kind = Some(kind);
        self
    }
}

/// The body of [`DirectPaymentRequest`]: the only place the card data is written out.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct DirectPaymentBody<'a> {
    amount: i64,
    ccy: Currency,
    card_data: CardDataBody<'a>,
    #[serde(skip_serializing_if = "Option::is_none")]
    merchant_paym_info: Option<&'a MerchantPaymInfo>,
    #[serde(rename = "webHookUrl", skip_serializing_if = "Option::is_none")]
    webhook_url: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    payment_type: Option<&'a PaymentType>,
    #[serde(skip_serializing_if = "Option::is_none")]
    save_card_data: Option<&'a SaveCardData>,
    #[serde(skip_serializing_if = "Option::is_none")]
    redirect_url: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    initiation_kind: Option<&'a InitiationKind>,
}

#[derive(Serialize)]
struct CardDataBody<'a> {
    #[serde(serialize_with = "crate::common::expose")]
    pan: &'a Secret,
    #[serde(serialize_with = "crate::common::expose")]
    exp: &'a Secret,
    #[serde(serialize_with = "crate::common::expose")]
    cvv: &'a Secret,
}

monobank_core::string_enum! {
    /// Where a payment with card data or a saved card is (`status` of
    /// [`PaymentResult`]).
    pub enum PaymentStatus {
        /// Being processed; with [`PaymentResult::tds_url`], waiting for 3-D Secure.
        Processing = "processing",
        /// Paid.
        Success = "success",
        /// Failed.
        Failure = "failure",
    }
}

/// What [`Client::payment_direct`] and [`Client::wallet_payment`] return.
///
/// `Debug` shows only the origin of the 3-D Secure page, whose address leads to the
/// buyer's payment.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
#[doc(alias = "MerchantWalletPaymentResponse")]
pub struct PaymentResult {
    /// The invoice of the payment (`invoiceId`).
    #[serde(deserialize_with = "crate::answer::id")]
    pub invoice_id: InvoiceId,
    /// A 3-D Secure page to send the buyer to (`tdsUrl`), when the bank needs it.
    #[serde(
        default,
        deserialize_with = "crate::answer::text",
        skip_serializing_if = "Option::is_none"
    )]
    pub tds_url: Option<String>,
    /// Where the payment is (`status`).
    #[serde(deserialize_with = "crate::answer::not_blank")]
    pub status: PaymentStatus,
    /// Why it failed (`failureReason`).
    #[serde(
        default,
        deserialize_with = "crate::answer::text",
        skip_serializing_if = "Option::is_none"
    )]
    pub failure_reason: Option<String>,
    /// The code of a payment error (`errCode`), as [`Invoice::err_code`]. Not in the spec's
    /// answer to this call; read in case the bank sends it.
    #[serde(
        default,
        deserialize_with = "crate::answer::text",
        skip_serializing_if = "Option::is_none"
    )]
    pub err_code: Option<String>,
    /// The amount in minor units (`amount`), `None` if missing or unreadable: the id and
    /// the status count more here. See [`amount()`](Self::amount).
    #[serde(
        default,
        deserialize_with = "crate::answer::lenient",
        skip_serializing_if = "Option::is_none"
    )]
    pub amount: Option<i64>,
    /// The currency (`ccy`), `None` as [`amount`](Self::amount).
    #[serde(
        default,
        deserialize_with = "crate::answer::lenient_currency",
        skip_serializing_if = "Option::is_none"
    )]
    pub ccy: Option<Currency>,
    /// When the payment was created (`createdDate`); `None` if missing or unreadable.
    #[serde(
        default,
        deserialize_with = "crate::answer::date",
        skip_serializing_if = "Option::is_none"
    )]
    pub created_date: Option<Timestamp>,
    /// When it last changed (`modifiedDate`); `None` if missing or unreadable.
    #[serde(
        default,
        deserialize_with = "crate::answer::date",
        skip_serializing_if = "Option::is_none"
    )]
    pub modified_date: Option<Timestamp>,
}

impl core::fmt::Debug for PaymentResult {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("PaymentResult")
            .field("invoice_id", &self.invoice_id)
            .field("tds_url", &origin_opt(self.tds_url.as_ref()))
            .field("status", &self.status)
            .field("failure_reason", &self.failure_reason)
            .field("err_code", &self.err_code)
            .field("amount", &self.amount)
            .field("ccy", &self.ccy)
            .field("created_date", &self.created_date)
            .field("modified_date", &self.modified_date)
            .finish()
    }
}

impl PaymentResult {
    /// The amount as [`Money`], if the bank gave both amount and currency.
    #[must_use]
    pub fn amount(&self) -> Option<Money> {
        Some(Money::new(self.amount?, self.ccy?))
    }
}

monobank_core::string_enum! {
    /// A real card number or a token of a card in a wallet (`cardData.type`).
    pub enum CardNumberType {
        /// The card's own number.
        Fpan = "FPAN",
        /// A device token (Apple Pay, Google Pay).
        Dpan = "DPAN",
    }
}

/// Card data with the results of its authentication, for [`Client::sync_payment`].
///
/// The secret fields (number, expiry, CVV, CAVV, TAVV) are set by [`new`](Self::new)
/// and the setters below and never shown by `Debug`, which prints only the last four
/// digits of the number.
#[derive(Clone)]
#[must_use]
pub struct SyncCardData {
    pan: Secret,
    kind: CardNumberType,
    exp: Secret,
    cvv: Option<Secret>,
    eci_indicator: String,
    cavv: Option<Secret>,
    tavv: Option<Secret>,
    ds_tran_id: Option<String>,
    t_req_id: Option<String>,
    mit: Option<String>,
    sst: Option<i64>,
    tid: Option<String>,
}

impl SyncCardData {
    /// The card number (`pan`) of `kind` (`type`), its expiry as `MMYY` (`exp`), and
    /// the Electronic Commerce Indicator of its authentication (`eciIndicator`).
    ///
    /// Digits only: 12 to 19 in the number, 4 in the expiry, 1 to 3 in the indicator (or
    /// empty, if there is none), 3 or 4 in the [`cvv`](Self::cvv). [`Client::sync_payment`] refuses anything else before
    /// sending.
    pub fn new(
        pan: impl Into<Secret>,
        kind: CardNumberType,
        exp: impl Into<Secret>,
        eci_indicator: impl Into<String>,
    ) -> Self {
        Self {
            pan: pan.into(),
            kind,
            exp: exp.into(),
            cvv: None,
            eci_indicator: eci_indicator.into(),
            cavv: None,
            tavv: None,
            ds_tran_id: None,
            t_req_id: None,
            mit: None,
            sst: None,
            tid: None,
        }
    }

    fn check(&self) -> Result<()> {
        check_pan(&self.pan)?;
        check_expiry(&self.exp)?;
        check_eci(&self.eci_indicator)?;
        self.cvv.as_ref().map_or(Ok(()), check_cvv)
    }

    /// The CVV2 (`cvv`).
    pub fn cvv(mut self, cvv: impl Into<Secret>) -> Self {
        self.cvv = Some(cvv.into());
        self
    }

    /// The Cardholder Authentication Verification Value (`cavv`).
    pub fn cavv(mut self, cavv: impl Into<Secret>) -> Self {
        self.cavv = Some(cavv.into());
        self
    }

    /// The Token Authentication Verification Value (`tavv`).
    pub fn tavv(mut self, tavv: impl Into<Secret>) -> Self {
        self.tavv = Some(tavv.into());
        self
    }

    /// The 3-D Secure transaction id, XID (`dsTranId`).
    pub fn ds_tran_id(mut self, id: impl Into<String>) -> Self {
        self.ds_tran_id = Some(id.into());
        self
    }

    /// The token requestor id (`tReqID`).
    pub fn token_requestor_id(mut self, id: impl Into<String>) -> Self {
        self.t_req_id = Some(id.into());
        self
    }

    /// Who started it (`mit`): `1` the merchant, `2` the buyer.
    pub fn mit(mut self, mit: impl Into<String>) -> Self {
        self.mit = Some(mit.into());
        self
    }

    /// The subsequent transaction indicator (`sst`).
    pub fn sst(mut self, sst: i64) -> Self {
        self.sst = Some(sst);
        self
    }

    /// The trace id: the id of the first operation (`tid`).
    pub fn tid(mut self, tid: impl Into<String>) -> Self {
        self.tid = Some(tid.into());
        self
    }
}

impl core::fmt::Debug for SyncCardData {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("SyncCardData")
            .field("pan", &PanMask(self.pan.expose_secret()))
            .field("type", &self.kind)
            .field("exp", &Redacted)
            .field("cvv", &redact_opt(self.cvv.as_ref()))
            .field("eci_indicator", &self.eci_indicator)
            .field("cavv", &redact_opt(self.cavv.as_ref()))
            .field("tavv", &redact_opt(self.tavv.as_ref()))
            .field("ds_tran_id", &self.ds_tran_id)
            .field("t_req_id", &self.t_req_id)
            .field("mit", &self.mit)
            .field("sst", &self.sst)
            .field("tid", &self.tid)
            .finish()
    }
}

/// Data taken out of an Apple Pay or Google Pay crypto-container (a device token, its
/// expiry, the ECI and the cryptogram), for [`Client::sync_payment`].
///
/// `Debug` hides the token, the expiry and the cryptogram.
#[derive(Clone)]
#[must_use]
pub struct DeviceTokenData {
    token: Secret,
    exp: Secret,
    eci_indicator: String,
    cryptogram: Option<Secret>,
}

impl DeviceTokenData {
    /// The device token (`token`), its expiry as `MMYY` (`exp`) and the Electronic
    /// Commerce Indicator (`eciIndicator`).
    ///
    /// The expiry is 4 digits and the indicator 1 to 3, or empty if the wallet gave none: [`Client::sync_payment`] refuses
    /// anything else, and a blank token, before sending.
    pub fn new(
        token: impl Into<Secret>,
        exp: impl Into<Secret>,
        eci_indicator: impl Into<String>,
    ) -> Self {
        Self {
            token: token.into(),
            exp: exp.into(),
            eci_indicator: eci_indicator.into(),
            cryptogram: None,
        }
    }

    fn check(&self) -> Result<()> {
        require_id(self.token.expose_secret(), "the device token is empty")?;
        check_expiry(&self.exp)?;
        check_eci(&self.eci_indicator)
    }

    /// The TAVV cryptogram (`cryptogram`).
    pub fn cryptogram(mut self, cryptogram: impl Into<Secret>) -> Self {
        self.cryptogram = Some(cryptogram.into());
        self
    }
}

impl core::fmt::Debug for DeviceTokenData {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("DeviceTokenData")
            .field("token", &Redacted)
            .field("exp", &Redacted)
            .field("eci_indicator", &self.eci_indicator)
            .field("cryptogram", &redact_opt(self.cryptogram.as_ref()))
            .finish()
    }
}

/// What [`Client::sync_payment`] pays with: exactly one of card data, Apple Pay or
/// Google Pay (the bank requires one of `cardData`, `applePay`, `googlePay`).
#[derive(Debug, Clone)]
#[non_exhaustive]
pub enum SyncPaymentSource {
    /// Card data (`cardData`).
    Card(SyncCardData),
    /// Apple Pay (`applePay`).
    ApplePay(DeviceTokenData),
    /// Google Pay (`googlePay`).
    GooglePay(DeviceTokenData),
}

/// A synchronous payment: what [`Client::sync_payment`] sends.
///
/// `Debug` masks the card data and hides the free text of `reference` and
/// `destination`, which may name the buyer.
#[derive(Clone)]
#[must_use]
#[doc(alias = "InvoiceSyncPaymentRequest")]
pub struct SyncPaymentRequest {
    amount: Money,
    source: SyncPaymentSource,
    reference: Option<String>,
    destination: Option<String>,
}

impl core::fmt::Debug for SyncPaymentRequest {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("SyncPaymentRequest")
            .field("amount", &self.amount)
            .field("source", &self.source)
            .field("reference", &redact_opt(self.reference.as_ref()))
            .field("destination", &redact_opt(self.destination.as_ref()))
            .finish()
    }
}

impl SyncPaymentRequest {
    /// Pays `amount` from `source`.
    pub fn new(amount: Money, source: SyncPaymentSource) -> Self {
        Self {
            amount,
            source,
            reference: None,
            destination: None,
        }
    }

    /// Your reference (`merchantPaymInfo.reference`). Give each attempt its own: it finds
    /// the payment in the [`statement`](Client::statement) when the answer is lost.
    pub fn reference(mut self, reference: impl Into<String>) -> Self {
        self.reference = Some(reference.into());
        self
    }

    /// The purpose of the payment (`merchantPaymInfo.destination`).
    pub fn destination(mut self, destination: impl Into<String>) -> Self {
        self.destination = Some(destination.into());
        self
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SyncPaymentBody<'a> {
    amount: i64,
    ccy: Currency,
    #[serde(skip_serializing_if = "Option::is_none")]
    merchant_paym_info: Option<SyncPaymInfoBody<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    card_data: Option<SyncCardBody<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    apple_pay: Option<DeviceTokenBody<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    google_pay: Option<DeviceTokenBody<'a>>,
}

#[derive(Serialize)]
struct SyncPaymInfoBody<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    reference: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    destination: Option<&'a str>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SyncCardBody<'a> {
    #[serde(serialize_with = "crate::common::expose")]
    pan: &'a Secret,
    #[serde(rename = "type")]
    kind: &'a CardNumberType,
    #[serde(serialize_with = "crate::common::expose")]
    exp: &'a Secret,
    #[serde(
        serialize_with = "crate::common::expose_opt",
        skip_serializing_if = "Option::is_none"
    )]
    cvv: Option<&'a Secret>,
    eci_indicator: &'a str,
    #[serde(
        serialize_with = "crate::common::expose_opt",
        skip_serializing_if = "Option::is_none"
    )]
    cavv: Option<&'a Secret>,
    #[serde(
        serialize_with = "crate::common::expose_opt",
        skip_serializing_if = "Option::is_none"
    )]
    tavv: Option<&'a Secret>,
    #[serde(skip_serializing_if = "Option::is_none")]
    ds_tran_id: Option<&'a str>,
    #[serde(rename = "tReqID", skip_serializing_if = "Option::is_none")]
    t_req_id: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    mit: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    sst: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tid: Option<&'a str>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct DeviceTokenBody<'a> {
    #[serde(serialize_with = "crate::common::expose")]
    token: &'a Secret,
    #[serde(serialize_with = "crate::common::expose")]
    exp: &'a Secret,
    eci_indicator: &'a str,
    #[serde(
        serialize_with = "crate::common::expose_opt",
        skip_serializing_if = "Option::is_none"
    )]
    cryptogram: Option<&'a Secret>,
}

impl<'a> From<&'a DeviceTokenData> for DeviceTokenBody<'a> {
    fn from(data: &'a DeviceTokenData) -> Self {
        Self {
            token: &data.token,
            exp: &data.exp,
            eci_indicator: &data.eci_indicator,
            cryptogram: data.cryptogram.as_ref(),
        }
    }
}

impl SyncPaymentSource {
    fn check(&self) -> Result<()> {
        match self {
            Self::Card(card) => card.check(),
            Self::ApplePay(data) | Self::GooglePay(data) => data.check(),
        }
    }
}

impl SyncPaymentRequest {
    fn body(&self) -> SyncPaymentBody<'_> {
        let (mut card_data, mut apple_pay, mut google_pay) = (None, None, None);
        match &self.source {
            SyncPaymentSource::Card(card) => {
                card_data = Some(SyncCardBody {
                    pan: &card.pan,
                    kind: &card.kind,
                    exp: &card.exp,
                    cvv: card.cvv.as_ref(),
                    eci_indicator: &card.eci_indicator,
                    cavv: card.cavv.as_ref(),
                    tavv: card.tavv.as_ref(),
                    ds_tran_id: card.ds_tran_id.as_deref(),
                    t_req_id: card.t_req_id.as_deref(),
                    mit: card.mit.as_deref(),
                    sst: card.sst,
                    tid: card.tid.as_deref(),
                });
            }
            SyncPaymentSource::ApplePay(data) => apple_pay = Some(data.into()),
            SyncPaymentSource::GooglePay(data) => google_pay = Some(data.into()),
        }
        let merchant_paym_info = (self.reference.is_some() || self.destination.is_some())
            .then_some(SyncPaymInfoBody {
                reference: self.reference.as_deref(),
                destination: self.destination.as_deref(),
            });
        SyncPaymentBody {
            amount: self.amount.minor(),
            ccy: self.amount.currency(),
            merchant_paym_info,
            card_data,
            apple_pay,
            google_pay,
        }
    }
}

/// A receipt of a payment: a PDF, base64-encoded (`file`).
///
/// `Debug` shows the size of the PDF, not the PDF: it lists what the buyer bought.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
#[doc(alias = "ReceiptResponse")]
pub struct Receipt {
    /// The PDF, base64-encoded (`file`); `None` if missing or unreadable.
    #[serde(
        default,
        deserialize_with = "crate::answer::text",
        skip_serializing_if = "Option::is_none"
    )]
    pub file: Option<String>,
}

impl core::fmt::Debug for Receipt {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Receipt")
            .field("file", &self.file.as_ref().map(|file| Len(file.len())))
            .finish()
    }
}

monobank_core::string_enum! {
    /// A sale or a return (`checks[].type`).
    pub enum FiscalCheckType {
        /// A sale.
        Sale = "sale",
        /// A return.
        Return = "return",
    }
}

monobank_core::string_enum! {
    /// Where a fiscal check is (`checks[].status`).
    pub enum FiscalCheckStatus {
        /// Created.
        New = "new",
        /// Being made.
        Process = "process",
        /// Made.
        Done = "done",
        /// Failed; see [`FiscalCheck::status_description`].
        Failed = "failed",
    }
}

monobank_core::string_enum! {
    /// The cash register service that made a check (`checks[].fiscalizationSource`).
    pub enum FiscalizationSource {
        /// Checkbox.
        Checkbox = "checkbox",
        /// monopay's own register.
        Monopay = "monopay",
        /// Вчасно.Каса.
        VchasnoKasa = "vchasnokasa",
    }
}

/// A fiscal check of an invoice (`checks[]`).
///
/// `Debug` shows only the origin of `taxUrl` and the size of the PDF: the check lists
/// what the buyer bought.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
pub struct FiscalCheck {
    /// The check's id (`id`).
    #[serde(deserialize_with = "crate::answer::id")]
    pub id: String,
    /// Sale or return (`type`).
    #[serde(rename = "type", deserialize_with = "crate::answer::not_blank")]
    pub kind: FiscalCheckType,
    /// Where it is (`status`).
    #[serde(deserialize_with = "crate::answer::not_blank")]
    pub status: FiscalCheckStatus,
    /// Why, for people (`statusDescription`).
    #[serde(
        default,
        deserialize_with = "crate::answer::text",
        skip_serializing_if = "Option::is_none"
    )]
    pub status_description: Option<String>,
    /// The check on the tax office's site (`taxUrl`).
    #[serde(
        default,
        deserialize_with = "crate::answer::text",
        skip_serializing_if = "Option::is_none"
    )]
    pub tax_url: Option<String>,
    /// The check as a PDF, base64-encoded (`file`); `None` if missing or unreadable.
    #[serde(
        default,
        deserialize_with = "crate::answer::text",
        skip_serializing_if = "Option::is_none"
    )]
    pub file: Option<String>,
    /// The register service that made it (`fiscalizationSource`);
    /// `None` if missing or unreadable.
    #[serde(
        default,
        deserialize_with = "crate::answer::lenient",
        skip_serializing_if = "Option::is_none"
    )]
    pub fiscalization_source: Option<FiscalizationSource>,
    /// The split receiver whose register issued the check (`splitReceiverId`). Returned
    /// only for checks of split-terminal (MX) invoices; such an invoice can have several
    /// checks (a sale and a refund from different receivers, possibly with different
    /// providers).
    #[serde(
        default,
        deserialize_with = "crate::answer::text",
        skip_serializing_if = "Option::is_none"
    )]
    pub split_receiver_id: Option<SplitReceiverId>,
}

impl core::fmt::Debug for FiscalCheck {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("FiscalCheck")
            .field("id", &self.id)
            .field("kind", &self.kind)
            .field("status", &self.status)
            .field("status_description", &self.status_description)
            .field("tax_url", &origin_opt(self.tax_url.as_ref()))
            .field("file", &self.file.as_ref().map(|file| Len(file.len())))
            .field("fiscalization_source", &self.fiscalization_source)
            .field("split_receiver_id", &self.split_receiver_id)
            .finish()
    }
}

/// The amount against the payment type, before an invoice is sent: the bank refuses
/// 0 or less for `debit` (the default) and `hold`, and anything but 0 for
/// `verification` (matches go-monobank-sdk). A type the SDK does not know is only
/// kept from a negative amount: the bank may add types.
fn check_invoice_amount(payment_type: Option<&PaymentType>, amount: i64) -> Result<()> {
    // Compared by value, so `Unknown("hold")` is checked as `hold`.
    match payment_type.map_or(PaymentType::Debit.as_str(), PaymentType::as_str) {
        "debit" | "hold" => {
            require_positive(amount, "a debit or hold invoice needs an amount above 0")
        }
        "verification" if amount != 0 => {
            Err(InvalidRequest::new("a verification invoice needs an amount of 0").into())
        }
        _ if amount < 0 => Err(InvalidRequest::new("an invoice amount cannot be negative").into()),
        _ => Ok(()),
    }
}

/// `verification` needs `saveCardData.saveCard: true` (the spec v2412). Compared by
/// value, as [`check_invoice_amount`] does.
fn check_verification_saves_the_card(
    payment_type: Option<&PaymentType>,
    save_card: Option<&SaveCardData>,
) -> Result<()> {
    let verification =
        payment_type.is_some_and(|kind| kind.as_str() == PaymentType::Verification.as_str());
    if verification && !save_card.is_some_and(|data| data.save_card) {
        Err(InvalidRequest::new("a verification invoice needs saveCardData.saveCard: true").into())
    } else {
        Ok(())
    }
}

/// A [`Receipt`] whose PDF is there: what is asked for when no letter is.
pub(crate) struct ReceiptWithFile(Receipt);

impl<'de> Deserialize<'de> for ReceiptWithFile {
    fn deserialize<D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> core::result::Result<Self, D::Error> {
        let receipt = Receipt::deserialize(deserializer)?;
        match &receipt.file {
            Some(file) if !monobank_core::is_blank(file) => Ok(Self(receipt)),
            _ => Err(serde::de::Error::missing_field("file")),
        }
    }
}

#[derive(Deserialize)]
pub(crate) struct FiscalChecks {
    #[serde(deserialize_with = "crate::answer::null_as_default")]
    checks: Vec<FiscalCheck>,
}

monobank_core::endpoints! {
    pub(crate) mod calls;
    #[cfg(feature = "tokio")]
    impl Client via send;
    impl blocking::Client via send;
    /// Creates an invoice and returns its payment page.
    ///
    /// `POST /api/merchant/invoice/create`.
    /// [Official docs](https://monobank.ua/api-docs/acquiring/methods/ia/post--api--merchant--invoice--create).
    ///
    /// Sends `X-Cms` and `X-Cms-Version` if the client has them
    /// ([`ClientBuilder::cms`](crate::ClientBuilder::cms)). Not retried: the bank
    /// documents no idempotency key, and a repeat after a lost answer would make a
    /// second invoice.
    ///
    /// An invoice in EUR or USD (`ccy`) is settled in hryvnias: the bank's staff called
    /// the foreign currency a "simulation", and the amounts in the status, in the
    /// webhooks and the fee are in UAH; the fee is `null` in the `created` webhook
    /// (reported in monobank's developer chat; noted 2026-12-17). Keep the amount you
    /// asked for on your side.
    ///
    /// From some hosts the bank answers HTTP 400 `VPN_BLOCKED`: addresses it takes for
    /// a proxy, a VPS or a script platform (Apps Script, Cloudflare Workers, Hetzner
    /// were reported in the developer chat; noted 2026-12-17). Call it from a host the
    /// bank accepts.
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
    /// the invoice may exist. The buyer never got its page, so make a new one, with a new
    /// `reference`, unless the request had a [`qr_id`](InvoiceRequest::qr_id): the buyer at
    /// the cash desk may be paying that one, so look for its `reference` in the
    /// [`statement`](Client::statement) first. An id in the error
    /// ([`DecodeError::id`](crate::DecodeError::id), [`ApiError::id`](crate::ApiError::id))
    /// names the invoice, to
    /// [remove](Client::remove_invoice) or read it. The guide has [the whole
    /// rule](https://monobank.ishawyha.dev/rust/en/guides/acquiring/accept-payment/#5-a-new-attempt).
    ///
    /// # Errors
    ///
    /// - [`Error::Api`](crate::Error::Api): 400 `BAD_REQUEST` or `1001` (a field is
    ///   wrong), `INVALID_MERCHANT_PAYM_INFO` (the order data is wrong); 403 `FORBIDDEN`
    ///   (the token is wrong); 404 `NOT_FOUND` (a QR cash desk or submerchant was not
    ///   found); 429 `TMR`; 500 `INTERNAL_ERROR`. [`error_code`](crate::error_code) has
    ///   the codes.
    /// - [`Error::InvalidRequest`](crate::Error::InvalidRequest): the amount does not
    ///   fit the payment type (0 or less for `debit`, also when no type is set, and
    ///   `hold`; anything but 0 for `verification`; less than 0 for a type the SDK does
    ///   not know); the currency 0; a verification without `saveCardData.saveCard: true`; order data
    ///   against the spec v2412 (a `destination` or `comment` over 280 characters, more
    ///   than 10 `metadata` entries, a discount `value` under 0.01 or with more than two
    ///   decimals, or a `VALUE` discount that is not whole kopiykas); a line of the
    ///   basket that cannot be right (see
    ///   [`basket_item`](crate::order::MerchantPaymInfo::basket_item)); an address that is not a
    ///   URL or that a parser reads another way than it is written; a `webHookUrl` that is
    ///   not `https` or `http`; the token cannot be sent; or the client is in test mode and the basket has a split receiver; nothing
    ///   was sent. The amount checks match go-monobank-sdk: the bank refuses such
    ///   amounts.
    /// - [`Error::Transport`](crate::Error::Transport): no answer; the invoice may
    ///   exist.
    /// - [`Error::Decode`](crate::Error::Decode),
    ///   [`Error::ResponseTooLarge`](crate::Error::ResponseTooLarge): the bank answered
    ///   with a success status, but not with an `invoiceId` and a `pageUrl`; the invoice
    ///   may exist.
    ///
    /// # Examples
    ///
    /// ```
    /// use monobank_acquiring::invoice::InvoiceRequest;
    /// use monobank_acquiring::{Currency, Money, calls};
    ///
    /// # fn main() -> monobank_acquiring::Result<()> {
    /// let request = InvoiceRequest::new(Money::new(42_00, Currency::UAH));
    /// let call = calls::create_invoice(&request)?;
    /// assert_eq!(call.request().path()?, "/api/merchant/invoice/create");
    /// // A client sends it and returns the payment page (`page_url`):
    /// // `client.create_invoice(&request).await?` (async) or
    /// // `client.create_invoice(&request)?` (blocking).
    /// # Ok(())
    /// # }
    /// ```
    #[guard(guard_split_lines("create_invoice", request.merchant_paym_info.as_ref()))]
    #[doc(alias = "/api/merchant/invoice/create")]
    #[doc(alias = "create")]
    pub fn create_invoice(&self, request: &InvoiceRequest) -> CreatedInvoice {
        check_invoice_amount(request.payment_type.as_ref(), request.amount)?;
        require_currency(request.ccy)?;
        check_verification_saves_the_card(
            request.payment_type.as_ref(),
            request.save_card_data.as_ref(),
        )?;
        if let Some(info) = &request.merchant_paym_info {
            info.check()?;
        }
        check_return_url(request.redirect_url.as_deref(), "redirectUrl")?;
        check_return_url(request.success_url.as_deref(), "successUrl")?;
        check_return_url(request.fail_url.as_deref(), "failUrl")?;
        check_url(request.webhook_url.as_deref(), "webHookUrl")?;
        answer::of_write(ApiRequest::post(CREATE).json(request)?, MAY_BE_CREATED, "invoiceId")
    }

    /// The invoice's current state: status, card, refunds, saved card.
    ///
    /// `GET /api/merchant/invoice/status?invoiceId=...`.
    /// [Official docs](https://monobank.ua/api-docs/acquiring/methods/ia/get--api--merchant--invoice--status).
    ///
    /// The bank asks not to use it as the main way to follow an invoice: webhooks are.
    /// Call it when a webhook was missed, and to see `expired`: not every expired
    /// invoice sends a webhook (see [`InvoiceStatus`]).
    /// Retried after a temporary failure (it only reads).
    ///
    /// # Errors
    ///
    /// - [`Error::Api`](crate::Error::Api): 400 `BAD_REQUEST`; 403 `FORBIDDEN`; 404
    ///   `NOT_FOUND` (no such invoice); 429 `TMR`; 500 `INTERNAL_ERROR`.
    /// - [`Error::InvalidRequest`](crate::Error::InvalidRequest): `invoice` is blank;
    ///   nothing was sent.
    /// - [`Error::Decode`](crate::Error::Decode): also an answer about another invoice.
    /// - [`Error::Transport`](crate::Error::Transport),
    ///   [`Error::ResponseTooLarge`](crate::Error::ResponseTooLarge).
    #[doc(alias = "/api/merchant/invoice/status")]
    #[doc(alias = "status")]
    pub fn invoice_status(&self, invoice: &InvoiceId) -> Invoice {
        require_id(invoice.as_str(), "the invoice id is empty")?;
        let api = ApiRequest::get(STATUS).query("invoiceId", invoice.as_str());
        // `errCode` of an invoice: why its payment failed.
        let call = answer::json(api).with_code_in_data();
        answer::about(call, "invoiceId", invoice.as_str(), |answer: &Invoice| {
            Some(answer.invoice_id.as_str())
        })
    }

    /// Refunds a paid invoice, in full or in part.
    ///
    /// `POST /api/merchant/invoice/cancel`.
    /// [Official docs](https://monobank.ua/api-docs/acquiring/methods/ia/post--api--merchant--invoice--cancel).
    ///
    /// **`Ok` is not yet a refund**: look at the [`status`](CancelResult::status).
    /// `processing` is a refund under way, whose outcome comes in the invoice's
    /// [`cancel_list`](Invoice::cancel_list), and `failure` one that was not made. Not
    /// retried: a repeat could refund twice.
    ///
    /// A payment in EUR or USD is refunded in UAH, as it was settled (see
    /// [`create_invoice`](Client::create_invoice)). Refunding a EUR payment made with
    /// [`wallet_payment`](Client::wallet_payment) (`wallet/payment`) with a basket was
    /// reported to fail (monobank's developer chat; noted 2026-12-17).
    ///
    /// # Unknown outcome
    ///
    /// After [`Error::Transport`](crate::Error::Transport),
    /// [`Error::Decode`](crate::Error::Decode),
    /// [`Error::ResponseTooLarge`](crate::Error::ResponseTooLarge), or
    /// [`Error::Api`](crate::Error::Api) with a 3xx, 408, a 5xx or a 200 (an `errCode` in it),
    /// the refund may have been accepted. Send no other refund of this invoice, not even a
    /// partial one, until [`cancel_list`](Invoice::cancel_list) of
    /// [`invoice_status`](Client::invoice_status) shows this one by its
    /// [`ext_ref`](CancelRequest::ext_ref), or a person has checked with the bank. Give every
    /// attempt a new `ext_ref` and store it before sending: it tells the attempts apart, but
    /// the bank does not promise to refuse a repeat by it. The guide has [the whole
    /// rule](https://monobank.ishawyha.dev/rust/en/guides/acquiring/refunds/).
    ///
    /// # Errors
    ///
    /// - [`Error::Api`](crate::Error::Api): 400 `WRONG_CANCEL_AMOUNT` (a wrong amount,
    ///   or already refunded), `BAD_REQUEST`; 403 `FORBIDDEN`; 404 `NOT_FOUND`; 429
    ///   `TMR`; 500 `CANCEL_NOT_AVAILABLE` (this payment cannot be refunded) or
    ///   `INTERNAL_ERROR`.
    /// - [`Error::InvalidRequest`](crate::Error::InvalidRequest): the invoice id is
    ///   blank, a partial amount is 0 or less, or the goods of an
    ///   [`item`](CancelRequest::item) cannot be right; nothing was sent.
    /// - [`Error::Transport`](crate::Error::Transport): no answer; the refund may have
    ///   been accepted.
    /// - [`Error::Decode`](crate::Error::Decode),
    ///   [`Error::ResponseTooLarge`](crate::Error::ResponseTooLarge): the bank answered
    ///   with a success status, but not with a `status`; the
    ///   money may have moved.
    #[doc(alias = "/api/merchant/invoice/cancel")]
    #[doc(alias = "refund")]
    pub fn cancel_invoice(&self, request: &CancelRequest) -> CancelResult {
        require_id(request.invoice_id.as_str(), "the invoice id is empty")?;
        if let Some(amount) = request.amount {
            require_positive(
                amount,
                "a partial refund must be positive; use CancelRequest::full to refund all",
            )?;
        }
        check_items(&request.items)?;
        answer::of_write(ApiRequest::post(CANCEL).json(request)?, MAY_BE_REFUNDED, "invoiceId")
    }

    /// Captures a hold, in full or in part; the rest of the blocked money is released.
    ///
    /// `POST /api/merchant/invoice/finalize`.
    /// [Official docs](https://monobank.ua/api-docs/acquiring/methods/ia/post--api--merchant--invoice--finalize).
    ///
    /// The answer `success` says the capture was accepted; the invoice's status says when
    /// it is done. The spec names no other answer: take another
    /// [`status`](FinalizeResult::status) for an unknown outcome. Not retried.
    ///
    /// # Unknown outcome
    ///
    /// After [`Error::Transport`](crate::Error::Transport),
    /// [`Error::Decode`](crate::Error::Decode),
    /// [`Error::ResponseTooLarge`](crate::Error::ResponseTooLarge), or
    /// [`Error::Api`](crate::Error::Api) with a 3xx, 408, a 5xx or a 200 (an `errCode` in it),
    /// the hold may have been captured: read [`invoice_status`](Client::invoice_status).
    /// `success` means that it was. **`hold` in a read soon after does not mean that it was
    /// not**: a capture that was accepted takes a while. Send no other one on it; wait for the
    /// webhook or for the status to change ([`poll_invoice`](Client::poll_invoice)
    /// waits through `hold`). If it stays `hold`, let a person look in the merchant's
    /// cabinet or ask the bank before you capture again: the docs do not say what a second
    /// capture does.
    ///
    /// # Errors
    ///
    /// - [`Error::Api`](crate::Error::Api): 400 `BAD_REQUEST`; 403 `FORBIDDEN`; 404
    ///   `NOT_FOUND`; 429 `TMR`; 500 `INTERNAL_ERROR`.
    /// - [`Error::InvalidRequest`](crate::Error::InvalidRequest): the invoice id is
    ///   blank, the amount is 0 or less, or the goods of an
    ///   [`item`](FinalizeRequest::item) cannot be right; nothing was sent.
    /// - [`Error::Transport`](crate::Error::Transport): no answer; the capture may have
    ///   been accepted.
    /// - [`Error::Decode`](crate::Error::Decode),
    ///   [`Error::ResponseTooLarge`](crate::Error::ResponseTooLarge): the bank answered
    ///   with a success status, but not with a `status`; the
    ///   money may have moved.
    #[doc(alias = "/api/merchant/invoice/finalize")]
    #[doc(alias = "capture")]
    pub fn finalize_invoice(&self, request: &FinalizeRequest) -> FinalizeResult {
        require_id(request.invoice_id.as_str(), "the invoice id is empty")?;
        require_positive(request.amount, "the amount to capture must be positive")?;
        check_items(&request.items)?;
        answer::of_write(ApiRequest::post(FINALIZE).json(request)?, MAY_BE_CAPTURED, "invoiceId")
    }

    /// Closes an invoice that was not paid: its payment page stops working. A paid
    /// invoice is refunded with [`cancel_invoice`](Client::cancel_invoice) instead.
    ///
    /// `POST /api/merchant/invoice/remove`.
    /// [Official docs](https://monobank.ua/api-docs/acquiring/methods/ia/post--api--merchant--invoice--remove).
    ///
    /// Not retried, being a `POST`.
    ///
    /// # Unknown outcome
    ///
    /// After [`Error::Transport`](crate::Error::Transport),
    /// [`Error::ResponseTooLarge`](crate::Error::ResponseTooLarge), or
    /// [`Error::Api`](crate::Error::Api) with a 3xx, 408, a 5xx or a 200 (an `errCode` in it),
    /// the invoice may be closed or not: read [`invoice_status`](Client::invoice_status), and
    /// take it for closed only when it says so.
    ///
    /// # Errors
    ///
    /// - [`Error::Api`](crate::Error::Api): 400 `BAD_REQUEST`; 403 `FORBIDDEN`; 404
    ///   `NOT_FOUND`; 429 `TMR`; 500 `INTERNAL_ERROR`.
    /// - [`Error::InvalidRequest`](crate::Error::InvalidRequest): `invoice` is blank;
    ///   nothing was sent.
    /// - [`Error::Transport`](crate::Error::Transport),
    ///   [`Error::ResponseTooLarge`](crate::Error::ResponseTooLarge).
    #[doc(alias = "/api/merchant/invoice/remove")]
    #[doc(alias = "invalidate")]
    pub fn remove_invoice(&self, invoice: &InvoiceId) -> () {
        require_id(invoice.as_str(), "the invoice id is empty")?;
        let api = ApiRequest::post(REMOVE).json(&InvoiceIdBody {
            invoice_id: invoice,
        })?;
        empty(api, "the invoice may be closed: read it before you repeat the call")
    }

    /// Creates an invoice and pays it with card data the buyer typed in on your site.
    ///
    /// `POST /api/merchant/invoice/payment-direct`.
    /// [Official docs](https://monobank.ua/api-docs/acquiring/methods/ia/post--api--merchant--invoice--payment-direct).
    ///
    /// Only for a merchant with a PCI DSS certificate. If the answer has a
    /// [`tds_url`](PaymentResult::tds_url), send the buyer there for 3-D Secure. Sends
    /// the CMS headers if the client has them. Not retried: a repeat could charge twice.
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
    /// - [`Error::Api`](crate::Error::Api): 400 `BAD_REQUEST`,
    ///   `INVALID_MERCHANT_PAYM_INFO`; 403 `FORBIDDEN`; 429 `TMR`; 500
    ///   `INTERNAL_ERROR`.
    /// - [`Error::InvalidRequest`](crate::Error::InvalidRequest): the amount is 0 or
    ///   less, the currency is 0, a value of the [card](CardData::new) has not its shape, the
    ///   payment type is `verification` (the bank takes `debit` and `hold`
    ///   here), [`InitiationKind::Client`] without a redirect URL, order data against
    ///   the spec v2412, a wrong basket line or address (as for
    ///   [`create_invoice`](Self::create_invoice)), the token cannot be sent, or the
    ///   client is in test mode and the basket has a split receiver; nothing was sent.
    /// - [`Error::Transport`](crate::Error::Transport): no answer; the card may have
    ///   been charged.
    /// - [`Error::Decode`](crate::Error::Decode),
    ///   [`Error::ResponseTooLarge`](crate::Error::ResponseTooLarge): the bank answered
    ///   with a success status, but not with an `invoiceId` and a `status`; the
    ///   money may have moved.
    #[guard(guard_split_lines("payment_direct", request.merchant_paym_info.as_ref()))]
    #[doc(alias = "/api/merchant/invoice/payment-direct")]
    pub fn payment_direct(&self, request: &DirectPaymentRequest) -> PaymentResult {
        // Before the amount: a verification has none, and the type is what is wrong.
        require_no_verification(request.payment_type.as_ref())?;
        require_positive(request.amount.minor(), "the amount must be positive")?;
        require_currency(request.amount.currency())?;
        request.card.check()?;
        if let Some(info) = &request.merchant_paym_info {
            info.check()?;
        }
        // Compared by value, so `Unknown("client")` is checked as `client`.
        let by_client = request
            .initiation_kind
            .as_ref()
            .is_some_and(|kind| kind.as_str() == InitiationKind::Client.as_str());
        if by_client
            && request
                .redirect_url
                .as_deref()
                .is_none_or(|url| url.trim().is_empty())
        {
            return Err(
                InvalidRequest::new("redirectUrl is required with initiationKind client").into(),
            );
        }
        check_return_url(request.redirect_url.as_deref(), "redirectUrl")?;
        check_url(request.webhook_url.as_deref(), "webHookUrl")?;
        let body = DirectPaymentBody {
            amount: request.amount.minor(),
            ccy: request.amount.currency(),
            card_data: CardDataBody {
                pan: &request.card.pan,
                exp: &request.card.exp,
                cvv: &request.card.cvv,
            },
            merchant_paym_info: request.merchant_paym_info.as_ref(),
            webhook_url: request.webhook_url.as_deref(),
            payment_type: request.payment_type.as_ref(),
            save_card_data: request.save_card_data.as_ref(),
            redirect_url: request.redirect_url.as_deref(),
            initiation_kind: request.initiation_kind.as_ref(),
        };
        answer::of_payment(ApiRequest::post(PAYMENT_DIRECT).json(&body)?, MAY_BE_CHARGED)
    }

    /// Pays at once with card data, or Apple Pay or Google Pay data taken out of the
    /// crypto-container, and returns the invoice.
    ///
    /// `POST /api/merchant/invoice/sync-payment`.
    /// [Official docs](https://api.monobank.ua/docs/acquiring.html#tag/Vyklyki-dlya-mercha-z-rozshyrenym-dostupom/paths/~1api~1merchant~1invoice~1sync-payment/post)
    /// (in the `ReDoc` spec `v2410` and the portal spec `v2412`; the portal has no page
    /// for it).
    ///
    /// The bank grants access through its support, to merchants with the needed
    /// certificates. Sends the CMS headers if the client has them. Not retried.
    ///
    /// A client in [`Mode::Test`](crate::Mode::Test) does not refuse this call: its
    /// request has no basket, so it cannot name a split receiver.
    ///
    /// # Unknown outcome
    ///
    /// After [`Error::Transport`](crate::Error::Transport),
    /// [`Error::Decode`](crate::Error::Decode),
    /// [`Error::ResponseTooLarge`](crate::Error::ResponseTooLarge), or
    /// [`Error::Api`](crate::Error::Api) with a 3xx, 408, a 5xx or a 200 (an `errCode` in it),
    /// the card may have been charged: do not call it again. Look for the payment in the
    /// [`statement`](Client::statement) by its [`reference`](SyncPaymentRequest::reference)
    /// (always give one: without it there are only the amount and the time to go by), and
    /// let a person check before you charge again. An id in the error
    /// ([`DecodeError::id`](crate::DecodeError::id), [`ApiError::id`](crate::ApiError::id))
    /// names the invoice to read instead.
    ///
    /// # Errors
    ///
    /// - [`Error::Api`](crate::Error::Api): 400 `BAD_REQUEST`; 403 `FORBIDDEN`; 404
    ///   `NOT_FOUND`; 429 `TMR`; 500 `INTERNAL_ERROR`.
    /// - [`Error::InvalidRequest`](crate::Error::InvalidRequest): the amount is 0 or
    ///   less, the currency is 0, a value of the [card](SyncCardData::new) or
    ///   [device token](DeviceTokenData::new) has not its shape, or the token cannot be sent;
    ///   nothing was sent.
    /// - [`Error::Transport`](crate::Error::Transport): no answer; the card may have
    ///   been charged.
    /// - [`Error::Decode`](crate::Error::Decode),
    ///   [`Error::ResponseTooLarge`](crate::Error::ResponseTooLarge): the bank answered
    ///   with a success status, but not with an id, a `status`, an `amount` and a `ccy`; the
    ///   money may have moved.
    #[doc(alias = "/api/merchant/invoice/sync-payment")]
    pub fn sync_payment(&self, request: &SyncPaymentRequest) -> Invoice {
        require_positive(request.amount.minor(), "the amount must be positive")?;
        require_currency(request.amount.currency())?;
        request.source.check()?;
        answer::of_payment(ApiRequest::post(SYNC_PAYMENT).json(&request.body())?, MAY_BE_CHARGED)
    }

    /// The receipt of a paid invoice, as a base64 PDF.
    ///
    /// `GET /api/merchant/invoice/receipt?invoiceId=...`.
    /// [Official docs](https://monobank.ua/api-docs/acquiring/methods/ia/get--api--merchant--invoice--receipt).
    ///
    /// Does not work with a test token (monobank's docs), so a client in
    /// [`Mode::Test`](crate::Mode::Test) refuses it, with no opt-out; see
    /// [`Mode`](crate::Mode). Retried after a temporary failure (it only reads). To have
    /// the bank e-mail it to the buyer too, use [`send_receipt`](Client::send_receipt).
    ///
    /// # Errors
    ///
    /// - [`Error::Api`](crate::Error::Api): 400 `BAD_REQUEST`; 403 `FORBIDDEN`; 404
    ///   `NOT_FOUND` (no such invoice); 429 `TMR`; 500 `INTERNAL_ERROR`.
    /// - [`Error::InvalidRequest`](crate::Error::InvalidRequest): `invoice` is blank, or
    ///   the client is in test mode; nothing was sent.
    /// - [`Error::Transport`](crate::Error::Transport),
    ///   [`Error::Decode`](crate::Error::Decode),
    ///   [`Error::ResponseTooLarge`](crate::Error::ResponseTooLarge).
    #[guard(guard_receipt("receipt"))]
    #[doc(alias = "/api/merchant/invoice/receipt")]
    pub fn receipt(&self, invoice: &InvoiceId) -> Receipt {
        require_id(invoice.as_str(), "the invoice id is empty")?;
        answer::json(ApiRequest::get(RECEIPT).query("invoiceId", invoice.as_str()))
            .map(|ReceiptWithFile(receipt)| receipt)
    }

    /// The receipt of a paid invoice, which the bank also e-mails to `email`.
    ///
    /// `GET /api/merchant/invoice/receipt?invoiceId=...&email=...`.
    /// [Official docs](https://monobank.ua/api-docs/acquiring/methods/ia/get--api--merchant--invoice--receipt).
    ///
    /// **Not retried**, although a `GET`: if the bank sent the mail and the answer was
    /// lost, a repeat would mail the buyer again. The address goes in the query string,
    /// which the SDK never writes to logs or errors. A client in
    /// [`Mode::Test`](crate::Mode::Test) refuses it, as [`receipt`](Client::receipt).
    ///
    /// # Unknown outcome
    ///
    /// After [`Error::Transport`](crate::Error::Transport),
    /// [`Error::Decode`](crate::Error::Decode),
    /// [`Error::ResponseTooLarge`](crate::Error::ResponseTooLarge), or
    /// [`Error::Api`](crate::Error::Api) with a 3xx, 408, a 5xx or a 200 (an `errCode` in it),
    /// the letter may have been sent: a repeat may send it twice.
    ///
    /// # Errors
    ///
    /// As [`receipt`](Client::receipt), but an answer without the PDF is no error
    /// ([`file`](Receipt::file) is `None`): the letter is what was asked for. Also [`Error::InvalidRequest`](crate::Error::InvalidRequest)
    /// for a blank `email`.
    #[guard(guard_receipt("send_receipt"))]
    #[doc(alias = "/api/merchant/invoice/receipt")]
    pub fn send_receipt(&self, invoice: &InvoiceId, email: &Email) -> Receipt {
        require_id(invoice.as_str(), "the invoice id is empty")?;
        require_id(email.as_str(), "the e-mail address is empty")?;
        let api = ApiRequest::get(RECEIPT)
            .query("invoiceId", invoice.as_str())
            .query("email", email.as_str())
            // The bank mails the receipt each time it is asked.
            .retry(RetryClass::Never)
            .changes_state("the letter may have been sent");
        answer::json(api)
    }

    /// The fiscal checks of an invoice and where each is (a sale, and a return after a
    /// refund).
    ///
    /// For an invoice of a split terminal (MX) the answer holds the checks of every split
    /// receiver that has a register connected, in the order they were made, and each
    /// check names its receiver in
    /// [`split_receiver_id`](FiscalCheck::split_receiver_id).
    ///
    /// `GET /api/merchant/invoice/fiscal-checks?invoiceId=...`.
    /// [Official docs](https://monobank.ua/api-docs/acquiring/extras/prro/get--api--merchant--invoice--fiscal-checks).
    ///
    /// Retried after a temporary failure (it only reads).
    ///
    /// # Errors
    ///
    /// - [`Error::Api`](crate::Error::Api): 400 `BAD_REQUEST`; 403 `FORBIDDEN`; 404
    ///   `NOT_FOUND` (no such invoice); 429 `TMR`; 500 `INTERNAL_ERROR`.
    /// - [`Error::InvalidRequest`](crate::Error::InvalidRequest): `invoice` is blank;
    ///   nothing was sent.
    /// - [`Error::Transport`](crate::Error::Transport),
    ///   [`Error::Decode`](crate::Error::Decode),
    ///   [`Error::ResponseTooLarge`](crate::Error::ResponseTooLarge).
    #[doc(alias = "/api/merchant/invoice/fiscal-checks")]
    pub fn fiscal_checks(&self, invoice: &InvoiceId) -> Vec<FiscalCheck> {
        require_id(invoice.as_str(), "the invoice id is empty")?;
        let api = ApiRequest::get(FISCAL_CHECKS).query("invoiceId", invoice.as_str());
        answer::json(api).map(|body: FiscalChecks| body.checks)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terminal_statuses() {
        for (status, terminal) in [
            ("created", false),
            ("processing", false),
            ("hold", false),
            ("success", true),
            ("failure", true),
            ("reversed", true),
            ("expired", true),
            ("brand_new", false),
        ] {
            assert_eq!(
                InvoiceStatus::from(status).is_terminal(),
                terminal,
                "{status}"
            );
        }
    }

    #[test]
    fn invoice_debug_hides_reference_and_destination() {
        let invoice: Invoice = serde_json::from_str(
            r#"{"invoiceId":"p2_x","status":"success","amount":1,"ccy":980,"reference":"Іваненко order","destination":"for Петро"}"#,
        )
        .unwrap();
        let debug = format!("{invoice:?}");
        assert!(
            debug.contains("p2_x") && debug.contains("Some(***)"),
            "{debug}"
        );
        assert!(
            !debug.contains("Іваненко") && !debug.contains("Петро"),
            "{debug}"
        );
    }

    #[test]
    fn card_data_debug_shows_only_the_mask() {
        let card = CardData::new("4242424242424242", "0642", "123");
        let debug = format!("{card:?}");
        assert!(
            debug.contains("***4242") && !debug.contains("424242"),
            "{debug}"
        );
        assert!(!debug.contains("0642") && !debug.contains("123"), "{debug}");
        let sync = SyncCardData::new("4242424242424242", CardNumberType::Fpan, "0642", "05")
            .cvv("123")
            .cavv("cavv-secret")
            .tavv("tavv-secret");
        let debug = format!("{sync:?}");
        assert!(
            !debug.contains("0642") && !debug.contains("secret"),
            "{debug}"
        );
        assert!(!debug.contains("4242424242424242"), "{debug}");
        let token =
            DeviceTokenData::new("4111111111111111", "0642", "07").cryptogram("tavv-value-9");
        let debug = format!("{token:?}");
        assert!(
            !debug.contains("4111") && !debug.contains("tavv-value-9"),
            "{debug}"
        );
        let request = DirectPaymentRequest::new(Money::new(1, Currency::UAH), card);
        assert!(!format!("{request:?}").contains("4242424242424242"));
    }

    #[test]
    #[allow(deprecated)] // `tips()` is still tested while it exists
    fn invoice_money_accessors() {
        let invoice: Invoice = serde_json::from_str(
            r#"{"invoiceId":"i","status":"success","amount":4200,"ccy":980,"finalAmount":4000,
                "paymentInfo":{"fee":42,"agentFee":7},"tipsInfo":{"employeeId":"e","amount":100},
                "cancelList":null}"#,
        )
        .unwrap();
        assert_eq!(invoice.amount(), Money::new(4200, Currency::UAH));
        assert_eq!(
            invoice.final_amount(),
            Some(Money::new(4000, Currency::UAH))
        );
        assert_eq!(invoice.fee(), Some(Money::new(42, Currency::UAH)));
        assert_eq!(invoice.agent_fee(), Some(Money::new(7, Currency::UAH)));
        assert_eq!(invoice.tips(), Some(Money::new(100, Currency::UAH)));
        assert!(invoice.cancel_list.is_empty());
        let back: Invoice =
            serde_json::from_str(&serde_json::to_string(&invoice).unwrap()).unwrap();
        assert_eq!(back, invoice);
    }
}
