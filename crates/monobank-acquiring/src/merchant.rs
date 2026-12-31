//! The merchant itself: its details, the bank's key for webhooks, the statement,
//! submerchants and employees.

use core::fmt;

use jiff::Timestamp;
use monobank_core::{ApiRequest, InvalidRequest, id_type};
use monobank_types::{Currency, Money};
use serde::{Deserialize, Serialize};

use crate::answer;
#[cfg(feature = "blocking")]
use crate::blocking;
#[cfg(feature = "tokio")]
use crate::client::Client;
use crate::common::{Iban, InvoiceId, MaskedPan, Rrn, SplitReceiverId, SubmerchantCode};
use crate::prelude::*;
// Deprecated, but the SDK still reads the employee list while the bank answers it.
#[allow(deprecated)]
use crate::common::EmployeeId;
use crate::invoice::InvoiceStatus;
use crate::qr::ShortQrId;
use crate::redact::{KeysOnly, Redacted, redact_opt};

const DETAILS: &str = "/api/merchant/details";
const PUBKEY: &str = "/api/merchant/pubkey";
const STATEMENT: &str = "/api/merchant/statement";
const SUBMERCHANTS: &str = "/api/merchant/submerchant/list";
const EMPLOYEES: &str = "/api/merchant/employee/list";

id_type! {
    /// The merchant's id in acquiring (`merchantId`).
    #[doc(alias = "merchantId")]
    pub struct MerchantId;
}

/// The merchant a token belongs to, from [`Client::merchant_details`].
///
/// `Debug` hides the name and the code: a merchant can be a
/// sole trader (ФОП), whose name is a person's and whose code is their tax number.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
#[doc(alias = "MerchantDetailsResponse")]
pub struct MerchantDetails {
    /// The merchant's id (`merchantId`).
    #[serde(deserialize_with = "crate::answer::id")]
    pub merchant_id: MerchantId,
    /// The merchant's name (`merchantName`); `None` if missing or unreadable.
    #[serde(
        default,
        deserialize_with = "crate::answer::text",
        skip_serializing_if = "Option::is_none"
    )]
    pub merchant_name: Option<String>,
    /// The merchant's ЄДРПОУ code (`edrpou`), or a sole trader's tax number;
    /// `None` if missing or unreadable.
    #[serde(
        default,
        deserialize_with = "crate::answer::text",
        skip_serializing_if = "Option::is_none"
    )]
    pub edrpou: Option<String>,
}

impl fmt::Debug for MerchantDetails {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MerchantDetails")
            .field("merchant_id", &self.merchant_id)
            .field("merchant_name", &redact_opt(self.merchant_name.as_ref()))
            .field("edrpou", &redact_opt(self.edrpou.as_ref()))
            .finish()
    }
}

/// The bank's public key that signs acquiring webhooks (`X-Sign`), from
/// [`Client::pubkey`].
///
/// `key` is the base64 of a PEM document with an ECDSA (P-256) public key, as the bank
/// sends it. This call does not check signatures: [`webhook::Receiver`] and
/// [`webhook::verify`] do.
///
/// [`webhook::Receiver`]: crate::webhook::Receiver
/// [`webhook::verify`]: crate::webhook::verify
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
#[doc(alias = "PubkeyResponse")]
pub struct MerchantPubKey {
    /// The key: base64 of a PEM document (`key`).
    #[serde(deserialize_with = "crate::answer::not_blank")]
    pub key: String,
}

/// Which part of the statement [`Client::statement`] reads.
///
/// ```
/// use jiff::{Timestamp, ToSpan};
/// use monobank_acquiring::merchant::StatementQuery;
///
/// let now = Timestamp::now();
/// let week = StatementQuery::since(now - 168.hours()).to(now);
/// # let _ = week;
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
#[must_use]
pub struct StatementQuery {
    from: Timestamp,
    to: Option<Timestamp>,
    code: Option<SubmerchantCode>,
}

impl StatementQuery {
    /// Operations from `from` on (`from`, sent as whole Unix seconds). It must be after
    /// 1970-01-01T00:00:00Z: [`Client::statement`] refuses an earlier one without
    /// sending, as the bank would read a zero `from` as "no start".
    pub fn since(from: Timestamp) -> Self {
        Self {
            from,
            to: None,
            code: None,
        }
    }

