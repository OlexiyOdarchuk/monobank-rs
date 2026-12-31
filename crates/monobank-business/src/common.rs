//! Types more than one part of corp-api uses: ids, people's identifiers, pages,
//! decimal amounts.

use core::fmt;

use jiff::Timestamp;
use jiff::civil::Date;
use monobank_core::{
    ApiRequest, Call, Error, IdempotencyKey, InvalidRequest, Result, StatusCode, id_type,
};
use monobank_types::{Currency, Money, ParseMoneyError};
use serde::de::{self, Deserialize, DeserializeOwned, Deserializer};
use serde::ser::{Serialize, SerializeMap, Serializer};
use serde_json::value::RawValue;

use crate::prelude::*;
use crate::redact::{Ends, Redacted, redact_opt};

id_type! {
    #[no_debug]
    /// An IBAN (`iban`, `senderIban`, `counterIban`, `companyIban`). A company's own
    /// account or a person's: `Debug` shows only the country and the last 4
    /// characters; `Display` and [`as_str`](Self::as_str) give the number.
    #[doc(alias = "iban")]
    pub struct Iban;
}

impl fmt::Debug for Iban {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let masked = Ends {
            value: self.as_str(),
            head: 2,
        };
        write!(f, "Iban({masked:?})")
    }
}

id_type! {
    #[no_debug]
    /// A person's tax number, РНОКПП or ІПН (`inn`): ten digits. Personal data:
    /// `Debug` prints `Inn(***)`; `Display` and [`as_str`](Self::as_str) give it.
    #[doc(alias = "inn")]
    #[doc(alias = "РНОКПП")]
    pub struct Inn;
}

impl fmt::Debug for Inn {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Inn(***)")
    }
}

id_type! {
    #[no_debug]
    /// A full card number (`pan` of a new salary contact). `Debug` hides it.
    /// `Display` and [`as_str`](Self::as_str) give the number.
    #[doc(alias = "pan")]
    pub struct CardNumber;
}

impl fmt::Debug for CardNumber {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("CardNumber(***)")
    }
}

id_type! {
    #[no_debug]
    /// A card number as the bank masks it in answers (`pan`, such as `4444****18`).
    /// `Debug` prints `MaskedPan(***)`.
    #[doc(alias = "pan")]
    pub struct MaskedPan;
}

impl fmt::Debug for MaskedPan {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("MaskedPan(***)")
    }
}

id_type! {
    /// The bank's id of a payment (`id`): of a prepared payment and of a statement
    /// row, such as `ea4f9218-d134-431a-9169-88acab4454c9`.
    #[doc(alias = "id")]
    pub struct PaymentId;
}

id_type! {
    /// Your own id of a payment (`externalReference`, 3 to 256 characters), set in
    /// [`PaymentRequest::external_reference`](crate::payments::PaymentRequest::external_reference)
    /// to find the payment again in the statement.
    #[doc(alias = "externalReference")]
    pub struct ExternalReference;
}

monobank_core::string_enum! {
    /// The kind of a person's document (`documentType`), used instead of the tax number.
    #[doc(alias = "documentType")]
    pub enum DocumentType {
        /// A passport booklet, with a series (`АБ`) and a number.
        OldPassport = "OLD_PASSPORT",
        /// An ID card; it has no series.
        IdCard = "ID_CARD",
        /// A passport for travel abroad.
        ForeignPassport = "FOREIGN_PASSPORT",
    }
}

/// A person's document: its kind, number and series (`documentType`,
/// `documentNumber`, `documentSeries`).
///
/// `Debug` hides the number and the series.
///
/// ```
/// use monobank_business::{Document, DocumentType};
///
/// let passport = Document::new(DocumentType::OldPassport, "123456").series("АБ");
/// # let _ = passport;
/// ```
#[derive(Clone, PartialEq, Eq)]
#[must_use]
pub struct Document {
    kind: DocumentType,
    number: String,
    series: Option<String>,
}

impl Document {
    /// A document of `kind` with `number` (`documentNumber`).
    pub fn new(kind: DocumentType, number: impl Into<String>) -> Self {
        Self {
            kind,
            number: number.into(),
            series: None,
        }
    }

    /// The series (`documentSeries`), such as `АБ`. The bank recommends it for
    /// [`OldPassport`](DocumentType::OldPassport) and
    /// [`ForeignPassport`](DocumentType::ForeignPassport), whose numbers without the
    /// series may not be unique, and ignores it for
    /// [`IdCard`](DocumentType::IdCard).
    pub fn series(mut self, series: impl Into<String>) -> Self {
        self.series = Some(series.into());
        self
    }

