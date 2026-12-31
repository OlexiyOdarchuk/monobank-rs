//! Guarantee letters: the bank's promise to pay the store for an order, as a PDF or as
//! data to make your own document from.
//!
//! The data ([`GuaranteeLetter`]) carries the bank's electronic signature
//! ([`LetterExpansion::sign`]): a detached CMS signature (ДСТУ 4145, hash ДСТУ 7564-256
//! "Купина") over a string made of the letter's values.
//! [`GuaranteeLetter::signed_string`] builds that string; checking the signature itself
//! needs a ДСТУ 4145 library and is not part of this SDK.
//!
//! The letter holds the buyer's name, tax number and passport: its `Debug` hides them.

use core::fmt;

use monobank_core::{Answer, ApiRequest, Call, DecodeError, Error, Method, Result};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::value::RawValue;

#[cfg(feature = "blocking")]
use crate::blocking;
#[cfg(feature = "tokio")]
use crate::client::Client;
// Doc links name `Client::x`; without the async client they go to the blocking client
// or the pure call.
#[cfg(not(feature = "tokio"))]
#[allow(unused_imports, reason = "only doc links use it")]
use crate::LinkClient as Client;
use crate::cms::looks_like_letter;
pub use crate::cms::{ExtractPdfError, extract_pdf};
use crate::common::{Ends, OrderId, initial_opt, null_as_default, redact_opt, require_id};
use crate::money::LetterAmount;
use crate::order::read_only;
use crate::prelude::*;

const PDF: &str = "/api/order/guarantee/letter";
const DATA_V1: &str = "/api/order/data/for/guarantee/letter";
const DATA_V2: &str = "/api/v2/order/data/for/guarantee/letter";

/// The most a guarantee letter PDF may have: 50 MiB, as in go-monobank-sdk. Letters
/// are a few hundred kilobytes; past this the call fails, it never returns a cut PDF.
const MAX_PDF_BYTES: usize = 50 * 1024 * 1024;

/// What the guarantee letter calls send: the order, and optionally your invoice.
///
/// ```
/// use jiff::civil::date;
/// use monobank_installment::OrderId;
/// use monobank_installment::guarantee::GuaranteeLetterRequest;
///
/// let request = GuaranteeLetterRequest::new(OrderId::new("fa4a8249-336e-4e6d-9b85-79bc8be62377"))
///     .invoice_number("INV-002334")
///     .invoice_date(date(2024, 1, 23));
/// # let _ = request;
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[must_use]
#[doc(alias = "OrderDataRequest")]
pub struct GuaranteeLetterRequest {
    order_id: OrderId,
    #[serde(skip_serializing_if = "RequestInvoice::is_empty")]
    invoice: RequestInvoice,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
struct RequestInvoice {
    #[serde(skip_serializing_if = "Option::is_none")]
    number: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    date: Option<jiff::civil::Date>,
}

impl RequestInvoice {
    fn is_empty(&self) -> bool {
        self.number.is_none() && self.date.is_none()
    }
}

impl GuaranteeLetterRequest {
    /// The letter of `order` (`order_id`).
    pub fn new(order: OrderId) -> Self {
        Self {
            order_id: order,
            invoice: RequestInvoice::default(),
        }
    }

    /// Your invoice's or receipt's number (`invoice.number`), to put in the letter.
    pub fn invoice_number(mut self, number: impl Into<String>) -> Self {
        self.invoice.number = Some(number.into());
        self
    }

    /// Your invoice's date (`invoice.date`).
    pub fn invoice_date(mut self, date: jiff::civil::Date) -> Self {
        self.invoice.date = Some(date);
        self
    }

    fn api(&self, route: &'static str) -> Result<ApiRequest> {
        require_id(self.order_id.as_str(), "the order id is empty")?;
        if let Some(number) = &self.invoice.number {
            require_id(number, "the invoice number is empty")?;
        }
        Ok(read_only(ApiRequest::post(route).json(self)?))
    }
}

/// Text of the letter as the bank sent it: a JSON string's contents, or a number's
/// text (`"inn": 1234567890` stays `1234567890`), so a value the signature covers is
/// never refused or changed because the bank wrote it as a number.
fn text<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> core::result::Result<Option<String>, D::Error> {
    let Some(raw) = Option::<Box<RawValue>>::deserialize(deserializer)? else {
        return Ok(None);
    };
    let value = raw.get();
    if value.starts_with('"') {
        serde_json::from_str(value)
            .map(Some)
            .map_err(serde::de::Error::custom)
    } else if value.starts_with(['-', '0', '1', '2', '3', '4', '5', '6', '7', '8', '9']) {
        Ok(Some(value.to_owned()))
    } else {
        Err(serde::de::Error::custom("expected text or a number"))
    }
}

/// The letter's header (`header`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
#[doc(alias = "HeaderV2")]
pub struct LetterHeader {
    /// The order (`request_id`).
    #[serde(
        default,
        deserialize_with = "text",
        skip_serializing_if = "Option::is_none"
    )]
    pub request_id: Option<String>,
    /// When the letter was made (`answer_datetime`), as the bank wrote it
    /// (`2018-01-25T12:36:01`); the signature covers this text.
    #[serde(
        default,
        deserialize_with = "text",
        skip_serializing_if = "Option::is_none"
    )]
    pub answer_datetime: Option<String>,
    /// The lending bank (`from_organization`).
    #[serde(
        default,
        deserialize_with = "text",
        skip_serializing_if = "Option::is_none"
    )]
    pub from_organization: Option<String>,
    /// The lending bank's ЄДРПОУ code (`organization_id`).
    #[serde(
        default,
        deserialize_with = "text",
        skip_serializing_if = "Option::is_none"
    )]
    pub organization_id: Option<String>,
    /// The contract between the bank and the store (`contract_number`); from
    /// [`Client::guarantee_letter`] only.
    #[serde(
        default,
        deserialize_with = "text",
        skip_serializing_if = "Option::is_none"
    )]
    pub contract_number: Option<String>,
    /// The contract's date, `yyyy-MM-dd` (`contract_date`); from
    /// [`Client::guarantee_letter`] only.
    #[serde(
        default,
        deserialize_with = "text",
        skip_serializing_if = "Option::is_none"
    )]
    pub contract_date: Option<String>,
}