    /// Operations up to `to` (`to`, whole Unix seconds); not before `from`.
    pub fn to(mut self, to: Timestamp) -> Self {
        self.to = Some(to);
        self
    }

    /// Only the operations of this submerchant's terminal (`code`).
    pub fn submerchant(mut self, code: SubmerchantCode) -> Self {
        self.code = Some(code);
        self
    }
}

monobank_core::string_enum! {
    /// How a statement operation was paid (`paymentScheme`).
    pub enum PaymentScheme {
        /// Paid in full.
        Full = "full",
        /// Buy now, pay in 30 days.
        BnplLater30 = "bnpl_later_30",
        /// Pay in 4 parts.
        BnplParts4 = "bnpl_parts_4",
    }
}

/// A refund in the statement (`cancelList[]` of a [`StatementItem`]).
///
/// `Debug` hides the card mask.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
pub struct StatementRefund {
    /// The refunded amount in minor units (`amount`).
    pub amount: i64,
    /// Its currency (`ccy`).
    #[serde(deserialize_with = "crate::answer::currency")]
    pub ccy: Currency,
    /// When it was made (`date`); `None` if missing or unreadable.
    #[serde(
        default,
        deserialize_with = "crate::answer::date",
        skip_serializing_if = "Option::is_none"
    )]
    pub date: Option<Timestamp>,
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
    /// The card the money went back to (`maskedPan`).
    #[serde(
        default,
        deserialize_with = "crate::answer::text",
        skip_serializing_if = "Option::is_none"
    )]
    pub masked_pan: Option<MaskedPan>,
}

impl StatementRefund {
    /// The refunded amount as [`Money`].
    #[must_use]
    pub fn amount(&self) -> Money {
        Money::new(self.amount, self.ccy)
    }
}

/// A receiver's part of a split payment (`splitReceiverList[]` of a [`StatementItem`]),
/// as the spec `v2412` describes it. Amounts are in minor units of the operation's
/// currency.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
pub struct StatementSplit {
    /// The receiver (`splitReceiverId`).
    #[serde(
        default,
        deserialize_with = "crate::answer::text",
        skip_serializing_if = "Option::is_none"
    )]
    pub split_receiver_id: Option<SplitReceiverId>,
    /// The part of the payment that goes to the receiver (`amount`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub amount: Option<i64>,
    /// What the receiver gets after settlement (`profit`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profit: Option<i64>,
    /// The agent's commission on this part, when the invoice was created with
    /// `agentFeePercent` (`agentFee`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_fee: Option<i64>,
}