    /// The kind of the document.
    #[must_use]
    pub fn kind(&self) -> &DocumentType {
        &self.kind
    }

    /// The number.
    #[must_use]
    pub fn number(&self) -> &str {
        &self.number
    }

    /// The series, if one was given.
    #[must_use]
    pub fn series_text(&self) -> Option<&str> {
        self.series.as_deref()
    }
}

impl fmt::Debug for Document {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Document")
            .field("kind", &self.kind)
            .field("number", &Redacted)
            .field("series", &redact_opt(self.series.as_ref()))
            .finish()
    }
}

/// How the bank identifies a person: by tax number or by a document.
///
/// The recipient search and the batches of a salary registry take exactly one of the
/// two: with both, a batch's recipient is stored with an error and never paid (the spec,
/// `SalaryRegistryBatchRecipientModel`), and the search answers 400
/// `INCORRECT_RECIPIENT_IDENTIFIERS`. The spec has no such rule for a new contact or a
/// registry made in one call, which may also have both or neither
/// ([`NewSalaryContact::without_person`](crate::salary::NewSalaryContact::without_person),
/// [`SalaryRecipient::without_person`](crate::salary::SalaryRecipient::without_person)).
/// `Debug` hides the values.
///
/// ```
/// use monobank_business::{Document, DocumentType, Inn, PersonId};
///
/// let by_tax_number = PersonId::Inn(Inn::new("3096889974"));
/// let by_id_card = PersonId::Document(Document::new(DocumentType::IdCard, "000123456"));
/// # let _ = (by_tax_number, by_id_card);
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum PersonId {
    /// The tax number (`inn`).
    Inn(Inn),
    /// A document (`documentType`, `documentNumber`, `documentSeries`).
    Document(Document),
}

impl PersonId {
    /// [`check_lookup`](Self::check_lookup) for a person to store: no control character
    /// either.
    pub(crate) fn check(&self) -> core::result::Result<(), &'static str> {
        self.check_lookup()?;
        match self {
            Self::Document(document)
                if [document.kind.as_str(), &document.number]
                    .into_iter()
                    .chain(document.series.as_deref())
                    .any(has_control) =>
            {
                Err("a person's document has a control character")
            }
            _ => Ok(()),
        }
    }

    /// Refuses a tax number that is not 10 digits (the spec's `inn` of the recipient
    /// search: "РНОКПП (ІПН) одержувача, 10 цифр", and `VALIDATION_ERROR` when "`inn` не
    /// складається з 10 цифр"; the other calls have the same field) and a blank document number or kind (the
    /// bank reads an empty string as "not given" and answers with a vague 400).
    pub(crate) fn check_lookup(&self) -> core::result::Result<(), &'static str> {
        match self {
            Self::Inn(inn) => {
                let inn = inn.as_str();
                if inn.len() != 10 || !inn.bytes().all(|byte| byte.is_ascii_digit()) {
                    return Err(
                        "a person's tax number (inn) is not 10 digits: a person without one is \
                         given by a document (documentType and documentNumber)",
                    );
                }
            }
            Self::Document(document) => {
                if monobank_core::is_blank(document.kind.as_str()) {
                    return Err("a person's document has no kind");
                }
                if monobank_core::is_blank(&document.number) {
                    return Err("a person's document number is empty");
                }
            }
        }
        Ok(())
    }
}

impl From<Inn> for PersonId {
    fn from(inn: Inn) -> Self {
        Self::Inn(inn)
    }
}

impl From<Document> for PersonId {
    fn from(document: Document) -> Self {
        Self::Document(document)
    }
}

/// Written as the fields of the object around it (`#[serde(flatten)]`): `inn`, or
/// `documentType`, `documentNumber` and, if given and not empty, `documentSeries`.
impl Serialize for PersonId {
    fn serialize<S: Serializer>(&self, serializer: S) -> core::result::Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        match self {
            Self::Inn(inn) => map.serialize_entry("inn", inn)?,
            Self::Document(document) => {
                map.serialize_entry("documentType", &document.kind)?;
                map.serialize_entry("documentNumber", &document.number)?;
                if let Some(series) = document.series.as_deref().filter(|s| !s.is_empty()) {
                    map.serialize_entry("documentSeries", series)?;
                }
            }
        }
        map.end()
    }
}

