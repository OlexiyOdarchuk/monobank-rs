//! Payments from the company's account: prepare one, then follow its state.

use core::fmt;
use core::ops::RangeInclusive;

use monobank_core::{ApiRequest, Call, IdempotencyKey, Result, endpoints};
use monobank_types::{Currency, Money};
use serde::ser::SerializeStruct;
use serde::{Deserialize, Serialize, Serializer};

#[cfg(feature = "blocking")]
use crate::blocking;
#[cfg(feature = "tokio")]
use crate::client::Client;
use crate::common::{
    ExternalReference, Iban, PaymentId, invalid, no_control, not_blank, require_iban, require_id,
    require_lines, require_text,
};
use crate::prelude::*;
use crate::redact::{Initial, Redacted};

const PREPARE: &str = "/ext/v1/payment/prepare";
const STATE: &str = "/ext/v1/payment/{id}/state";
const STATE_BY_REFERENCE: &str = "/ext/v1/payment/state";

/// The largest amount of one payment or salary row, in minor units (`maximum` of the
/// spec: 100 000 000.00 UAH).
pub(crate) const MAX_AMOUNT: i64 = 10_000_000_000;

pub(crate) const AMOUNT_RULE: &str =
    "an amount must be 1 to 10000000000 minor units (0.01 to 100000000.00)";

/// Whether the amount is within `1..=MAX_AMOUNT` minor units, as the spec bounds it:
/// zero or less is a bug of the caller, not a payment.
pub(crate) fn is_amount(minor: i64) -> bool {
    (1..=MAX_AMOUNT).contains(&minor)
}

/// Refuses a text whose length in characters is outside what the spec allows.
fn check_length(value: &str, range: RangeInclusive<usize>, what: &'static str) -> Result<()> {
    if range.contains(&value.chars().count()) {
        Ok(())
    } else {
        Err(invalid(what))
    }
}

/// Refuses a code and a name that are the other way round: both are text, so nothing else
/// tells a caller. `messages` are for a code without a digit and for a name that is a code.
fn check_not_swapped(code: &str, name: &str, messages: [&'static str; 2]) -> Result<()> {
    let [code_is_name, name_is_code] = messages;
    let code = code.trim();
    let is_number =
        code.chars().any(|c| c.is_ascii_digit()) || code.chars().all(|c| c.is_ascii_alphabetic());
    if !is_number {
        return Err(invalid(code_is_name));
    }
    let name = name.trim();
    if (8..=10).contains(&name.len()) && name.chars().all(|c| c.is_ascii_digit()) {
        return Err(invalid(name_is_code));
    }
    Ok(())
}

/// Who gets the money (`receiver`).
///
/// `Debug` hides the code and shows the name's first letter: the receiver may be a
/// person.
#[derive(Clone, PartialEq, Eq, Serialize)]
#[must_use]
pub struct PaymentReceiver {
    iban: Iban,
    edrpou: String,
    name: String,
}

impl PaymentReceiver {
    /// The receiver's account (`iban`), ЄДРПОУ or tax number (`edrpou`) and name
    /// (`name`: a company's name, or a person's full name for a person's account).
    ///
    /// The code comes before the name. The other way round the payment is refused before
    /// sending: a name of 8 to 10 digits and nothing else is a code, and a code without a
    /// digit is a name, unless it is all Latin letters, as a passport number may be. Neither
    /// is checked further: the spec gives no form for them.
    pub fn new(iban: Iban, edrpou: impl Into<String>, name: impl Into<String>) -> Self {
        Self {
            iban,
            edrpou: edrpou.into(),
            name: name.into(),
        }
    }
}

impl fmt::Debug for PaymentReceiver {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PaymentReceiver")
            .field("iban", &self.iban)
            .field("edrpou", &Redacted)
            .field("name", &Initial(&self.name))
            .finish()
    }
}

/// Who really pays a budget payment (`ultimateDebit`, `UltimateDebitDto`); the bank
/// ignores it for other payments.
///
/// `Debug` hides both fields.
#[derive(Clone, PartialEq, Eq, Serialize)]
#[must_use]
#[doc(alias = "UltimateDebitDto")]
pub struct UltimateDebit {
    id: String,
    name: String,
}

impl UltimateDebit {
    /// The payer's ЄДРПОУ, tax number or document (`id`) and name (`name`, 3 to 240
    /// characters).
    ///
    /// The other way round the payment is refused before sending, by the rule of
    /// [`PaymentReceiver::new`].
    pub fn new(id: impl Into<String>, name: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
        }
    }
}

