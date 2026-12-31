//! Salary: the contacts of the people the company pays, and salary registries (one
//! call, or in batches of up to 1000 people).

use core::fmt;

#[cfg(feature = "tokio")]
use futures_util::Stream;
use jiff::Timestamp;
use jiff::civil::Date;
#[cfg(any(feature = "tokio", feature = "blocking"))]
use monobank_core::Rows;
use monobank_core::{
    ApiRequest, Call, IdempotencyKey, ListOf, Result, RetryClass, endpoints, id_type,
};
use monobank_types::{Currency, Money};
use serde::{Deserialize, Serialize, Serializer};

#[cfg(feature = "blocking")]
use crate::blocking;
#[cfg(feature = "tokio")]
use crate::client::Client;
use crate::common::{
    CardNumber, Document, DocumentType, Iban, Identity, Inn, MaskedPan, Page, PersonId,
    check_period, check_row_iban, empty, has_control, invalid, invalid_row, is_uuid, lenient,
    lenient_or_default, lenient_time, no_control, not_blank, require_iban, require_id,
    require_text, require_uuid_key,
};
#[cfg(feature = "tokio")]
use crate::pages;
use crate::payments::{AMOUNT_RULE, is_amount};
use crate::prelude::*;
use crate::redact::{Initial, Redacted, initial_opt, redact_opt};

pub(crate) const CONTACTS: &str = "/ext/v1/salary-contacts";
pub(crate) const CONTACTS_SEARCH: &str = "/ext/v1/salary-contacts/search";
const CONTACT: &str = "/ext/v1/salary-contacts/{id}";
const CONTACTS_BATCH: &str = "/ext/v1/salary-contacts/batch";
const REGISTRIES: &str = "/ext/v1/payments/salary/registries";
const REGISTRY_TYPES: &str = "/ext/v1/payments/salary/registries/types";
const REGISTRY_STATUS: &str = "/ext/v1/payments/salary/registries/{id}/status";
const BATCH: &str = "/ext/v2/payments/salary/registries";
const FINALIZE: &str = "/ext/v2/payments/salary/registries/finalize";
const RECIPIENTS_SEARCH: &str = "/ext/v2/payments/salary/registries/recipients/search";

/// The most recipients one batch may have (`maxItems` of the spec). A registry holds
/// up to 100 000 in all.
pub const MAX_BATCH_RECIPIENTS: usize = 1000;

const PERIOD_ORDER: &str = "the registry's period ends before it starts";

id_type! {
    /// The id of a salary contact (`id`, a UUID).
    #[doc(alias = "id")]
    pub struct SalaryContactId;
}

id_type! {
    /// The id of a salary registry (`id`, `registryId`, a UUID).
    #[doc(alias = "registryId")]
    pub struct SalaryRegistryId;
}

id_type! {
    /// Your reference of a registry uploaded in batches (`registryReference`): unique
    /// within the company, the same in every batch of one registry.
    #[doc(alias = "registryReference")]
    pub struct RegistryReference;
}

id_type! {
    /// A type of salary registry (`salaryRegistryType`, `alias`), such as
    /// `SALARY_ADVANCE`; [`Client::salary_registry_types`](crate::LinkClient::salary_registry_types) lists them.
    #[doc(alias = "salaryRegistryType")]
    #[doc(alias = "alias")]
    pub struct RegistryTypeAlias;
}

id_type! {
    /// The id of one row of a salary registry (`id` of a found recipient).
    pub struct RegistryRowId;
}

/// Refuses an id the spec types as a UUID when it is not one. Besides a clearer error
/// than the bank's 400, it keeps a value such as `search` or `batch` from turning
/// `/ext/v1/salary-contacts/{id}` into another endpoint.
fn require_uuid(value: &str, what: &'static str) -> Result<()> {
    if is_uuid(value) {
        Ok(())
    } else {
        Err(invalid(what))
    }
}

/// A salary contact: a person the company pays (`SalaryContactResponse`).
///
/// `Debug` shows the id and the first letter of the name only.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
#[doc(alias = "SalaryContactResponse")]
pub struct SalaryContact {
    /// The contact's id (`id`).
    pub id: SalaryContactId,
    /// The person's id in the bank (`leClientID`).
    #[serde(
        rename = "leClientID",
        default,
        deserialize_with = "lenient",
        skip_serializing_if = "Option::is_none"
    )]
    pub le_client_id: Option<i64>,
    /// The full name (`fullName`).
    #[serde(
        default,
        deserialize_with = "lenient",
        skip_serializing_if = "Option::is_none"
    )]
    pub full_name: Option<String>,
    /// The tax number (`inn`), when no document is given.
    #[serde(
        default,
        deserialize_with = "lenient",
        skip_serializing_if = "Option::is_none"
    )]
    pub inn: Option<Inn>,
    /// The document's kind (`documentType`), when there is no tax number.
    #[serde(
        default,
        deserialize_with = "lenient",
        skip_serializing_if = "Option::is_none"
    )]
    pub document_type: Option<DocumentType>,
    /// The document's number (`documentNumber`).
    #[serde(
        default,
        deserialize_with = "lenient",
        skip_serializing_if = "Option::is_none"
    )]
    pub document_number: Option<String>,
    /// The document's series (`documentSeries`).
    #[serde(
        default,
        deserialize_with = "lenient",
        skip_serializing_if = "Option::is_none"
    )]
    pub document_series: Option<String>,
    /// The account salary goes to (`iban`).
    #[serde(
        default,
        deserialize_with = "lenient",
        skip_serializing_if = "Option::is_none"
    )]
    pub iban: Option<Iban>,
    /// The card, masked by the bank (`pan`, such as `4444****18`).
    #[serde(
        default,
        deserialize_with = "lenient",
        skip_serializing_if = "Option::is_none"
    )]
    pub pan: Option<MaskedPan>,
}

impl fmt::Debug for SalaryContact {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SalaryContact")
            .field("id", &self.id)
            .field("le_client_id", &redact_opt(self.le_client_id.as_ref()))
            .field("full_name", &initial_opt(self.full_name.as_ref()))
            .field("inn", &self.inn)
            .field("document_type", &self.document_type)
            .field(
                "document_number",
                &redact_opt(self.document_number.as_ref()),
            )
            .field(
                "document_series",
                &redact_opt(self.document_series.as_ref()),
            )
            .field("iban", &self.iban)
            .field("pan", &self.pan)
            .finish()
    }
}

/// A page of contacts (`SalaryContactPageResponse`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
#[doc(alias = "SalaryContactPageResponse")]
pub struct SalaryContactPage {
    /// Whether there is a next page (`hasMore`); `None` when the bank leaves it out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub has_more: Option<bool>,
    /// The contacts (`contacts`). An answer without the list is an error, not an empty
    /// page.
    pub contacts: Vec<SalaryContact>,
}

/// A contact to add with [`Client::create_salary_contact`](crate::LinkClient::create_salary_contact) (`SalaryContactRequest`).
///
/// `Debug` hides the names, the tax number or document, and the card.
///
/// ```
/// use monobank_business::salary::NewSalaryContact;
/// use monobank_business::{Iban, Inn};
///
/// let contact = NewSalaryContact::new("Петренко", "Петро", Inn::new("3096889974").into())
///     .middle_name("Петрович")
///     .iban(Iban::new("UA293220010000026000000000001"));
/// # let _ = contact;
/// ```
#[derive(Clone, PartialEq, Eq)]
#[must_use]
#[doc(alias = "SalaryContactRequest")]
pub struct NewSalaryContact {
    last_name: String,
    first_name: String,
    middle_name: Option<String>,
    person: Identity,
    iban: Option<Iban>,
    pan: Option<CardNumber>,
}

impl NewSalaryContact {
    /// A person by last name (`lastName`), first name (`firstName`) and tax number or
    /// document.
    pub fn new(
        last_name: impl Into<String>,
        first_name: impl Into<String>,
        person: PersonId,
    ) -> Self {
        let mut contact = Self::without_person(last_name, first_name);
        contact.person.set(person);
        contact
    }

    /// A person by last name and first name only: the spec requires neither a tax number
    /// nor a document. Add either with [`inn`](Self::inn) or
    /// [`document`](Self::document), or both.
    pub fn without_person(last_name: impl Into<String>, first_name: impl Into<String>) -> Self {
        Self {
            last_name: last_name.into(),
            first_name: first_name.into(),
            middle_name: None,
            person: Identity::default(),
            iban: None,
            pan: None,
        }
    }

    /// The tax number (`inn`).
    pub fn inn(mut self, inn: Inn) -> Self {
        self.person.set(inn.into());
        self
    }

    /// The document (`documentType`, `documentNumber`, `documentSeries`).
    pub fn document(mut self, document: Document) -> Self {
        self.person.set(document.into());
        self
    }

    /// The patronymic (`middleName`).
    pub fn middle_name(mut self, name: impl Into<String>) -> Self {
        self.middle_name = Some(name.into());
        self
    }