/// A passport (old form) or a residence permit (`passport`, `residence_permit`).
/// `Debug` hides every field.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
#[doc(alias = "PassportOrResidencePermitDocument")]
pub struct PassportDocument {
    /// Number (`number`).
    #[serde(
        default,
        deserialize_with = "text",
        skip_serializing_if = "Option::is_none"
    )]
    pub number: Option<String>,
    /// Issued by (`issued`).
    #[serde(
        default,
        deserialize_with = "text",
        skip_serializing_if = "Option::is_none"
    )]
    pub issued: Option<String>,
    /// Date of issue, `yyyy-MM-dd` (`date_of_issue`).
    #[serde(
        default,
        deserialize_with = "text",
        skip_serializing_if = "Option::is_none"
    )]
    pub date_of_issue: Option<String>,
    /// Series (`series`).
    #[serde(
        default,
        deserialize_with = "text",
        skip_serializing_if = "Option::is_none"
    )]
    pub series: Option<String>,
}

impl fmt::Debug for PassportDocument {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PassportDocument")
            .field("number", &redact_opt(self.number.as_ref()))
            .field("issued", &redact_opt(self.issued.as_ref()))
            .field("date_of_issue", &redact_opt(self.date_of_issue.as_ref()))
            .field("series", &redact_opt(self.series.as_ref()))
            .finish()
    }
}

/// An ID card, the new passport (`id_card`). `Debug` hides every field.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
#[doc(alias = "IDCardDocument")]
pub struct IdCard {
    /// Number (`number`).
    #[serde(
        default,
        deserialize_with = "text",
        skip_serializing_if = "Option::is_none"
    )]
    pub number: Option<String>,
    /// Issued by (`issued`).
    #[serde(
        default,
        deserialize_with = "text",
        skip_serializing_if = "Option::is_none"
    )]
    pub issued: Option<String>,
    /// Date of issue, `yyyy-MM-dd` (`date_of_issue`).
    #[serde(
        default,
        deserialize_with = "text",
        skip_serializing_if = "Option::is_none"
    )]
    pub date_of_issue: Option<String>,
    /// Valid until, `yyyy-MM-dd` (`valid_until`).
    #[serde(
        default,
        deserialize_with = "text",
        skip_serializing_if = "Option::is_none"
    )]
    pub valid_until: Option<String>,
    /// The record number in the register, УНЗР (`registry_number`).
    #[serde(
        default,
        deserialize_with = "text",
        skip_serializing_if = "Option::is_none"
    )]
    pub registry_number: Option<String>,
}

impl fmt::Debug for IdCard {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("IdCard")
            .field("number", &redact_opt(self.number.as_ref()))
            .field("issued", &redact_opt(self.issued.as_ref()))
            .field("date_of_issue", &redact_opt(self.date_of_issue.as_ref()))
            .field("valid_until", &redact_opt(self.valid_until.as_ref()))
            .field(
                "registry_number",
                &redact_opt(self.registry_number.as_ref()),
            )
            .finish()
    }
}

/// A passport for travel abroad (`international_passport`). `Debug` hides every field.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct InternationalPassport {
    /// Number (`number`).
    #[serde(
        default,
        deserialize_with = "text",
        skip_serializing_if = "Option::is_none"
    )]
    pub number: Option<String>,
    /// Date of issue, `yyyy-MM-dd` (`date_of_issue`).
    #[serde(
        default,
        deserialize_with = "text",
        skip_serializing_if = "Option::is_none"
    )]
    pub date_of_issue: Option<String>,
    /// Series (`series`).
    #[serde(
        default,
        deserialize_with = "text",
        skip_serializing_if = "Option::is_none"
    )]
    pub series: Option<String>,
    /// Valid until, `yyyy-MM-dd` (`valid_until`).
    #[serde(
        default,
        deserialize_with = "text",
        skip_serializing_if = "Option::is_none"
    )]
    pub valid_until: Option<String>,
}