impl fmt::Debug for UltimateDebit {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("UltimateDebit")
            .field("id", &Redacted)
            .field("name", &Initial(&self.name))
            .finish()
    }
}

/// A payment to prepare with [`Client::prepare_payment`](crate::LinkClient::prepare_payment) (`CreatePaymentRequest`).
///
/// ```
/// use monobank_business::payments::{PaymentReceiver, PaymentRequest};
/// use monobank_business::{ExternalReference, Iban};
/// use monobank_business::{Currency, Money};
///
/// let payment = PaymentRequest::new(
///     Iban::new("UA293220010000026000000000001"),
///     PaymentReceiver::new(
///         Iban::new("UA213223130000026007233566001"),
///         "21133352",
///         "ТОВ \"Приклад\"",
///     ),
///     "Оплата за рахунком 42 від 01.12.2026, без ПДВ",
///     Money::new(1_500_00, Currency::UAH),
/// )
/// .external_reference(ExternalReference::new("invoice-42"));
/// # let _ = payment;
/// ```
#[derive(Clone, PartialEq, Eq)]
#[must_use]
#[doc(alias = "CreatePaymentRequest")]
pub struct PaymentRequest {
    sender_iban: Iban,
    receiver: PaymentReceiver,
    destination: String,
    amount: Money,
    pay_code: Option<String>,
    additional_info: Option<String>,
    external_reference: Option<ExternalReference>,
    ultimate_debit: Option<UltimateDebit>,
}

impl PaymentRequest {
    /// A payment of `amount` from the company's account `sender_iban` (`senderIban`)
    /// to `receiver`, with the purpose `destination` (`destination`, 6 to 420
    /// characters).
    ///
    /// `amount` is sent as `amount` (minor units, 1 to 10 000 000 000) and `currency`
    /// (the ISO number as text). The spec: "На даний момент єдина можлива валюта - 980
    /// (гривня)".
    pub fn new(
        sender_iban: Iban,
        receiver: PaymentReceiver,
        destination: impl Into<String>,
        amount: Money,
    ) -> Self {
        Self {
            sender_iban,
            receiver,
            destination: destination.into(),
            amount,
            pay_code: None,
            additional_info: None,
            external_reference: None,
            ultimate_debit: None,
        }
    }

    /// The payment code of a budget payment (`payCode`, 3 characters such as `"058"`).
    /// A budget payment's purpose must then read
    /// `{payCode} {additionalInfo} ЄДРПОУ {your company's ЄДРПОУ}`.
    pub fn pay_code(mut self, code: impl Into<String>) -> Self {
        self.pay_code = Some(code.into());
        self
    }

    /// More about a budget payment (`additionalInfo`, 6 to 130 characters). The spec's
    /// pattern `.{6,130}` takes any character but a line break: LF, CR, U+2028 and U+2029.
    /// Every other control character passes, a tab too.
    pub fn additional_info(mut self, info: impl Into<String>) -> Self {
        self.additional_info = Some(info.into());
        self
    }

    /// Your id of the payment (`externalReference`, 3 to 256 characters), to find it
    /// with [`Client::payment_state_by_reference`](crate::LinkClient::payment_state_by_reference) and
    /// [`Client::statement_payment`](crate::LinkClient::statement_payment).
    pub fn external_reference(mut self, reference: ExternalReference) -> Self {
        self.external_reference = Some(reference);
        self
    }

    /// Who really pays a budget payment (`ultimateDebit`).
    pub fn ultimate_debit(mut self, payer: UltimateDebit) -> Self {
        self.ultimate_debit = Some(payer);
        self
    }
}

impl PaymentRequest {
    /// The limits of the texts in the spec, counted in characters.
    fn check_texts(&self) -> Result<()> {
        check_length(
            &self.destination,
            6..=420,
            "the payment purpose (destination) must have 6 to 420 characters",
        )?;
        if let Some(code) = &self.pay_code {
            no_control(code, "the payment code (payCode)")?;
            check_length(
                code,
                3..=3,
                "the payment code (payCode) must have 3 characters",
            )?;
        }
        if let Some(info) = &self.additional_info {
            const WHAT: &str = "additionalInfo must have 6 to 130 characters and no line break";
            check_length(info, 6..=130, WHAT)?;
            // The spec's pattern is `.{6,130}`, and `.` is any character but the line
            // terminators of ECMA-262: these four. Every other control character passes.
            if info.contains(['\n', '\r', '\u{2028}', '\u{2029}']) {
                return Err(invalid(WHAT));
            }
        }
        if let Some(reference) = &self.external_reference {
            check_length(
                reference.as_str(),
                3..=256,
                "externalReference must have 3 to 256 characters",
            )?;
        }
        if let Some(payer) = &self.ultimate_debit {
            check_length(
                &payer.name,
                3..=240,
                "the payer's name (ultimateDebit.name) must have 3 to 240 characters",
            )?;
        }
        Ok(())
    }
}