    /// The account to pay to (`iban`).
    pub fn iban(mut self, iban: Iban) -> Self {
        self.iban = Some(iban);
        self
    }

    /// The card to pay to (`pan`).
    pub fn pan(mut self, card: CardNumber) -> Self {
        self.pan = Some(card);
        self
    }

    fn check(&self) -> Result<()> {
        no_control(&self.last_name, "the contact's last name (lastName)")?;
        no_control(&self.first_name, "the contact's first name (firstName)")?;
        if let Some(name) = &self.middle_name {
            no_control(name, "the contact's patronymic (middleName)")?;
        }
        self.person.check().map_err(invalid)?;
        if let Some(iban) = &self.iban {
            require_iban(iban, "the contact's account (iban)")?;
        }
        if let Some(pan) = &self.pan {
            no_control(pan.as_str(), "the contact's card number (pan)")?;
        }
        Ok(())
    }
}

impl fmt::Debug for NewSalaryContact {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NewSalaryContact")
            .field("last_name", &Initial(&self.last_name))
            .field("first_name", &Initial(&self.first_name))
            .field("middle_name", &initial_opt(self.middle_name.as_ref()))
            .field("person", &self.person)
            .field("iban", &self.iban)
            .field("pan", &self.pan)
            .finish()
    }
}

impl Serialize for NewSalaryContact {
    fn serialize<S: Serializer>(&self, serializer: S) -> core::result::Result<S::Ok, S::Error> {
        #[derive(Serialize)]
        #[serde(rename_all = "camelCase")]
        struct Wire<'a> {
            first_name: &'a str,
            last_name: &'a str,
            #[serde(skip_serializing_if = "Option::is_none")]
            middle_name: Option<&'a str>,
            #[serde(flatten)]
            person: &'a Identity,
            #[serde(skip_serializing_if = "Option::is_none")]
            iban: Option<&'a Iban>,
            #[serde(skip_serializing_if = "Option::is_none")]
            pan: Option<&'a CardNumber>,
        }
        Wire {
            first_name: &self.first_name,
            last_name: &self.last_name,
            middle_name: self.middle_name.as_deref(),
            person: &self.person,
            iban: self.iban.as_ref(),
            pan: self.pan.as_ref(),
        }
        .serialize(serializer)
    }
}

/// One person in a salary registry (`SalaryRecipientModel`,
/// `SalaryRegistryBatchRecipientModel`).
///
/// `Debug` hides the name, the tax number or document, and the purpose.
///
/// ```
/// use monobank_business::salary::SalaryRecipient;
/// use monobank_business::{Iban, Inn};
/// use monobank_business::{Currency, Money};
///
/// let row = SalaryRecipient::new(
///     Inn::new("2962300713").into(),
///     Iban::new("UA463220010000026005233566002"),
///     Money::new(25_000_00, Currency::UAH),
/// )
/// .full_name("Іваненко Іван Іванович")
/// .additional_purpose(" за жовтень 2026");
/// # let _ = row;
/// ```
#[derive(Clone, PartialEq, Eq)]
#[must_use]
#[doc(alias = "SalaryRecipientModel")]
#[doc(alias = "SalaryRegistryBatchRecipientModel")]
pub struct SalaryRecipient {
    person: Identity,
    iban: Iban,
    amount: Money,
    full_name: Option<String>,
    additional_purpose: Option<String>,
}

impl SalaryRecipient {
    /// `amount` to the account `iban` of a person known by tax number or document.
    ///
    /// The amount must be in hryvnias (the registry has no currency field; the spec
    /// says kopiyky) and 1 to 10 000 000 000 kopiyky; the call refuses others before
    /// sending.
    pub fn new(person: PersonId, iban: Iban, amount: Money) -> Self {
        let mut recipient = Self::without_person(iban, amount);
        recipient.person.set(person);
        recipient
    }

    /// As [`new`](Self::new), with neither a tax number nor a document: the spec requires
    /// neither in [`Client::create_salary_registry`](crate::LinkClient::create_salary_registry).
    /// Add either with [`inn`](Self::inn) or [`document`](Self::document), or both. A
    /// batch takes exactly one of the two.
    pub fn without_person(iban: Iban, amount: Money) -> Self {
        Self {
            person: Identity::default(),
            iban,
            amount,
            full_name: None,
            additional_purpose: None,
        }
    }

    /// The tax number (`inn`).
    pub fn inn(mut self, inn: Inn) -> Self {
        self.person.set(inn.into());
        self
    }

    /// The document (`documentType`, `documentNumber`, `documentSeries`).
    pub fn document(mut self, document: Document) -> Self {
        self.person.set(document.into());
        self
    }

    /// The full name (`fullName`): required by
    /// [`Client::create_salary_registry`](crate::LinkClient::create_salary_registry), optional in batches.
    pub fn full_name(mut self, name: impl Into<String>) -> Self {
        self.full_name = Some(name.into());
        self
    }

    /// Text added to the registry's payment purpose for this person
    /// (`additionalPurpose`), as is, with no separator: start it with a space if one
    /// is needed.
    ///
    /// Only registry types with
    /// [`additional_purpose_allowed`](SalaryRegistryType::additional_purpose_allowed)
    /// take it; otherwise the whole request is refused with 400
    /// [`SALARY_ADDITIONAL_PURPOSE_NOT_SUPPORTED`](crate::error_code::SALARY_ADDITIONAL_PURPOSE_NOT_SUPPORTED).
    /// Allowed: Latin and Cyrillic letters (ґ, є, і, ї too), digits, space, ASCII
    /// punctuation and `№`; the whole purpose with it at most 420 characters. Text
    /// outside that marks this person's row as an error.
    pub fn additional_purpose(mut self, text: impl Into<String>) -> Self {
        self.additional_purpose = Some(text.into());
        self
    }

    /// What is wrong with this row, if anything, as fixed text.
    fn check(&self) -> core::result::Result<(), &'static str> {
        self.person.check()?;
        check_row_iban(&self.iban)?;
        if self
            .full_name
            .iter()
            .chain(&self.additional_purpose)
            .any(|text| has_control(text))
        {
            return Err("the full name or the additional purpose has a control character");
        }
        if self.amount.currency() != Currency::UAH {
            return Err("salary amounts are in hryvnias (kopiyky on the wire): use Currency::UAH");
        }
        if !is_amount(self.amount.minor()) {
            return Err(AMOUNT_RULE);
        }
        Ok(())
    }
}

impl fmt::Debug for SalaryRecipient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SalaryRecipient")
            .field("person", &self.person)
            .field("iban", &self.iban)
            .field("amount", &Redacted)
            .field("full_name", &initial_opt(self.full_name.as_ref()))
            .field(
                "additional_purpose",
                &redact_opt(self.additional_purpose.as_ref()),
            )
            .finish()
    }
}

impl Serialize for SalaryRecipient {
    fn serialize<S: Serializer>(&self, serializer: S) -> core::result::Result<S::Ok, S::Error> {
        #[derive(Serialize)]
        #[serde(rename_all = "camelCase")]
        struct Wire<'a> {
            #[serde(skip_serializing_if = "Option::is_none")]
            full_name: Option<&'a str>,
            #[serde(flatten)]
            person: &'a Identity,
            iban: &'a Iban,
            amount: i64,
            #[serde(skip_serializing_if = "Option::is_none")]
            additional_purpose: Option<&'a str>,
        }
        Wire {
            full_name: self.full_name.as_deref(),
            person: &self.person,
            iban: &self.iban,
            amount: self.amount.minor(),
            additional_purpose: self.additional_purpose.as_deref(),
        }
        .serialize(serializer)
    }
}

/// A salary registry to create in one call with [`Client::create_salary_registry`](crate::LinkClient::create_salary_registry)
/// (`CreateSalaryRegistryRequest`). `Debug` hides the name and the recipients' personal
/// data.
///
/// ```
/// use jiff::civil::date;
/// use monobank_business::salary::{RegistryTypeAlias, SalaryRecipient, SalaryRegistryRequest};
/// use monobank_business::{Iban, Inn};
/// use monobank_business::{Currency, Money};
///
/// let registry = SalaryRegistryRequest::new(
///     "Заробітна плата за серпень 2025",
///     Iban::new("UA293220010000026000000000001"),
///     RegistryTypeAlias::new("salary"),
///     date(2025, 8, 1),
///     date(2025, 8, 31),
///     vec![
///         SalaryRecipient::new(
///             Inn::new("3096889974").into(),
///             Iban::new("UA213223130000026007233566001"),
///             Money::new(30_000_00, Currency::UAH),
///         )
///         .full_name("Петренко Петро Петрович"),
///     ],
/// );
/// # let _ = registry;
/// ```
#[derive(Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
#[must_use]
#[doc(alias = "CreateSalaryRegistryRequest")]
pub struct SalaryRegistryRequest {
    registry_name: String,
    sender_iban: Iban,
    salary_registry_type: RegistryTypeAlias,
    from: Date,
    to: Date,
    recipients: Vec<SalaryRecipient>,
}