impl fmt::Debug for InternationalPassport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("InternationalPassport")
            .field("number", &redact_opt(self.number.as_ref()))
            .field("date_of_issue", &redact_opt(self.date_of_issue.as_ref()))
            .field("series", &redact_opt(self.series.as_ref()))
            .field("valid_until", &redact_opt(self.valid_until.as_ref()))
            .finish()
    }
}

/// The buyer's identity document (`document`); the bank fills one of them.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct ClientDocuments {
    /// A passport of the old form (`passport`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub passport: Option<PassportDocument>,
    /// An ID card (`id_card`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id_card: Option<IdCard>,
    /// A permanent residence permit (`residence_permit`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub residence_permit: Option<PassportDocument>,
    /// A passport for travel abroad (`international_passport`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub international_passport: Option<InternationalPassport>,
}

impl ClientDocuments {
    /// Series, number, issuer and date of issue as the signed string takes them: the
    /// first document with any of these, in the order the docs list the series (passport,
    /// residence permit, passport for abroad, then the ID card, whose "series" is its
    /// register number). A passport for abroad has no issuer: empty.
    fn signed_fields(&self) -> [Option<&str>; 4] {
        fn old_form(p: &PassportDocument) -> [&Option<String>; 4] {
            [&p.series, &p.number, &p.issued, &p.date_of_issue]
        }
        let documents = [
            self.passport.as_ref().map(old_form),
            self.residence_permit.as_ref().map(old_form),
            self.international_passport
                .as_ref()
                .map(|p| [&p.series, &p.number, &None, &p.date_of_issue]),
            self.id_card
                .as_ref()
                .map(|p| [&p.registry_number, &p.number, &p.issued, &p.date_of_issue]),
        ];
        let filled = documents.into_iter().flatten().find(|fields| {
            fields
                .iter()
                .any(|field| field.as_ref().is_some_and(|text| !text.trim().is_empty()))
        });
        filled.map_or([None; 4], |fields| fields.map(Option::as_deref))
    }
}

/// The buyer (`customer`). `Debug` shows only the first letter of each name and hides
/// the tax number.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct Customer {
    /// First name (`first_name`).
    #[serde(
        default,
        deserialize_with = "text",
        skip_serializing_if = "Option::is_none"
    )]
    pub first_name: Option<String>,
    /// Last name (`last_name`).
    #[serde(
        default,
        deserialize_with = "text",
        skip_serializing_if = "Option::is_none"
    )]
    pub last_name: Option<String>,
    /// Patronymic (`middle_name`).
    #[serde(
        default,
        deserialize_with = "text",
        skip_serializing_if = "Option::is_none"
    )]
    pub middle_name: Option<String>,
    /// Tax number, ІПН (`inn`): 10 or 9 digits, or the document's series and number
    /// for a person who refused one.
    #[serde(
        default,
        deserialize_with = "text",
        skip_serializing_if = "Option::is_none"
    )]
    pub inn: Option<String>,
    /// The identity document (`document`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub document: Option<ClientDocuments>,
}

impl fmt::Debug for Customer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Customer")
            .field("first_name", &initial_opt(self.first_name.as_ref()))
            .field("last_name", &initial_opt(self.last_name.as_ref()))
            .field("middle_name", &initial_opt(self.middle_name.as_ref()))
            .field("inn", &redact_opt(self.inn.as_ref()))
            .field("document", &self.document)
            .finish()
    }
}

/// The invoice the credit pays (`invoice`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
#[doc(alias = "Invoice")]
pub struct LetterInvoice {
    /// Number (`invoice_number`).
    #[serde(
        default,
        deserialize_with = "text",
        skip_serializing_if = "Option::is_none"
    )]
    pub invoice_number: Option<String>,
    /// Date, `yyyy-MM-dd` (`invoice_date`).
    #[serde(
        default,
        deserialize_with = "text",
        skip_serializing_if = "Option::is_none"
    )]
    pub invoice_date: Option<String>,
    /// Amount in hryvnias (`invoice_amount`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub invoice_amount: Option<LetterAmount>,
}

/// Where the bank pays the store (`payment_destination`).
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
#[doc(alias = "Payment")]
pub struct PaymentDestination {
    /// The receiving company's ЄДРПОУ code (`dest_id`).
    #[serde(
        default,
        deserialize_with = "text",
        skip_serializing_if = "Option::is_none"
    )]
    pub dest_id: Option<String>,
    /// Its name (`dest_name`).
    #[serde(
        default,
        deserialize_with = "text",
        skip_serializing_if = "Option::is_none"
    )]
    pub dest_name: Option<String>,
    /// Its bank's МФО (`dest_mfo`).
    #[serde(
        default,
        deserialize_with = "text",
        skip_serializing_if = "Option::is_none"
    )]
    pub dest_mfo: Option<String>,
    /// Its bank's name (`dest_bank_name`).
    #[serde(
        default,
        deserialize_with = "text",
        skip_serializing_if = "Option::is_none"
    )]
    pub dest_bank_name: Option<String>,
    /// Its account (`dest_acc_number`).
    #[serde(
        default,
        deserialize_with = "text",
        skip_serializing_if = "Option::is_none"
    )]
    pub dest_acc_number: Option<String>,
}

