//! Refunds of payments taken on a physical POS terminal. A POS sale has no invoice, so
//! [`Client::cancel_invoice`] cannot refund it; these calls find it by its RRN.

use jiff::Timestamp;
use monobank_core::{ApiRequest, Call, HeaderValue, StatusCode, id_type};
use serde::{Deserialize, Serialize};

use crate::answer::{self, Object, Tells};
#[cfg(feature = "blocking")]
use crate::blocking;
#[cfg(feature = "tokio")]
use crate::client::Client;
use crate::common::instant;
use crate::common::{require_id, require_positive};
use crate::prelude::*;

const CANCEL: &str = "/api/merchant/pos-transaction-cancel";
const CANCEL_STATUS: &str = "/api/merchant/pos-transaction-cancel/status";

pub use crate::common::Rrn;

id_type! {
    /// The id of a POS refund (`cancelRef`), for [`Client::pos_cancel_status`]. The docs
    /// do not say where it comes from: the answer of [`Client::pos_cancel`] has only
    /// `status` and `tranId`, and whether `tranId` is the `cancelRef` is not stated.
    #[doc(alias = "cancelRef")]
    pub struct CancelRef;
}

/// The language of the bank's answer to a POS refund (`Accept-Language`, required).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[non_exhaustive]
pub enum PosLanguage {
    /// Ukrainian (`uk`), the default.
    #[default]
    Uk,
    /// English (`en`).
    En,
}

impl PosLanguage {
    const fn header(self) -> HeaderValue {
        HeaderValue::from_static(match self {
            Self::Uk => "uk",
            Self::En => "en",
        })
    }
}

/// A refund of a POS payment: what [`Client::pos_cancel`] sends.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[must_use]
#[doc(alias = "PosTransactionCancelRequest")]
pub struct PosCancelRequest {
    rrn: Rrn,
    amount: i64,
    #[serde(skip)]
    language: PosLanguage,
}

impl PosCancelRequest {
    /// Refunds `amount` minor units (`amount`) of the POS payment `rrn` (`rrn`). The
    /// amount must be positive and not more than is left after earlier refunds.
    pub fn new(rrn: Rrn, amount: i64) -> Self {
        Self {
            rrn,
            amount,
            language: PosLanguage::default(),
        }
    }

    /// The language of the answer (`Accept-Language`; default `uk`).
    pub fn language(mut self, language: PosLanguage) -> Self {
        self.language = language;
        self
    }
}

/// What [`Client::pos_cancel`] returns: how starting the refund went, not whether the
/// money went back. An answer without a body reads as empty fields.
///
/// Look at [`status`](Self::status): the docs' example of a started refund is `ok`, and they
/// name no other value, so take another one for "not known", not for a refund.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
#[must_use = "the bank may have refused the refund: look at `status`"]
pub struct PosCancelResult {
    /// The status of starting it (`status`; the portal's example is `ok`).
    #[serde(
        default,
        deserialize_with = "crate::answer::text",
        skip_serializing_if = "Option::is_none"
    )]
    pub status: Option<String>,
    /// The refund's transaction (`tranId`). The docs do not say whether it is the
    /// `cancelRef` of [`Client::pos_cancel_status`].
    #[serde(
        default,
        deserialize_with = "crate::answer::text",
        skip_serializing_if = "Option::is_none"
    )]
    pub tran_id: Option<String>,
}

/// A [`PosCancelResult`] that has its status: an answer with a body must say it.
struct Started(PosCancelResult);

impl<'de> Deserialize<'de> for Started {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let Object(result) = Object::<PosCancelResult>::deserialize(deserializer)?;
        match &result.status {
            Some(status) if !monobank_core::is_blank(status) => Ok(Self(result)),
            _ => Err(serde::de::Error::missing_field("status")),
        }
    }
}

monobank_core::string_enum! {
    /// Where a POS refund is (`status`); the docs do not say which values are final.
    pub enum PosRefundStatus {
        /// Created.
        New = "new",
        /// Being processed.
        Processing = "processing",
        /// Done.
        Success = "success",
        /// Declined.
        Rejected = "rejected",
        /// Reversed.
        Reversed = "reversed",
    }
}