/// The `inn` and the document fields of a request where the spec requires neither and
/// forbids neither: each may be given.
#[derive(Clone, Default, PartialEq, Eq, serde::Serialize)]
pub(crate) struct Identity {
    #[serde(flatten)]
    inn: Option<PersonId>,
    #[serde(flatten)]
    document: Option<PersonId>,
}

/// What was given, without the name of this type.
impl fmt::Debug for Identity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_list()
            .entries(self.inn.iter().chain(&self.document))
            .finish()
    }
}

impl Identity {
    pub(crate) fn set(&mut self, person: PersonId) {
        match person {
            PersonId::Inn(_) => self.inn = Some(person),
            PersonId::Document(_) => self.document = Some(person),
        }
    }

    /// [`PersonId::check`] of what was given.
    pub(crate) fn check(&self) -> core::result::Result<(), &'static str> {
        self.inn
            .iter()
            .chain(&self.document)
            .try_for_each(PersonId::check)
    }

    pub(crate) fn is_exactly_one(&self) -> bool {
        self.inn.is_some() != self.document.is_some()
    }
}

impl From<PersonId> for Identity {
    fn from(person: PersonId) -> Self {
        let mut identity = Self::default();
        identity.set(person);
        identity
    }
}

/// Which part of a list to read: `limit` rows from `offset` on.
///
/// The default is the bank's: 100 rows from the start.
///
/// ```
/// use monobank_business::Page;
///
/// let second = Page::new(500, 500);
/// # let _ = second;
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[must_use]
pub struct Page {
    pub(crate) limit: u16,
    pub(crate) offset: u32,
}

impl Page {
    /// The most rows a page may have (`limit`, maximum 500).
    pub const MAX_LIMIT: u16 = 500;

    /// `limit` rows (1 to [`MAX_LIMIT`](Self::MAX_LIMIT)) from `offset` on. A limit
    /// out of range is refused by the call, before anything is sent.
    pub fn new(limit: u16, offset: u32) -> Self {
        Self { limit, offset }
    }

    pub(crate) fn check(self) -> Result<()> {
        if (1..=Self::MAX_LIMIT).contains(&self.limit) {
            Ok(())
        } else {
            Err(invalid("a page limit must be 1 to 500"))
        }
    }
}

impl Default for Page {
    fn default() -> Self {
        Self::new(100, 0)
    }
}

/// An amount in whole currency units with a fraction, exactly as the bank wrote it: a
/// balance (`balance`), such as `42.00`.
///
/// corp-api writes balances as JSON decimal numbers, not in kopiyky. They are read
/// from their text, never through a floating-point number, so nothing is rounded.
/// [`to_money`](Self::to_money) gives a [`Money`] once you know the currency. An
/// exponent (`1E+3`), which some JSON writers use, is spelled out (`1000`).
///
/// Reading it needs `serde_json` (the SDK decodes with it); `Serialize` writes the
/// same number back.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct DecimalAmount(Box<str>);

/// The largest exponent spelled out: no balance needs more, and a bigger one would
/// only make a long string of zeros.
const MAX_EXPONENT: i64 = 64;

impl DecimalAmount {
    /// The number as plain decimal text: an optional `-`, digits, and an optional
    /// point with digits.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The amount in `currency`, in minor units.
    ///
    /// # Errors
    ///
    /// - [`AmountError::UnknownCurrency`] if `currency` is not in the ISO 4217 table
    ///   of the SDK, or ISO 4217 gives it no minor unit (gold `XAU`, `XDR`, `XXX` and
    ///   the like): its number of decimals is unknown, so no scale is invented.
    /// - [`AmountError::Parse`] with [`ParseMoneyError::TooManyDecimals`] if the
    ///   number has a non-zero digit past the currency's decimals (`1.505` UAH), or
    ///   [`ParseMoneyError::Overflow`] if it does not fit `i64` minor units.
    ///
    /// # Examples
    ///
    /// ```
    /// use monobank_business::DecimalAmount;
    /// use monobank_business::{Currency, Money};
    ///
    /// let balance: DecimalAmount = serde_json::from_str("42.50").unwrap();
    /// assert_eq!(balance.to_money(Currency::UAH).unwrap(), Money::new(4250, Currency::UAH));
    /// ```
    pub fn to_money(&self, currency: Currency) -> core::result::Result<Money, AmountError> {
        if currency.alpha3().is_none() || has_no_minor_unit(currency) {
            return Err(AmountError::UnknownCurrency(currency));
        }
        Money::parse_major(&self.0, currency).map_err(AmountError::Parse)
    }

