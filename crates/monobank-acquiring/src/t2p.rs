//! Terminals in a smartphone (tap to phone, T2P): the merchant's phones that take cards,
//! and the status of a payment one of them took.

use core::fmt;

use monobank_core::{ApiRequest, id_type};
use monobank_types::{Currency, Money};
use serde::{Deserialize, Serialize};

use crate::answer::{self, Tells};
#[cfg(feature = "blocking")]
use crate::blocking;
#[cfg(feature = "tokio")]
use crate::client::Client;
use crate::common::require_id;
use crate::common::{MaskedPan, Rrn};
use crate::prelude::*;
use crate::redact::redact_opt;

const TERMINALS: &str = "/api/merchant/t2p/terminal/list";
const PAYMENT_STATUS: &str = "/api/merchant/t2p/terminal/payment/external/status";

id_type! {
    /// Your id of a T2P payment (`externalPaymentId`): the `id` you put in the deeplink
    /// that started it. Keep it: it is the only way to ask for the payment's status.
    #[doc(alias = "externalPaymentId")]
    pub struct ExternalPaymentId;
}

/// A terminal in a smartphone, from [`Client::t2p_terminals`]. `Debug` hides its name,
/// which is free text.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct T2pTerminal {
    /// The terminal's code (`code`).
    #[serde(deserialize_with = "crate::answer::id")]
    pub code: String,
    /// Its name (`name`).
    #[serde(
        default,
        deserialize_with = "crate::answer::text",
        skip_serializing_if = "Option::is_none"
    )]
    pub name: Option<String>,
    /// The terminal id (`terminal`).
    #[serde(
        default,
        deserialize_with = "crate::answer::text",
        skip_serializing_if = "Option::is_none"
    )]
    pub terminal: Option<String>,
}

impl fmt::Debug for T2pTerminal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("T2pTerminal")
            .field("code", &self.code)
            .field("name", &redact_opt(self.name.as_ref()))
            .field("terminal", &self.terminal)
            .finish()
    }
}

monobank_core::string_enum! {
    /// What a T2P operation does (`paymentType`).
    pub enum T2pPaymentType {
        /// A purchase.
        Purchase = "purchase",
        /// A refund.
        Refund = "refund",
        /// A reversal (the docs do not say how it differs from a refund).
        Reverse = "reverse",
    }
}

monobank_core::string_enum! {
    /// Where a T2P payment is (`status`).
    pub enum T2pStatus {
        /// Not final yet.
        Pending = "pending",
        /// Paid.
        Success = "success",
        /// Declined; final.
        Rejected = "rejected",
        /// The terminal did not answer; the docs do not say whether this is final.
        TxpDoesNotAnswer = "txp_does_not_answer",
        /// Not completed; final.
        TransactionNotCompleted = "transaction_not_completed",
    }
}