impl fmt::Debug for SalaryRegistryRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // A registry's name is free text, often with the month and whose bonus it is.
        f.debug_struct("SalaryRegistryRequest")
            .field("registry_name", &Redacted)
            .field("sender_iban", &self.sender_iban)
            .field("salary_registry_type", &self.salary_registry_type)
            .field("from", &self.from)
            .field("to", &self.to)
            .field("recipients", &self.recipients)
            .finish()
    }
}

impl SalaryRegistryRequest {
    /// A registry named `name` (`registryName`), paid from the company's account
    /// `sender_iban` (`senderIban`), of type `registry_type` (`salaryRegistryType`),
    /// for the period `from` to `to` (`from`, `to`), to `recipients` (each with a
    /// [`full_name`](SalaryRecipient::full_name)).
    pub fn new(
        name: impl Into<String>,
        sender_iban: Iban,
        registry_type: RegistryTypeAlias,
        from: Date,
        to: Date,
        recipients: Vec<SalaryRecipient>,
    ) -> Self {
        Self {
            registry_name: name.into(),
            sender_iban,
            salary_registry_type: registry_type,
            from,
            to,
            recipients,
        }
    }
}

/// One batch of a registry uploaded in parts, for
/// [`Client::submit_salary_registry_batch`](crate::LinkClient::submit_salary_registry_batch) (`SubmitSalaryRegistryBatchRequest`).
///
/// Every batch of one registry repeats its reference, name, sender's IBAN, type and
/// period exactly; the bank refuses a batch that does not and keeps none of it.
/// `Debug` hides the name and the recipients' personal data.
#[derive(Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
#[must_use]
#[doc(alias = "SubmitSalaryRegistryBatchRequest")]
pub struct SalaryRegistryBatch {
    registry_reference: RegistryReference,
    #[serde(skip_serializing_if = "Option::is_none")]
    registry_name: Option<String>,
    sender_iban: Iban,
    salary_registry_type: RegistryTypeAlias,
    from: Date,
    to: Date,
    recipients: Vec<SalaryRecipient>,
}

impl fmt::Debug for SalaryRegistryBatch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SalaryRegistryBatch")
            .field("registry_reference", &self.registry_reference)
            .field("registry_name", &redact_opt(self.registry_name.as_ref()))
            .field("sender_iban", &self.sender_iban)
            .field("salary_registry_type", &self.salary_registry_type)
            .field("from", &self.from)
            .field("to", &self.to)
            .field("recipients", &self.recipients)
            .finish()
    }
}

impl SalaryRegistryBatch {
    /// A batch of 1 to [`MAX_BATCH_RECIPIENTS`] `recipients` for the registry
    /// `reference` (`registryReference`), paid from `sender_iban` (`senderIban`), of
    /// type `registry_type` (`salaryRegistryType`), for `from` to `to`.
    pub fn new(
        reference: RegistryReference,
        sender_iban: Iban,
        registry_type: RegistryTypeAlias,
        from: Date,
        to: Date,
        recipients: Vec<SalaryRecipient>,
    ) -> Self {
        Self {
            registry_reference: reference,
            registry_name: None,
            sender_iban,
            salary_registry_type: registry_type,
            from,
            to,
            recipients,
        }
    }

    /// The registry's name (`registryName`), the same in every batch.
    pub fn name(mut self, name: impl Into<String>) -> Self {
        self.registry_name = Some(name.into());
        self
    }
}

monobank_core::string_enum! {
    /// Where a salary registry is (`status`, and `state` of a new registry).
    pub enum RegistryStatus {
        /// Saved.
        Saved = "SAVED",
        /// Being processed.
        InProgress = "IN_PROGRESS",
        /// Prepared.
        Prepared = "PREPARED",
        /// The bank asks for a change.
        ChangeRequired = "CHANGE_REQUIRED",
        /// Declined: see [`SalaryRegistryStatus::decline_reason`].
        Failed = "FAILED",
        /// Paid.
        Succeeded = "SUCCEEDED",
    }
}

impl RegistryStatus {
    /// Whether the status will not change any more: [`is_failed`](Self::is_failed),
    /// [`Succeeded`](Self::Succeeded), or `PAYMENTS_DONE`, an older spelling of it that
    /// the spec no longer lists (read as [`Unknown`](Self::Unknown)).
    #[must_use]
    pub fn is_final(&self) -> bool {
        self.is_failed()
            || match self {
                Self::Succeeded => true,
                Self::Unknown(status) => status == "PAYMENTS_DONE",
                _ => false,
            }
    }

    /// Whether the registry was declined: [`Failed`](Self::Failed), or `FAIL`, an older
    /// spelling of it that the spec no longer lists.
    #[must_use]
    pub fn is_failed(&self) -> bool {
        match self {
            Self::Failed => true,
            Self::Unknown(status) => status == "FAIL",
            _ => false,
        }
    }
}

/// The answer to [`Client::create_salary_registry`](crate::LinkClient::create_salary_registry) (`SalaryRegistryCreatedResponse`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
#[doc(alias = "SalaryRegistryCreatedResponse")]
pub struct SalaryRegistryCreated {
    /// The registry's id (`id`), for [`Client::salary_registry_status`](crate::LinkClient::salary_registry_status).
    #[serde(deserialize_with = "not_blank")]
    pub id: SalaryRegistryId,
    /// Its status (`state`, such as `SAVED`); `None` if missing or not a text. The registry
    /// is created all the same: read
    /// [`salary_registry_status`](crate::LinkClient::salary_registry_status) with the
    /// [`id`](Self::id) before you go on.
    #[serde(
        default,
        deserialize_with = "lenient",
        skip_serializing_if = "Option::is_none"
    )]
    pub state: Option<RegistryStatus>,
    /// When it was created (`createTimestamp`); `None` if missing or not RFC 3339.
    #[serde(
        rename = "createTimestamp",
        default,
        with = "lenient_time",
        skip_serializing_if = "Option::is_none"
    )]
    pub created_at: Option<Timestamp>,
}

/// The status of a registry (`SalaryRegistryStatusResponse`), from
/// [`Client::salary_registry_status`](crate::LinkClient::salary_registry_status).
///
/// `Debug` hides the decline reason: it is the bank's free text and may name a person.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
#[doc(alias = "SalaryRegistryStatusResponse")]
pub struct SalaryRegistryStatus {
    /// Where it is (`status`).
    #[serde(deserialize_with = "not_blank")]
    pub status: RegistryStatus,
    /// When the status last changed (`updatedAt`); `None` if missing or not RFC 3339.
    #[serde(
        default,
        with = "lenient_time",
        skip_serializing_if = "Option::is_none"
    )]
    pub updated_at: Option<Timestamp>,
    /// Why it was declined (`declineReason`), only with
    /// [`RegistryStatus::Failed`].
    #[serde(
        default,
        deserialize_with = "lenient",
        skip_serializing_if = "Option::is_none"
    )]
    pub decline_reason: Option<String>,
}

impl fmt::Debug for SalaryRegistryStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SalaryRegistryStatus")
            .field("status", &self.status)
            .field("updated_at", &self.updated_at)
            .field("decline_reason", &redact_opt(self.decline_reason.as_ref()))
            .finish()
    }
}

/// A type of salary registry (`SalaryRegistryTypeResponse`), from
/// [`Client::salary_registry_types`](crate::LinkClient::salary_registry_types).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
#[doc(alias = "SalaryRegistryTypeResponse")]
pub struct SalaryRegistryType {
    /// The value to send as the registry's type (`alias`).
    #[serde(deserialize_with = "not_blank")]
    pub alias: RegistryTypeAlias,
    /// What it is (`description`, such as "Аванс по зарплаті").
    #[serde(default, deserialize_with = "lenient_or_default")]
    pub description: String,
    /// Whether recipients of this type may have an
    /// [`additional_purpose`](SalaryRecipient::additional_purpose)
    /// (`additionalPurposeAllowed`); the bank leaves the field out when they may not.
    #[serde(default, deserialize_with = "lenient_or_default")]
    pub additional_purpose_allowed: bool,
}

monobank_core::string_enum! {
    /// Where a registry uploaded in batches is (`state`).
    pub enum BatchRegistryState {
        /// Batches are still coming or being processed.
        ApiLoading = "API_LOADING",
        /// Finalized: every batch is processed.
        Added = "ADDED",
    }
}

