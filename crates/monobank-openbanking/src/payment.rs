//! Payment initiation: a credit transfer from the customer's account, which they
//! confirm in the bank.
//!
//! The flow, from the spec:
//!
//! 1. [`Client::create_payment`]: the payment is registered as
//!    [`TransactionStatus::Received`]; no money moves yet.
//! 2. [`Client::start_payment_authorisation`]: people and sole proprietors (ФОП)
//!    confirm by redirect (send them to `_links.scaRedirect`), legal entities in their
//!    own app ([`ScaApproach::Decoupled`], no link).
//! 3. Poll [`Client::payment_authorisation_status`] until [`ScaStatus::is_final`], or
//!    [`Client::payment_status`] until [`TransactionStatus::is_final`]:
//!    [`TransactionStatus::AcceptedSettlementCompleted`] is the money debited from the
//!    payer (for a payee at another bank possibly the last status reported),
//!    [`TransactionStatus::AcceptedCreditSettlementCompleted`] the money credited to the
//!    payee ([`TransactionStatus::is_debited`] holds for both);
//!    [`TransactionStatus::Rejected`] and [`TransactionStatus::Cancelled`] are final
//!    failures.
//! 4. [`Client::cancel_payment`] while it can still be cancelled.

use core::fmt;

use monobank_core::RetryClass;
use monobank_core::{ApiRequest, Call, InvalidRequest, Result, StatusCode};
use monobank_types::Money;
use serde::{Deserialize, Serialize};

#[allow(
    unused_imports,
    reason = "doc links, and the async impl when it is built"
)]
use crate::LinkClient as Client;
#[cfg(feature = "blocking")]
use crate::blocking;
use crate::common::{
    Amount, AuthorisationId, Href, Iban, Initial, PaymentId, Psu, Redacted, ScaApproach, ScaStatus,
    UrlOrigin, header_text, lenient_link, lenient_links, max_chars, not_blank, null_as_default,
    redact_opt, require,
};
use crate::consent::{
    ASPSP_SCA_APPROACH, AccountReference, Authorisation, authorisation, with_redirect,
};
use crate::prelude::*;

const PAYMENTS: &str = "/v2/payments/{paymentProduct}";
const PAYMENT: &str = "/v2/payments/{paymentProduct}/{paymentId}";
const PAYMENT_STATUS: &str = "/v2/payments/{paymentProduct}/{paymentId}/status";
const AUTHORISATIONS: &str = "/v2/payments/{paymentProduct}/{paymentId}/authorisations";
const AUTHORISATION: &str =
    "/v2/payments/{paymentProduct}/{paymentId}/authorisations/{authorisationId}";

const CREATED: &[StatusCode] = &[StatusCode::CREATED];
/// The spec answers a delete with 204; a 200 says as much, as nothing is read from it.
const DELETED: &[StatusCode] = &[StatusCode::NO_CONTENT, StatusCode::OK];

/// The rail a payment travels on (`paymentProduct`, a segment of the path).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
#[doc(alias = "paymentProduct")]
pub enum PaymentProduct {
    /// An ordinary credit transfer (`credit-transfers`).
    CreditTransfers,
    /// An instant credit transfer (`instant-credit-transfers`).
    InstantCreditTransfers,
}

impl PaymentProduct {
    /// The value as the API writes it.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::CreditTransfers => "credit-transfers",
            Self::InstantCreditTransfers => "instant-credit-transfers",
        }
    }
}

monobank_core::string_enum! {
    /// Where a payment is (`transactionStatus`, ISO 20022).
    ///
    /// The spec lists five values. [`is_final`](Self::is_final) says when to stop
    /// polling, and [`is_debited`](Self::is_debited) says whether the money has left the
    /// payer's account.
    #[doc(alias = "transactionStatus")]
    pub enum TransactionStatus {
        /// Received for processing (`RCVD`).
        Received = "RCVD",
        /// Refused; no money moved (`RJCT`).
        Rejected = "RJCT",
        /// Debited from the payer's account (`ACSC`; the spec: "кошти списано з рахунку
        /// платника"). For a payee at another bank this may be the last status the
        /// payer's bank reports: see [`is_final`](TransactionStatus::is_final).
        AcceptedSettlementCompleted = "ACSC",
        /// Credited to the payee's account (`ACCC`; the spec: "кошти зараховано на
        /// рахунок отримувача").
        AcceptedCreditSettlementCompleted = "ACCC",
        /// Cancelled (`CANC`).
        Cancelled = "CANC",
    }
}