impl fmt::Debug for PaymentRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PaymentRequest")
            .field("sender_iban", &self.sender_iban)
            .field("receiver", &self.receiver)
            .field("destination", &Redacted)
            .field("amount", &self.amount)
            .field("pay_code", &self.pay_code.as_ref().map(|_| Redacted))
            .field(
                "additional_info",
                &self.additional_info.as_ref().map(|_| Redacted),
            )
            .field("external_reference", &self.external_reference)
            .field("ultimate_debit", &self.ultimate_debit)
            .finish()
    }
}

impl Serialize for PaymentRequest {
    fn serialize<S: Serializer>(&self, serializer: S) -> core::result::Result<S::Ok, S::Error> {
        let mut s = serializer.serialize_struct("CreatePaymentRequest", 9)?;
        s.serialize_field("senderIban", &self.sender_iban)?;
        s.serialize_field("receiver", &self.receiver)?;
        s.serialize_field("destination", &self.destination)?;
        s.serialize_field("amount", &self.amount.minor())?;
        s.serialize_field(
            "currency",
            &format!("{:03}", self.amount.currency().numeric()),
        )?;
        if let Some(code) = &self.pay_code {
            s.serialize_field("payCode", code)?;
        }
        if let Some(info) = &self.additional_info {
            s.serialize_field("additionalInfo", info)?;
        }
        if let Some(reference) = &self.external_reference {
            s.serialize_field("externalReference", reference)?;
        }
        if let Some(payer) = &self.ultimate_debit {
            s.serialize_field("ultimateDebit", payer)?;
        }
        s.end()
    }
}

/// The answer to [`Client::prepare_payment`](crate::LinkClient::prepare_payment) (`CreatePaymentResponse`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
#[doc(alias = "CreatePaymentResponse")]
pub struct PreparedPayment {
    /// The payment's id (`id`), for [`Client::payment_state`](crate::LinkClient::payment_state).
    #[serde(deserialize_with = "not_blank")]
    pub id: PaymentId,
}

monobank_core::string_enum! {
    /// Where a prepared payment is (`state`).
    pub enum PaymentState {
        /// Prepared, not yet sent to be carried out: it waits to be signed.
        Draft = "DRAFT",
        /// Declined before it was carried out (cancelled before signing, or for
        /// another reason); it will not be carried out.
        Declined = "DECLINED",
        /// Being carried out: read its outcome with
        /// [`Client::statement_payment`](crate::LinkClient::statement_payment).
        InStatement = "IN_STATEMENT",
    }
}

/// The state of a prepared payment (`GetPaymentStateResponse`), from
/// [`Client::payment_state`](crate::LinkClient::payment_state) and [`Client::payment_state_by_reference`](crate::LinkClient::payment_state_by_reference).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
#[doc(alias = "GetPaymentStateResponse")]
pub struct PaymentStatus {
    /// The payment's id (`id`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<PaymentId>,
    /// Where it is (`state`).
    #[serde(deserialize_with = "not_blank")]
    pub state: PaymentState,
}