    /// Reads a JSON number's text (or a number written as a JSON string).
    fn from_json(raw: &str) -> Option<Self> {
        let text = if raw.starts_with('"') {
            serde_json::from_str::<String>(raw).ok()?
        } else {
            raw.to_owned()
        };
        plain_decimal(&text).map(|plain| Self(plain.into_boxed_str()))
    }
}

/// Whether ISO 4217 lists the code with "N.A." as its minor unit: bond market units,
/// precious metals, units of account, the testing code and "no currency".
/// [`Currency::decimals`] answers 2 for them, which is right for showing a number and
/// wrong for turning a balance into minor units.
fn has_no_minor_unit(currency: Currency) -> bool {
    matches!(currency.numeric(), 955..=965 | 994 | 999)
}

/// `text` as a plain decimal (no exponent), if it is a JSON number.
fn plain_decimal(text: &str) -> Option<String> {
    let (negative, unsigned) = match text.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, text),
    };
    let (mantissa, exponent) = match unsigned.find(['e', 'E']) {
        Some(at) => {
            let (m, e) = unsigned.split_at(at);
            let e = e.get(1..)?;
            let e = e.strip_prefix('+').unwrap_or(e);
            if e.is_empty()
                || !e
                    .trim_start_matches('-')
                    .bytes()
                    .all(|b| b.is_ascii_digit())
            {
                return None;
            }
            (m, Some(e.parse::<i64>().ok()?))
        }
        None => (unsigned, None),
    };
    let (whole, fraction) = mantissa.split_once('.').unwrap_or((mantissa, ""));
    let digits_ok = |s: &str| s.bytes().all(|b| b.is_ascii_digit());
    if whole.is_empty() || !digits_ok(whole) || !digits_ok(fraction) {
        return None;
    }
    if mantissa.contains('.') && fraction.is_empty() {
        return None;
    }
    let sign = if negative { "-" } else { "" };
    let Some(exponent) = exponent else {
        return Some(text.to_owned());
    };
    if exponent.abs() > MAX_EXPONENT {
        return None;
    }
    // The digits with the point moved by the exponent.
    let digits: String = whole.chars().chain(fraction.chars()).collect();
    let point = i64::try_from(whole.len()).ok()?.checked_add(exponent)?;
    let len = i64::try_from(digits.len()).ok()?;
    let (int_part, frac_part) = if point <= 0 {
        let zeros = usize::try_from(-point).ok()?;
        (String::from("0"), format!("{}{digits}", "0".repeat(zeros)))
    } else if point >= len {
        let zeros = usize::try_from(point - len).ok()?;
        (format!("{digits}{}", "0".repeat(zeros)), String::new())
    } else {
        let at = usize::try_from(point).ok()?;
        let (i, f) = digits.split_at(at);
        (i.to_owned(), f.to_owned())
    };
    let int_part = match int_part.trim_start_matches('0') {
        "" => "0",
        trimmed => trimmed,
    };
    Some(if frac_part.is_empty() {
        format!("{sign}{int_part}")
    } else {
        format!("{sign}{int_part}.{frac_part}")
    })
}

impl fmt::Display for DecimalAmount {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl fmt::Debug for DecimalAmount {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "DecimalAmount({})", self.0)
    }
}

impl<'de> Deserialize<'de> for DecimalAmount {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> core::result::Result<Self, D::Error> {
        let raw = <Box<RawValue>>::deserialize(deserializer)?;
        Self::from_json(raw.get())
            .ok_or_else(|| de::Error::custom("expected a decimal number of currency units"))
    }
}

impl Serialize for DecimalAmount {
    fn serialize<S: Serializer>(&self, serializer: S) -> core::result::Result<S::Ok, S::Error> {
        let raw = RawValue::from_string(self.0.to_string()).map_err(serde::ser::Error::custom)?;
        raw.serialize(serializer)
    }
}

/// Why a [`DecimalAmount`] could not become [`Money`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum AmountError {
    /// The currency is not in the SDK's ISO 4217 table or has no minor unit there, so
    /// its number of decimals is unknown. Use [`DecimalAmount::as_str`] and the bank's docs for that currency.
    UnknownCurrency(Currency),
    /// The account came without a currency code, or with what cannot be one.
    NoCurrency,
    /// The number does not fit the currency: too many decimals or too large.
    Parse(ParseMoneyError),
}

