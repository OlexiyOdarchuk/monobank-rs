//! Client payments. Enable payments for the token at <https://api.monobank.ua/>.
//! Start with [`Client::create_payment`](crate::Client::create_payment).
//! The bank chooses the source card and asks the client to confirm in the app.

use std::fmt;

use serde::Deserialize;

use crate::{Currency, Iban, MaskedPan, Money, Secret, Timestamp};

monobank_core::id_type! {
    #[no_debug]
    /// The bank's `paymentId`, used for status and cancellation.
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
    pub(crate) external_id: ExternalId,
    pub(crate) receiver: Receiver,
    pub(crate) amount: Money,
    pub(crate) purpose: String,
    pub(crate) callback_url: Option<Secret>,
}

impl PaymentRequest {
    /// A payment of at least 100 kopiykas in UAH with a purpose of 3 to 420 characters.
    /// The external id must be unique for the client for 24 hours.
    pub fn new(
        external_id: ExternalId,
        receiver: Receiver,
        amount: Money,
        purpose: impl Into<String>,
    ) -> Self {
        Self {
            external_id,
            receiver,
            amount,
            purpose: purpose.into(),
            callback_url: None,
        }
    }

    /// HTTPS URL (up to 2000 characters) for a POST with the final [`PaymentStatus`].
    /// If omitted, the bank uses the token's webhook if configured. Use a separate
    /// callback URL if [`crate::webhook::Receiver`] handles that webhook. It expects
    /// a statement event, while a payment callback carries a [`PaymentStatus`].
    /// Confirm the status through the API.
    #[doc(alias = "callbackUrl")]
    pub fn callback_url(mut self, url: impl Into<Secret>) -> Self {
        self.callback_url = Some(url.into());
        self
    }
}

/// A Ukrainian IBAN. If supplied, name and code must match the company's details.
///
/// ```
/// use monobank_personal::{Iban, payment::{IbanReceiver, Receiver}};
/// let receiver = Receiver::Iban(IbanReceiver::new(Iban::new("UA213223130000026007233566001"))
///     .name("ТОВ Ромашка")
///     .code("12345678"));
/// ```
#[derive(Clone)]
#[must_use]
pub struct IbanReceiver {
    pub(crate) iban: Iban,
    pub(crate) name: Option<String>,
    pub(crate) code: Option<String>,
}

impl IbanReceiver {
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

/// Destination of a client payment. Only fields for the chosen type go on the wire.
///
/// The wire representation may contain a full card number. Serialization is
/// restricted to the client.
///
/// ```compile_fail
/// # use monobank_personal::payment::Receiver;
/// # fn log(receiver: Receiver) {
/// let _ = serde_json::to_string(&receiver);
/// # }
/// ```
#[derive(Clone)]
pub enum Receiver {
    /// A Ukrainian IBAN.
    Iban(IbanReceiver),
    /// A card by its full number.
    Card {
        /// 13 to 19 digits with a Luhn check digit.
        card: Secret,
    },
    /// A recipient by Ukrainian phone number.
    Phone {
        /// `0XXXXXXXXX` or `380XXXXXXXXX`.
        phone: Secret,
    },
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
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
#[doc(alias = "ClientPaymentCreateResponse")]
pub struct CreatedPayment {
    /// Bank id for subsequent calls.
    pub payment_id: PaymentId,
    /// Initially [`PaymentState::AwaitingConfirmation`].
    pub status: PaymentState,
    /// Deadline for confirmation.
    pub expires_at: Timestamp,
    /// Card chosen by the bank.
    pub payer: Payer,
    /// Name displayed to the payer.
    pub receiver: ReceiverInfo,
}

/// Source card on creation.
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
pub struct Payer {
    /// Card mask.
    pub masked_pan: MaskedPan,
    /// The bank's card type.
    #[serde(rename = "type")]
    pub card_type: CardType,
}

/// Destination on creation.
#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
pub struct ReceiverInfo {
    /// Display name, possibly a full company name for an IBAN.
    pub masked_name: String,
}

/// Destination in a status response.
#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
pub struct StatusReceiver {
    /// Which identifier was used.
    #[serde(rename = "type")]
    pub receiver_type: ReceiverType,
    /// Masked IBAN, card or phone.
    pub masked: String,
    /// Display name.
    pub masked_name: String,
}

/// One debit from one card.
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
pub struct PaymentLeg {
    /// Source card mask.
    pub masked_pan: MaskedPan,
    /// Minor units in [`PaymentStatus::ccy`].
    pub amount: i64,
    /// State of this debit.
    pub status: LegState,
}

/// Payment status, also returned on cancellation and sent to the callback URL.
#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
#[doc(alias = "ClientPaymentStatus")]
pub struct PaymentStatus {
    /// The bank's payment id.
    pub payment_id: PaymentId,
    /// Your identifier.
    pub external_id: ExternalId,
    /// Overall state.
    pub status: PaymentState,
    /// Requested total in minor units.
    pub amount: i64,
    /// Payment currency.
    pub ccy: Currency,
    /// Payment purpose.
    pub purpose: String,
    /// Destination.
    pub receiver: StatusReceiver,
    /// Per-card debits.
    #[serde(default)]
    pub legs: Vec<PaymentLeg>,
    /// Confirmation deadline.
    pub expires_at: Timestamp,
    /// Last status update.
    pub modified: Timestamp,
}

impl PaymentStatus {
    /// Requested total with its currency, even when only partly paid.
    #[must_use]
    pub fn amount(&self) -> Money {
        Money::new(self.amount, self.ccy)
    }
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
    PaymentId,
    ExternalId,
    PaymentRequest,
    IbanReceiver,
    Receiver,
    ReceiverInfo,
    StatusReceiver
);

impl fmt::Debug for PaymentStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PaymentStatus")
            .field("status", &self.status)
            .finish_non_exhaustive()
    }
}