/// An operation of the statement, from [`Client::statement`].
///
/// `Debug` hides the card mask, the free text of `reference` and `destination`, which
/// may name the buyer, and the values of `metadata` (its keys are shown).
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
#[doc(alias = "MerchantStatementItem")]
pub struct StatementItem {
    /// The invoice that was paid (`invoiceId`).
    #[serde(deserialize_with = "crate::answer::id")]
    pub invoice_id: InvoiceId,
    /// Where it is (`status`: `hold`, `processing`, `success`, `failure`).
    #[serde(deserialize_with = "crate::answer::not_blank")]
    pub status: InvoiceStatus,
    /// The card that paid (`maskedPan`).
    #[serde(
        default,
        deserialize_with = "crate::answer::text",
        skip_serializing_if = "Option::is_none"
    )]
    pub masked_pan: Option<MaskedPan>,
    /// When the operation was made (`date`); `None` if missing or unreadable.
    #[serde(
        default,
        deserialize_with = "crate::answer::date",
        skip_serializing_if = "Option::is_none"
    )]
    pub date: Option<Timestamp>,
    /// How it was paid (`paymentScheme`).
    #[serde(
        default,
        deserialize_with = "crate::answer::lenient",
        skip_serializing_if = "Option::is_none"
    )]
    pub payment_scheme: Option<PaymentScheme>,
    /// The amount in minor units (`amount`); see [`amount()`](Self::amount).
    pub amount: i64,
    /// What the merchant gets after settlement, in minor units (`profitAmount`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profit_amount: Option<i64>,
    /// The agent's commission in minor units, when the invoice was created with
    /// `agentFeePercent` (`agentFee`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_fee: Option<i64>,
    /// The receivers of a split payment (`splitReceiverList`).
    #[serde(default, deserialize_with = "crate::answer::null_as_default")]
    pub split_receiver_list: Vec<StatementSplit>,
    /// The currency (`ccy`).
    #[serde(deserialize_with = "crate::answer::currency")]
    pub ccy: Currency,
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
    /// Your reference (`reference`).
    #[serde(
        default,
        deserialize_with = "crate::answer::text",
        skip_serializing_if = "Option::is_none"
    )]
    pub reference: Option<String>,
    /// The QR cash desk that took it (`shortQrId`).
    #[serde(
        default,
        deserialize_with = "crate::answer::text",
        skip_serializing_if = "Option::is_none"
    )]
    pub short_qr_id: Option<ShortQrId>,
    /// The purpose of the payment (`destination`).
    #[serde(
        default,
        deserialize_with = "crate::answer::text",
        skip_serializing_if = "Option::is_none"
    )]
    pub destination: Option<String>,
    /// The refunds (`cancelList`).
    #[serde(default, deserialize_with = "crate::answer::null_as_default")]
    pub cancel_list: Vec<StatementRefund>,
    /// Your own data given in
    /// [`MerchantPaymInfo::metadata`](crate::order::MerchantPaymInfo::metadata)
    /// (`metadata`; an object of at most 10 entries in the spec `v2412`). The spec
    /// names no type for the values, so they are kept as any JSON, and a `metadata`
    /// that is not an object reads as empty rather than failing the statement.
    #[serde(default, deserialize_with = "crate::common::object_or_empty")]
    pub metadata: serde_json::Map<String, serde_json::Value>,
}

impl fmt::Debug for StatementItem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StatementItem")
            .field("invoice_id", &self.invoice_id)
            .field("status", &self.status)
            .field("masked_pan", &self.masked_pan)
            .field("date", &self.date)
            .field("payment_scheme", &self.payment_scheme)
            .field("amount", &self.amount)
            .field("profit_amount", &self.profit_amount)
            .field("agent_fee", &self.agent_fee)
            .field("split_receiver_list", &self.split_receiver_list)
            .field("ccy", &self.ccy)
            .field("approval_code", &self.approval_code)
            .field("rrn", &self.rrn)
            .field("reference", &redact_opt(self.reference.as_ref()))
            .field("short_qr_id", &self.short_qr_id)
            .field("destination", &redact_opt(self.destination.as_ref()))
            .field("cancel_list", &self.cancel_list)
            .field(
                "metadata",
                &KeysOnly(self.metadata.keys().map(String::as_str).collect()),
            )
            .finish()
    }
}

impl StatementItem {
    /// The amount as [`Money`].
    #[must_use]
    pub fn amount(&self) -> Money {
        Money::new(self.amount, self.ccy)
    }

    /// What the merchant gets after settlement as [`Money`].
    #[must_use]
    pub fn profit_amount(&self) -> Option<Money> {
        Some(Money::new(self.profit_amount?, self.ccy))
    }

    /// The agent's commission as [`Money`].
    #[must_use]
    pub fn agent_fee(&self) -> Option<Money> {
        Some(Money::new(self.agent_fee?, self.ccy))
    }
}

/// The statement's `{"list": [...]}`. The list must be there: an answer without it would read
/// as "no payments". `null` is an empty one, as elsewhere in the bank's answers.
#[derive(Deserialize)]
pub(crate) struct StatementBody {
    #[serde(deserialize_with = "crate::answer::null_as_default")]
    pub(crate) list: Vec<StatementItem>,
}