impl fmt::Display for AmountError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownCurrency(currency) => write!(
                f,
                "the number of decimals of currency {currency} is unknown: it is not in the ISO 4217 table or has no minor unit"
            ),
            Self::NoCurrency => f.write_str("the account has no currency code"),
            Self::Parse(e) => write!(f, "{e}"),
        }
    }
}

impl core::error::Error for AmountError {
    fn source(&self) -> Option<&(dyn core::error::Error + 'static)> {
        match self {
            Self::Parse(e) => Some(e),
            Self::UnknownCurrency(_) | Self::NoCurrency => None,
        }
    }
}

/// An RFC 3339 time (`createTimestamp`, `updatedAt`), or `None` if it is missing or
/// anything else. These times are not worth failing an answer for: the answer to a
/// salary registry upload carries its id, which matters more.
pub(crate) mod lenient_time {
    use jiff::Timestamp;
    use serde::{Deserialize, Deserializer, Serializer};

    #[allow(clippy::ref_option, reason = "the signature serde's `with` requires")]
    pub(crate) fn serialize<S: Serializer>(
        value: &Option<Timestamp>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        match value {
            Some(time) => serializer.collect_str(time),
            None => serializer.serialize_none(),
        }
    }

    pub(crate) fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Option<Timestamp>, D::Error> {
        let value = serde_json::Value::deserialize(deserializer)?;
        Ok(value.as_str().and_then(|text| text.parse().ok()))
    }
}

/// A field the answer can do without: `None` if it is missing, `null`, blank or of
/// another form. Not for ids, amounts and what a decision hangs on. A repeated field in it
/// fails the answer.
pub(crate) fn lenient<'de, D, T>(deserializer: D) -> core::result::Result<Option<T>, D::Error>
where
    D: Deserializer<'de>,
    T: DeserializeOwned,
{
    if monobank_core::__private::probing() {
        // What does not fit here does not fail the answer, so a report does not blame it.
        return Ok(
            monobank_core::__private::leniently(|| Option::<T>::deserialize(deserializer))
                .ok()
                .flatten(),
        );
    }
    match Option::<monobank_core::__private::AnyJson>::deserialize(deserializer)? {
        Some(value) if !value.is_blank() => value.loosely(),
        _ => Ok(None),
    }
}

/// [`lenient`] for a field that is not an `Option`: a text, a flag or a list.
pub(crate) fn lenient_or_default<'de, D, T>(deserializer: D) -> core::result::Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Default + DeserializeOwned,
{
    Ok(lenient(deserializer)?.unwrap_or_default())
}

/// An id or a state in an answer: a blank one is refused like a missing one, since
/// nothing can be done with it.
pub(crate) fn not_blank<'de, D, T>(deserializer: D) -> core::result::Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: From<String>,
{
    let text = String::deserialize(deserializer)?;
    if monobank_core::is_blank(&text) {
        monobank_core::__private::note_missing();
        Err(de::Error::custom("expected a value that is not blank"))
    } else {
        Ok(text.into())
    }
}

/// A list, a flag or a text sent as `null`: read like a missing one. Not for amounts.
pub(crate) fn null_as_default<'de, D, T>(deserializer: D) -> core::result::Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Default + Deserialize<'de>,
{
    Ok(Option::<T>::deserialize(deserializer)?.unwrap_or_default())
}

/// A date or a month, or `None` if it is missing or in another form: for answers that
/// must not be lost for it, such as the answer to an upload already applied.
pub(crate) fn lenient_date<'de, D, T>(deserializer: D) -> core::result::Result<Option<T>, D::Error>
where
    D: Deserializer<'de>,
    T: core::str::FromStr,
{
    let value = serde_json::Value::deserialize(deserializer)?;
    Ok(value.as_str().and_then(|text| text.parse().ok()))
}

/// A code or an id of yours the spec types as a string but may come as a number, as in the
/// spec's example (`counterEdrpou: 21133352`): either is read as text, a blank text and
/// anything else is `None`.
pub(crate) fn text_or_number<'de, D, T>(
    deserializer: D,
) -> core::result::Result<Option<T>, D::Error>
where
    D: Deserializer<'de>,
    T: From<String>,
{
    Ok(match serde_json::Value::deserialize(deserializer)? {
        serde_json::Value::String(text) if !monobank_core::is_blank(&text) => Some(text.into()),
        serde_json::Value::Number(number) => Some(number.to_string().into()),
        _ => None,
    })
}