impl fmt::Debug for PaymentDestination {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // The payee can be a sole trader: their tax number, name and account are a
        // person's.
        f.debug_struct("PaymentDestination")
            .field("dest_id", &redact_opt(self.dest_id.as_ref()))
            .field("dest_name", &initial_opt(self.dest_name.as_ref()))
            .field("dest_mfo", &self.dest_mfo)
            .field("dest_bank_name", &self.dest_bank_name)
            .field(
                "dest_acc_number",
                &self.dest_acc_number.as_deref().map(|acc| Ends::new(acc, 2)),
            )
            .finish()
    }
}

monobank_core::string_enum! {
    /// The credit product (`product_types`).
    pub enum ProductType {
        /// Покупка частинами, the only one the spec lists.
        PaymentInstallments = "payment_installments",
    }
}

/// The credit and the lending bank (`bank`).
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
#[doc(alias = "Bank")]
pub struct LetterBank {
    /// The credit contract's number in the bank (`agreement`).
    #[serde(
        default,
        deserialize_with = "text",
        skip_serializing_if = "Option::is_none"
    )]
    pub agreement: Option<String>,
    /// When the bank decided to lend, `yyyy-MM-dd` (`agreement_date`).
    #[serde(
        default,
        deserialize_with = "text",
        skip_serializing_if = "Option::is_none"
    )]
    pub agreement_date: Option<String>,
    /// The credit approved, in hryvnias (`credit_amount`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credit_amount: Option<LetterAmount>,
    /// The first payment approved, in hryvnias (`customer_pay_amount`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub customer_pay_amount: Option<LetterAmount>,
    /// The product (`product_types`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub product_types: Option<ProductType>,
    /// The lending bank's ЄДРПОУ code (`bank_id`).
    #[serde(
        default,
        deserialize_with = "text",
        skip_serializing_if = "Option::is_none"
    )]
    pub bank_id: Option<String>,
    /// The lending bank's name (`bank_name`).
    #[serde(
        default,
        deserialize_with = "text",
        skip_serializing_if = "Option::is_none"
    )]
    pub bank_name: Option<String>,
    /// The bank's authorised person (`bank_executive`).
    #[serde(
        default,
        deserialize_with = "text",
        skip_serializing_if = "Option::is_none"
    )]
    pub bank_executive: Option<String>,
    /// The number of payments (`available_parts_count`; a number in the spec, quoted in
    /// its XML example, so both are read).
    #[serde(
        default,
        with = "monobank_core::serde_helpers::string_or_number_option",
        skip_serializing_if = "Option::is_none"
    )]
    pub available_parts_count: Option<u32>,
    /// The kind of credit product in the seller's programme (`credit_product`).
    #[serde(
        default,
        deserialize_with = "text",
        skip_serializing_if = "Option::is_none"
    )]
    pub credit_product: Option<String>,
}

impl fmt::Debug for LetterBank {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LetterBank")
            .field("agreement", &self.agreement)
            .field("agreement_date", &self.agreement_date)
            .field("credit_amount", &self.credit_amount)
            .field("customer_pay_amount", &self.customer_pay_amount)
            .field("product_types", &self.product_types)
            .field("bank_id", &self.bank_id)
            .field("bank_name", &self.bank_name)
            .field("bank_executive", &initial_opt(self.bank_executive.as_ref()))
            .field("available_parts_count", &self.available_parts_count)
            .field("credit_product", &self.credit_product)
            .finish()
    }
}

/// The letter's body (`expansion`).
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
#[doc(alias = "Expansion")]
pub struct LetterExpansion {
    /// The buyer (`customer`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub customer: Option<Customer>,
    /// The invoice (`invoice`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub invoice: Option<LetterInvoice>,
    /// Where the money goes (`payment_destination`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub payment_destination: Option<PaymentDestination>,
    /// The credit (`bank`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bank: Option<LetterBank>,
    /// The bank's electronic signature over [`GuaranteeLetter::signed_string`], base64
    /// (`sign`).
    #[serde(
        default,
        deserialize_with = "text",
        skip_serializing_if = "Option::is_none"
    )]
    pub sign: Option<String>,
    /// The bank's electronic seal, base64 (`stamp`).
    #[serde(
        default,
        deserialize_with = "text",
        skip_serializing_if = "Option::is_none"
    )]
    pub stamp: Option<String>,
}

impl fmt::Debug for LetterExpansion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LetterExpansion")
            .field("customer", &self.customer)
            .field("invoice", &self.invoice)
            .field("payment_destination", &self.payment_destination)
            .field("bank", &self.bank)
            .field("sign", &redact_opt(self.sign.as_ref()))
            .field("stamp", &redact_opt(self.stamp.as_ref()))
            .finish()
    }
}

/// A guarantee letter's data: what [`Client::guarantee_letter`] (and the older
/// [`Client::guarantee_letter_v1`]) return.
///
/// `Debug` hides the buyer's personal data and the payee's code, name and account,
/// shows the bank officer's name as its first letter and only whether the signature and
/// the seal are there. `Serialize` writes it all, the amounts as strings of the text
/// the bank sent.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
#[doc(alias = "OrderDataHeaderV2")]
#[doc(alias = "OrderDataHeader")]
pub struct GuaranteeLetter {
    /// The header (`header`).
    #[serde(default, deserialize_with = "null_as_default")]
    pub header: LetterHeader,
    /// The body (`expansion`).
    #[serde(default, deserialize_with = "null_as_default")]
    pub expansion: LetterExpansion,
}