/// A T2P payment, from [`Client::t2p_payment_status`]; the same body the bank posts to
/// `callbackSuccess` and `callbackFail`.
///
/// The card fields (`maskedPan`, `cardMask`, `approvalCode`, `rrn`, `responseCode`,
/// `countryCard`) come only after the bank has built the statement entry, 10 to 30
/// seconds after `success`. On a failed payment most fields may be missing and
/// [`error_message`](Self::error_message) says why. `Debug` hides the card mask.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
pub struct T2pPayment {
    /// The bank (`bank`).
    #[serde(
        default,
        deserialize_with = "crate::answer::text",
        skip_serializing_if = "Option::is_none"
    )]
    pub bank: Option<String>,
    /// The terminal that took it (`terminal`).
    #[serde(
        default,
        deserialize_with = "crate::answer::text",
        skip_serializing_if = "Option::is_none"
    )]
    pub terminal: Option<String>,
    /// What it does (`paymentType`).
    #[serde(
        default,
        deserialize_with = "crate::answer::lenient",
        skip_serializing_if = "Option::is_none"
    )]
    pub payment_type: Option<T2pPaymentType>,
    /// The amount in minor units (`amount`); see [`amount()`](Self::amount).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub amount: Option<i64>,
    /// The currency as an alpha-3 code (`ccy`, `"UAH"`): unlike the rest of acquiring,
    /// not a number. See [`currency()`](Self::currency).
    #[serde(
        default,
        deserialize_with = "crate::answer::text",
        skip_serializing_if = "Option::is_none"
    )]
    pub ccy: Option<String>,
    /// Where it is (`status`). The spec does not require it.
    #[serde(
        default,
        deserialize_with = "crate::answer::optional",
        skip_serializing_if = "Option::is_none"
    )]
    pub status: Option<T2pStatus>,
    /// The bank's id of the payment (`internalPaymentId`).
    #[serde(
        default,
        deserialize_with = "crate::answer::text",
        skip_serializing_if = "Option::is_none"
    )]
    pub internal_payment_id: Option<String>,
    /// Your id of the payment (`externalPaymentId`).
    #[serde(
        default,
        deserialize_with = "crate::answer::text",
        skip_serializing_if = "Option::is_none"
    )]
    pub external_payment_id: Option<ExternalPaymentId>,
    /// The transaction (`transactionId`).
    #[serde(
        default,
        deserialize_with = "crate::answer::text",
        skip_serializing_if = "Option::is_none"
    )]
    pub transaction_id: Option<String>,
    /// The masked card number (`maskedPan`).
    #[serde(
        default,
        deserialize_with = "crate::answer::text",
        skip_serializing_if = "Option::is_none"
    )]
    pub masked_pan: Option<MaskedPan>,
    /// The card's brand, despite the name (`cardMask`; `Visa` or `visa`).
    #[serde(
        default,
        deserialize_with = "crate::answer::text",
        skip_serializing_if = "Option::is_none"
    )]
    pub card_mask: Option<String>,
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
    /// When it was made, in UTC (`dataTime`, the bank's spelling), as text: the docs
    /// write `YYYY-MM-DD HH:MM:SS`.
    #[serde(
        default,
        deserialize_with = "crate::answer::text",
        skip_serializing_if = "Option::is_none"
    )]
    pub data_time: Option<String>,
    /// The authorization response code (`responseCode`; `1` is success).
    #[serde(
        default,
        deserialize_with = "crate::answer::text",
        skip_serializing_if = "Option::is_none"
    )]
    pub response_code: Option<String>,
    /// The country of the card's bank (`countryCard`).
    #[serde(
        default,
        deserialize_with = "crate::answer::text",
        skip_serializing_if = "Option::is_none"
    )]
    pub country_card: Option<String>,
    /// Why it failed (`errorMessage`).
    #[serde(
        default,
        deserialize_with = "crate::answer::text",
        skip_serializing_if = "Option::is_none"
    )]
    pub error_message: Option<String>,
}

/// The one list the bank says may be missing: when the merchant has no terminals.
#[derive(Deserialize)]
pub(crate) struct TerminalsBody {
    #[serde(default, deserialize_with = "crate::answer::null_as_default")]
    list: Vec<T2pTerminal>,
}

impl Tells for T2pPayment {
    fn tells(&self) -> bool {
        self.status.is_some()
            || self.amount.is_some()
            || self.external_payment_id.is_some()
            || self.internal_payment_id.is_some()
            || self.transaction_id.is_some()
    }
}

impl T2pPayment {
    /// The currency, read from its alpha-3 or numeric code.
    #[must_use]
    pub fn currency(&self) -> Option<Currency> {
        self.ccy.as_deref()?.parse().ok()
    }

    /// The amount as [`Money`], when both the amount and a known currency are there.
    #[must_use]
    pub fn amount(&self) -> Option<Money> {
        Some(Money::new(self.amount?, self.currency()?))
    }
}