impl TransactionStatus {
    /// Whether a poll of the payment ends here: debited (`ACSC`), credited (`ACCC`),
    /// rejected (`RJCT`) or cancelled (`CANC`). A status this version does not know is
    /// not final, so polling goes on.
    ///
    /// `ACSC` counts as final although the bank may still move the payment on to
    /// `ACCC`. In ISO 20022 and the Berlin Group's PSD2 standard (1.3.14), `ACSC` is the
    /// payer's bank reporting that settlement on the payer's account is complete. It
    /// knows about a credit at another bank only if that bank tells it, so it may never
    /// report `ACCC` for such a payee, and a loop that waited for `ACCC` would not end.
    /// Once the money is settled, the payment is no longer rejected or cancelled: a
    /// refund would be a new transaction. A caller that needs proof of the credit
    /// polls on past `ACSC` for
    /// [`AcceptedCreditSettlementCompleted`](Self::AcceptedCreditSettlementCompleted),
    /// with its own time limit, and accepts that it may never come.
    #[must_use]
    pub fn is_final(&self) -> bool {
        matches!(
            self,
            Self::AcceptedSettlementCompleted
                | Self::AcceptedCreditSettlementCompleted
                | Self::Rejected
                | Self::Cancelled
        )
    }

    /// Whether the money has left the payer's account: `ACSC` or `ACCC`. This is the
    /// success test that holds whether or not the bank goes on to report `ACCC`. A
    /// status this version does not know is not taken as debited.
    #[must_use]
    pub fn is_debited(&self) -> bool {
        matches!(
            self,
            Self::AcceptedSettlementCompleted | Self::AcceptedCreditSettlementCompleted
        )
    }
}

monobank_core::string_enum! {
    /// What [`Creditor::creditor_id`] is (`creditorIdType`). A payment with
    /// [`Unknown`](Self::Unknown) is refused before sending: the spec lists only these.
    #[doc(alias = "creditorIdType")]
    pub enum CreditorIdType {
        /// РНОКПП, a person's tax number: exactly 10 digits, not all zeros.
        Rnrct = "RNRCT",
        /// A Ukrainian passport without separators: a booklet's two capital Ukrainian
        /// letters and six digits (`АВ874562`), or an ID card's nine digits.
        Pspt = "PSPT",
        /// A passport for travel abroad without separators: two capital Latin letters
        /// and six digits (`FE123456`).
        Ot = "OT",
        /// Unknown (the spec gives no form).
        Unkn = "UNKN",
        /// ЄДРПОУ, a legal entity's code: exactly 8 digits, not all zeros.
        Usrc = "USRC",
        /// A transit account (the spec gives no form).
        Tran = "TRAN",
        /// None applies (the spec gives no form).
        Na = "NA",
    }
}

/// The payee (`creditorPartyDescription`): name and identifier.
///
/// `Debug` shows the first letter of the name and hides the identifier.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
#[doc(alias = "creditorPartyDescription")]
#[doc(alias = "creditor")]
pub struct Creditor {
    /// The name (`name`, at most 140 characters).
    pub name: String,
    /// The identifier, of the form [`creditor_id_type`](Self::creditor_id_type) says
    /// (`creditorId`).
    #[serde(rename = "creditorId")]
    pub creditor_id: String,
    /// What the identifier is (`creditorIdType`).
    #[serde(rename = "creditorIdType")]
    pub creditor_id_type: CreditorIdType,
}

impl fmt::Debug for Creditor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Creditor")
            .field("name", &Initial(&self.name))
            .field("creditor_id", &Redacted)
            .field("creditor_id_type", &self.creditor_id_type)
            .finish()
    }
}

impl Creditor {
    /// The payee `name`, identified by `id` of the kind `id_type`.
    ///
    /// [`Client::create_payment`] checks the forms the spec gives (ЄДРПОУ, РНОКПП and
    /// the passports) before sending.
    #[must_use]
    pub fn new(name: impl Into<String>, id_type: CreditorIdType, id: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            creditor_id: id.into(),
            creditor_id_type: id_type,
        }
    }

    fn check(&self) -> Result<()> {
        require(&self.name, "the creditor's name is empty")?;
        max_chars(
            &self.name,
            140,
            "the creditor's name is longer than 140 characters",
        )?;
        let id = self.creditor_id.as_str();
        require(id, "the creditor's id is empty")?;
        let digits = |n: usize| id.len() == n && id.bytes().all(|b| b.is_ascii_digit());
        let not_all_zeros = id.bytes().any(|b| b != b'0');
        let letters_and_six_digits = |letters: &str| {
            let chars: Vec<char> = id.chars().collect();
            chars.len() == 8
                && chars.iter().take(2).all(|c| letters.contains(*c))
                && chars.iter().skip(2).all(char::is_ascii_digit)
        };
        let ok = match self.creditor_id_type {
            CreditorIdType::Usrc => digits(8) && not_all_zeros,
            CreditorIdType::Rnrct => digits(10) && not_all_zeros,
            CreditorIdType::Pspt => digits(9) || letters_and_six_digits(UKRAINIAN_CAPITALS),
            CreditorIdType::Ot => letters_and_six_digits(LATIN_CAPITALS),
            CreditorIdType::Unkn | CreditorIdType::Tran | CreditorIdType::Na => true,
            // `creditorIdType` is a closed enum in the spec.
            CreditorIdType::Unknown(_) => {
                return Err(InvalidRequest::new(
                    "the creditor's id type is not one the spec lists",
                )
                .into());
            }
        };
        if ok {
            Ok(())
        } else {
            Err(InvalidRequest::new(
                "the creditor's id does not have the form its creditorIdType needs",
            )
            .into())
        }
    }
}