/// The answer to [`Client::submit_salary_registry_batch`](crate::LinkClient::submit_salary_registry_batch)
/// (`SalaryRegistryBatchAcceptedResponse`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
#[doc(alias = "SalaryRegistryBatchAcceptedResponse")]
pub struct SalaryRegistryBatchAccepted {
    /// The registry's id (`id`).
    #[serde(deserialize_with = "not_blank")]
    pub id: SalaryRegistryId,
    /// Your reference (`registryReference`).
    #[serde(
        default,
        deserialize_with = "lenient",
        skip_serializing_if = "Option::is_none"
    )]
    pub registry_reference: Option<RegistryReference>,
    /// Where the registry is (`state`); `None` if missing or not a text. The batch is taken
    /// all the same: read
    /// [`salary_registry_status`](crate::LinkClient::salary_registry_status) with the
    /// [`id`](Self::id) before you go on.
    #[serde(
        default,
        deserialize_with = "lenient",
        skip_serializing_if = "Option::is_none"
    )]
    pub state: Option<BatchRegistryState>,
    /// When it was created (`createTimestamp`); `None` if missing or not RFC 3339.
    #[serde(
        rename = "createTimestamp",
        default,
        with = "lenient_time",
        skip_serializing_if = "Option::is_none"
    )]
    pub created_at: Option<Timestamp>,
}

/// Which registry [`Client::search_salary_registry_recipients`](crate::LinkClient::search_salary_registry_recipients) searches: by the
/// bank's id or by your reference.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum RegistryLookup {
    /// By the bank's id (`registryId`), from a batch upload's answer.
    Id(SalaryRegistryId),
    /// By your reference (`registryReference`) of a batch upload.
    Reference(RegistryReference),
}

impl From<SalaryRegistryId> for RegistryLookup {
    fn from(id: SalaryRegistryId) -> Self {
        Self::Id(id)
    }
}

impl From<RegistryReference> for RegistryLookup {
    fn from(reference: RegistryReference) -> Self {
        Self::Reference(reference)
    }
}

/// What [`Client::search_salary_registry_recipients`](crate::LinkClient::search_salary_registry_recipients) looks for
/// (`SearchSalaryRegistryRecipientRequest`): a person in a registry.
///
/// ```
/// use monobank_business::salary::{RecipientSearch, RegistryReference};
/// use monobank_business::{Document, DocumentType};
///
/// let search = RecipientSearch::new(
///     RegistryReference::new("salary-2026-09-acme-001").into(),
///     Document::new(DocumentType::OldPassport, "123456").series("АБ").into(),
/// );
/// # let _ = search;
/// ```
///
/// `Debug` prints `***`.
#[derive(Clone, PartialEq, Eq)]
#[must_use]
#[doc(alias = "SearchSalaryRegistryRecipientRequest")]
pub struct RecipientSearch {
    registry: RegistryLookup,
    person: PersonId,
}

impl fmt::Debug for RecipientSearch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Not even how the person is identified: the whole request is about one person.
        fmt::Debug::fmt(&Redacted, f)
    }
}

impl RecipientSearch {
    /// `person` in `registry`.
    pub fn new(registry: RegistryLookup, person: PersonId) -> Self {
        Self { registry, person }
    }
}

impl Serialize for RecipientSearch {
    fn serialize<S: Serializer>(&self, serializer: S) -> core::result::Result<S::Ok, S::Error> {
        #[derive(Serialize)]
        #[serde(rename_all = "camelCase")]
        struct Wire<'a> {
            #[serde(skip_serializing_if = "Option::is_none")]
            registry_id: Option<&'a SalaryRegistryId>,
            #[serde(skip_serializing_if = "Option::is_none")]
            registry_reference: Option<&'a RegistryReference>,
            #[serde(flatten)]
            person: &'a PersonId,
        }
        let (registry_id, registry_reference) = match &self.registry {
            RegistryLookup::Id(id) => (Some(id), None),
            RegistryLookup::Reference(reference) => (None, Some(reference)),
        };
        Wire {
            registry_id,
            registry_reference,
            person: &self.person,
        }
        .serialize(serializer)
    }
}

monobank_core::string_enum! {
    /// Where a registry is in the bank's processing (`registryState`).
    pub enum RegistryProcessingState {
        /// Being processed: payments are still going.
        InProgress = "IN_PROGRESS",
        /// Done: each payment is `DONE`, `REVERSED` or `FAILED`; a `DONE` one may still
        /// become `REVERSED` if the recipient's bank returns the money.
        Done = "DONE",
        /// The bank did not move the registry's money to the transit account: nothing
        /// was paid, every recipient is `FAILED`.
        Rejected = "REJECTED",
    }
}

monobank_core::string_enum! {
    /// The payment to one recipient (`status`).
    pub enum RecipientPaymentStatus {
        /// Being processed.
        InProgress = "IN_PROGRESS",
        /// Paid.
        Done = "DONE",
        /// Paid, then returned by the recipient's bank.
        Reversed = "REVERSED",
        /// Not paid, or the row has validation errors (see
        /// [`RegistryRecipient::errors`]).
        Failed = "FAILED",
    }
}

/// A validation error of a registry row (`SalaryRegistryRecipientError`).
///
/// `Debug` hides the text: the bank may quote the row's data in it.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
#[doc(alias = "SalaryRegistryRecipientError")]
pub struct RecipientError {
    /// The error's text (`description`).
    #[serde(default, deserialize_with = "lenient_or_default")]
    pub description: String,
}

impl fmt::Debug for RecipientError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RecipientError")
            .field("description", &Redacted)
            .finish()
    }
}

/// One row of a registry found by [`Client::search_salary_registry_recipients`](crate::LinkClient::search_salary_registry_recipients)
/// (`SalaryRegistryRecipient`).
///
/// `Debug` shows only the status and the number of errors.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
#[doc(alias = "SalaryRegistryRecipient")]
pub struct RegistryRecipient {
    /// The row's id (`id`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<RegistryRowId>,
    /// The full name, if given (`fullName`).
    #[serde(
        default,
        deserialize_with = "lenient",
        skip_serializing_if = "Option::is_none"
    )]
    pub full_name: Option<String>,
    /// The tax number, if given (`inn`).
    #[serde(
        default,
        deserialize_with = "lenient",
        skip_serializing_if = "Option::is_none"
    )]
    pub inn: Option<Inn>,
    /// The document's kind, if given (`documentType`).
    #[serde(
        default,
        deserialize_with = "lenient",
        skip_serializing_if = "Option::is_none"
    )]
    pub document_type: Option<DocumentType>,
    /// The document's number (`documentNumber`).
    #[serde(
        default,
        deserialize_with = "lenient",
        skip_serializing_if = "Option::is_none"
    )]
    pub document_number: Option<String>,
    /// The document's series (`documentSeries`).
    #[serde(
        default,
        deserialize_with = "lenient",
        skip_serializing_if = "Option::is_none"
    )]
    pub document_series: Option<String>,
    /// The account, if given (`iban`).
    #[serde(
        default,
        deserialize_with = "lenient",
        skip_serializing_if = "Option::is_none"
    )]
    pub iban: Option<Iban>,
    /// The amount in kopiyky (`amount`); see [`amount()`](Self::amount).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub amount: Option<i64>,
    /// The payment's status (`status`).
    #[serde(deserialize_with = "not_blank")]
    pub status: RecipientPaymentStatus,
    /// The receipt number for check.gov.ua (`receiptId`), only for `DONE` and
    /// `REVERSED`, and even then may be missing for a while.
    #[serde(
        default,
        deserialize_with = "lenient",
        skip_serializing_if = "Option::is_none"
    )]
    pub receipt_id: Option<String>,
    /// The row's validation errors (`errors`), only with
    /// [`RecipientPaymentStatus::Failed`].
    #[serde(default, deserialize_with = "lenient_or_default")]
    pub errors: Vec<RecipientError>,
}

impl RegistryRecipient {
    /// The amount as [`Money`] in hryvnias.
    #[must_use]
    pub fn amount(&self) -> Option<Money> {
        Some(Money::new(self.amount?, Currency::UAH))
    }
}

impl fmt::Debug for RegistryRecipient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RegistryRecipient")
            .field("status", &self.status)
            .field("errors", &self.errors.len())
            .finish()
    }
}

/// The answer of [`Client::search_salary_registry_recipients`](crate::LinkClient::search_salary_registry_recipients)
/// (`SalaryRegistryRecipientSearchResponse`).
///
/// `Debug` shows only the registry's state and how many rows were found.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
#[doc(alias = "SalaryRegistryRecipientSearchResponse")]
pub struct RecipientSearchResult {
    /// The registry's id (`registryId`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub registry_id: Option<SalaryRegistryId>,
    /// Your reference, for a registry uploaded in batches (`registryReference`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub registry_reference: Option<RegistryReference>,
    /// Where the registry is (`registryState`).
    #[serde(deserialize_with = "not_blank")]
    pub registry_state: RegistryProcessingState,
    /// The rows found, in the registry's order (`recipients`): one person may be in a
    /// registry more than once, say with two accounts. An answer without the list is an
    /// error: nobody found is a 404
    /// [`RECIPIENT_NOT_FOUND`](crate::error_code::RECIPIENT_NOT_FOUND).
    pub recipients: Vec<RegistryRecipient>,
}

