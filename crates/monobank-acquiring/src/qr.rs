//! QR cash desks: a printed QR code at a till that the buyer scans to pay.
//!
//! To put an amount on a cash desk, create an invoice with
//! [`InvoiceRequest::qr_id`](crate::invoice::InvoiceRequest::qr_id); to take it off,
//! [`Client::qr_reset_amount`].

use core::fmt;

use monobank_core::{ApiRequest, id_type};
use monobank_types::{Currency, Money};
use serde::{Deserialize, Serialize};

use crate::answer;
#[cfg(feature = "blocking")]
use crate::blocking;
#[cfg(feature = "tokio")]
use crate::client::Client;
use crate::common::InvoiceId;
use crate::common::empty;
use crate::common::require_id;
use crate::prelude::*;
use crate::redact::origin_opt;

const DETAILS: &str = "/api/merchant/qr/details";
const RESET_AMOUNT: &str = "/api/merchant/qr/reset-amount";
const LIST: &str = "/api/merchant/qr/list";

id_type! {
    /// The id of a QR cash desk (`qrId`), to set or reset its amount.
    #[doc(alias = "qrId")]
    pub struct QrId;
}

id_type! {
    /// The short id of a QR cash desk (`shortQrId`, `OBJE`), printed under the code.
    #[doc(alias = "shortQrId")]
    pub struct ShortQrId;
}

monobank_core::string_enum! {
    /// Who sets the amount of a cash desk (`amountType`).
    pub enum QrAmountType {
        /// The merchant, with an invoice.
        Merchant = "merchant",
        /// The buyer.
        Client = "client",
        /// A fixed amount.
        Fix = "fix",
    }
}

/// A QR cash desk, from [`Client::qr_list`].
///
/// `Debug` shows the page as its origin.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
#[doc(alias = "QrListItem")]
pub struct QrCashDesk {
    /// The cash desk's id (`qrId`).
    #[serde(deserialize_with = "crate::answer::id")]
    pub qr_id: QrId,
    /// Its short id (`shortQrId`).
    #[serde(deserialize_with = "crate::answer::id")]
    pub short_qr_id: ShortQrId,
    /// Who sets the amount (`amountType`). The spec requires it; `None` if it is missing or
    /// unreadable, so that one desk does not lose the list.
    #[serde(
        default,
        deserialize_with = "crate::answer::lenient",
        skip_serializing_if = "Option::is_none"
    )]
    pub amount_type: Option<QrAmountType>,
    /// The payment page of the cash desk (`pageUrl`); `None` as for
    /// [`amount_type`](Self::amount_type).
    #[serde(
        default,
        deserialize_with = "crate::answer::text",
        skip_serializing_if = "Option::is_none"
    )]
    pub page_url: Option<String>,
}

impl fmt::Debug for QrCashDesk {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("QrCashDesk")
            .field("qr_id", &self.qr_id)
            .field("short_qr_id", &self.short_qr_id)
            .field("amount_type", &self.amount_type)
            .field("page_url", &origin_opt(self.page_url.as_ref()))
            .finish()
    }
}

/// A cash desk and the amount on it, from [`Client::qr_details`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
#[doc(alias = "QrDetailsResponse")]
pub struct QrDetails {
    /// Its short id (`shortQrId`).
    #[serde(deserialize_with = "crate::answer::id")]
    pub short_qr_id: ShortQrId,
    /// The invoice to pay, when an amount is set (`invoiceId`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub invoice_id: Option<InvoiceId>,
    /// The amount in minor units, when one is set (`amount`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub amount: Option<i64>,
    /// Its currency (`ccy`); `None` if missing or no code, such as 0.
    #[serde(
        default,
        deserialize_with = "monobank_core::serde_helpers::readable_or_noted",
        skip_serializing_if = "Option::is_none"
    )]
    pub ccy: Option<Currency>,
}