/// A submerchant's terminal, from [`Client::submerchants`].
///
/// `Debug` hides the owner's name, tax code and IBAN: a submerchant may be a person.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct Submerchant {
    /// The terminal's code (`code`), for [`InvoiceRequest::submerchant`](crate::invoice::InvoiceRequest::submerchant).
    #[serde(deserialize_with = "crate::answer::id")]
    pub code: SubmerchantCode,
    /// The owner's ЄДРПОУ or tax number (`edrpou`); `None` if missing or unreadable.
    #[serde(
        default,
        deserialize_with = "crate::answer::text",
        skip_serializing_if = "Option::is_none"
    )]
    pub edrpou: Option<String>,
    /// The owner's IBAN (`iban`). The spec requires it; `None` if it is missing or
    /// unreadable, so that one terminal does not lose the list.
    #[serde(
        default,
        deserialize_with = "crate::answer::text",
        skip_serializing_if = "Option::is_none"
    )]
    pub iban: Option<Iban>,
    /// The owner's name (`owner`).
    #[serde(
        default,
        deserialize_with = "crate::answer::text",
        skip_serializing_if = "Option::is_none"
    )]
    pub owner: Option<String>,
}

impl fmt::Debug for Submerchant {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Submerchant")
            .field("code", &self.code)
            .field("edrpou", &redact_opt(self.edrpou.as_ref()))
            .field("iban", &self.iban)
            .field("owner", &redact_opt(self.owner.as_ref()))
            .finish()
    }
}

/// An employee who can get tips, from [`Client::employees`].
///
/// `Debug` hides the name and the free text of `extRef`.
#[allow(deprecated)] // the derived impls name the deprecated types
#[deprecated(
    since = "1.0.0",
    note = "gone from monobank's current acquiring docs (spec v2412 and the portal); \
            may stop working"
)]
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
pub struct Employee {
    /// The employee's id in acquiring (`id`), for
    /// [`InvoiceRequest::tips_employee`](crate::invoice::InvoiceRequest::tips_employee).
    #[serde(deserialize_with = "crate::answer::id")]
    pub id: EmployeeId,
    /// The name the merchant gave the bank (`name`).
    pub name: String,
    /// The employee's id in your system (`extRef`).
    #[serde(
        default,
        deserialize_with = "crate::answer::text",
        skip_serializing_if = "Option::is_none"
    )]
    pub ext_ref: Option<String>,
}

// The deprecated type still hides the name in `Debug`.
#[allow(deprecated)]
impl fmt::Debug for Employee {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Employee")
            .field("id", &self.id)
            .field("name", &Redacted)
            .field("ext_ref", &redact_opt(self.ext_ref.as_ref()))
            .finish()
    }
}

