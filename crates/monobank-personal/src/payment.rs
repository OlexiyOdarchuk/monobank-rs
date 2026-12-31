//! Client payments. Enable payments for the token at <https://api.monobank.ua/>.
//! Start with [`Client::create_payment`](crate::Client::create_payment).
//! The client confirms in the app. Omit [`PaymentRequest::account`] to let the bank pick a card.

use core::fmt;

use serde::de::Error as _;
use serde::{Deserialize, Deserializer};

use crate::prelude::*;
use crate::redact::Redacted;
use crate::{Currency, Iban, MaskedPan, Money, Secret, Timestamp};

monobank_core::id_type! {
    /// The bank's `paymentId`, used for status and cancellation. Not personal data,
    /// so `Debug` shows it: a log line needs it to find the payment.
    pub struct PaymentId;
}

monobank_core::id_type! {
    #[no_debug]
    /// Your `externalId`, unique for this client for 24 hours (up to 50 characters).
    pub struct ExternalId;
}

/// The inputs to [`Client::create_payment`](crate::Client::create_payment).
#[derive(Clone)]
#[must_use]
#[doc(alias = "ClientPaymentCreateRequest")]
pub struct PaymentRequest {
    pub(crate) account: Option<crate::AccountId>,
    pub(crate) external_id: ExternalId,
    pub(crate) payee: Payee,
    pub(crate) amount: Money,
    pub(crate) purpose: String,
    pub(crate) callback_url: Option<Secret>,
}

impl PaymentRequest {
    /// A payment of at least 100 kopiykas in UAH with a purpose of 3 to 420 characters.
    /// The external id must be unique for the client for 24 hours.
    pub fn new(
        external_id: ExternalId,
        payee: Payee,
        amount: Money,
        purpose: impl Into<String>,
    ) -> Self {
        Self {
            account: None,
            external_id,
            payee,
            amount,
            purpose: purpose.into(),
            callback_url: None,
        }
    }

    /// Debit a UAH account from `client_info` (black, white, platinum, iron or fop).
    /// For fop the bank requires a purpose of at least six characters and
    /// [`Payee::Card`] with the owner's black, white, platinum or iron card.
    /// Only the bank can check these rules from the account ID.
    ///
    /// Without this call the bank picks a card by priority: iron, platinum, black.
    pub fn account(mut self, account: crate::AccountId) -> Self {
        self.account = Some(account);
        self
    }

    /// HTTPS URL (up to 2000 characters) for a POST with the final [`PaymentStatus`].
    ///
    /// If omitted, the bank sends that POST to the token's webhook, if one is set
    /// ([`Client::set_webhook`](crate::Client::set_webhook)). There
    /// [`webhook::Receiver`](crate::webhook::Receiver) hands it to your handler as
    /// [`WebhookEvent::Payment`](crate::webhook::WebhookEvent::Payment), or answers
    /// 401 if the callback comes unsigned. Whether and how the bank signs payment
    /// callbacks is not documented and needs a live check, so set a separate URL here
    /// and confirm the status through [`Client::payment_status`](crate::Client::payment_status).
    #[doc(alias = "callbackUrl")]
    pub fn callback_url(mut self, url: impl Into<Secret>) -> Self {
        self.callback_url = Some(url.into());
        self
    }
}

/// A Ukrainian IBAN. If supplied, name and code must match the company's details.
///
/// ```
/// use monobank_personal::{Iban, payment::{IbanPayee, Payee}};
/// let receiver = Payee::iban(IbanPayee::new(Iban::new("UA213223130000026007233566001"))
///     .name("ТОВ Ромашка")
///     .code("12345678"));
/// ```
#[derive(Clone)]
#[must_use]
pub struct IbanPayee {
    pub(crate) iban: Iban,
    pub(crate) name: Option<String>,
    pub(crate) code: Option<String>,
}

impl IbanPayee {
    /// A recipient by IBAN (UA followed by 27 digits).
    pub fn new(iban: Iban) -> Self {
        Self {
            iban,
            name: None,
            code: None,
        }
    }

    /// Recipient name.
    pub fn name(mut self, name: impl Into<String>) -> Self {
        self.name = Some(name.into());
        self
    }

    /// EDRPOU or tax number, up to 20 digits.
    pub fn code(mut self, code: impl Into<String>) -> Self {
        self.code = Some(code.into());
        self
    }
}

/// Destination of a client payment (`receiver` on the wire). Only fields for the
/// chosen type go on the wire. Make one with [`iban`](Self::iban), [`card`](Self::card) or
/// [`phone`](Self::phone).
///
/// The wire representation may contain a full card number. Serialization is
/// restricted to the client.
///
/// ```compile_fail
/// # use monobank_personal::payment::Payee;
/// # fn log(receiver: Payee) {
/// let _ = serde_json::to_string(&receiver);
/// # }
/// ```
#[derive(Clone)]
#[non_exhaustive]
#[doc(alias = "ClientPaymentReceiver")]
pub enum Payee {
    /// A Ukrainian IBAN.
    Iban(IbanPayee),
    /// A card by its full number.
    #[non_exhaustive]
    Card {
        /// 13 to 19 digits with a Luhn check digit.
        card: Secret,
    },
    /// A recipient by Ukrainian phone number.
    #[non_exhaustive]
    Phone {
        /// `0XXXXXXXXX` or `380XXXXXXXXX`.
        phone: Secret,
    },
}