impl fmt::Debug for RecipientSearchResult {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RecipientSearchResult")
            .field("registry_state", &self.registry_state)
            .field("recipients", &self.recipients.len())
            .finish()
    }
}

const CONTACT_ROWS: [ListOf; 1] = [ListOf::new::<SalaryContact>("contacts")];

fn contacts_request(page: Page) -> Result<ApiRequest> {
    page.check()?;
    Ok(ApiRequest::get(CONTACTS)
        .query("limit", page.limit.to_string())
        .query("offset", page.offset.to_string()))
}

fn search_request(query: &str, page: Page) -> Result<ApiRequest> {
    // `minLength` counts characters as they are: no trimming.
    if (1..3).contains(&query.chars().count()) {
        return Err(invalid(
            "a contact search query has at least 3 characters, or is empty",
        ));
    }
    page.check()?;
    Ok(ApiRequest::get(CONTACTS_SEARCH)
        .query_opt("query", (!query.is_empty()).then_some(query))
        .query("limit", page.limit.to_string())
        .query("offset", page.offset.to_string()))
}

/// The calls of the contact streams: `salary_contacts` and `search_salary_contacts`, the
/// rows read one by one.
#[cfg(any(feature = "tokio", feature = "blocking"))]
pub(crate) fn contacts_page(page: Page) -> Result<Call<Rows<SalaryContactPage>>> {
    Ok(Call::json_rows(contacts_request(page)?, CONTACT_ROWS))
}

#[cfg(any(feature = "tokio", feature = "blocking"))]
pub(crate) fn search_page(query: &str, page: Page) -> Result<Call<Rows<SalaryContactPage>>> {
    Ok(Call::json_rows(search_request(query, page)?, CONTACT_ROWS))
}