/// A POS refund, from [`Client::pos_cancel_status`]. Every field is optional in the
/// docs. The times are kept as the text the bank sends: the spec `v2412` calls them
/// `date-time` and its examples are RFC 3339 (`2026-10-01T10:30:00Z`), but nobody has
/// seen the bank's real values. [`create_time_timestamp`](Self::create_time_timestamp)
/// and [`modify_time_timestamp`](Self::modify_time_timestamp) read them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
pub struct PosRefund {
    /// The refund in minor units (`amount`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub amount: Option<i64>,
    /// The refund's id (`cancelRef`).
    #[serde(
        default,
        deserialize_with = "crate::answer::text",
        skip_serializing_if = "Option::is_none"
    )]
    pub cancel_ref: Option<CancelRef>,
    /// When it was created (`createTime`).
    #[serde(
        default,
        deserialize_with = "crate::answer::date_text",
        skip_serializing_if = "Option::is_none"
    )]
    pub create_time: Option<String>,
    /// When it last changed (`modifyTime`).
    #[serde(
        default,
        deserialize_with = "crate::answer::date_text",
        skip_serializing_if = "Option::is_none"
    )]
    pub modify_time: Option<String>,
    /// The transaction being refunded (`originalTranId`).
    #[serde(
        default,
        deserialize_with = "crate::answer::text",
        skip_serializing_if = "Option::is_none"
    )]
    pub original_tran_id: Option<String>,
    /// The RRN of the original payment (`rrn`).
    #[serde(
        default,
        deserialize_with = "crate::answer::text",
        skip_serializing_if = "Option::is_none"
    )]
    pub rrn: Option<Rrn>,
    /// Where it is (`status`).
    #[serde(
        default,
        deserialize_with = "crate::answer::optional",
        skip_serializing_if = "Option::is_none"
    )]
    pub status: Option<PosRefundStatus>,
}

impl Tells for PosRefund {
    fn tells(&self) -> bool {
        self.status.is_some()
            || self.amount.is_some()
            || self.cancel_ref.is_some()
            || self.original_tran_id.is_some()
    }
}

impl PosRefund {
    /// [`create_time`](Self::create_time) as an instant, if it is a date-time with a UTC
    /// offset (RFC 3339, or the wider ISO 8601 forms jiff reads; a leap second reads as
    /// `:59`); `None` for anything else (a plain date included).
    #[must_use]
    pub fn create_time_timestamp(&self) -> Option<Timestamp> {
        instant(self.create_time.as_deref())
    }

    /// [`modify_time`](Self::modify_time) as an instant, if it is a date-time with a UTC
    /// offset (RFC 3339, or the wider ISO 8601 forms jiff reads; a leap second reads as
    /// `:59`); `None` for anything else (a plain date included).
    #[must_use]
    pub fn modify_time_timestamp(&self) -> Option<Timestamp> {
        instant(self.modify_time.as_deref())
    }
}