/// The payee as [`Client::payment`] reads it back (`creditor`).
///
/// The spec gives the same three required fields as [`Creditor`], but this is the
/// bank's echo, so each field may be missing: a partial echo still decodes and leaves
/// the rest of the payment readable, as go-monobank-sdk reads it. [`Creditor`], which
/// [`Client::create_payment`] sends, keeps all three required.
///
/// `Debug` shows the first letter of the name and hides the identifier.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
#[doc(alias = "creditorPartyDescription")]
pub struct PaymentCreditor {
    /// The name (`name`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// The identifier, of the form [`creditor_id_type`](Self::creditor_id_type) says
    /// (`creditorId`).
    #[serde(
        rename = "creditorId",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub creditor_id: Option<String>,
    /// What the identifier is (`creditorIdType`).
    #[serde(
        rename = "creditorIdType",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub creditor_id_type: Option<CreditorIdType>,
}

impl fmt::Debug for PaymentCreditor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PaymentCreditor")
            .field("name", &self.name.as_deref().map(Initial))
            .field("creditor_id", &redact_opt(self.creditor_id.as_ref()))
            .field("creditor_id_type", &self.creditor_id_type)
            .finish()
    }
}

const UKRAINIAN_CAPITALS: &str = "АБВГҐДЕЄЖЗИІЇЙКЛМНОПРСТУФХЦЧШЩЬЮЯ";
const LATIN_CAPITALS: &str = "ABCDEFGHIJKLMNOPQRSTUVWXYZ";

/// Who gets the money: the account (`creditorAccount`) and whose it is (`creditor`).
///
/// A type of its own, so the payee's account cannot stand where
/// [`CreatePaymentRequest::new`] takes the payer's. `Debug` masks the IBAN, the name and the
/// identifier.
#[derive(Debug, Clone, PartialEq, Eq)]
#[must_use]
pub struct Payee {
    account: AccountReference,
    creditor: Creditor,
}

impl Payee {
    /// `account` (`creditorAccount`, by IBAN) of `creditor` (`creditor`).
    pub fn new(account: AccountReference, creditor: Creditor) -> Self {
        Self { account, creditor }
    }
}

/// A new payment: what [`Client::create_payment`] sends (`singlePaymentCore`).
///
/// The constructor takes what the spec requires;
/// [`remittance_information`](Self::remittance_information) adds the purpose and
/// [`redirect_uri`](Self::redirect_uri) where the bank returns the customer. `Debug`
/// masks the customer, the IBANs, the payee and the purpose.
///
/// ```
/// use monobank_openbanking::consent::AccountReference;
/// use monobank_openbanking::payment::{
///     CreatePaymentRequest, Creditor, CreditorIdType, Payee,
/// };
/// use monobank_openbanking::{Currency, Iban, Money, Psu};
///
/// let payment = CreatePaymentRequest::new(
///     Psu::new("203.0.113.7".parse().unwrap()),
///     AccountReference::new(Iban::new("UA973220010000026204373247216")).currency("UAH"),
///     Payee::new(
///         AccountReference::new(Iban::new("UA213223130000026007233566001")).currency("UAH"),
///         Creditor::new("ТОВ \"Фінтех Сервіс\"", CreditorIdType::Usrc, "21133352"),
///     ),
///     Money::new(100_02, Currency::UAH),
/// )
/// .remittance_information("Оплата за послуги згідно рахунку 314415")
/// .redirect_uri("https://tpp.example/payment/done");
/// # let _ = payment;
/// ```
#[derive(Clone, PartialEq, Eq)]
#[must_use]
pub struct CreatePaymentRequest {
    psu: Psu,
    debtor_account: AccountReference,
    payee: Payee,
    amount: Money,
    remittance: Option<String>,
    redirect_uri: Option<String>,
}

impl fmt::Debug for CreatePaymentRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CreatePaymentRequest")
            .field("psu", &self.psu)
            .field("debtor_account", &self.debtor_account)
            .field("payee", &self.payee)
            .field("amount", &self.amount)
            .field("remittance", &self.remittance.as_ref().map(|_| Redacted))
            .field("redirect_uri", &self.redirect_uri.as_deref().map(UrlOrigin))
            .finish()
    }
}