endpoints! {
    /// The pure forms of the salary endpoints, gathered in [`calls`](crate::calls).
    pub(crate) mod salary_calls;
    #[cfg(feature = "tokio")]
    impl Client via send;
    impl blocking::Client via send;

    /// A page of the company's salary contacts.
    ///
    /// `GET /ext/v1/salary-contacts?limit=..&offset=..`.
    /// [Official docs](https://corp-api.monobank.ua/docs/#tag/salary-contacts/operation/get-salary-contacts).
    ///
    /// Retried after a temporary failure (it only reads). For every contact use
    /// [`salary_contacts_stream`].
    ///
    /// # Errors
    ///
    /// - [`Error::InvalidRequest`](crate::Error::InvalidRequest): the page's limit is
    ///   not 1 to 500; nothing was sent.
    /// - [`Error::Api`](crate::Error::Api): 400, 403 (a wrong token), 404, 406, 429 (the
    ///   company's limit is spent), as the spec lists them.
    /// - [`Error::Transport`](crate::Error::Transport),
    ///   [`Error::Decode`](crate::Error::Decode),
    ///   [`Error::ResponseTooLarge`](crate::Error::ResponseTooLarge).
    ///
    #[doc(alias = "/ext/v1/salary-contacts")]
    #[cfg_attr(
        any(feature = "tokio", feature = "blocking"),
        doc = "[`salary_contacts_stream`]: crate::LinkClient::salary_contacts_stream"
    )]
    #[cfg_attr(
        not(any(feature = "tokio", feature = "blocking")),
        doc = concat!(
            "[`salary_contacts_stream`]: https://docs.rs/monobank-business/",
            env!("CARGO_PKG_VERSION"),
            "/monobank_business/struct.Client.html#method.salary_contacts_stream"
        )
    )]
    #[doc(alias = "get-salary-contacts")]
    pub fn salary_contacts(&self, page: Page) -> SalaryContactPage {
        Call::json(contacts_request(page)?).naming_rows(CONTACT_ROWS)
    }

    /// A page of the salary contacts that match `query`: a tax number, a document's
    /// series and number, a full name, a full or partial card number, or an IBAN.
    ///
    /// `GET /ext/v1/salary-contacts/search?query=..&limit=..&offset=..`.
    /// [Official docs](https://corp-api.monobank.ua/docs/#tag/salary-contacts/operation/search-salary-contacts).
    ///
    /// The spec makes `query` optional: an empty `query` is left out of the URL (the
    /// spec does not say what the bank then returns). The query travels in the URL but
    /// never reaches errors or logs. Retried after a temporary failure (it only reads).
    ///
    /// # Errors
    ///
    /// - [`Error::InvalidRequest`](crate::Error::InvalidRequest): `query` has 1 or 2
    ///   characters, spaces included (`minLength: 3` of the spec), or the page's limit is not 1 to 500; nothing was sent.
    /// - As [`salary_contacts`](crate::LinkClient::salary_contacts).
    #[doc(alias = "/ext/v1/salary-contacts/search")]
    #[doc(alias = "search-salary-contacts")]
    pub fn search_salary_contacts(
        &self,
        query: &str,
        page: Page,
    ) -> SalaryContactPage {
        Call::json(search_request(query, page)?).naming_rows(CONTACT_ROWS)
    }

    /// One salary contact by id.
    ///
    /// `GET /ext/v1/salary-contacts/{id}`.
    /// [Official docs](https://corp-api.monobank.ua/docs/#tag/salary-contacts/operation/get-salary-contact-by-id).
    ///
    /// Retried after a temporary failure (it only reads).
    ///
    /// # Errors
    ///
    /// - [`Error::InvalidRequest`](crate::Error::InvalidRequest): `id` is not a UUID;
    ///   nothing was sent.
    /// - [`Error::Api`](crate::Error::Api): 404 for an unknown id; otherwise as
    ///   [`salary_contacts`](crate::LinkClient::salary_contacts).
    #[doc(alias = "/ext/v1/salary-contacts/{id}")]
    #[doc(alias = "get-salary-contact-by-id")]
    pub fn salary_contact(&self, id: &SalaryContactId) -> SalaryContact {
        require_uuid(id.as_str(), "a salary contact id is a UUID")?;
        ApiRequest::get(CONTACT).param("id", id.as_str())
    }

    /// Adds a salary contact.
    ///
    /// `POST /ext/v1/salary-contacts`.
    /// [Official docs](https://corp-api.monobank.ua/docs/#tag/salary-contacts/operation/create-salary-contact).
    ///
    /// The bank answers `{}`, not the new contact: find it with
    /// [`search_salary_contacts`](crate::LinkClient::search_salary_contacts). Sent once, never
    /// repeated: the spec has no idempotency key here, and a repeat could add the
    /// contact twice. After [`Error::Transport`](crate::Error::Transport) search before
    /// you add it again.
    ///
    /// # Errors
    ///
    /// - [`Error::InvalidRequest`](crate::Error::InvalidRequest): a given document
    ///   number or document kind is blank; a given tax number is not 10 digits; a given account is not an IBAN; or a text has a
    ///   control character. Nothing was sent. A blank name or card number is left to the bank.
    /// - [`Error::Api`](crate::Error::Api): 400 for data the bank refuses; otherwise as
    ///   [`salary_contacts`](crate::LinkClient::salary_contacts).
    /// - [`Error::Transport`](crate::Error::Transport),
    ///   [`Error::ResponseTooLarge`](crate::Error::ResponseTooLarge): the contact may
    ///   have been added.
    #[doc(alias = "/ext/v1/salary-contacts")]
    #[doc(alias = "create-salary-contact")]
    pub fn create_salary_contact(&self, contact: &NewSalaryContact) -> () {
        contact.check()?;
        empty(ApiRequest::post(CONTACTS).json(contact)?)
    }

    /// Deletes a salary contact.
    ///
    /// `DELETE /ext/v1/salary-contacts/{id}`.
    /// [Official docs](https://corp-api.monobank.ua/docs/#tag/salary-contacts/operation/delete-salary-contact-by-id).
    ///
    /// Repeated after a lost connection, 429 and a temporary 5xx, as the client's
    /// [`RetryPolicy`](crate::RetryPolicy) says. A 404 on a repeat is success: an earlier
    /// attempt deleted the contact, or it was not there. A 404 on the first attempt is an
    /// error. After any other error the contact may or may not be gone; deleting it again
    /// is safe.
    ///
    /// # Errors
    ///
    /// - [`Error::InvalidRequest`](crate::Error::InvalidRequest): `id` is not a UUID;
    ///   nothing was sent.
    /// - [`Error::Api`](crate::Error::Api): 404 for an unknown id (on the first attempt);
    ///   otherwise as [`salary_contacts`](crate::LinkClient::salary_contacts).
    /// - [`Error::Transport`](crate::Error::Transport),
    ///   [`Error::ResponseTooLarge`](crate::Error::ResponseTooLarge).
    #[doc(alias = "/ext/v1/salary-contacts/{id}")]
    #[doc(alias = "delete-salary-contact-by-id")]
    pub fn delete_salary_contact(&self, id: &SalaryContactId) -> () {
        require_uuid(id.as_str(), "a salary contact id is a UUID")?;
        empty(
            ApiRequest::delete(CONTACT)
                .param("id", id.as_str())
                // One contact: a 404 after a repeat means it is gone.
                .retry(RetryClass::Safe)
                .changes_state(None)
                .gone_if_repeated(),
        )
    }

    /// Deletes several salary contacts in one call.
    ///
    /// `DELETE /ext/v1/salary-contacts/batch` with `{"ids": [...]}`.
    /// [Official docs](https://corp-api.monobank.ua/docs/#tag/salary-contacts/operation/delete-salary-contacts-batch).
    ///
    /// Repeated as [`delete_salary_contact`](crate::LinkClient::delete_salary_contact),
    /// but a 404 stays an error on a repeat too: it may mean that one id never existed
    /// and nothing was deleted. After an earlier attempt that went out, the error's text
    /// says that the outcome is unknown: read the contacts before you try again.
    ///
    /// # Errors
    ///
    /// - [`Error::InvalidRequest`](crate::Error::InvalidRequest): `ids` is empty or has
    ///   an id that is not a UUID; nothing was sent.
    /// - As [`delete_salary_contact`](crate::LinkClient::delete_salary_contact).
    #[doc(alias = "/ext/v1/salary-contacts/batch")]
    #[doc(alias = "delete-salary-contacts-batch")]
    pub fn delete_salary_contacts(&self, ids: &[SalaryContactId]) -> () {
        if ids.is_empty() {
            return Err(invalid("no salary contact ids to delete"));
        }
        if let Some(index) = ids.iter().position(|id| !is_uuid(id.as_str())) {
            return Err(invalid_row("id", index, "a salary contact id is a UUID"));
        }
        #[derive(Serialize)]
        struct Body<'a> {
            ids: &'a [SalaryContactId],
        }
        let request = ApiRequest::delete(CONTACTS_BATCH)
            .json(&Body { ids })?
            // Repeating a delete is safe, but a 404 may mean that one id never existed
            // and nothing was deleted.
            .retry(RetryClass::Safe)
            .changes_state(None)
            .unknown_if_repeated(
                "an earlier attempt may have deleted them, so the outcome is unknown: read \
                 the contacts before you try again",
            );
        empty(request)
    }

    /// Creates a salary registry in one call.
    ///
    /// `POST /ext/v1/payments/salary/registries` with `Idempotency-Key`.
    /// [Official docs](https://corp-api.monobank.ua/docs/#tag/salary-registry/operation/create-salary-registries).
    ///
    /// `key` must be a UUID ([`IdempotencyKey::new`]; the spec types it `format:
    /// uuid`). A repeat with the same key does not create a second registry, so the
    /// SDK repeats the call itself after a network error or a 5xx. If
    /// [`Error::may_have_been_done`](crate::Error::may_have_been_done) is true for the error
    /// that remains, the bank may have the registry: call again **with the same key**. A new key makes a second registry.
    ///
    /// The spec states no limit on the recipients of this call. A large registry can
    /// be uploaded in parts with
    /// [`submit_salary_registry_batch`](crate::LinkClient::submit_salary_registry_batch) (`v2`):
    /// at most 1000 recipients per batch, 100 000 in the registry.
    ///
    /// An answer with an id and without a `state` is not an error, so that the id is not
    /// lost: [`state`](SalaryRegistryCreated::state) is `None`, and
    /// [`salary_registry_status`](crate::LinkClient::salary_registry_status) says where the
    /// registry is. Read it before you go on.
    ///
    /// # Errors
    ///
    /// - [`Error::InvalidRequest`](crate::Error::InvalidRequest): `key` is not a UUID,
    ///   the registry's name or its type is empty or blank, there
    ///   are no recipients, a recipient has no full name, a tax number that is not 10
    ///   digits, a blank document number, an amount not in hryvnias or not 1 to
    ///   10 000 000 000 kopiyky, an account is not an IBAN, a text has a control character,
    ///   `to` is before `from`, or a year is not 1 to 9999; nothing was sent.
    /// - [`Error::Api`](crate::Error::Api): 400 for a registry the bank refuses, among
    ///   them [`SALARY_ADDITIONAL_PURPOSE_NOT_SUPPORTED`](crate::error_code::SALARY_ADDITIONAL_PURPOSE_NOT_SUPPORTED);
    ///   403, 404, 406, 429 as the spec lists them. A 5xx: the bank may have the
    ///   registry, see above.
    ///   A 200 with an `errCode` is this error too: the registry may exist, and
    ///   [`ApiError::id`](crate::ApiError::id) names it if the bank sent its id.
    /// - [`Error::Transport`](crate::Error::Transport),
    ///   [`Error::Decode`](crate::Error::Decode) (an answer without the registry's id
    ///   or with a blank one, an empty body included),
    ///   [`Error::ResponseTooLarge`](crate::Error::ResponseTooLarge): see above.
    ///
    /// # Examples
    ///
    /// ```
    /// use jiff::civil::date;
    /// use monobank_business::salary::{RegistryTypeAlias, SalaryRecipient, SalaryRegistryRequest};
    /// use monobank_business::{Currency, Iban, IdempotencyKey, Inn, Money, calls};
    ///
    /// # fn main() -> monobank_business::Result<()> {
    /// let registry = SalaryRegistryRequest::new(
    ///     "Заробітна плата за серпень 2025",
    ///     Iban::new("UA293220010000026000000000001"),
    ///     RegistryTypeAlias::new("salary"),
    ///     date(2025, 8, 1),
    ///     date(2025, 8, 31),
    ///     vec![SalaryRecipient::new(
    ///         Inn::new("3096889974").into(),
    ///         Iban::new("UA213223130000026007233566001"),
    ///         Money::new(30_000_00, Currency::UAH),
    ///     )
    ///     .full_name("Петренко Петро Петрович")],
    /// );
    /// let key = IdempotencyKey::new()?; // keep it until you know the outcome
    /// // The async client: `let created = client.create_salary_registry(&registry, &key).await?;`,
    /// // then `client.salary_registry_status(&created.id).await?`.
    /// let call = calls::create_salary_registry(&registry, &key)?;
    /// assert_eq!(call.request().path_and_query()?, "/ext/v1/payments/salary/registries");
    /// # Ok(())
    /// # }
    /// ```
    #[doc(alias = "/ext/v1/payments/salary/registries")]
    #[doc(alias = "create-salary-registries")]
    pub fn create_salary_registry(
        &self,
        registry: &SalaryRegistryRequest,
        key: &IdempotencyKey,
    ) -> SalaryRegistryCreated {
        require_uuid_key(key)?;
        require_iban(&registry.sender_iban, "the sender's account (senderIban)")?;
        // `required` in the spec only means the key is present; refusing a blank
        // value is the SDK's own rule, as for the payment texts.
        require_text(
            &registry.registry_name,
            "the registry's name (registryName)",
        )?;
        require_text(
            registry.salary_registry_type.as_str(),
            "the registry's type (salaryRegistryType)",
        )?;
        check_period(registry.from, registry.to, PERIOD_ORDER)?;
        if registry.recipients.is_empty() {
            return Err(invalid("a salary registry needs at least one recipient"));
        }
        for (index, recipient) in registry.recipients.iter().enumerate() {
            recipient
                .check()
                .map_err(|rule| invalid_row("recipient", index, rule))?;
            if recipient
                .full_name
                .as_deref()
                .is_none_or(monobank_core::is_blank)
            {
                return Err(invalid_row(
                    "recipient",
                    index,
                    "every recipient of a salary registry made in one call needs a full name",
                ));
            }
        }
        let request = ApiRequest::post(REGISTRIES)
            .json(registry)?
            .idempotency_key(key.clone());
        Call::json(request).with_answer_id("id")
    }

    /// The types of salary registry the company may create.
    ///
    /// `GET /ext/v1/payments/salary/registries/types`.
    /// [Official docs](https://corp-api.monobank.ua/docs/#tag/salary-registry/operation/get-salary-registries-types).
    ///
    /// Retried after a temporary failure (it only reads).
    ///
    /// # Errors
    ///
    /// - [`Error::Api`](crate::Error::Api): 400, 403, 406, 429 as the spec lists them.
    /// - [`Error::InvalidRequest`](crate::Error::InvalidRequest): the token cannot be
    ///   sent; nothing was sent.
    /// - [`Error::Transport`](crate::Error::Transport),
    ///   [`Error::Decode`](crate::Error::Decode),
    ///   [`Error::ResponseTooLarge`](crate::Error::ResponseTooLarge).
    #[doc(alias = "/ext/v1/payments/salary/registries/types")]
    #[doc(alias = "get-salary-registries-types")]
    pub fn salary_registry_types(&self) -> Vec<SalaryRegistryType> {
        let request = ApiRequest::get(REGISTRY_TYPES);
        Call::json(request).naming_rows([ListOf::new::<SalaryRegistryType>("")])
    }

    /// The status of a salary registry.
    ///
    /// `GET /ext/v1/payments/salary/registries/{id}/status`.
    /// [Official docs](https://corp-api.monobank.ua/docs/#tag/salary-registry/operation/get-salary-registries-status).
    ///
    /// Poll until [`RegistryStatus::is_final`]. Retried after a temporary failure (it
    /// only reads).
    ///
    /// # Errors
    ///
    /// - [`Error::InvalidRequest`](crate::Error::InvalidRequest): `id` is not a UUID;
    ///   nothing was sent.
    /// - [`Error::Api`](crate::Error::Api): 404 for an unknown registry; 400, 403, 406,
    ///   429 as the spec lists them.
    /// - [`Error::Transport`](crate::Error::Transport),
    ///   [`Error::Decode`](crate::Error::Decode),
    ///   [`Error::ResponseTooLarge`](crate::Error::ResponseTooLarge).
    #[doc(alias = "/ext/v1/payments/salary/registries/{id}/status")]
    #[doc(alias = "get-salary-registries-status")]
    pub fn salary_registry_status(
        &self,
        id: &SalaryRegistryId,
    ) -> SalaryRegistryStatus {
        require_uuid(id.as_str(), "a salary registry id is a UUID")?;
        ApiRequest::get(REGISTRY_STATUS).param("id", id.as_str())
    }

    /// Uploads a batch of up to 1000 people into a salary registry.
    ///
    /// `POST /ext/v2/payments/salary/registries` with `Idempotency-Key`.
    /// [Official docs](https://corp-api.monobank.ua/docs/#tag/salary-registry/operation/submit-salary-registry-batch).
    ///
    /// The first batch with a new reference creates the registry
    /// ([`BatchRegistryState::ApiLoading`]); later batches with the same reference add
    /// to it, and must repeat its name, sender's IBAN, type and period. A registry
    /// holds up to 100 000 people. When every batch is sent, call
    /// [`finalize_salary_registry`](crate::LinkClient::finalize_salary_registry).
    ///
    /// `key` must be a UUID, one per batch: a repeat of the batch with the same key
    /// does not add it twice, so the SDK repeats the call itself after a network
    /// error or a 5xx. If
    /// [`Error::may_have_been_done`](crate::Error::may_have_been_done) is true for the error
    /// that remains, the bank may have the batch: send it again **with the same key**. A new key may add it twice.
    ///
    /// Never give one key to two different batches: to the bank the second is a repeat of
    /// the first, so its people are not added and the call may still succeed.
    ///
    /// An answer with an id and without a `state` is not an error, so that the id is not
    /// lost: [`state`](SalaryRegistryBatchAccepted::state) is `None`. Read
    /// [`salary_registry_status`](crate::LinkClient::salary_registry_status) before you go on.
    ///
    /// A reference with a control character is refused here, though a lookup or
    /// [`finalize_salary_registry`](crate::LinkClient::finalize_salary_registry) takes it:
    /// the first batch makes the registry under it.
    ///
    /// # Errors
    ///
    /// - [`Error::InvalidRequest`](crate::Error::InvalidRequest): `key` is not a UUID,
    ///   the batch has no recipients or more than 1000, the reference or the registry's
    ///   type is empty or blank, a recipient has both a tax number and a document or
    ///   neither, a tax number that is not 10 digits, a blank document number, or an amount
    ///   not in hryvnias or not 1 to 10 000 000 000 kopiyky, an account is not an IBAN, a
    ///   text has a control character, `to` is before `from`, or a year is not 1 to 9999;
    ///   nothing was sent.
    /// - [`Error::Api`](crate::Error::Api): 400 when the batch's details differ from
    ///   the first batch's, or
    ///   [`SALARY_ADDITIONAL_PURPOSE_NOT_SUPPORTED`](crate::error_code::SALARY_ADDITIONAL_PURPOSE_NOT_SUPPORTED)
    ///   (the batch is not kept); 403, 404, 406, 429 as the spec lists them. A 5xx:
    ///   the bank may have the batch, see above.
    ///   A 200 with an `errCode` is this error too: the registry may exist, and
    ///   [`ApiError::id`](crate::ApiError::id) names it if the bank sent its id.
    /// - [`Error::Transport`](crate::Error::Transport),
    ///   [`Error::Decode`](crate::Error::Decode),
    ///   [`Error::ResponseTooLarge`](crate::Error::ResponseTooLarge): see above.
    #[doc(alias = "/ext/v2/payments/salary/registries")]
    #[doc(alias = "submit-salary-registry-batch")]
    pub fn submit_salary_registry_batch(
        &self,
        batch: &SalaryRegistryBatch,
        key: &IdempotencyKey,
    ) -> SalaryRegistryBatchAccepted {
        require_uuid_key(key)?;
        require_text(
            batch.registry_reference.as_str(),
            "the registry reference",
        )?;
        require_iban(&batch.sender_iban, "the sender's account (senderIban)")?;
        require_text(
            batch.salary_registry_type.as_str(),
            "the registry's type (salaryRegistryType)",
        )?;
        if let Some(name) = &batch.registry_name {
            no_control(name, "the registry's name (registryName)")?;
        }
        check_period(batch.from, batch.to, PERIOD_ORDER)?;
        if !(1..=MAX_BATCH_RECIPIENTS).contains(&batch.recipients.len()) {
            return Err(invalid("a salary batch has 1 to 1000 recipients"));
        }
        for (index, recipient) in batch.recipients.iter().enumerate() {
            recipient
                .check()
                .map_err(|rule| invalid_row("recipient", index, rule))?;
            if !recipient.person.is_exactly_one() {
                return Err(invalid_row(
                    "recipient",
                    index,
                    "a batch's recipient has a tax number or a document, not both and not \
                     neither",
                ));
            }
        }
        let request = ApiRequest::post(BATCH)
            .json(batch)?
            .idempotency_key(key.clone());
        Call::json(request).with_answer_id("id")
    }

    /// Finalizes a registry uploaded in batches. If every batch is processed, it
    /// becomes [`BatchRegistryState::Added`] at once; otherwise it stays
    /// [`BatchRegistryState::ApiLoading`] until they are.
    ///
    /// `POST /ext/v2/payments/salary/registries/finalize` with
    /// `{"registryReference": ...}`.
    /// [Official docs](https://corp-api.monobank.ua/docs/#tag/salary-registry/operation/finalize-salary-registry-batch).
    ///
    /// Sent once: the spec has no idempotency key here and does not say whether a second
    /// call is safe. When the answer was lost
    /// ([`Error::Transport`](crate::Error::Transport), a 5xx), read
    /// [`salary_registry_status`](crate::LinkClient::salary_registry_status) with the id
    /// from a batch's answer:
    ///
    /// - A status other than `API_LOADING`: the call was most likely carried out, as the
    ///   spec describes no other way out of it. `ADDED` settles it.
    /// - Still `API_LOADING`: this settles nothing. A finalized registry stays there too
    ///   until its batches are processed, and no answer says whether it was finalized,
    ///   whether batches are left or how long they take. Wait and read again. If it does not
    ///   change, a second call is your decision, or ask the bank's support. A 400 to it may
    ///   be the trace of your first call.
    ///
    /// The spec does not list `API_LOADING` and `ADDED` among the values of the status call:
    /// they would come as [`RegistryStatus::Unknown`].
    ///
    /// # Errors
    ///
    /// - [`Error::InvalidRequest`](crate::Error::InvalidRequest): `reference` is
    ///   empty or blank; nothing was sent.
    /// - [`Error::Api`](crate::Error::Api): 400, 403 as the spec lists them. After a 5xx
    ///   the registry may have been finalized, see above.
    /// - [`Error::Transport`](crate::Error::Transport),
    ///   [`Error::ResponseTooLarge`](crate::Error::ResponseTooLarge): the registry may
    ///   have been finalized.
    #[doc(alias = "/ext/v2/payments/salary/registries/finalize")]
    #[doc(alias = "finalize-salary-registry-batch")]
    pub fn finalize_salary_registry(&self, reference: &RegistryReference) -> () {
        require_id(reference.as_str(), "the registry reference")?;
        #[derive(Serialize)]
        #[serde(rename_all = "camelCase")]
        struct Body<'a> {
            registry_reference: &'a RegistryReference,
        }
        let request = ApiRequest::post(FINALIZE).json(&Body {
            registry_reference: reference,
        })?;
        empty(request)
    }

    /// Finds a person in a registry the bank has taken for processing, with the
    /// status of their payment.
    ///
    /// `POST /ext/v2/payments/salary/registries/recipients/search`.
    /// [Official docs](https://corp-api.monobank.ua/docs/#tag/salary-registry/operation/search-salary-registry-recipients).
    ///
    /// Works for registries in `IN_PROGRESS`, `DONE` or `REJECTED`. Rows stored with
    /// validation errors are found too, unless the tax number or document itself was
    /// invalid (or both were given): such a row is stored without them and cannot be
    /// found. Deleted rows are not returned. A `POST` that only reads (read-only, per
    /// bank support, 2026-12-24): retried after a temporary failure.
    ///
    /// # Errors
    ///
    /// - [`Error::InvalidRequest`](crate::Error::InvalidRequest): the registry id is
    ///   not a UUID, the reference or the document number is empty or blank, or
    ///   the tax number is not 10 digits; nothing was sent.
    /// - [`Error::Api`](crate::Error::Api), with these
    ///   [`code`](crate::ApiError::code)s ([`error_code`](crate::error_code)):
    ///   - 400 [`VALIDATION_ERROR`](crate::error_code::VALIDATION_ERROR): the registry
    ///     id is not a UUID, the tax number is not 10 digits, or the document type is
    ///     unknown;
    ///   - 404 [`REGISTRY_NOT_FOUND`](crate::error_code::REGISTRY_NOT_FOUND): no such
    ///     registry, another company's, or deleted;
    ///   - 404 [`RECIPIENT_NOT_FOUND`](crate::error_code::RECIPIENT_NOT_FOUND): nobody
    ///     with this tax number or document in it;
    ///   - 409 [`REGISTRY_NOT_PROCESSED`](crate::error_code::REGISTRY_NOT_PROCESSED):
    ///     the registry is not with the bank yet (loading, being edited, waiting for a
    ///     signature);
    ///   - 403, 406, 429 as the spec lists them.
    /// - [`Error::Transport`](crate::Error::Transport),
    ///   [`Error::Decode`](crate::Error::Decode),
    ///   [`Error::ResponseTooLarge`](crate::Error::ResponseTooLarge).
    ///
    /// # Examples
    ///
    /// ```
    /// use monobank_business::salary::{RecipientSearch, RegistryReference};
    /// use monobank_business::{Inn, calls};
    ///
    /// # fn main() -> monobank_business::Result<()> {
    /// let search = RecipientSearch::new(
    ///     RegistryReference::new("salary-2026-09-acme-001").into(),
    ///     Inn::new("3096889974").into(),
    /// );
    /// // The async client: `let found = client.search_salary_registry_recipients(&search).await?;`,
    /// // then `found.recipients` holds each payment's status and receipt.
    /// let call = calls::search_salary_registry_recipients(&search)?;
    /// assert!(call.request().is_replay_safe());
    /// # Ok(())
    /// # }
    /// ```
    #[doc(alias = "/ext/v2/payments/salary/registries/recipients/search")]
    #[doc(alias = "search-salary-registry-recipients")]
    pub fn search_salary_registry_recipients(
        &self,
        search: &RecipientSearch,
    ) -> RecipientSearchResult {
        match &search.registry {
            RegistryLookup::Id(id) => require_uuid(id.as_str(), "a salary registry id is a UUID")?,
            RegistryLookup::Reference(reference) => {
                require_id(reference.as_str(), "the registry reference")?;
            }
        }
        search.person.check_lookup().map_err(invalid)?;
        // It only reads: a repeat finds the same rows.
        let request = ApiRequest::post(RECIPIENTS_SEARCH)
            .json(search)?
            .retry(RetryClass::Safe);
        Call::json(request).naming_rows([ListOf::new::<RegistryRecipient>("recipients")])
    }
}