monobank_core::endpoints! {
    pub(crate) mod calls;
    #[cfg(feature = "tokio")]
    impl Client via send;
    impl blocking::Client via send;
    /// Starts a refund of a payment taken on a POS terminal, found by its RRN.
    ///
    /// `POST /api/merchant/pos-transaction-cancel`.
    /// [Official docs](https://monobank.ua/api-docs/acquiring/methods/pos/post--api--merchant--pos-transaction-cancel).
    ///
    /// Sends `Accept-Language`, which the bank requires. Its outcome comes in a
    /// `pos_refund` webhook (no schema published) or from
    /// [`pos_cancel_status`](Client::pos_cancel_status). Not retried: the bank documents
    /// no idempotency key, and a repeat could refund twice.
    ///
    /// # Unknown outcome
    ///
    /// After [`Error::Transport`](crate::Error::Transport),
    /// [`Error::Decode`](crate::Error::Decode),
    /// [`Error::ResponseTooLarge`](crate::Error::ResponseTooLarge), or
    /// [`Error::Api`](crate::Error::Api) with a 3xx, 408, a 5xx or a 200 (an `errCode` in it),
    /// the refund may have started. The bank gives no way to find it by the RRN: send no other
    /// refund of this payment until its `pos_refund` webhook came or a person has checked. An
    /// id in the error ([`DecodeError::id`](crate::DecodeError::id),
    /// [`ApiError::id`](crate::ApiError::id)) is the refund's
    /// [`tran_id`](PosCancelResult::tran_id): give it to that person.
    ///
    /// # Errors
    ///
    /// - [`Error::Api`](crate::Error::Api): 400 `BAD_REQUEST` (a wrong field, another
    ///   merchant's payment, more than is left, or not enough balance); 403 `FORBIDDEN`;
    ///   404 `NOT_FOUND` (no payment with this RRN); 429 `TMR`; 500 `INTERNAL_ERROR`.
    /// - [`Error::InvalidRequest`](crate::Error::InvalidRequest): the RRN is blank or the
    ///   amount is 0 or less; nothing was sent.
    /// - [`Error::Transport`](crate::Error::Transport): no answer; the refund may have
    ///   started.
    /// - [`Error::Decode`](crate::Error::Decode),
    ///   [`Error::ResponseTooLarge`](crate::Error::ResponseTooLarge): the bank answered
    ///   with a success status, but not with a `status` (no body at
    ///   all is a started refund: the portal documents none); the
    ///   money may have moved.
    #[doc(alias = "/api/merchant/pos-transaction-cancel")]
    pub fn pos_cancel(&self, request: &PosCancelRequest) -> PosCancelResult {
        require_id(request.rrn.as_str(), "the RRN is empty")?;
        require_positive(request.amount, "the refund must be positive")?;
        let api = ApiRequest::post(CANCEL)
            .json(request)?
            .header("accept-language", request.language.header())
            .expect(&[StatusCode::OK, StatusCode::NO_CONTENT])
            .changes_state(
                "the refund may have started: no call finds it by the RRN, so send no other \
                 until a person has checked",
            );
        // A 200 or 204 with no body is a started refund too: the portal documents no body.
        Call::json(api)
            .with_answer_id("tranId")
            .map(|body: Option<Started>| body.map(|Started(result)| result).unwrap_or_default())
    }

    /// A POS refund of this merchant, by its id, over the last days the bank keeps.
    ///
    /// `GET /api/merchant/pos-transaction-cancel/status?cancelRef=...`.
    /// [Official docs](https://monobank.ua/api-docs/acquiring/methods/pos/get--api--merchant--pos-transaction-cancel--status).
    ///
    /// The docs do not say where `cancelRef` comes from: the refund's answer has only
    /// `status` and `tranId`. Retried after a temporary failure (it only reads).
    ///
    /// # Errors
    ///
    /// - [`Error::Api`](crate::Error::Api): 400 `BAD_REQUEST`; 403 `FORBIDDEN`; 404
    ///   `NOT_FOUND`; 429 `TMR`; 500 `INTERNAL_ERROR`.
    /// - [`Error::InvalidRequest`](crate::Error::InvalidRequest): `cancel` is blank;
    ///   nothing was sent.
    /// - [`Error::Decode`](crate::Error::Decode): also an answer about another refund, or
    ///   one with no status, id or amount.
    /// - [`Error::Transport`](crate::Error::Transport),
    ///   [`Error::ResponseTooLarge`](crate::Error::ResponseTooLarge).
    #[doc(alias = "/api/merchant/pos-transaction-cancel/status")]
    pub fn pos_cancel_status(&self, cancel: &CancelRef) -> PosRefund {
        require_id(cancel.as_str(), "the refund id is empty")?;
        let api = ApiRequest::get(CANCEL_STATUS).query("cancelRef", cancel.as_str());
        answer::about(answer::telling(api), "cancelRef", cancel.as_str(), |refund: &PosRefund| {
            refund.cancel_ref.as_ref().map(CancelRef::as_str)
        })
    }
}