impl GuaranteeLetter {
    /// The string the bank's signature ([`LetterExpansion::sign`]) covers, built as the
    /// docs say: these values joined with no separator, a missing one as an empty
    /// string, as UTF-8.
    ///
    /// 1. `customer`: `last_name`, `first_name`, `middle_name`, the document's series
    ///    (the ID card's `registry_number`), `number`, `issued` (empty for a passport
    ///    for abroad), `date_of_issue`, then `inn`; a document with all of these blank is
    ///    passed over;
    /// 2. `invoice`: `invoice_number`, `invoice_date`, `invoice_amount`;
    /// 3. `payment_destination`: `dest_id`, `dest_name`, `dest_mfo`, `dest_bank_name`,
    ///    `dest_acc_number`;
    /// 4. `header.answer_datetime`;
    /// 5. `bank`: `agreement`, `agreement_date`, `credit_amount`,
    ///    `customer_pay_amount`, `bank_id`, `bank_name`, `bank_executive`.
    ///
    /// Values are taken as they came in the answer: amounts by
    /// [`LetterAmount::as_received`] (`3500.00` stays `3500.00`), dates as text. So call
    /// it on a letter decoded from the bank's answer, not on one changed since.
    ///
    /// The string holds the buyer's personal data; do not log it.
    #[must_use]
    pub fn signed_string(&self) -> String {
        let e = &self.expansion;
        let customer = e.customer.as_ref();
        let [series, number, issued, issued_on] = customer
            .and_then(|c| c.document.as_ref())
            .map_or([None; 4], ClientDocuments::signed_fields);
        let invoice = e.invoice.as_ref();
        let dest = e.payment_destination.as_ref();
        let bank = e.bank.as_ref();
        fn amount(a: Option<&LetterAmount>) -> Option<&str> {
            a.map(LetterAmount::as_received)
        }
        let parts: [Option<&str>; 24] = [
            customer.and_then(|c| c.last_name.as_deref()),
            customer.and_then(|c| c.first_name.as_deref()),
            customer.and_then(|c| c.middle_name.as_deref()),
            series,
            number,
            issued,
            issued_on,
            customer.and_then(|c| c.inn.as_deref()),
            invoice.and_then(|i| i.invoice_number.as_deref()),
            invoice.and_then(|i| i.invoice_date.as_deref()),
            amount(invoice.and_then(|i| i.invoice_amount.as_ref())),
            dest.and_then(|d| d.dest_id.as_deref()),
            dest.and_then(|d| d.dest_name.as_deref()),
            dest.and_then(|d| d.dest_mfo.as_deref()),
            dest.and_then(|d| d.dest_bank_name.as_deref()),
            dest.and_then(|d| d.dest_acc_number.as_deref()),
            self.header.answer_datetime.as_deref(),
            bank.and_then(|b| b.agreement.as_deref()),
            bank.and_then(|b| b.agreement_date.as_deref()),
            amount(bank.and_then(|b| b.credit_amount.as_ref())),
            amount(bank.and_then(|b| b.customer_pay_amount.as_ref())),
            bank.and_then(|b| b.bank_id.as_deref()),
            bank.and_then(|b| b.bank_name.as_deref()),
            bank.and_then(|b| b.bank_executive.as_deref()),
        ];
        parts.iter().flatten().copied().collect()
    }
}

/// The answer of the letter's data: one without any field of a letter (`{}`, a shape that
/// changed) is refused rather than read as an empty letter.
struct Answered(GuaranteeLetter);

impl<'de> Deserialize<'de> for Answered {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> core::result::Result<Self, D::Error> {
        fn says_something(value: &serde_json::Value) -> bool {
            match value {
                serde_json::Value::Null => false,
                serde_json::Value::Bool(_) | serde_json::Value::Number(_) => true,
                serde_json::Value::String(text) => !text.trim().is_empty(),
                serde_json::Value::Array(items) => items.iter().any(says_something),
                serde_json::Value::Object(map) => map.values().any(says_something),
            }
        }
        let letter = GuaranteeLetter::deserialize(deserializer)?;
        // Through its own `Serialize`, so that a new field cannot be forgotten here.
        let written = serde_json::to_value(&letter).map_err(serde::de::Error::custom)?;
        if says_something(&written) {
            Ok(Self(letter))
        } else {
            Err(serde::de::Error::custom("no field of a guarantee letter"))
        }
    }
}

/// A call that reads the letter's data.
fn letter(request: ApiRequest) -> Call<GuaranteeLetter> {
    Call::json(request)
        .with_decode_note(
            "no guarantee letter could be read from the answer (one without any field of a \
             letter is refused)",
        )
        .map(|Answered(letter)| letter)
}