monobank_core::endpoints! {
    pub(crate) mod calls;
    #[cfg(feature = "tokio")]
    impl Client via send;
    impl blocking::Client via send;
    /// The merchant's terminals in smartphones.
    ///
    /// `GET /api/merchant/t2p/terminal/list`.
    /// [Official docs](https://monobank.ua/api-docs/acquiring/integrations/t2p-android/get--api--merchant--t2p--terminal--list).
    ///
    /// Retried after a temporary failure (it only reads).
    ///
    /// # Errors
    ///
    /// - [`Error::Api`](crate::Error::Api): 400 `BAD_REQUEST`; 403 `FORBIDDEN`; 404
    ///   `NOT_FOUND`; 429 `TMR`; 500 `INTERNAL_ERROR`.
    /// - [`Error::InvalidRequest`](crate::Error::InvalidRequest): the token cannot be
    ///   sent; nothing was sent.
    /// - [`Error::Transport`](crate::Error::Transport),
    ///   [`Error::Decode`](crate::Error::Decode),
    ///   [`Error::ResponseTooLarge`](crate::Error::ResponseTooLarge).
    #[doc(alias = "/api/merchant/t2p/terminal/list")]
    pub fn t2p_terminals(&self) -> Vec<T2pTerminal> {
        answer::with_list::<TerminalsBody, T2pTerminal>(ApiRequest::get(TERMINALS), "list")
            .map(|body| body.list)
    }

    /// A T2P payment of the last 90 days, by your id of it.
    ///
    /// `GET /api/merchant/t2p/terminal/payment/external/status?externalPaymentId=...`.
    /// [Official docs](https://monobank.ua/api-docs/acquiring/integrations/t2p-android/get--api--merchant--t2p--terminal--payment--external--status).
    ///
    /// A fallback for missed callbacks. The bank asks for at most one request in 5
    /// seconds per payment; a client [rate limiter](crate::ClientBuilder::rate_limiter)
    /// keyed per call gets the payment id as its key. Retried after a temporary failure
    /// (it only reads).
    ///
    /// # Errors
    ///
    /// - [`Error::Api`](crate::Error::Api): 400 `BAD_REQUEST`; 403 `FORBIDDEN`; 404
    ///   `NOT_FOUND` (not in the last 90 days); 500 `INTERNAL_ERROR`.
    /// - [`Error::InvalidRequest`](crate::Error::InvalidRequest): `payment` is blank;
    ///   nothing was sent.
    /// - [`Error::Decode`](crate::Error::Decode): also an answer about another payment
    ///   (two UUIDs are compared without the case of their letters), or one with no status, id
    ///   or amount.
    /// - [`Error::Transport`](crate::Error::Transport),
    ///   [`Error::ResponseTooLarge`](crate::Error::ResponseTooLarge).
    #[doc(alias = "/api/merchant/t2p/terminal/payment/external/status")]
    pub fn t2p_payment_status(&self, payment: &ExternalPaymentId) -> T2pPayment {
        require_id(payment.as_str(), "the payment id is empty")?;
        let api = ApiRequest::get(PAYMENT_STATUS)
            .query("externalPaymentId", payment.as_str())
            .limiter_key(payment.as_str());
        let asked = payment.clone();
        answer::telling(api).and_then(move |answer: T2pPayment| {
            let other = answer
                .external_payment_id
                .as_ref()
                .is_some_and(|id| !monobank_core::is_same_id(asked.as_str(), id.as_str()));
            if other {
                Err(answer::another_object(PAYMENT_STATUS).into())
            } else {
                Ok(answer)
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_terminals_debug_hides_its_name() {
        let terminal = T2pTerminal {
            code: "c-1".into(),
            name: Some("Ivan's phone".into()),
            terminal: Some("MI000001".into()),
        };
        let debug = format!("{terminal:?}");
        assert!(!debug.contains("Ivan"), "{debug}");
        assert!(
            debug.contains("***") && debug.contains("MI000001"),
            "{debug}"
        );
    }
}
