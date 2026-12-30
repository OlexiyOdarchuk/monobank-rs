//! QR cash desks: a printed QR code at a till that the buyer scans to pay.
//!
//! To put an amount on a cash desk, create an invoice with
//! [`InvoiceRequest::qr_id`](crate::invoice::InvoiceRequest::qr_id); to take it off,
//! [`Client::qr_reset_amount`].

use std::fmt;

use monobank_core::{ApiRequest, Result, id_type};
use monobank_types::{Currency, Money};
use serde::{Deserialize, Serialize};

use crate::client::{Client, require_id};
use crate::common::{InvoiceId, ListBody};
use crate::redact::UrlOrigin;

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
    pub qr_id: QrId,
    /// Its short id (`shortQrId`).
    pub short_qr_id: ShortQrId,
    /// Who sets the amount (`amountType`).
    pub amount_type: QrAmountType,
    /// The payment page of the cash desk (`pageUrl`).
    pub page_url: String,
}

impl fmt::Debug for QrCashDesk {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("QrCashDesk")
            .field("qr_id", &self.qr_id)
            .field("short_qr_id", &self.short_qr_id)
            .field("amount_type", &self.amount_type)
            .field("page_url", &UrlOrigin(&self.page_url))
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
    pub short_qr_id: ShortQrId,
    /// The invoice to pay, when an amount is set (`invoiceId`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub invoice_id: Option<InvoiceId>,
    /// The amount in minor units, when one is set (`amount`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub amount: Option<i64>,
    /// Its currency (`ccy`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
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

impl Client {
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
    pub async fn qr_list(&self) -> Result<Vec<QrCashDesk>> {
        Ok(self
            .send::<ListBody<QrCashDesk>>(ApiRequest::get(LIST))
            .await?
            .list)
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
    pub async fn qr_details(&self, qr: &QrId) -> Result<QrDetails> {
        require_id(qr.as_str(), "the QR cash desk id is empty")?;
        self.send(ApiRequest::get(DETAILS).query("qrId", qr.as_str()))
            .await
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
    /// # Errors
    ///
    /// As [`qr_details`](Self::qr_details); also 400 `ORDER_IN_PROGRESS`: the amount
    /// on the cash desk is already being paid.
    #[doc(alias = "/api/merchant/qr/reset-amount")]
    pub async fn qr_reset_amount(&self, qr: &QrId) -> Result<()> {
        require_id(qr.as_str(), "the QR cash desk id is empty")?;
        let api = ApiRequest::post(RESET_AMOUNT).json(&QrIdBody { qr_id: qr })?;
        self.send_empty(api).await
    }
}