monobank_core::endpoints! {
    pub(crate) mod guarantee_calls;
    #[cfg(feature = "tokio")]
    impl Client via send;
    impl blocking::Client via send;

    /// The guarantee letter of an order as data, to make your own document, with the
    /// bank's signature over it.
    ///
    /// `POST /api/v2/order/data/for/guarantee/letter`.
    /// [Official docs](https://monobank.ua/api-docs/chast/servisy/harantiini-lysty/post--api--v2--order--data--for--guarantee--letter).
    ///
    /// [`GuaranteeLetter::signed_string`] gives the string the signature covers.
    /// Repeated after a temporary failure (it only reads).
    ///
    /// # Errors
    ///
    /// - [`Error::Api`](crate::Error::Api): 400 (no letter for this order); 401; 500.
    /// - [`Error::InvalidRequest`](crate::Error::InvalidRequest): the order id or a
    ///   given invoice number is blank; nothing sent.
    /// - [`Error::Decode`](crate::Error::Decode): also an answer without any field of a
    ///   letter.
    /// - [`Error::Transport`](crate::Error::Transport),
    ///   [`Error::ResponseTooLarge`](crate::Error::ResponseTooLarge).
    #[doc(alias = "/api/v2/order/data/for/guarantee/letter")]
    #[doc(alias = "getOrderData_v2")]
    pub fn guarantee_letter(&self, request: &GuaranteeLetterRequest) -> GuaranteeLetter {
        letter(request.api(DATA_V2)?)
    }

    /// The guarantee letter as data, without the store's contract in the header: the
    /// older form of [`guarantee_letter`](crate::LinkClient::guarantee_letter).
    ///
    /// `POST /api/order/data/for/guarantee/letter`, deprecated by the bank.
    /// [Official docs](https://monobank.ua/api-docs/chast/servisy/harantiini-lysty/post--api--order--data--for--guarantee--letter).
    ///
    /// # Errors
    ///
    /// As [`guarantee_letter`](crate::LinkClient::guarantee_letter).
    #[doc(alias = "/api/order/data/for/guarantee/letter")]
    #[deprecated(
        note = "the bank deprecated /api/order/data/for/guarantee/letter; use `guarantee_letter`"
    )]
    // The async and blocking forms run the deprecated pure call.
    #[allow(deprecated)]
    #[doc(alias = "getOrderData")]
    pub fn guarantee_letter_v1(&self, request: &GuaranteeLetterRequest) -> GuaranteeLetter {
        letter(request.api(DATA_V1)?)
    }
}

/// The PDF call, outside the `endpoints!` list: the async client keeps returning
/// `Bytes`, as before the calls layer, while the pure call and the blocking client
/// return `Vec<u8>`.
pub(crate) mod pdf_calls {
    use super::*;

    /// The guarantee letter of an order as a PDF document.
    ///
    /// `POST /api/order/guarantee/letter`, answered with `application/pdf`.
    /// [Official docs](https://monobank.ua/api-docs/chast/servisy/harantiini-lysty/post--api--order--guarantee--letter).
    ///
    /// The bytes are as the bank sent them: a PDF, or, as go-monobank-sdk documents,
    /// a signed PDF in CMS `SignedData` (`.p7s`); [`extract_pdf`] gives the PDF of
    /// either (it does not verify the signature).
    ///
    /// Reads up to 50 MiB; a larger answer fails with
    /// [`Error::ResponseTooLarge`](crate::Error::ResponseTooLarge), so a cut PDF is
    /// never returned. Repeated after a temporary failure (it only reads).
    ///
    /// # Errors
    ///
    /// - [`Error::Api`](crate::Error::Api): 400 (no letter for this order); 401; 500.
    /// - [`Error::InvalidRequest`](crate::Error::InvalidRequest): the order id or a
    ///   given invoice number is blank; nothing sent.
    /// - [`Error::Decode`](crate::Error::Decode): a success answer whose body neither
    ///   starts with `%PDF` nor is CMS `SignedData` (a signed PDF), such as a proxy's
    ///   page; `Content-Type` decides nothing.
    /// - [`Error::Transport`](crate::Error::Transport),
    ///   [`Error::ResponseTooLarge`](crate::Error::ResponseTooLarge).
    ///
    /// # Sending
    ///
    /// This form builds the request and the step that reads its answer, and sends
    /// nothing; its errors are those found before sending (a blank id). Run the
    /// [`Call`] with a front-end: `Client::guarantee_letter_pdf` is the async one, and
    /// the blocking client has a method of the same name.
    #[doc(alias = "/api/order/guarantee/letter")]
    #[doc(alias = "getOrderContract")]
    pub fn guarantee_letter_pdf(request: &GuaranteeLetterRequest) -> Result<Call<Vec<u8>>> {
        // Errors come as JSON, the letter as a PDF: a server that negotiates the
        // answer's type must be allowed both.
        let api = request
            .api(PDF)?
            .header("accept", "application/pdf, application/json")
            .max_body(MAX_PDF_BYTES);
        Ok(Call::new(api, |answer: &Answer<'_>| {
            if looks_like_letter(answer.body()) {
                Ok(answer.body().to_vec())
            } else {
                let source = <serde_json::Error as serde::de::Error>::custom(
                    "the answer is neither a PDF nor CMS SignedData",
                );
                Err(Error::Decode(DecodeError::new(
                    Method::POST,
                    PDF,
                    answer.status(),
                    source,
                    answer.body(),
                )))
            }
        }))
    }
}