#[cfg(feature = "tokio")]
impl Client {
    /// Every salary contact, 500 per call, one at a time.
    ///
    /// Calls `GET /ext/v1/salary-contacts?limit=500&offset=..` (see
    /// [`salary_contacts`](Self::salary_contacts)).
    /// [Official docs](https://corp-api.monobank.ua/docs/#tag/salary-contacts/operation/get-salary-contacts).
    ///
    /// The offset grows until the bank says there are no more (`hasMore: false`; without `hasMore`, a page that is
    /// not full). The list is read by offset: a contact added or
    /// deleted while the stream runs can shift the rest, so one may be skipped; one
    /// that comes twice is yielded once. A third equal page in a row is an
    /// [`Error::Decode`](crate::Error::Decode), whatever `hasMore` says: the offset is not
    /// followed. So is, while there are more, an empty page or the tenth page in a row
    /// without a new contact: the stream never ends as if it had read the whole list. Nothing is fetched until the stream is polled; dropping it stops it.
    ///
    /// # Errors
    ///
    /// A contact that cannot be read is an [`Error::Row`](crate::Error::Row) item, and the
    /// stream goes on: the contacts are then not the whole list. (`try_collect` stops there.)
    /// Any other error is the stream's last item; the errors are those of
    /// [`salary_contacts`](Self::salary_contacts).
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use futures_util::TryStreamExt;
    ///
    /// # async fn run() -> monobank_business::Result<()> {
    /// let client = monobank_business::Client::new("token");
    /// let contacts: Vec<_> = client.salary_contacts_stream().try_collect().await?;
    /// println!("{} contacts", contacts.len());
    /// # Ok(())
    /// # }
    /// ```
    #[doc(alias = "/ext/v1/salary-contacts")]
    pub fn salary_contacts_stream(
        &self,
    ) -> impl Stream<Item = Result<SalaryContact>> + Send + 'static {
        let client = self.clone();
        pages::contact_rows(Page::MAX_LIMIT, CONTACTS, move |page| {
            let client = client.clone();
            async move { client.send(contacts_page(page)?).await }
        })
    }

    /// Every salary contact that matches `query`, 500 per call, one at a time.
    ///
    /// Calls `GET /ext/v1/salary-contacts/search?query=..&limit=500&offset=..` (see
    /// [`search_salary_contacts`](Self::search_salary_contacts)), paging as
    /// [`salary_contacts_stream`](Self::salary_contacts_stream) does.
    /// [Official docs](https://corp-api.monobank.ua/docs/#tag/salary-contacts/operation/search-salary-contacts).
    ///
    /// # Errors
    ///
    /// As [`salary_contacts_stream`](Self::salary_contacts_stream): an
    /// [`Error::Row`](crate::Error::Row) stands for one contact, any other error is the
    /// stream's last item. The errors are those of
    /// [`search_salary_contacts`](Self::search_salary_contacts).
    #[doc(alias = "/ext/v1/salary-contacts/search")]
    pub fn search_salary_contacts_stream(
        &self,
        query: &str,
    ) -> impl Stream<Item = Result<SalaryContact>> + Send + 'static {
        let client = self.clone();
        let query = query.to_owned();
        pages::contact_rows(Page::MAX_LIMIT, CONTACTS_SEARCH, move |page| {
            let client = client.clone();
            let query = query.clone();
            async move { client.send(search_page(&query, page)?).await }
        })
    }
}