monobank_core::endpoints! {
    pub(crate) mod calls;
    #[cfg(feature = "tokio")]
    impl Client via send;
    impl blocking::Client via send;
    /// The merchant this token belongs to. A cheap way to check a token.
    ///
    /// `GET /api/merchant/details`.
    /// [Official docs](https://monobank.ua/api-docs/acquiring/methods/ia/get--api--merchant--details).
    ///
    /// Retried after a temporary failure (it only reads).
    ///
    /// # Errors
    ///
    /// - [`Error::Api`](crate::Error::Api): 403 `FORBIDDEN` (the token is wrong); 429
    ///   `TMR`; 500 `INTERNAL_ERROR`.
    /// - [`Error::InvalidRequest`](crate::Error::InvalidRequest): the token cannot be
    ///   sent; nothing was sent.
    /// - [`Error::Transport`](crate::Error::Transport),
    ///   [`Error::Decode`](crate::Error::Decode),
    ///   [`Error::ResponseTooLarge`](crate::Error::ResponseTooLarge).
    #[doc(alias = "/api/merchant/details")]
    pub fn merchant_details(&self) -> MerchantDetails {
        answer::json(ApiRequest::get(DETAILS))
    }

    /// The bank's public key that signs webhooks (`X-Sign`).
    ///
    /// `GET /api/merchant/pubkey`.
    /// [Official docs](https://monobank.ua/api-docs/acquiring/dev/webhooks/get--api--merchant--pubkey).
    ///
    /// The key changes rarely: keep it, and fetch it again when a signature does not
    /// verify. Retried after a temporary failure (it only reads).
    ///
    /// # Errors
    ///
    /// As [`merchant_details`](Client::merchant_details).
    #[doc(alias = "/api/merchant/pubkey")]
    pub fn pubkey(&self) -> MerchantPubKey {
        answer::json(ApiRequest::get(PUBKEY))
    }

    /// The merchant's operations over a period, newest first.
    ///
    /// `GET /api/merchant/statement?from=...&to=...&code=...`.
    /// [Official docs](https://monobank.ua/api-docs/acquiring/extras/statement/get--api--merchant--statement).
    ///
    /// Retried after a temporary failure (it only reads).
    ///
    /// # Errors
    ///
    /// - [`Error::Api`](crate::Error::Api): 400 `BAD_REQUEST` (a wrong period); 403
    ///   `FORBIDDEN`; 429 `TMR`; 500 `INTERNAL_ERROR`.
    /// - [`Error::InvalidRequest`](crate::Error::InvalidRequest): `from` is not after
    ///   1970-01-01T00:00:00Z, or `to` is before `from`; nothing was sent.
    /// - [`Error::Decode`](crate::Error::Decode): also an answer without its `list`, which
    ///   is not the same as no operations.
    /// - [`Error::Transport`](crate::Error::Transport),
    ///   [`Error::ResponseTooLarge`](crate::Error::ResponseTooLarge).
    ///
    /// # Examples
    ///
    /// ```
    /// use jiff::{Timestamp, ToSpan};
    /// use monobank_acquiring::calls;
    /// use monobank_acquiring::merchant::StatementQuery;
    ///
    /// # fn main() -> monobank_acquiring::Result<()> {
    /// let since = Timestamp::now() - 24.hours();
    /// let call = calls::statement(&StatementQuery::since(since))?;
    /// assert_eq!(call.request().path()?, "/api/merchant/statement");
    /// // A client sends it and returns the rows: `client.statement(&query).await?`
    /// // (async) or `client.statement(&query)?` (blocking).
    /// # Ok(())
    /// # }
    /// ```
    #[doc(alias = "/api/merchant/statement")]
    pub fn statement(&self, query: &StatementQuery) -> Vec<StatementItem> {
        let from = query.from.as_second();
        if from <= 0 {
            return Err(
                InvalidRequest::new("the statement must start after 1970-01-01T00:00:00Z").into(),
            );
        }
        let to = query.to.map(Timestamp::as_second);
        if to.is_some_and(|to| to < from) {
            return Err(InvalidRequest::new("the statement ends before it starts").into());
        }
        let api = ApiRequest::get(STATEMENT)
            .query("from", from.to_string())
            .query_opt("to", to.map(|to| to.to_string()))
            .query_opt("code", query.code.as_ref().map(SubmerchantCode::as_str));
        answer::json(api).map(|body: StatementBody| body.list)
    }

    /// The submerchants' terminals, for the few merchants who must name one when they
    /// create an invoice.
    ///
    /// `GET /api/merchant/submerchant/list`.
    /// [Official docs](https://monobank.ua/api-docs/acquiring/integrations/marketplace-and-agents/get--api--merchant--submerchant--list).
    ///
    /// Retried after a temporary failure (it only reads).
    ///
    /// # Errors
    ///
    /// As [`merchant_details`](Client::merchant_details).
    #[doc(alias = "/api/merchant/submerchant/list")]
    pub fn submerchants(&self) -> Vec<Submerchant> {
        answer::list(ApiRequest::get(SUBMERCHANTS))
    }

    /// The employees who can get tips.
    ///
    /// `GET /api/merchant/employee/list`.
    /// [Official docs](https://api.monobank.ua/docs/acquiring.html) (the `ReDoc` spec
    /// `v2410`; the portal no longer lists it).
    ///
    /// Retried after a temporary failure (it only reads).
    ///
    /// # Errors
    ///
    /// As [`merchant_details`](Client::merchant_details).
    #[doc(alias = "/api/merchant/employee/list")]
    #[deprecated(
        since = "1.0.0",
        note = "gone from monobank's current acquiring docs (spec v2412 and the portal); \
                may stop working"
    )]
    #[allow(deprecated)] // it returns the deprecated `Employee`
    pub fn employees(&self) -> Vec<Employee> {
        answer::list(ApiRequest::get(EMPLOYEES))
    }
}