impl Payee {
    /// A Ukrainian IBAN.
    #[must_use]
    pub fn iban(payee: IbanPayee) -> Self {
        Self::Iban(payee)
    }

    /// A card by its full number: 13 to 19 digits with a Luhn check digit.
    #[must_use]
    pub fn card(card: impl Into<Secret>) -> Self {
        Self::Card { card: card.into() }
    }

    /// A recipient by Ukrainian phone number: `0XXXXXXXXX` or `380XXXXXXXXX`.
    #[must_use]
    pub fn phone(phone: impl Into<Secret>) -> Self {
        Self::Phone {
            phone: phone.into(),
        }
    }
}

monobank_core::string_enum! {
    /// Client payment status (`status`).
    pub enum PaymentState {
        /// Waiting for confirmation in the app.
        AwaitingConfirmation = "awaiting_confirmation",
        /// Confirmed and queued.
        Confirmed = "confirmed",
        /// Execution in progress.
        Processing = "processing",
        /// Paid in full.
        Success = "success",
        /// Only some debits succeeded.
        PartiallyCompleted = "partially_completed",
        /// Execution failed.
        Failed = "failed",
        /// Declined by the client.
        Declined = "declined",
        /// Confirmation timed out.
        Expired = "expired",
        /// Cancelled through the API.
        Cancelled = "cancelled",
    }
}

monobank_core::string_enum! {
    /// Source card type.
    pub enum CardType {
        /// White card.
        White = "white",
        /// Sole proprietor account.
        Fop = "fop",
        /// Iron card.
        Iron = "iron",
        /// Platinum card.
        Platinum = "platinum",
        /// Personal card.
        Personal = "personal",
        /// Another card.
        Other = "other",
    }
}

monobank_core::string_enum! {
    /// Type of the masked destination in a status response.
    pub enum ReceiverType {
        /// IBAN.
        Iban = "iban",
        /// Card number.
        Card = "card",
        /// Phone number.
        Phone = "phone",
    }
}

monobank_core::string_enum! {
    /// State of one debit.
    pub enum LegState {
        /// Scheduled.
        Planned = "planned",
        /// Debit in progress.
        Processing = "processing",
        /// Debited.
        Success = "success",
        /// Debit failed.
        Failed = "failed",
    }
}

/// Initial payment awaiting confirmation.
///
/// Only [`payment_id`](Self::payment_id) must be readable: the payment is made by the time
/// this answer comes, so every other field that is missing or of another shape is `None`,
/// and the id is not lost.
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
#[doc(alias = "ClientPaymentCreateResponse")]
pub struct CreatedPayment {
    /// Bank id for subsequent calls. Never empty or blank.
    #[serde(deserialize_with = "usable_id")]
    pub payment_id: PaymentId,
    /// Initially [`PaymentState::AwaitingConfirmation`]. The bank normally sends it. `None`
    /// means unknown, neither confirmed nor paid: ask
    /// [`payment_status`](crate::calls::payment_status).
    #[serde(default, deserialize_with = "crate::wire::readable")]
    pub status: Option<PaymentState>,
    /// Deadline for confirmation.
    #[serde(default, deserialize_with = "crate::wire::readable")]
    pub expires_at: Option<Timestamp>,
    /// Card chosen by the bank.
    #[serde(default, deserialize_with = "crate::wire::readable")]
    pub payer: Option<Payer>,
    /// Name displayed to the payer.
    #[serde(default, deserialize_with = "crate::wire::readable")]
    pub receiver: Option<ReceiverInfo>,
}

/// The id of a payment just made: a number is read as text, and an id that names nothing
/// is an error.
fn usable_id<'de, D: Deserializer<'de>>(deserializer: D) -> Result<PaymentId, D::Error> {
    crate::wire::text_or_number(deserializer)?
        .filter(|id| !monobank_core::is_blank(id))
        .map(PaymentId::new)
        .ok_or_else(|| D::Error::custom("paymentId is null, empty or blank"))
}

/// Source card on creation. `Debug` hides the card mask.
///
/// The spec marks no field required, so each may be missing; the bank normally sends both.
#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
pub struct Payer {
    /// Card mask. The bank normally sends it.
    #[serde(default, deserialize_with = "crate::wire::readable")]
    pub masked_pan: Option<MaskedPan>,
    /// The bank's card type. The bank normally sends it.
    #[serde(default, rename = "type", deserialize_with = "crate::wire::readable")]
    pub card_type: Option<CardType>,
}