#[cfg(test)]
mod tests {
    use jiff::civil::date;

    use super::*;

    fn recipient() -> SalaryRecipient {
        SalaryRecipient::new(
            Inn::new("3096889974").into(),
            Iban::new("UA213223130000026007233566001"),
            Money::new(1_100_000, Currency::UAH),
        )
    }

    #[test]
    fn recipients_are_checked() {
        assert!(recipient().check().is_ok());
        let usd = SalaryRecipient::new(
            Inn::new("3096889974").into(),
            Iban::new("UA21"),
            Money::new(100, Currency::USD),
        );
        assert!(usd.check().is_err());
        let zero = SalaryRecipient::new(
            Inn::new("3096889974").into(),
            Iban::new("UA21"),
            Money::new(0, Currency::UAH),
        );
        assert!(zero.check().is_err());
        let blank = SalaryRecipient::new(
            Inn::new("").into(),
            Iban::new("UA21"),
            Money::new(1, Currency::UAH),
        );
        assert!(blank.check().is_err());
    }

    #[test]
    fn debug_hides_personal_data() {
        let contact = NewSalaryContact::new("Петренко", "Петро", Inn::new("3096889974").into())
            .middle_name("Петрович")
            .pan(CardNumber::new("4149499324892051"));
        let row = recipient()
            .full_name("Петренко Петро Петрович")
            .additional_purpose(" за жовтень");
        let registry = SalaryRegistryRequest::new(
            "Зарплата",
            Iban::new("UA293220010000026000000000001"),
            RegistryTypeAlias::new("salary"),
            date(2025, 8, 1),
            date(2025, 8, 31),
            vec![row.clone()],
        );
        let status = SalaryRegistryStatus {
            status: RegistryStatus::Failed,
            updated_at: None,
            decline_reason: Some("Петренко: рахунок закрито".to_owned()),
        };
        let debug = format!("{contact:?} {row:?} {registry:?} {status:?}");
        for secret in [
            "Петренко",
            "Петро ",
            "3096889974",
            "4149499324892051",
            "1100000",
            "за жовтень",
            "закрито",
        ] {
            assert!(!debug.contains(secret), "{secret} in {debug}");
        }
    }

    #[test]
    fn status_is_final() {
        assert!(RegistryStatus::Failed.is_final());
        assert!(RegistryStatus::Succeeded.is_final());
        assert!(!RegistryStatus::Saved.is_final());
    }
}