endpoints! {
    /// The pure forms of the payments endpoints, gathered in [`calls`](crate::calls).
    pub(crate) mod payments_calls;
    #[cfg(feature = "tokio")]
    impl Client via send;
    impl blocking::Client via send;

    /// Prepares a payment from the company's account. The bank keeps it as a draft
    /// until someone with the right signs it in the business cabinet or the app; only
    /// then is it carried out.
    ///
    /// `POST /ext/v1/payment/prepare` with `Idempotency-Key`.
    /// [Official docs](https://corp-api.monobank.ua/docs/#tag/payment-operations/operation/prepare-payment).
    ///
    /// `key` makes the call safe to repeat: the bank answers a repeat with the same key
    /// with the first payment, not a second one. Make one key per payment
    /// ([`IdempotencyKey::new`]) and keep it until you know the outcome. With the key
    /// the SDK repeats the call itself after a network error or a 5xx.
    ///
    /// When [`Error::may_have_been_done`](crate::Error::may_have_been_done) is true for the
    /// call's error (no answer, a 5xx that outlived the retries, a 200 that is a refusal or
    /// cannot be read, a 4xx to a repeat after an attempt that may have arrived), the bank may
    /// have the payment: call again **with the same key**, or look it up with
    /// [`payment_state_by_reference`](crate::LinkClient::payment_state_by_reference). Never retry
    /// with a new key: that is a second payment.
    ///
    /// # Errors
    ///
    /// - [`Error::InvalidRequest`](crate::Error::InvalidRequest): the amount is not in
    ///   hryvnias or not 1 to 10 000 000 000 kopiyky, an account is not an IBAN, a given
    ///   text is empty or blank (a blank `payCode` or `additionalInfo` is left to the bank if its length fits) or
    ///   has a control character (the purpose may have line breaks and tabs, `additionalInfo`
    ///   any but a line break), the receiver's code and name are swapped (see
    ///   [`PaymentReceiver::new`]), or a text is outside its length (purpose 6 to 420
    ///   characters, `payCode` 3, `additionalInfo` 6 to 130 and no line break,
    ///   `externalReference` 3 to 256, the payer's name 3 to 240); nothing was sent.
    /// - [`Error::Api`](crate::Error::Api): 400 for a request the bank refuses (its
    ///   [`description`](crate::ApiError::description) says why); 403 for a wrong
    ///   token or a token without the right to pay; 406. A 5xx: the bank may have the
    ///   payment, see above.
    ///   A 200 with an `errCode` is this error too: the payment may exist, and
    ///   [`ApiError::id`](crate::ApiError::id) names it if the bank sent its id.
    /// - [`Error::Decode`](crate::Error::Decode): the answer has no payment id, or a
    ///   blank one (an empty body included). The bank may have the payment: see above.
    /// - [`Error::Transport`](crate::Error::Transport),
    ///   [`Error::ResponseTooLarge`](crate::Error::ResponseTooLarge): see above.
    ///
    /// # Examples
    ///
    /// ```
    /// use monobank_business::payments::{PaymentReceiver, PaymentRequest};
    /// use monobank_business::{Currency, ExternalReference, Iban, IdempotencyKey, Money, calls};
    ///
    /// # fn main() -> monobank_business::Result<()> {
    /// let payment = PaymentRequest::new(
    ///     Iban::new("UA293220010000026000000000001"),
    ///     PaymentReceiver::new(Iban::new("UA213223130000026007233566001"), "21133352", "ТОВ \"Приклад\""),
    ///     "Оплата за рахунком 42, без ПДВ",
    ///     Money::new(1_500_00, Currency::UAH),
    /// )
    /// .external_reference(ExternalReference::new("invoice-42"));
    /// // Store the key with the payment before sending, and reuse it on a retry.
    /// let key = IdempotencyKey::new()?;
    /// // The async client: `let prepared = client.prepare_payment(&payment, &key).await?;`,
    /// // then `client.payment_state(&prepared.id).await?`.
    /// let call = calls::prepare_payment(&payment, &key)?;
    /// assert_eq!(call.request().headers().get_str("idempotency-key"), Some(key.as_str()));
    /// # Ok(())
    /// # }
    /// ```
    #[doc(alias = "/ext/v1/payment/prepare")]
    #[doc(alias = "prepare-payment")]
    pub fn prepare_payment(
        &self,
        payment: &PaymentRequest,
        key: &IdempotencyKey,
    ) -> PreparedPayment {
        if payment.amount.currency() != Currency::UAH {
            return Err(invalid(
                "corp-api pays in hryvnias only (currency 980): use Currency::UAH",
            ));
        }
        if !is_amount(payment.amount.minor()) {
            return Err(invalid(AMOUNT_RULE));
        }
        require_iban(&payment.sender_iban, "the sender's account (senderIban)")?;
        require_lines(
            &payment.destination,
            "the payment purpose (destination)",
        )?;
        // The spec lists these as `required` in `PaymentRequestReceiver` and
        // `UltimateDebitDto`, which in JSON Schema only means the key is present.
        // Refusing an empty or whitespace-only value is the SDK's own rule: no real
        // IBAN, code, name or payer id is blank, and the bank's 400 would not say which.
        let receiver = &payment.receiver;
        require_iban(&receiver.iban, "the receiver's account (receiver.iban)")?;
        require_text(&receiver.edrpou, "the receiver's code (receiver.edrpou)")?;
        require_text(&receiver.name, "the receiver's name (receiver.name)")?;
        check_not_swapped(
            &receiver.edrpou,
            &receiver.name,
            [
                "the receiver's code (receiver.edrpou) has no digit: is it the name?",
                "the receiver's name (receiver.name) is 8 to 10 digits: is it the code?",
            ],
        )?;
        if let Some(payer) = &payment.ultimate_debit {
            require_text(&payer.id, "the payer's id (ultimateDebit.id)")?;
            require_text(&payer.name, "the payer's name (ultimateDebit.name)")?;
            check_not_swapped(
                &payer.id,
                &payer.name,
                [
                    "the payer's id (ultimateDebit.id) has no digit: is it the name?",
                    "the payer's name (ultimateDebit.name) is 8 to 10 digits: is it the id?",
                ],
            )?;
        }
        // Three spaces pass the spec's length, but neither lookup could then find the
        // payment.
        if let Some(reference) = &payment.external_reference {
            require_text(reference.as_str(), "externalReference")?;
        }
        payment.check_texts()?;
        let request = ApiRequest::post(PREPARE)
            .json(payment)?
            .idempotency_key(key.clone());
        Call::json(request).with_answer_id("id")
    }

    /// The state of a prepared payment, by the bank's id.
    ///
    /// `GET /ext/v1/payment/{id}/state`.
    /// [Official docs](https://corp-api.monobank.ua/docs/#tag/payment-operations/operation/get-payment-state).
    ///
    /// Retried after a temporary failure (it only reads).
    ///
    /// # Errors
    ///
    /// - [`Error::InvalidRequest`](crate::Error::InvalidRequest): `id` is empty or
    ///   blank; nothing was sent.
    /// - [`Error::Api`](crate::Error::Api): 400, 403, 406 as the spec lists them.
    /// - [`Error::Transport`](crate::Error::Transport),
    ///   [`Error::Decode`](crate::Error::Decode) (a blank `state` included),
    ///   [`Error::ResponseTooLarge`](crate::Error::ResponseTooLarge).
    #[doc(alias = "/ext/v1/payment/{id}/state")]
    #[doc(alias = "get-payment-state")]
    pub fn payment_state(&self, id: &PaymentId) -> PaymentStatus {
        require_id(id.as_str(), "the payment id")?;
        ApiRequest::get(STATE).param("id", id.as_str())
    }

    /// The state of a prepared payment, by your id: when the answer to
    /// [`prepare_payment`](crate::LinkClient::prepare_payment) was lost, this finds the payment
    /// by the [`external_reference`](PaymentRequest::external_reference) you gave it.
    ///
    /// `GET /ext/v1/payment/state?externalReference=...`.
    /// [Official docs](https://corp-api.monobank.ua/docs/#tag/payment-operations/operation/get-payment-state-by-external-reference).
    ///
    /// Retried after a temporary failure (it only reads).
    ///
    /// # Errors
    ///
    /// As [`payment_state`](crate::LinkClient::payment_state): an empty or blank
    /// `reference` is refused before sending.
    #[doc(alias = "/ext/v1/payment/state")]
    #[doc(alias = "get-payment-state-by-external-reference")]
    pub fn payment_state_by_reference(
        &self,
        reference: &ExternalReference,
    ) -> PaymentStatus {
        require_id(reference.as_str(), "the external reference")?;
        ApiRequest::get(STATE_BY_REFERENCE).query("externalReference", reference.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn amounts_out_of_range_are_refused() {
        assert!(is_amount(1));
        assert!(is_amount(MAX_AMOUNT));
        assert!(!is_amount(0));
        assert!(!is_amount(-100));
        assert!(!is_amount(MAX_AMOUNT + 1));
    }

    #[test]
    fn debug_hides_the_receiver_and_purpose() {
        let payment = PaymentRequest::new(
            Iban::new("UA293220010000026000000000001"),
            PaymentReceiver::new(
                Iban::new("UA213223130000026007233566001"),
                "3096889974",
                "Петренко Петро",
            ),
            "Зарплата Петренку",
            Money::new(100, Currency::UAH),
        )
        .pay_code("987")
        .ultimate_debit(UltimateDebit::new("3096889974", "Петренко Петро"));
        let debug = format!("{payment:?} {payment:#?}");
        for secret in [
            "3096889974",
            "Петренко",
            "Зарплата",
            "2132231300000260072335",
            "987",
        ] {
            assert!(!debug.contains(secret), "{debug}");
        }
    }
}