impl CreatePaymentRequest {
    /// `amount` (`instructedAmount`, more than zero) from `debtor_account`
    /// (`debtorAccount`) to `payee` (`creditorAccount` and `creditor`), for `psu` (the `PSU-*` headers; the customer's address is
    /// required). The amount's currency must be the accounts'; otherwise the bank
    /// answers `CURRENCY_MISMATCH`.
    pub fn new(psu: Psu, debtor_account: AccountReference, payee: Payee, amount: Money) -> Self {
        Self {
            psu,
            debtor_account,
            payee,
            amount,
            remittance: None,
            redirect_uri: None,
        }
    }

    /// The payment's purpose (`remittanceInformationUnstructured`, one line of at most
    /// 420 characters).
    pub fn remittance_information(mut self, text: impl Into<String>) -> Self {
        self.remittance = Some(text.into());
        self
    }

    /// Where the bank returns the customer after they confirm (`TPP-Redirect-URI`, an
    /// absolute URI), checked as for
    /// [`CreateConsentRequest::redirect_uri`](crate::consent::CreateConsentRequest::redirect_uri).
    pub fn redirect_uri(mut self, uri: impl Into<String>) -> Self {
        self.redirect_uri = Some(uri.into());
        self
    }

    fn body(&self) -> Result<PaymentBody<'_>> {
        if self.amount.minor() <= 0 {
            return Err(InvalidRequest::new("the payment amount must be more than zero").into());
        }
        let instructed_amount = Amount::from_money(self.amount)?;
        self.debtor_account.check()?;
        require(
            self.payee.account.iban.as_ref().map_or("", Iban::as_str),
            "the creditor account has no IBAN",
        )?;
        self.payee.account.check()?;
        self.payee.creditor.check()?;
        if let Some(text) = &self.remittance {
            require(text, "the remittance information is empty")?;
            max_chars(
                text,
                420,
                "the remittance information is longer than 420 characters",
            )?;
        }
        Ok(PaymentBody {
            instructed_amount,
            creditor_account: &self.payee.account,
            creditor: &self.payee.creditor,
            debtor_account: &self.debtor_account,
            remittance: self.remittance.as_deref().map(|text| [text]),
        })
    }
}

#[derive(Serialize)]
struct PaymentBody<'a> {
    #[serde(rename = "instructedAmount")]
    instructed_amount: Amount,
    #[serde(rename = "creditorAccount")]
    creditor_account: &'a AccountReference,
    creditor: &'a Creditor,
    #[serde(rename = "debtorAccount")]
    debtor_account: &'a AccountReference,
    #[serde(
        rename = "remittanceInformationUnstructured",
        skip_serializing_if = "Option::is_none"
    )]
    remittance: Option<[&'a str; 1]>,
}

/// The links of a new payment (`_links`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct PaymentLinks {
    /// Where its authorisation starts (`startAuthorisation`); the SDK builds that path
    /// itself ([`Client::start_payment_authorisation`]).
    #[serde(
        rename = "startAuthorisation",
        default,
        deserialize_with = "lenient_link",
        skip_serializing_if = "Option::is_none"
    )]
    pub start_authorisation: Option<Href>,
}

/// A new payment: what [`Client::create_payment`] returns.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct CreatedPayment {
    /// Its state, [`TransactionStatus::Received`] for a new one (`transactionStatus`).
    #[serde(rename = "transactionStatus", deserialize_with = "not_blank")]
    pub transaction_status: TransactionStatus,
    /// Its id (`paymentId`).
    #[serde(rename = "paymentId", deserialize_with = "not_blank")]
    pub payment_id: PaymentId,
    /// Its links (`_links`).
    #[serde(rename = "_links", default, deserialize_with = "lenient_links")]
    pub links: PaymentLinks,
    /// How the customer will confirm, as the bank chose (the `ASPSP-SCA-Approach`
    /// header).
    #[serde(skip)]
    pub sca_approach: Option<ScaApproach>,
}

/// A payment as the bank has it: what [`Client::payment`] returns.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct Payment {
    /// Its state (`transactionStatus`).
    #[serde(rename = "transactionStatus")]
    pub transaction_status: TransactionStatus,
    /// Its id (`paymentId`).
    #[serde(rename = "paymentId")]
    pub payment_id: PaymentId,
    /// The amount (`instructedAmount`).
    #[serde(
        rename = "instructedAmount",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub instructed_amount: Option<Amount>,
    /// The payee's account (`creditorAccount`).
    #[serde(
        rename = "creditorAccount",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub creditor_account: Option<AccountReference>,
    /// The payee (`creditor`), each of its fields as the bank sent it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub creditor: Option<PaymentCreditor>,
    /// The payer's account (`debtorAccount`).
    #[serde(
        rename = "debtorAccount",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub debtor_account: Option<AccountReference>,
}

#[derive(Deserialize)]
pub(crate) struct StatusBody {
    #[serde(rename = "transactionStatus")]
    transaction_status: TransactionStatus,
}

#[derive(Deserialize)]
pub(crate) struct AuthorisationsBody {
    #[serde(rename = "authorisationIds", deserialize_with = "null_as_default")]
    authorisation_ids: Vec<AuthorisationId>,
}