impl QrDetails {
    /// The amount on the cash desk as [`Money`], when one is set.
    #[must_use]
    pub fn amount(&self) -> Option<Money> {
        Some(Money::new(self.amount?, self.ccy?))
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct QrIdBody<'a> {
    qr_id: &'a QrId,
}

monobank_core::endpoints! {
    pub(crate) mod calls;
    #[cfg(feature = "tokio")]
    impl Client via send;
    impl blocking::Client via send;
    /// The merchant's QR cash desks.
    ///
    /// `GET /api/merchant/qr/list`.
    /// [Official docs](https://monobank.ua/api-docs/acquiring/methods/qr/get--api--merchant--qr--list).
    ///
    /// Retried after a temporary failure (it only reads).
    ///
    /// # Errors
    ///
    /// - [`Error::Api`](crate::Error::Api): 403 `FORBIDDEN`; 429 `TMR`; 500
    ///   `INTERNAL_ERROR`.
    /// - [`Error::InvalidRequest`](crate::Error::InvalidRequest): the token cannot be
    ///   sent; nothing was sent.
    /// - [`Error::Transport`](crate::Error::Transport),
    ///   [`Error::Decode`](crate::Error::Decode),
    ///   [`Error::ResponseTooLarge`](crate::Error::ResponseTooLarge).
    #[doc(alias = "/api/merchant/qr/list")]
    pub fn qr_list(&self) -> Vec<QrCashDesk> {
        answer::list(ApiRequest::get(LIST))
    }

    /// A cash desk and the amount on it; only for activated cash desks.
    ///
    /// `GET /api/merchant/qr/details?qrId=...`.
    /// [Official docs](https://monobank.ua/api-docs/acquiring/methods/qr/get--api--merchant--qr--details).
    ///
    /// Retried after a temporary failure (it only reads).
    ///
    /// # Errors
    ///
    /// - [`Error::Api`](crate::Error::Api): 400 `BAD_REQUEST` (a wrong id); 403
    ///   `FORBIDDEN`; 404 `NOT_FOUND`; 429 `TMR`; 500 `INTERNAL_ERROR`.
    /// - [`Error::InvalidRequest`](crate::Error::InvalidRequest): `qr` is blank;
    ///   nothing was sent.
    /// - [`Error::Transport`](crate::Error::Transport),
    ///   [`Error::Decode`](crate::Error::Decode),
    ///   [`Error::ResponseTooLarge`](crate::Error::ResponseTooLarge).
    #[doc(alias = "/api/merchant/qr/details")]
    pub fn qr_details(&self, qr: &QrId) -> QrDetails {
        require_id(qr.as_str(), "the QR cash desk id is empty")?;
        answer::json(ApiRequest::get(DETAILS).query("qrId", qr.as_str()))
    }

    /// Takes the amount off a cash desk. The bank does not document whether its invoice
    /// can still be paid after that: go by the invoice's webhook or status.
    ///
    /// `POST /api/merchant/qr/reset-amount`.
    /// [Official docs](https://monobank.ua/api-docs/acquiring/methods/qr/post--api--merchant--qr--reset-amount).
    ///
    /// Not retried, being a `POST` (a repeat would do no harm, but the bank does not
    /// say so).
    ///
    /// # Unknown outcome
    ///
    /// After [`Error::Transport`](crate::Error::Transport),
    /// [`Error::ResponseTooLarge`](crate::Error::ResponseTooLarge), or
    /// [`Error::Api`](crate::Error::Api) with a 3xx, 408, a 5xx or a 200 (an `errCode` in it),
    /// the amount may be off or not: read [`qr_details`](Client::qr_details).
    ///
    /// # Errors
    ///
    /// As [`qr_details`](Client::qr_details); also 400 `ORDER_IN_PROGRESS`: the amount
    /// on the cash desk is already being paid.
    #[doc(alias = "/api/merchant/qr/reset-amount")]
    pub fn qr_reset_amount(&self, qr: &QrId) -> () {
        require_id(qr.as_str(), "the QR cash desk id is empty")?;
        let api = ApiRequest::post(RESET_AMOUNT).json(&QrIdBody { qr_id: qr })?;
        empty(
            api,
            "the amount may be off the desk: read the desk before you repeat the call",
        )
    }
}