/// Destination on creation.
#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
pub struct ReceiverInfo {
    /// Display name, possibly a full company name for an IBAN.
    #[serde(default, deserialize_with = "crate::wire::readable")]
    pub masked_name: Option<String>,
}

/// Destination in a status response.
///
/// The spec marks no field required, so each may be missing; the bank normally sends
/// the type.
#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
pub struct StatusReceiver {
    /// Which identifier was used. The bank normally sends it.
    #[serde(default, rename = "type", deserialize_with = "crate::wire::readable")]
    pub receiver_type: Option<ReceiverType>,
    /// Masked IBAN, card or phone.
    #[serde(default, deserialize_with = "crate::wire::readable")]
    pub masked: Option<String>,
    /// Display name.
    #[serde(default, deserialize_with = "crate::wire::readable")]
    pub masked_name: Option<String>,
}

/// One debit from one card. `Debug` hides the card mask and the amount.
///
/// The spec marks no field required, so each may be missing; the bank normally sends all
/// three.
#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
pub struct PaymentLeg {
    /// Source card mask. The bank normally sends it.
    #[serde(default, deserialize_with = "crate::wire::readable")]
    pub masked_pan: Option<MaskedPan>,
    /// Minor units in [`PaymentStatus::ccy`]. The bank normally sends it; `None` means the
    /// answer left it out, not zero.
    #[serde(default, deserialize_with = "crate::wire::readable")]
    pub amount: Option<i64>,
    /// State of this debit. The bank normally sends it.
    #[serde(default, deserialize_with = "crate::wire::readable")]
    pub status: Option<LegState>,
}

/// Payment status, also returned on cancellation and sent to the callback URL.
///
/// The spec marks no field required. Only [`Self::payment_id`] and [`Self::status`] stay
/// required here: they say which payment this is and what happened to it, so an answer
/// without them tells the caller nothing. Every other field may be missing: match on it
/// (`if let Some(amount) = status.amount`) rather than `unwrap_or_default()`, which would
/// read a missing amount as a real 0.
#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
#[doc(alias = "ClientPaymentStatus")]
pub struct PaymentStatus {
    /// The bank's payment id. Required.
    pub payment_id: PaymentId,
    /// Your identifier. The bank normally sends it.
    #[serde(default, deserialize_with = "crate::wire::readable")]
    pub external_id: Option<ExternalId>,
    /// Overall state. Required.
    pub status: PaymentState,
    /// Requested total in minor units of [`Self::ccy`], even when only partly paid. The bank
    /// normally sends it; `None` means the answer left it out, not zero.
    #[serde(default, deserialize_with = "crate::wire::readable")]
    pub amount: Option<i64>,
    /// Payment currency. The bank normally sends it; `None` also for what is no code, such
    /// as 0.
    #[serde(
        default,
        deserialize_with = "monobank_core::serde_helpers::readable_or_noted"
    )]
    pub ccy: Option<Currency>,
    /// Payment purpose.
    #[serde(default, deserialize_with = "crate::wire::readable")]
    pub purpose: Option<String>,
    /// Destination.
    #[serde(default, deserialize_with = "crate::wire::readable")]
    pub receiver: Option<StatusReceiver>,
    /// Per-card debits. `None` when the answer has none or one of them cannot be read, so
    /// that a list is never shorter than the bank's.
    #[serde(default, deserialize_with = "crate::wire::readable")]
    pub legs: Option<Vec<PaymentLeg>>,
    /// Confirmation deadline.
    #[serde(default, deserialize_with = "crate::wire::readable")]
    pub expires_at: Option<Timestamp>,
    /// Last status update.
    #[serde(default, deserialize_with = "crate::wire::readable")]
    pub modified: Option<Timestamp>,
}

// The request and both destination shapes can contain full personal details.
macro_rules! redacted {
    ($($ty:ident),*) => {$(
        impl fmt::Debug for $ty {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(concat!(stringify!($ty), "(***)"))
            }
        }
    )*};
}

redacted!(
    ExternalId,
    PaymentRequest,
    IbanPayee,
    Payee,
    ReceiverInfo,
    StatusReceiver
);

// Whether a card and an amount came is worth a log line; what they are is not.
impl fmt::Debug for Payer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Payer")
            .field("masked_pan", &self.masked_pan.as_ref().map(|_| Redacted))
            .field("card_type", &self.card_type)
            .finish()
    }
}

impl fmt::Debug for PaymentLeg {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PaymentLeg")
            .field("masked_pan", &self.masked_pan.as_ref().map(|_| Redacted))
            .field("amount", &self.amount.map(|_| Redacted))
            .field("status", &self.status)
            .finish()
    }
}

impl fmt::Debug for PaymentStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PaymentStatus")
            .field("payment_id", &self.payment_id)
            .field("status", &self.status)
            .finish_non_exhaustive()
    }
}