#[derive(Deserialize)]
pub(crate) struct ScaStatusBody {
    #[serde(rename = "scaStatus")]
    sca_status: ScaStatus,
}

fn by_payment(route: &'static str, product: PaymentProduct, payment: &PaymentId) -> ApiRequest {
    ApiRequest::get(route)
        .param("paymentProduct", product.as_str())
        .param("paymentId", payment.as_str())
}

monobank_core::endpoints! {
    /// The pure forms of the payment calls, gathered in [`calls`](crate::calls).
    pub(crate) mod payment_calls;
    #[cfg(feature = "tokio")]
    impl Client via send;
    impl blocking::Client via send;

    /// Registers a payment from the customer's account. No money moves until they
    /// confirm it.
    ///
    /// `POST /v2/payments/{paymentProduct}`, answered `201 Created`.
    /// [Official docs](https://ob.mono.bank/#tag/Platizhni-poslugi/paths/~1v2~1payments~1{paymentProduct}/post).
    ///
    /// Go on with [`start_payment_authorisation`](Self::start_payment_authorisation).
    /// Sent once, never repeated by the SDK: the API has no idempotency key, and a
    /// repeat registers a second payment.
    ///
    /// When the answer is lost there is no id to look the payment up by, and the API
    /// lists no payments. Without the id you cannot start its confirmation; what is
    /// left to check is the payer's statement, if you hold a consent of theirs.
    ///
    /// # Errors
    ///
    /// - [`Error::Api`](crate::Error::Api): 400 (a wrong request; with
    ///   [`CURRENCY_MISMATCH`](crate::CURRENCY_MISMATCH) when the amount's currency is
    ///   not the accounts'), 401, 500.
    /// - [`Error::InvalidRequest`](crate::Error::InvalidRequest), nothing sent: an
    ///   amount of zero or less, a currency without an alpha-3 code, an amount the
    ///   spec's pattern does not allow (more than 14 digits before the dot, or a
    ///   currency with more than 3 decimals, such as `CLF`), a payee's account without
    ///   an IBAN, an account with a currency that is not three capital letters, an IBAN (of an
    ///   account or the PSU) that does not fit the spec's pattern, a creditor without
    ///   a name or with a name over 140 characters, a creditor id type the spec does
    ///   not list ([`CreditorIdType::Unknown`]), a creditor id not of the form its type
    ///   needs, a purpose over 420 characters, a redirect URI that is not an absolute
    ///   URI (see
    ///   [`CreateConsentRequest::redirect_uri`](crate::consent::CreateConsentRequest::redirect_uri)),
    ///   a header value that cannot be sent.
    /// - [`Error::Transport`](crate::Error::Transport): no answer, or one that broke
    ///   off or timed out; the payment may be registered.
    /// - [`Error::Decode`](crate::Error::Decode),
    ///   [`Error::ResponseTooLarge`](crate::Error::ResponseTooLarge): registered, but
    ///   the answer cannot be read. Its id, if it is there, is in
    ///   [`DecodeError::id`](crate::DecodeError::id), and beside an `errCode` in
    ///   [`ApiError::id`](crate::ApiError::id).
    ///
    /// # Examples
    ///
    /// ```no_run
    /// # #[cfg(feature = "tokio")] mod example {
    /// use monobank_openbanking::consent::AccountReference;
    /// use monobank_openbanking::payment::{
    ///     CreatePaymentRequest, Creditor, CreditorIdType, Payee, PaymentProduct,
    /// };
    /// use monobank_openbanking::{Client, Currency, Iban, Money, Psu, ScaApproach};
    ///
    /// # async fn run(client: Client) -> monobank_openbanking::Result<()> {
    /// let product = PaymentProduct::CreditTransfers;
    /// let created = client
    ///     .create_payment(
    ///         product,
    ///         &CreatePaymentRequest::new(
    ///             Psu::new("203.0.113.7".parse().unwrap()),
    ///             AccountReference::new(Iban::new("UA973220010000026204373247216")),
    ///             Payee::new(
    ///                 AccountReference::new(Iban::new("UA213223130000026007233566001")),
    ///                 Creditor::new("ТОВ \"Фінтех Сервіс\"", CreditorIdType::Usrc, "21133352"),
    ///             ),
    ///             Money::new(100_02, Currency::UAH),
    ///         )
    ///         .redirect_uri("https://tpp.example/payment/done"),
    ///     )
    ///     .await?;
    /// let authorisation = client
    ///     .start_payment_authorisation(product, &created.payment_id, None)
    ///     .await?;
    /// match authorisation.links.sca_redirect {
    ///     Some(link) => { /* send the customer to link.href */ }
    ///     None => { /* they confirm in their app: poll payment_status */ }
    /// }
    /// # Ok(())
    /// # }
    /// # }
    /// ```
    #[doc(alias = "/v2/payments/{paymentProduct}")]
    #[doc(alias = "initiatePayment")]
    pub fn create_payment(
        &self,
        product: PaymentProduct,
        request: &CreatePaymentRequest,
    ) -> CreatedPayment {
        let body = request.body()?;
        let call = ApiRequest::post(PAYMENTS)
            .param("paymentProduct", product.as_str())
            .json(&body)?
            .expect(CREATED)
            .changes_state(
                "the payment may have been registered: do not send it again without checking; \
                 no call lists payments, so look at the payer's statement",
            );
        let call = request.psu.apply(call)?;
        let call = with_redirect(call, request.redirect_uri.as_deref())?;
        let call = Call::<CreatedPayment>::json(call).with_answer_id("paymentId");
        call.map_with_headers(|mut created, headers| {
            created.sca_approach = header_text(headers, ASPSP_SCA_APPROACH).map(ScaApproach::from);
            created
        })
    }

    /// Reads only the state of a payment: what to poll while the customer confirms.
    ///
    /// `GET /v2/payments/{paymentProduct}/{paymentId}/status`.
    /// [Official docs](https://ob.mono.bank/#tag/Platizhni-poslugi/paths/~1v2~1payments~1{paymentProduct}~1{paymentId}~1status/get).
    ///
    /// Repeated after a temporary failure (it only reads).
    ///
    /// # Errors
    ///
    /// - [`Error::Api`](crate::Error::Api): the spec lists no error answers for this
    ///   call; expect those of the others (400, 401, 500).
    /// - [`Error::InvalidRequest`](crate::Error::InvalidRequest): `payment` is blank;
    ///   nothing sent (the pure form refuses it when the path is built).
    /// - [`Error::Transport`](crate::Error::Transport),
    ///   [`Error::Decode`](crate::Error::Decode),
    ///   [`Error::ResponseTooLarge`](crate::Error::ResponseTooLarge).
    #[doc(alias = "/v2/payments/{paymentProduct}/{paymentId}/status")]
    #[doc(alias = "getPaymentInitiationStatus")]
    pub fn payment_status(
        &self,
        product: PaymentProduct,
        payment: &PaymentId,
    ) -> TransactionStatus {
        let call = by_payment(PAYMENT_STATUS, product, payment);
        Call::<StatusBody>::json(call).map(|body| body.transaction_status)
    }

    /// Reads a payment: its state, amount and both sides.
    ///
    /// `GET /v2/payments/{paymentProduct}/{paymentId}`.
    /// [Official docs](https://ob.mono.bank/#tag/Platizhni-poslugi/paths/~1v2~1payments~1{paymentProduct}~1{paymentId}/get).
    ///
    /// Repeated after a temporary failure.
    ///
    /// # Errors
    ///
    /// - [`Error::Api`](crate::Error::Api): 400, 401, 500.
    /// - [`Error::InvalidRequest`](crate::Error::InvalidRequest): `payment` is blank;
    ///   nothing sent (the pure form refuses it when the path is built).
    /// - [`Error::Transport`](crate::Error::Transport),
    ///   [`Error::Decode`](crate::Error::Decode) (also an answer about another payment),
    ///   [`Error::ResponseTooLarge`](crate::Error::ResponseTooLarge).
    #[doc(alias = "/v2/payments/{paymentProduct}/{paymentId}")]
    #[doc(alias = "getPaymentInformation")]
    pub fn payment(&self, product: PaymentProduct, payment: &PaymentId) -> Payment {
        Call::json_about(
            by_payment(PAYMENT, product, payment),
            payment.as_str(),
            |read: &Payment| read.payment_id.as_str(),
            "another payment",
        )
    }

    /// Cancels a payment, if the bank still can ([`TransactionStatus::Cancelled`]).
    ///
    /// `DELETE /v2/payments/{paymentProduct}/{paymentId}`, answered `204 No Content`.
    /// [Official docs](https://ob.mono.bank/#tag/Platizhni-poslugi/paths/~1v2~1payments~1{paymentProduct}~1{paymentId}/delete).
    ///
    /// The spec states no condition; read the state afterwards.
    ///
    /// Repeated after a lost connection, 429 and 5xx, as the client's
    /// [`RetryPolicy`](crate::RetryPolicy) says. A 404 on a repeat that follows an
    /// attempt which may have reached the bank is success; a 404 at once is an error.
    /// After any error, read [`payment_status`](Self::payment_status): a 400 does not
    /// prove that it was too late to cancel.
    ///
    /// # Errors
    ///
    /// - [`Error::Api`](crate::Error::Api): 400 (it cannot be cancelled any more, among
    ///   others), 401, 500.
    /// - [`Error::InvalidRequest`](crate::Error::InvalidRequest): `payment` is blank;
    ///   nothing sent (the pure form refuses it when the path is built).
    /// - [`Error::Transport`](crate::Error::Transport): no answer; it may be cancelled.
    #[doc(alias = "/v2/payments/{paymentProduct}/{paymentId}")]
    #[doc(alias = "cancelPayment")]
    pub fn cancel_payment(&self, product: PaymentProduct, payment: &PaymentId) -> () {
        let call = ApiRequest::delete(PAYMENT)
            .param("paymentProduct", product.as_str())
            .param("paymentId", payment.as_str())
            .expect(DELETED)
            // Cancelling twice ends the same way; a 404 on a repeat means the first
            // attempt cancelled it.
            .retry(RetryClass::Safe)
            .changes_state("the payment may have been cancelled: read its status")
            .gone_if_repeated();
        Call::empty(call)
    }

    /// Starts the customer's confirmation (SCA) of a payment.
    ///
    /// `POST /v2/payments/{paymentProduct}/{paymentId}/authorisations`, answered
    /// `201 Created`, with `TPP-SCA-Approach-Preference` if `preference` is given.
    /// [Official docs](https://ob.mono.bank/#tag/Platizhni-poslugi/paths/~1v2~1payments~1{paymentProduct}~1{paymentId}~1authorisations/post).
    ///
    /// `preference` is only a wish: people and sole proprietors confirm by redirect,
    /// legal entities in their app, whatever it says. With
    /// [`ScaApproach::Redirect`], send the customer to
    /// [`AuthorisationLinks::sca_redirect`](crate::consent::AuthorisationLinks::sca_redirect);
    /// with [`ScaApproach::Decoupled`] there is no link: poll
    /// [`payment_authorisation_status`](Self::payment_authorisation_status). Sent once.
    ///
    /// # Errors
    ///
    /// - [`Error::Api`](crate::Error::Api): 400, 401, 500.
    /// - [`Error::InvalidRequest`](crate::Error::InvalidRequest), nothing sent:
    ///   `payment` is blank (the pure form refuses it when the path is built), or
    ///   `preference` is neither [`ScaApproach::Redirect`] nor
    ///   [`ScaApproach::Decoupled`] (the only values the spec allows).
    /// - [`Error::Transport`](crate::Error::Transport): no answer, or one that broke
    ///   off or timed out; list the payment's authorisations
    ///   ([`payment_authorisations`](Self::payment_authorisations)) before starting
    ///   another.
    /// - [`Error::Decode`](crate::Error::Decode),
    ///   [`Error::ResponseTooLarge`](crate::Error::ResponseTooLarge): started, but the
    ///   answer cannot be read (an `scaRedirect` that is no link or has no address
    ///   too). If it had the
    ///   authorisation's id, [`DecodeError::id`](crate::DecodeError::id) names it.
    #[doc(alias = "/v2/payments/{paymentProduct}/{paymentId}/authorisations")]
    #[doc(alias = "startPaymentAuthorisation")]
    pub fn start_payment_authorisation(
        &self,
        product: PaymentProduct,
        payment: &PaymentId,
        preference: Option<ScaApproach>,
    ) -> Authorisation {
        let call = ApiRequest::post(AUTHORISATIONS)
            .param("paymentProduct", product.as_str())
            .param("paymentId", payment.as_str())
            .expect(CREATED)
            .changes_state(
                "an authorisation may have been started: list the payment's authorisations \
                 before you try again",
            );
        let call = match &preference {
            Some(approach @ (ScaApproach::Redirect | ScaApproach::Decoupled)) => {
                call.try_header("TPP-SCA-Approach-Preference", approach.as_str())?
            }
            // The spec allows only REDIRECT and DECOUPLED here.
            Some(_) => {
                return Err(InvalidRequest::new(
                    "the SCA approach preference is neither REDIRECT nor DECOUPLED",
                )
                .into());
            }
            None => call,
        };
        authorisation(call).with_answer_id("authorisationId")
    }

    /// The ids of the authorisations started for a payment.
    ///
    /// `GET /v2/payments/{paymentProduct}/{paymentId}/authorisations`.
    /// [Official docs](https://ob.mono.bank/#tag/Platizhni-poslugi/paths/~1v2~1payments~1{paymentProduct}~1{paymentId}~1authorisations/get).
    ///
    /// The spec does not say when a payment has more than one. Repeated after a
    /// temporary failure.
    ///
    /// # Errors
    ///
    /// - [`Error::Api`](crate::Error::Api): 400, 401, 500.
    /// - [`Error::InvalidRequest`](crate::Error::InvalidRequest): `payment` is blank;
    ///   nothing sent (the pure form refuses it when the path is built).
    /// - [`Error::Transport`](crate::Error::Transport),
    ///   [`Error::Decode`](crate::Error::Decode),
    ///   [`Error::ResponseTooLarge`](crate::Error::ResponseTooLarge).
    #[doc(alias = "/v2/payments/{paymentProduct}/{paymentId}/authorisations")]
    #[doc(alias = "getPaymentInitiationAuthorisation")]
    pub fn payment_authorisations(
        &self,
        product: PaymentProduct,
        payment: &PaymentId,
    ) -> Vec<AuthorisationId> {
        let call = by_payment(AUTHORISATIONS, product, payment);
        Call::<AuthorisationsBody>::json(call).map(|body| body.authorisation_ids)
    }

    /// The state of one authorisation of a payment: what to poll when the customer
    /// confirms in their app ([`ScaApproach::Decoupled`]).
    ///
    /// `GET /v2/payments/{paymentProduct}/{paymentId}/authorisations/{authorisationId}`.
    /// [Official docs](https://ob.mono.bank/#tag/Platizhni-poslugi/paths/~1v2~1payments~1{paymentProduct}~1{paymentId}~1authorisations~1{authorisationId}/get).
    ///
    /// Repeated after a temporary failure.
    ///
    /// # Errors
    ///
    /// - [`Error::Api`](crate::Error::Api): 400, 401, 500.
    /// - [`Error::InvalidRequest`](crate::Error::InvalidRequest): `payment` or
    ///   `authorisation` is blank; nothing sent (the pure form refuses it when the
    ///   path is built).
    /// - [`Error::Transport`](crate::Error::Transport),
    ///   [`Error::Decode`](crate::Error::Decode),
    ///   [`Error::ResponseTooLarge`](crate::Error::ResponseTooLarge).
    #[doc(alias = "/v2/payments/{paymentProduct}/{paymentId}/authorisations/{authorisationId}")]
    #[doc(alias = "getPaymentInitiationScaStatus")]
    pub fn payment_authorisation_status(
        &self,
        product: PaymentProduct,
        payment: &PaymentId,
        authorisation: &AuthorisationId,
    ) -> ScaStatus {
        let call = by_payment(AUTHORISATION, product, payment)
            .param("authorisationId", authorisation.as_str());
        Call::<ScaStatusBody>::json(call).map(|body| body.sca_status)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn creditor(kind: CreditorIdType, id: &str) -> Result<()> {
        Creditor::new("Отримувач", kind, id).check()
    }

    #[test]
    fn creditor_ids_have_the_spec_forms() {
        for (kind, good) in [
            (CreditorIdType::Usrc, "21133352"),
            (CreditorIdType::Rnrct, "3096889974"),
            (CreditorIdType::Pspt, "АВ874562"),
            (CreditorIdType::Pspt, "ЄІ874562"),
            (CreditorIdType::Pspt, "004992266"),
            (CreditorIdType::Ot, "FE123456"),
            (CreditorIdType::Unkn, "anything"),
            (CreditorIdType::Tran, "anything"),
            (CreditorIdType::Na, "anything"),
        ] {
            assert!(creditor(kind.clone(), good).is_ok(), "{kind} {good}");
        }
        for (kind, bad) in [
            // `creditorIdType` is a closed enum in the spec (#325). This was sent before,
            // on the guess that the bank adds types; a type it does not list is refused.
            (CreditorIdType::from("NEW"), "anything"),
            (CreditorIdType::Usrc, "00000000"),
            (CreditorIdType::Usrc, "2113335"),
            (CreditorIdType::Usrc, "2113335a"),
            (CreditorIdType::Rnrct, "0000000000"),
            (CreditorIdType::Rnrct, "309688997"),
            (CreditorIdType::Pspt, "AB874562"),
            (CreditorIdType::Pspt, "ЭЫ874562"),
            (CreditorIdType::Pspt, "ав874562"),
            (CreditorIdType::Pspt, "00499226"),
            (CreditorIdType::Ot, "АВ123456"),
            (CreditorIdType::Ot, "fe123456"),
            (CreditorIdType::Ot, "FE12345"),
            (CreditorIdType::Na, ""),
        ] {
            assert!(creditor(kind.clone(), bad).is_err(), "{kind} {bad}");
        }
        let long = Creditor::new("x".repeat(141), CreditorIdType::Na, "1");
        assert!(long.check().is_err());
    }

    #[test]
    fn statuses_say_when_to_stop_polling() {
        use TransactionStatus as S;
        // (status, is_final, is_debited)
        for (status, last, debited) in [
            (S::Received, false, false),
            (S::Rejected, true, false),
            (S::AcceptedSettlementCompleted, true, true),
            (S::AcceptedCreditSettlementCompleted, true, true),
            (S::Cancelled, true, false),
            (S::from("RCVD"), false, false),
            (S::from("ACSC"), true, true),
            // Not in the spec: unknown, so a poll goes on and nothing is taken as paid.
            (S::from("ACSP"), false, false),
            (S::from("PDNG"), false, false),
            (S::from("acsc"), false, false),
        ] {
            assert_eq!(status.is_final(), last, "{status}");
            assert_eq!(status.is_debited(), debited, "{status}");
        }
        assert!(ScaStatus::Failed.is_final());
        assert!(!ScaStatus::Started.is_final());
    }
}