#[cfg(feature = "tokio")]
impl Client {
    /// The guarantee letter of an order as a PDF document.
    ///
    /// `POST /api/order/guarantee/letter`, answered with `application/pdf`.
    /// [Official docs](https://monobank.ua/api-docs/chast/servisy/harantiini-lysty/post--api--order--guarantee--letter).
    ///
    /// The bytes are as the bank sent them: a PDF, or, as go-monobank-sdk documents,
    /// a signed PDF in CMS `SignedData` (`.p7s`); [`extract_pdf`] gives the PDF of
    /// either (it does not verify the signature).
    ///
    /// Reads up to 50 MiB; a larger answer fails with
    /// [`Error::ResponseTooLarge`](crate::Error::ResponseTooLarge), so a cut PDF is
    /// never returned. Repeated after a temporary failure (it only reads).
    ///
    /// # Errors
    ///
    /// - [`Error::Api`](crate::Error::Api): 400 (no letter for this order); 401; 500.
    /// - [`Error::InvalidRequest`](crate::Error::InvalidRequest): the order id or a
    ///   given invoice number is blank; nothing sent.
    /// - [`Error::Decode`](crate::Error::Decode): a success answer whose body neither
    ///   starts with `%PDF` nor is CMS `SignedData` (a signed PDF), such as a proxy's
    ///   page; `Content-Type` decides nothing.
    /// - [`Error::Transport`](crate::Error::Transport),
    ///   [`Error::ResponseTooLarge`](crate::Error::ResponseTooLarge).
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use monobank_installment::guarantee::GuaranteeLetterRequest;
    /// use monobank_installment::{Client, OrderId};
    ///
    /// # async fn run(client: Client) -> Result<(), Box<dyn std::error::Error>> {
    /// let order = OrderId::new("fa4a8249-336e-4e6d-9b85-79bc8be62377");
    /// let pdf = client.guarantee_letter_pdf(&GuaranteeLetterRequest::new(order)).await?;
    /// std::fs::write("guarantee.pdf", &pdf)?;
    /// # Ok(())
    /// # }
    /// ```
    #[doc(alias = "/api/order/guarantee/letter")]
    #[doc(alias = "getOrderContract")]
    pub async fn guarantee_letter_pdf(
        &self,
        request: &GuaranteeLetterRequest,
    ) -> Result<bytes::Bytes> {
        let pdf = self.send(pdf_calls::guarantee_letter_pdf(request)?).await?;
        Ok(bytes::Bytes::from(pdf))
    }
}