/// Whether `s` is a UUID in the 8-4-4-4-12 hex form, as `format: uuid` asks.
pub(crate) fn is_uuid(s: &str) -> bool {
    s.len() == 36
        && s.char_indices().all(|(i, c)| match i {
            8 | 13 | 18 | 23 => c == '-',
            _ => c.is_ascii_hexdigit(),
        })
}

/// A request rejected before sending.
pub(crate) fn invalid(message: &'static str) -> Error {
    Error::InvalidRequest(InvalidRequest::new(message))
}

/// A row of a list rejected before sending, named by its position (from 1), never by a
/// value: a list may have a thousand rows, and their values are personal data.
pub(crate) fn invalid_row(row: &str, index: usize, rule: &str) -> Error {
    Error::InvalidRequest(InvalidRequest::new(format!("{row} {}: {rule}", index + 1)))
}

/// Whether `value` has a control character: no name, code or id that is about to be made
/// has one, and a NUL or a line break inside is a mistake of the caller's. Not for the id of
/// what exists already: see [`require_id`].
pub(crate) fn has_control(value: &str) -> bool {
    value.chars().any(char::is_control)
}

/// [`has_control`] for a text that may have lines and tabs.
pub(crate) fn has_control_but_lines(value: &str) -> bool {
    value
        .chars()
        .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
}

/// Refuses the id, named `what`, of something to find or to act on if it is blank: that would
/// get a vague 400 or reach another endpoint. Any other is sent, encoded: a payment or a
/// registry may have been made under an id with a control character.
pub(crate) fn require_id(value: &str, what: &'static str) -> Result<()> {
    if monobank_core::is_blank(value) {
        Err(refusal(what, "is empty or blank"))
    } else {
        Ok(())
    }
}

/// Refuses a text, named `what`, that is blank or has a control character.
pub(crate) fn require_text(value: &str, what: &'static str) -> Result<()> {
    require_id(value, what)?;
    no_control(value, what)
}

/// [`require_text`] for a text that may have lines and tabs.
pub(crate) fn require_lines(value: &str, what: &'static str) -> Result<()> {
    require_id(value, what)?;
    if has_control_but_lines(value) {
        Err(refusal(what, "has a control character"))
    } else {
        Ok(())
    }
}

/// Refuses a text, named `what`, with a control character. A blank one passes.
pub(crate) fn no_control(value: &str, what: &'static str) -> Result<()> {
    if has_control(value) {
        Err(refusal(what, "has a control character"))
    } else {
        Ok(())
    }
}

fn refusal(what: &'static str, rule: &str) -> Error {
    Error::InvalidRequest(InvalidRequest::new(format!("{what} {rule}")))
}

const IBAN_RULE: &str = "is not an IBAN: two capital letters, two digits, then letters or \
                         digits without spaces (a Ukrainian one is UA and 27 more characters)";

/// Whether `iban` has the form of an IBAN, and a Ukrainian one its 29 characters. The check
/// digits are not verified: the spec does not say that the bank does.
fn is_iban(iban: &Iban) -> bool {
    let value = iban.as_str();
    monobank_core::is_iban(value) && (!value.starts_with("UA") || value.len() == 29)
}

/// Refuses an account, named `what`, that cannot be an IBAN.
pub(crate) fn require_iban(iban: &Iban, what: &'static str) -> Result<()> {
    if is_iban(iban) {
        Ok(())
    } else {
        Err(refusal(what, IBAN_RULE))
    }
}

/// [`require_iban`] for a row, named by its caller.
pub(crate) fn check_row_iban(iban: &Iban) -> core::result::Result<(), &'static str> {
    if is_iban(iban) {
        Ok(())
    } else {
        Err(
            "the IBAN is not two capital letters, two digits, then letters or digits \
             without spaces (a Ukrainian one is UA and 27 more characters)",
        )
    }
}

/// Refuses a date whose year is not 1 to 9999: the spec's dates are `YYYY-MM-DD`.
pub(crate) fn check_year(date: Date) -> Result<()> {
    if (1..=9999).contains(&date.year()) {
        Ok(())
    } else {
        Err(invalid("the year of a date must be 1 to 9999"))
    }
}

/// Refuses a period with a year out of range or that ends before it starts (`order` says
/// so).
pub(crate) fn check_period(from: Date, to: Date, order: &'static str) -> Result<()> {
    check_year(from)?;
    check_year(to)?;
    if to < from {
        return Err(invalid(order));
    }
    Ok(())
}

/// A call whose success has no body to read: the calls whose answer the spec documents
/// as empty or as `{}`.
pub(crate) fn empty(request: ApiRequest) -> Call<()> {
    // Nothing is read from the answer, so a 204 says as much as a 200.
    Call::empty(request.expect(&[StatusCode::OK, StatusCode::NO_CONTENT]))
}

/// Refuses an idempotency key that is not a UUID, for the endpoints whose spec types
/// `idempotency-key` as `format: uuid` (the salary registries).
pub(crate) fn require_uuid_key(key: &IdempotencyKey) -> Result<()> {
    if is_uuid(key.as_str()) {
        Ok(())
    } else {
        Err(invalid(
            "the salary registry endpoints take a UUID as the idempotency key: \
             use IdempotencyKey::new()",
        ))
    }
}

/// A timestamp of whole Unix seconds; a second that is not a time is refused.
pub(crate) fn second(at: i64) -> Result<Timestamp> {
    Timestamp::from_second(at).map_err(|_| invalid("a statement bound is not a time"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registry_keys_must_be_uuids() {
        let key: IdempotencyKey = "123e4567-e89b-12d3-a456-426614174000".parse().unwrap();
        assert!(require_uuid_key(&key).is_ok());
        assert!(require_uuid_key(&"order-1042".parse().unwrap()).is_err());
    }

    fn decimal(json: &str) -> Option<String> {
        serde_json::from_str::<DecimalAmount>(json)
            .ok()
            .map(|d| d.as_str().to_owned())
    }

    #[test]
    fn decimal_keeps_the_text() {
        assert_eq!(decimal("42.00").as_deref(), Some("42.00"));
        assert_eq!(decimal("-0.5").as_deref(), Some("-0.5"));
        assert_eq!(decimal("47.42").as_deref(), Some("47.42"));
        assert_eq!(decimal("0").as_deref(), Some("0"));
        assert_eq!(decimal("\"12.30\"").as_deref(), Some("12.30"));
        // Past 2^53 an f64 would lose the last digits.
        assert_eq!(
            decimal("92233720368547.75").as_deref(),
            Some("92233720368547.75")
        );
    }

    #[test]
    fn decimal_spells_out_exponents() {
        assert_eq!(decimal("1E+3").as_deref(), Some("1000"));
        assert_eq!(decimal("1.5e2").as_deref(), Some("150"));
        assert_eq!(decimal("4.2E1").as_deref(), Some("42"));
        assert_eq!(decimal("12345e-2").as_deref(), Some("123.45"));
        assert_eq!(decimal("0E-8").as_deref(), Some("0.00000000"));
        assert_eq!(decimal("-5e-1").as_deref(), Some("-0.5"));
        assert_eq!(decimal("1e65"), None);
    }

    #[test]
    fn decimal_refuses_what_is_not_a_number() {
        for json in [
            "true", "null", "{}", "[]", "\"abc\"", "\"1,5\"", "\"\"", "\"1.\"",
        ] {
            assert_eq!(decimal(json), None, "{json}");
        }
    }

    #[test]
    fn decimal_to_money_is_exact_and_strict() {
        let d: DecimalAmount = serde_json::from_str("92233720368547.75").unwrap();
        assert_eq!(
            d.to_money(Currency::UAH).unwrap(),
            Money::new(9_223_372_036_854_775, Currency::UAH)
        );
        let d: DecimalAmount = serde_json::from_str("1.505").unwrap();
        assert_eq!(
            d.to_money(Currency::UAH),
            Err(AmountError::Parse(ParseMoneyError::TooManyDecimals {
                max: 2
            }))
        );
        assert_eq!(
            d.to_money(Currency::BHD).unwrap(),
            Money::new(1505, Currency::BHD)
        );
        let d: DecimalAmount = serde_json::from_str("12.34").unwrap();
        assert_eq!(
            AmountError::NoCurrency.to_string(),
            "the account has no currency code"
        );
        let unlisted = Currency::new(1).unwrap();
        assert_eq!(
            d.to_money(unlisted),
            Err(AmountError::UnknownCurrency(unlisted))
        );
        let d: DecimalAmount = serde_json::from_str("92233720368547758.08").unwrap();
        assert_eq!(
            d.to_money(Currency::UAH),
            Err(AmountError::Parse(ParseMoneyError::Overflow))
        );
        assert_eq!(serde_json::to_string(&d).unwrap(), "92233720368547758.08");
    }

    #[test]
    fn person_id_serializes_as_fields() {
        #[derive(serde::Serialize)]
        struct Wrap<'a> {
            #[serde(flatten)]
            person: &'a PersonId,
            iban: &'a str,
        }
        let inn = PersonId::Inn(Inn::new("3096889974"));
        assert_eq!(
            serde_json::to_value(Wrap {
                person: &inn,
                iban: "UA1"
            })
            .unwrap(),
            serde_json::json!({"inn": "3096889974", "iban": "UA1"})
        );
        let doc =
            PersonId::Document(Document::new(DocumentType::OldPassport, "123456").series("АБ"));
        assert_eq!(
            serde_json::to_value(Wrap {
                person: &doc,
                iban: "UA1"
            })
            .unwrap(),
            serde_json::json!({"documentType": "OLD_PASSPORT", "documentNumber": "123456",
                "documentSeries": "АБ", "iban": "UA1"})
        );
        let no_series = PersonId::Document(Document::new(DocumentType::IdCard, "1").series(""));
        assert_eq!(
            serde_json::to_value(&no_series).unwrap(),
            serde_json::json!({"documentType": "ID_CARD", "documentNumber": "1"})
        );
        assert!(PersonId::Inn(Inn::new(" ")).check().is_err());
        assert!(inn.check().is_ok());
    }

    #[test]
    fn debug_hides_personal_data() {
        let doc =
            PersonId::Document(Document::new(DocumentType::OldPassport, "123456").series("АБ"));
        let inn = PersonId::Inn(Inn::new("3096889974"));
        let debug = format!(
            "{doc:?} {inn:?} {:?}",
            Iban::new("UA213223130000026007233566001")
        );
        for secret in ["123456", "АБ", "3096889974", "2132231300000260072335"] {
            assert!(!debug.contains(secret), "{debug}");
        }
        assert!(debug.contains("UA***6001"), "{debug}");
        assert_eq!(
            format!("{:?}", CardNumber::new("4149499324892051")),
            "CardNumber(***)"
        );
        assert_eq!(
            format!("{:?}", MaskedPan::new("4444****18")),
            "MaskedPan(***)"
        );
    }

    #[test]
    fn uuid_form() {
        assert!(is_uuid("123e4567-e89b-12d3-a456-426614174000"));
        assert!(!is_uuid("123e4567e89b12d3a456426614174000"));
        assert!(!is_uuid("order-1042"));
        assert!(!is_uuid("123e4567-e89b-12d3-a456-42661417400g"));
    }

    #[test]
    fn lenient_time_reads_rfc3339_or_nothing() {
        #[derive(serde::Deserialize)]
        struct T {
            #[serde(default, with = "lenient_time")]
            at: Option<Timestamp>,
        }
        let t: T = serde_json::from_str(r#"{"at":"2025-08-15T10:30:00Z"}"#).unwrap();
        assert_eq!(t.at, Some("2025-08-15T10:30:00Z".parse().unwrap()));
        let t: T = serde_json::from_str(r#"{"at":"2025-08-15T10:30:00"}"#).unwrap();
        assert_eq!(t.at, None);
        let t: T = serde_json::from_str("{}").unwrap();
        assert_eq!(t.at, None);
    }

    #[test]
    fn page_limits() {
        assert!(Page::default().check().is_ok());
        assert!(Page::new(500, 0).check().is_ok());
        assert!(Page::new(0, 0).check().is_err());
        assert!(Page::new(501, 0).check().is_err());
    }
}

#[cfg(all(test, feature = "tokio"))]
mod missing_tests {
    #[derive(serde::Deserialize)]
    struct Part {
        #[serde(rename = "status", deserialize_with = "super::not_blank")]
        _status: String,
    }

    /// A report has a blank value of a field the call can't do without as one that did
    /// not come.
    #[test]
    fn a_blank_value_did_not_come() {
        let reason = monobank_core::report::unread_reason::<Part>(br#"{"status":" "}"#);
        assert_eq!(reason, "status: missing");
    }
}