#[cfg(feature = "blocking")]
impl blocking::Client {
    /// The guarantee letter of an order as a PDF document.
    ///
    /// `POST /api/order/guarantee/letter`, answered with `application/pdf`.
    /// [Official docs](https://monobank.ua/api-docs/chast/servisy/harantiini-lysty/post--api--order--guarantee--letter).
    ///
    /// The bytes are as the bank sent them: a PDF, or, as go-monobank-sdk documents,
    /// a signed PDF in CMS `SignedData` (`.p7s`); [`extract_pdf`] gives the PDF of
    /// either (it does not verify the signature).
    ///
    /// Reads up to 50 MiB; a larger answer fails with
    /// [`Error::ResponseTooLarge`], so a cut PDF is
    /// never returned. Repeated after a temporary failure (it only reads).
    ///
    /// # Errors
    ///
    /// - [`Error::Api`]: 400 (no letter for this order); 401; 500.
    /// - [`Error::InvalidRequest`]: the order id or a
    ///   given invoice number is blank; nothing sent.
    /// - [`Error::Decode`]: a success answer whose body neither starts with `%PDF` nor
    ///   is CMS `SignedData` (a signed PDF), such as a proxy's page; `Content-Type`
    ///   decides nothing.
    /// - [`Error::Transport`],
    ///   [`Error::ResponseTooLarge`].
    ///
    /// # Blocking
    ///
    /// The blocking form of `Client::guarantee_letter_pdf`: the same call, made on the
    /// calling thread, which waits for the answer (and for the retries and the rate
    /// limiter). It returns the PDF as `Vec<u8>`. Do not call it from an async task.
    #[doc(alias = "/api/order/guarantee/letter")]
    #[doc(alias = "getOrderContract")]
    pub fn guarantee_letter_pdf(&self, request: &GuaranteeLetterRequest) -> Result<Vec<u8>> {
        self.send(pdf_calls::guarantee_letter_pdf(request)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The spec's example letter, as JSON, with amounts as a number, a quoted string and
    /// a number with trailing zeros. Vectors from go-monobank-sdk's
    /// `OrderData.SignedString` on the same input.
    const LETTER: &str = r#"{"header":{"request_id":"fa4a8249-336e-4e6d-9b85-79bc8be62377","answer_datetime":"2018-07-02T12:05:10","from_organization":"Монобанк","organization_id":"21133352","contract_number":"HFIOEWDD","contract_date":"2018-07-02"},"expansion":{"customer":{"first_name":"Василій","last_name":"Іванов","middle_name":"Ігорович","inn":"1234567890","document":{"passport":{"number":"548967","issued":"Дніпровським РВ ДМУ УМВС у Дніпропетровській області","date_of_issue":"2000-05-12","series":"АК"}}},"invoice":{"invoice_number":"СФGIT-0000000134","invoice_date":"2018-07-02","invoice_amount":3500.00},"payment_destination":{"dest_id":"36962487","dest_name":"ТОВ \"Рога и копыта\"","dest_mfo":"305299","dest_bank_name":"\"IBOX\"","dest_acc_number":"26000000000"},"bank":{"agreement":"КД-0001","agreement_date":"2018-07-20","credit_amount":"3500.00","product_types":"payment_installments","available_parts_count":"7","customer_pay_amount":0.00,"bank_id":"21133352","bank_name":"ПАТ \"УНІВЕРСАЛ БАНК\"","bank_executive":"Петренко І.В."},"sign":"12E0F76458C6D1E4","stamp":"1199A0F5E7C4A212"}}"#;

    #[test]
    fn signed_string_matches_go_monobank_sdk() {
        let letter: GuaranteeLetter = serde_json::from_str(LETTER).unwrap();
        assert_eq!(
            letter.signed_string(),
            "ІвановВасилійІгоровичАК548967Дніпровським РВ ДМУ УМВС у Дніпропетровській області\
             2000-05-121234567890СФGIT-00000001342018-07-023500.0036962487ТОВ \"Рога и копыта\"\
             305299\"IBOX\"260000000002018-07-02T12:05:10КД-00012018-07-203500.000.00\
             21133352ПАТ \"УНІВЕРСАЛ БАНК\"Петренко І.В."
        );
        let bank = letter.expansion.bank.as_ref().unwrap();
        assert_eq!(bank.available_parts_count, Some(7));
        assert_eq!(bank.product_types, Some(ProductType::PaymentInstallments));
        assert_eq!(
            bank.credit_amount
                .as_ref()
                .unwrap()
                .money()
                .unwrap()
                .minor(),
            350_000
        );
    }

    #[test]
    fn signed_string_of_other_documents_matches_go() {
        let id_card: GuaranteeLetter = serde_json::from_str(
            r#"{"header":{"answer_datetime":"2018-01-25T12:36:01"},"expansion":{"customer":{"last_name":"Л","document":{"id_card":{"number":"123456","issued":"1234","date_of_issue":"1901-01-29","registry_number":"12345678-12345"}}},"bank":{"credit_amount":1234.56}}}"#,
        )
        .unwrap();
        assert_eq!(
            id_card.signed_string(),
            "Л12345678-1234512345612341901-01-292018-01-25T12:36:011234.56"
        );
        let abroad: GuaranteeLetter = serde_json::from_str(
            r#"{"header":{"answer_datetime":"2018-01-25T12:36:01"},"expansion":{"customer":{"first_name":"І","document":{"international_passport":{"number":"123456","series":"FV","date_of_issue":"1901-01-29"}}},"invoice":{"invoice_amount":"1234.5"}}}"#,
        )
        .unwrap();
        assert_eq!(
            abroad.signed_string(),
            "ІFV1234561901-01-291234.52018-01-25T12:36:01"
        );
        assert_eq!(GuaranteeLetter::default().signed_string(), "");
    }

    #[test]
    fn numbers_in_text_fields_keep_their_text() {
        let letter: GuaranteeLetter = serde_json::from_str(
            r#"{"expansion":{"customer":{"inn":1234567890},"payment_destination":{"dest_id":36962487}}}"#,
        )
        .unwrap();
        assert_eq!(letter.signed_string(), "123456789036962487");
        assert!(
            serde_json::from_str::<GuaranteeLetter>(r#"{"header":{"request_id":true}}"#).is_err()
        );
    }

    #[test]
    fn debug_hides_the_buyer() {
        let letter: GuaranteeLetter = serde_json::from_str(LETTER).unwrap();
        let debug = format!("{letter:?}");
        for hidden in [
            "асилій",
            "ванов",
            "горович",
            "1234567890",
            "548967",
            "Дніпровським",
            "2000-05-12",
        ] {
            assert!(!debug.contains(hidden), "{hidden} in {debug}");
        }
    }

    #[test]
    fn request_body() {
        let body = serde_json::to_value(GuaranteeLetterRequest::new(OrderId::new("o"))).unwrap();
        assert_eq!(body, serde_json::json!({"order_id": "o"}));
        let body = serde_json::to_value(
            GuaranteeLetterRequest::new(OrderId::new("o"))
                .invoice_date(jiff::civil::date(2024, 1, 23)),
        )
        .unwrap();
        assert_eq!(
            body,
            serde_json::json!({"order_id": "o", "invoice": {"date": "2024-01-23"}})
        );
        assert!(
            GuaranteeLetterRequest::new(OrderId::new(" "))
                .api(PDF)
                .is_err()
        );
        assert!(
            GuaranteeLetterRequest::new(OrderId::new("o"))
                .invoice_number("")
                .api(PDF)
                .is_err()
        );
    }
}
