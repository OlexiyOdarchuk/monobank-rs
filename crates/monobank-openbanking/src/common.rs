//! Identifiers, money, links and statuses that more than one group of calls uses, and
//! the masking of personal data in `Debug`.

use core::fmt;
use core::net::IpAddr;

use monobank_core::__private::{AnyJson, is_probing};
use monobank_core::{ApiError, InvalidRequest, Result, id_type};
use monobank_types::{Currency, Money};
use serde::de::{DeserializeOwned, Error as _};
use serde::{Deserialize, Deserializer, Serialize};
#[cfg(feature = "std")]
use url::Url;

use crate::prelude::*;

/// Where the Open Banking API runs. Each needs its own certificate: a production QWAC
/// from a qualified trust service provider, or a test one for the stage.
///
/// | Environment | Base URL | What it is for |
/// |---|---|---|
/// | [`Production`](Self::Production) | `https://openbanking.mono.bank/ext` | Real customers, with your QWAC. |
/// | [`Stage`](Self::Stage) | `https://openbanking-ext.mono.st4g3.com/ext` | Tests, with a test QWAC from the test-certificate desk ([`certificate`](crate::certificate)). Test account `UA973220010000026204373247216` (UAH). |
///
/// The URLs are the spec's servers (`2026.11.10`), `/ext` included; every path of the
/// spec follows it. The third server of the spec, `https://ob-ext.mono.st4g3.com/ext`,
/// is only for test certificates ([`CERTIFICATE_DESK_URL`](crate::CERTIFICATE_DESK_URL)).
/// (One example of the spec, a `Location` of a consent, points at that host; its text
/// says the stage.)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[non_exhaustive]
pub enum Environment {
    /// Real customers: `https://openbanking.mono.bank/ext`.
    #[default]
    Production,
    /// Tests with a test QWAC: `https://openbanking-ext.mono.st4g3.com/ext`.
    Stage,
}

impl Environment {
    /// The base URL of the environment, `/ext` included.
    #[must_use]
    pub fn base_url(self) -> &'static str {
        match self {
            Self::Production => "https://openbanking.mono.bank/ext",
            Self::Stage => "https://openbanking-ext.mono.st4g3.com/ext",
        }
    }
}

id_type! {
    #[no_debug]
    /// The id of an account-access consent (`consentId`), from
    /// [`Client::create_consent`](crate::Client::create_consent). The account calls send
    /// it as `Consent-ID`. `Debug` shows only its last 4 characters.
    #[doc(alias = "consentId")]
    #[doc(alias = "Consent-ID")]
    pub struct ConsentId;
}

impl fmt::Debug for ConsentId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "ConsentId({})", Tail(self.as_str()))
    }
}

/// An id in `Debug`: its last 4 characters, or none of a short one.
struct Tail<'a>(&'a str);

impl fmt::Display for Tail<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let count = self.0.chars().count();
        if count <= 8 {
            return f.write_str("***");
        }
        let tail: String = self.0.chars().skip(count - 4).collect();
        write!(f, "***{tail}")
    }
}

id_type! {
    #[no_debug]
    /// The bank's id of an account under a consent (`resourceId`, the `{accountId}` of
    /// the paths), from [`Client::accounts`](crate::Client::accounts). Not the IBAN.
    ///
    /// The spec does not say how long it stays valid or whether another consent gets
    /// the same one: read it from [`Client::accounts`](crate::Client::accounts) rather
    /// than keeping it for good.
    #[doc(alias = "resourceId")]
    #[doc(alias = "accountId")]
    pub struct AccountId;
}

impl fmt::Debug for AccountId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("AccountId(***)")
    }
}

id_type! {
    /// The id of an initiated payment (`paymentId`, at most 70 characters), from
    /// [`Client::create_payment`](crate::Client::create_payment).
    #[doc(alias = "paymentId")]
    pub struct PaymentId;
}

id_type! {
    #[no_debug]
    /// The id of one authorisation (SCA) process of a consent or a payment
    /// (`authorisationId`). `Debug` shows only its last 4 characters.
    #[doc(alias = "authorisationId")]
    pub struct AuthorisationId;
}

impl fmt::Debug for AuthorisationId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "AuthorisationId({})", Tail(self.as_str()))
    }
}

id_type! {
    /// The cursor of a statement page (`pageId`), taken from the previous page with
    /// [`TransactionsPage::next_page`](crate::account::TransactionsPage::next_page). Opaque:
    /// never build one by hand.
    #[doc(alias = "pageId")]
    pub struct PageId;
}

id_type! {
    /// The `X-Request-ID` of a call: a UUID, unique per call.
    ///
    /// The SDK makes a random one (UUID v4) for every call and keeps it for the
    /// repeats of that call. Pin your own with
    /// [`Client::with_request_id`](crate::Client::with_request_id) to find the call in
    /// your logs or in a support ticket. It must be a UUID (`8-4-4-4-12` hexadecimal
    /// digits); another value is refused before sending.
    #[doc(alias = "X-Request-ID")]
    pub struct RequestId;
}

impl RequestId {
    /// A new random id (UUID v4).
    ///
    /// Needs the system's random numbers (`std`); without it, make a UUID your own way
    /// and wrap it with [`RequestId::new`].
    ///
    /// # Errors
    ///
    /// [`Error::InvalidRequest`](crate::Error::InvalidRequest) only if the system's random
    /// number generator failed.
    #[cfg(feature = "std")]
    pub fn random() -> Result<Self> {
        Ok(Self(monobank_core::uuid_v4()?))
    }

    /// Whether it has the form of a UUID: `8-4-4-4-12` hexadecimal digits.
    pub(crate) fn is_uuid(&self) -> bool {
        let bytes = self.0.as_bytes();
        bytes.len() == 36
            && bytes.iter().enumerate().all(|(i, b)| match i {
                8 | 13 | 18 | 23 => *b == b'-',
                _ => b.is_ascii_hexdigit(),
            })
    }
}

id_type! {
    #[no_debug]
    /// An IBAN (`iban`, `PSU-ID`, `PSU-Corporate-ID`): an account of a person or a
    /// company, personal data. `Debug` prints the country and the last four characters
    /// (`Iban(UA***6036)`); `Display` and [`as_str`](Self::as_str) give the number.
    ///
    /// A request is refused before sending unless the IBAN fits the spec's pattern
    /// `[A-Z]{2}[0-9]{2}[a-zA-Z0-9]{1,30}`: no spaces, the country in capitals.
    #[doc(alias = "iban")]
    pub struct Iban;
}

impl Iban {
    /// The spec's `IBAN` pattern, `[A-Z]{2,2}[0-9]{2,2}[a-zA-Z0-9]{1,30}`, read as
    /// the whole value: the spec's patterns are not anchored, but a pattern that matched
    /// anywhere inside would allow anything around it.
    pub(crate) fn fits_pattern(&self) -> bool {
        monobank_core::is_iban(&self.0)
    }
}

impl fmt::Debug for Iban {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Iban({:?})", Ends::new(&self.0, 2))
    }
}

id_type! {
    /// A currency as Open Banking writes it: ISO 4217 alpha-3 (`"UAH"`), where the other
    /// monobank APIs send the number. [`currency`](Self::currency) gives the SDK's
    /// [`Currency`]; a code it does not know stays readable here.
    #[doc(alias = "currency")]
    pub struct CurrencyCode;
}

impl CurrencyCode {
    /// The SDK's [`Currency`] for this code, if it knows the code.
    #[must_use]
    pub fn currency(&self) -> Option<Currency> {
        Currency::from_alpha3(&self.0)
    }
}

impl TryFrom<Currency> for CurrencyCode {
    type Error = InvalidRequest;

    /// The alpha-3 code of `currency`.
    ///
    /// # Errors
    ///
    /// [`InvalidRequest`] for a currency the SDK has no alpha-3 code for.
    fn try_from(currency: Currency) -> core::result::Result<Self, Self::Error> {
        currency
            .alpha3()
            .map(Self::new)
            .ok_or_else(|| InvalidRequest::new("the currency has no ISO 4217 alpha-3 code"))
    }
}

/// An amount as the API writes it (`amount`): a decimal string with a dot and an
/// alpha-3 currency, `{"currency": "UAH", "amount": "100.02"}`.
///
/// The text is kept as received, so an amount this SDK cannot turn into [`Money`]
/// (more decimals than the currency has: the spec allows three, UAH has two; an
/// unknown currency) does not fail a whole answer. [`money`](Self::money) gives the
/// exact [`Money`] when it can; requests are made from [`Money`] with
/// [`Amount::from_money`], so they are always exact.
///
/// The spec's amount is a string. A JSON number is read too: a whole one of up to 64
/// bits exactly; another only below 10^12 and with at most 15 significant digits, and
/// without trailing zeros (`100.50` reads as `"100.5"`). Any other number is a decode
/// error rather than a rounded amount. (A number with more digits than the spec's
/// pattern allows can still round to a shorter one before the SDK sees it.)
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
#[doc(alias = "amount")]
pub struct Amount {
    /// The currency (`currency`).
    pub currency: CurrencyCode,
    /// The amount in major units, as written: `"100.02"`, `"-15.5"` (`amount`).
    #[serde(deserialize_with = "decimal_text")]
    pub amount: String,
}

impl Amount {
    /// The amount of `money`, written with the currency's decimals (`"100.02"`).
    ///
    /// # Errors
    ///
    /// [`InvalidRequest`] for a currency the SDK has no alpha-3 code for, or an amount
    /// the spec's pattern (`-?[0-9]{1,14}(\.[0-9]{1,3})?`) does not allow: more than 14
    /// digits before the dot, or a currency with more than 3 decimals (the Unidad de
    /// Fomento, `CLF`, has 4).
    pub fn from_money(money: Money) -> core::result::Result<Self, InvalidRequest> {
        let currency = CurrencyCode::try_from(money.currency())?;
        let amount = major_units(money);
        if !fits_amount_pattern(&amount) {
            return Err(InvalidRequest::new(
                "the amount has more than 14 digits before the dot or more than 3 after it",
            ));
        }
        Ok(Self { currency, amount })
    }

    /// The exact amount, or `None` if the currency is unknown to the SDK or the text
    /// is not a decimal it can hold exactly (a non-zero digit past the currency's
    /// decimals, an overflow).
    #[must_use]
    pub fn money(&self) -> Option<Money> {
        let currency = self.currency.currency()?;
        Money::parse_major(&self.amount, currency).ok()
    }
}

/// A string as written, or a number, which the spec does not allow, as the decimal it
/// stands for: refused rather than rounded.
fn decimal_text<'de, D>(deserializer: D) -> core::result::Result<String, D::Error>
where
    D: Deserializer<'de>,
{
    // Through `Value`: with `serde_json/arbitrary_precision`, which any crate of an
    // application can turn on, a number reaches a plain visitor as a map.
    match serde_json::Value::deserialize(deserializer)? {
        serde_json::Value::String(text) => Ok(text),
        serde_json::Value::Number(number) => number_text(&number).ok_or_else(|| {
            D::Error::custom("an amount sent as a number has too many digits to be read exactly")
        }),
        _ => Err(D::Error::custom("an amount is text or a number")),
    }
}

/// Up to this many digits before the dot (below 10^12), every number of the spec's
/// pattern with more than 15 significant digits reads as an `f64` whose shortest form
/// has more than 15 too: neighbouring `f64` are closer than 0.001 there. Above,
/// `99999999999999.999` would read as `1e14`.
const WHOLE_DIGITS: usize = 12;

/// The decimal of a number, or `None` if it may not be the one that was sent.
fn number_text(number: &serde_json::Number) -> Option<String> {
    if let Some(whole) = number.as_u64() {
        return Some(whole.to_string());
    }
    if let Some(whole) = number.as_i64() {
        return Some(whole.to_string());
    }
    let number = number.as_f64()?;
    // `Display` writes the shortest decimal that reads back, never an exponent.
    let text = number.to_string();
    let digits: String = text.chars().filter(char::is_ascii_digit).collect();
    let significant = digits.trim_matches('0').len();
    let unsigned = text.strip_prefix('-').unwrap_or(&text);
    let whole = unsigned.find('.').unwrap_or(unsigned.len());
    (number.is_finite() && whole <= WHOLE_DIGITS && significant <= 15).then_some(text)
}

/// Whether `text` matches the spec's amount pattern, `-?[0-9]{1,14}(\.[0-9]{1,3})?`.
fn fits_amount_pattern(text: &str) -> bool {
    let digits = |part: &str, max: usize| {
        (1..=max).contains(&part.len()) && part.bytes().all(|b| b.is_ascii_digit())
    };
    let unsigned = text.strip_prefix('-').unwrap_or(text);
    match unsigned.split_once('.') {
        Some((whole, fraction)) => digits(whole, 14) && digits(fraction, 3),
        None => digits(unsigned, 14),
    }
}

/// `money` in major units with the currency's decimals, without the currency:
/// `100.02`, `-0.05`, `1250` for JPY. The digits are those of [`Money`]'s `Display`.
fn major_units(money: Money) -> String {
    let text = money.to_string();
    // `Display` writes "<number> <currency>"; the number never has a space.
    text.split_once(' ')
        .map_or(text.as_str(), |(number, _)| number)
        .to_owned()
}

/// `null` read as the empty value, for `_links` and the lists of the answers: the spec
/// has nothing `nullable`, but a `null` there must not cost the caller the rest of the
/// answer, such as the id of what was just created. A field with no `default` beside
/// this stays required.
pub(crate) fn null_as_default<'de, D, T>(deserializer: D) -> core::result::Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Default + Deserialize<'de>,
{
    Ok(Option::<T>::deserialize(deserializer)?.unwrap_or_default())
}

/// An id or a status of the answer to a create, which is no use empty or blank: a
/// decode error then, as for a missing one.
pub(crate) fn not_blank<'de, D, T>(deserializer: D) -> core::result::Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: From<String>,
{
    let text = String::deserialize(deserializer)?;
    if text.trim().is_empty() {
        monobank_core::__private::note_missing();
        return Err(serde::de::Error::custom("an empty or blank value"));
    }
    Ok(T::from(text))
}

/// A status the spec does not require in the answer to a create: blank is none, so the
/// rest of the answer is not lost.
pub(crate) fn blank_as_none<'de, D, T>(deserializer: D) -> core::result::Result<Option<T>, D::Error>
where
    D: Deserializer<'de>,
    T: From<String>,
{
    Ok(Option::<String>::deserialize(deserializer)?
        .filter(|text| !text.trim().is_empty())
        .map(T::from))
}

/// A link that is needed when it is there: `null` or missing is none, one without an
/// address is a decode error.
pub(crate) fn needed_link<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> core::result::Result<Option<Href>, D::Error> {
    let link = Option::<Href>::deserialize(deserializer)?;
    if link
        .as_ref()
        .is_some_and(|link| link.href.trim().is_empty())
    {
        monobank_core::__private::note_missing();
        return Err(D::Error::custom("a link without an address"));
    }
    Ok(link)
}

/// A link the SDK builds itself or that another call answers: one that cannot be read is
/// `None`, so it does not cost the caller the id of what was just created. A repeated `href`
/// is a decode error.
pub(crate) fn lenient_link<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> core::result::Result<Option<Href>, D::Error> {
    lenient(deserializer)
}

/// `_links` with only such links ([`lenient_link`]): of another shape, they are empty.
pub(crate) fn lenient_links<'de, D, T>(deserializer: D) -> core::result::Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Default + DeserializeOwned,
{
    lenient(deserializer).map(Option::unwrap_or_default)
}

fn lenient<'de, D, T>(deserializer: D) -> core::result::Result<Option<T>, D::Error>
where
    D: Deserializer<'de>,
    T: DeserializeOwned,
{
    // The report of undocumented behaviour asks which fields the model has.
    if is_probing() {
        return Option::<T>::deserialize(deserializer);
    }
    match Option::<AnyJson>::deserialize(deserializer)? {
        // A derived struct is read from an array too: `[]` would be an empty one.
        Some(value) if value.is_object() => value.loosely(),
        _ => Ok(None),
    }
}

/// A link of the API's `_links` (`{"href": "..."}`).
///
/// `Debug` shows the scheme and host only: a link to the bank's authorisation page
/// can carry a session in its path or query.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
#[doc(alias = "hrefType")]
pub struct Href {
    /// The URL (`href`). Empty if the bank sent `null` or none.
    #[serde(default, deserialize_with = "null_as_default")]
    pub href: String,
}

impl fmt::Debug for Href {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Href")
            .field("href", &UrlOrigin(&self.href))
            .finish()
    }
}

monobank_core::string_enum! {
    /// The state of one authorisation (SCA) process (`scaStatus`).
    #[doc(alias = "scaStatus")]
    #[doc(alias = "SCAStatus")]
    pub enum ScaStatus {
        /// The customer has not finished yet.
        Started = "started",
        /// The customer confirmed.
        Finalised = "finalised",
        /// Declined or timed out.
        Failed = "failed",
    }
}

impl ScaStatus {
    /// Whether the process is over: `finalised` or `failed`. `started`, and a value
    /// this version does not know, are not, so polling goes on.
    #[must_use]
    pub fn is_final(&self) -> bool {
        matches!(self, Self::Finalised | Self::Failed)
    }
}

monobank_core::string_enum! {
    /// How the customer confirms (`ASPSP-SCA-Approach`, `TPP-SCA-Approach-Preference`).
    ///
    /// For payments the spec fixes it by the kind of customer: people and
    /// sole proprietors (ФОП) confirm by [`Redirect`](Self::Redirect), legal entities
    /// in their own app ([`Decoupled`](Self::Decoupled)); a preference for the other
    /// one is ignored.
    #[doc(alias = "ASPSP-SCA-Approach")]
    #[doc(alias = "TPP-SCA-Approach-Preference")]
    pub enum ScaApproach {
        /// Send the customer to `_links.scaRedirect`; the bank brings them back to the
        /// `TPP-Redirect-URI`.
        Redirect = "REDIRECT",
        /// The customer confirms in the bank's app; poll the status.
        Decoupled = "DECOUPLED",
    }
}

/// The customer an initiating request is made for (the `PSU-*` headers): where they
/// are (`PSU-IP-Address`, required) and, optionally, who they are.
///
/// A person or a sole proprietor (ФОП) is named by an IBAN of theirs
/// ([`person`](Self::person): `PSU-ID`, `PSU-ID-Type: IBAN`), a legal entity by its
/// IBAN ([`corporate`](Self::corporate): `PSU-Corporate-ID`,
/// `PSU-Corporate-ID-Type: IBAN`).
///
/// `Debug` hides the address and masks the IBAN.
///
/// ```
/// use monobank_openbanking::{Iban, Psu};
///
/// let psu = Psu::new("203.0.113.7".parse().unwrap())
///     .person(Iban::new("UA413220010000026206347644036"));
/// # let _ = psu;
/// ```
#[derive(Clone, PartialEq, Eq)]
#[must_use]
#[doc(alias = "PSU-IP-Address")]
#[doc(alias = "PSU-ID")]
pub struct Psu {
    ip_address: IpAddr,
    id: Option<PsuId>,
}

#[derive(Clone, PartialEq, Eq)]
enum PsuId {
    Person(Iban),
    Corporate(Iban),
}

impl fmt::Debug for Psu {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (kind, iban) = match &self.id {
            Some(PsuId::Person(iban)) => ("person", Some(iban)),
            Some(PsuId::Corporate(iban)) => ("corporate", Some(iban)),
            None => ("unnamed", None),
        };
        f.debug_struct("Psu")
            .field("ip_address", &Redacted)
            .field("kind", &kind)
            .field("iban", &iban)
            .finish()
    }
}

/// A header of an answer as text, if it is there, is text and is not empty.
pub(crate) fn header_text(headers: &monobank_core::Headers, name: &str) -> Option<String> {
    headers
        .get_str(name)
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
}

/// `PSU-IP-Address` as the spec types it (`format: ipv4`).
pub(crate) fn psu_ip_header(ip_address: IpAddr) -> Result<String> {
    match ip_address {
        IpAddr::V4(v4) => Ok(v4.to_string()),
        IpAddr::V6(v6) => v6.to_ipv4_mapped().map(|v4| v4.to_string()).ok_or_else(|| {
            InvalidRequest::new(
                "PSU-IP-Address must be an IPv4 address (the spec's format: ipv4), not IPv6",
            )
            .into()
        }),
    }
}

impl Psu {
    /// The customer at `ip_address`: the address of *their* device
    /// (`PSU-IP-Address`), not your server's.
    ///
    /// The spec types the header as an IPv4 address (`format: ipv4`): an IPv6 address
    /// is refused when the request is sent ([`Error::InvalidRequest`](crate::Error::InvalidRequest)),
    /// except an IPv4-mapped one (`::ffff:203.0.113.7`), which is sent as IPv4.
    /// Pass the customer's real IPv4 address; never substitute your server's. A
    /// customer seen only over IPv6 (common on mobile networks) cannot create a consent
    /// or a payment until the bank answers whether it takes IPv6; that question is
    /// open, and until it is answered the SDK follows the spec.
    pub fn new(ip_address: IpAddr) -> Self {
        Self {
            ip_address,
            id: None,
        }
    }

    /// A person or a sole proprietor (ФОП), named by an IBAN of theirs (`PSU-ID`,
    /// `PSU-ID-Type: IBAN`).
    pub fn person(mut self, iban: Iban) -> Self {
        self.id = Some(PsuId::Person(iban));
        self
    }

    /// A legal entity, named by its IBAN (`PSU-Corporate-ID`,
    /// `PSU-Corporate-ID-Type: IBAN`).
    pub fn corporate(mut self, iban: Iban) -> Self {
        self.id = Some(PsuId::Corporate(iban));
        self
    }

    /// The address (`PSU-IP-Address`).
    #[must_use]
    pub fn ip_address(&self) -> IpAddr {
        self.ip_address
    }

    /// Adds the `PSU-*` headers to `request`.
    pub(crate) fn apply(
        &self,
        request: monobank_core::ApiRequest,
    ) -> Result<monobank_core::ApiRequest> {
        let request = request.try_header(PSU_IP_ADDRESS, &psu_ip_header(self.ip_address)?)?;
        match &self.id {
            Some(PsuId::Person(iban)) => {
                require(iban.as_str(), "the PSU IBAN is empty")?;
                if !iban.fits_pattern() {
                    return Err(InvalidRequest::new(
                        "the PSU IBAN does not fit the spec's pattern",
                    )
                    .into());
                }
                request
                    .try_header("PSU-ID", iban.as_str())?
                    .try_header("PSU-ID-Type", "IBAN")
            }
            Some(PsuId::Corporate(iban)) => {
                require(iban.as_str(), "the PSU corporate IBAN is empty")?;
                if !iban.fits_pattern() {
                    return Err(InvalidRequest::new(
                        "the PSU corporate IBAN does not fit the spec's pattern",
                    )
                    .into());
                }
                request
                    .try_header("PSU-Corporate-ID", iban.as_str())?
                    .try_header("PSU-Corporate-ID-Type", "IBAN")
            }
            None => Ok(request),
        }
    }
}

/// The header of the customer's address.
pub(crate) const PSU_IP_ADDRESS: &str = "PSU-IP-Address";

/// One message of an Open Banking error answer (`apiClientMessages[]`).
///
/// Read leniently, as go-monobank-sdk reads it: the spec requires `category` and `code`
/// as strings, but a message that breaks that is still kept, so it does not cost the
/// caller the other messages.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
#[doc(alias = "clientMessageInformation")]
#[doc(alias = "apiClientMessages")]
pub struct ClientMessage {
    /// How serious, such as `"ERROR"` (`category`). `None` if the message has none, or
    /// one that is not text.
    #[serde(
        default,
        deserialize_with = "lenient_text",
        skip_serializing_if = "Option::is_none"
    )]
    pub category: Option<String>,
    /// The machine-readable reason, such as `"BAD_REQUEST"` or
    /// [`CURRENCY_MISMATCH`] (`code`). A number becomes its decimal text (`1001`),
    /// the way [`ApiError::code`] reads it; empty if the message has no code, or one of
    /// another type.
    #[serde(default, deserialize_with = "lenient_code")]
    pub code: String,
    /// The text, for people (`text`). `None` if the message has none, or one that is
    /// not text.
    #[serde(
        default,
        deserialize_with = "lenient_text",
        skip_serializing_if = "Option::is_none"
    )]
    pub text: Option<String>,
}

/// A string, or `None` for anything else, so one odd field does not drop its message.
fn lenient_text<'de, D>(deserializer: D) -> core::result::Result<Option<String>, D::Error>
where
    D: Deserializer<'de>,
{
    match serde_json::Value::deserialize(deserializer)? {
        serde_json::Value::String(text) => Ok(Some(text)),
        _ => Ok(None),
    }
}

/// A string, or a number as its decimal text (`1001`); empty for anything else.
fn lenient_code<'de, D>(deserializer: D) -> core::result::Result<String, D::Error>
where
    D: Deserializer<'de>,
{
    match serde_json::Value::deserialize(deserializer)? {
        serde_json::Value::String(text) => Ok(text),
        serde_json::Value::Number(number) => Ok(number.to_string()),
        _ => Ok(String::new()),
    }
}

/// The error code of a currency that does not match the account's or card's: the
/// message's text names both, `"Currency mismatch: expected UAH, got USD"`. The only
/// code the spec spells out.
pub const CURRENCY_MISMATCH: &str = "CURRENCY_MISMATCH";

/// All the messages of an Open Banking error answer (`apiClientMessages`; the Berlin
/// Group's `tppMessages` when `apiClientMessages` has no message), in order.
///
/// Each message is read on its own: an entry that is not an object is skipped, and a
/// field of an unexpected type is left empty while the rest of its message stays (see
/// [`ClientMessage`]). [`ApiError::code`] and [`ApiError::description`] hold the code
/// and text of the first message of this list, each cut to 512 characters: a longer text
/// ends with `…` there and is whole here. Empty if the body is not such an answer (an HTML
/// page of a proxy, say), or was 64 KiB or longer, which is more than the client reads
/// whole. [`ApiError::body`] shows only the first 4 KiB; the messages are read from all
/// that was read.
///
#[cfg_attr(feature = "tokio", doc = "```no_run")]
#[cfg_attr(not(feature = "tokio"), doc = "```ignore")]
/// # async fn run(client: monobank_openbanking::Client, consent: monobank_openbanking::ConsentId) {
/// use monobank_openbanking::{CURRENCY_MISMATCH, Error, client_messages};
///
/// if let Err(Error::Api(error)) = client.consent_status(&consent).await {
///     for message in client_messages(&error) {
///         if message.code == CURRENCY_MISMATCH {
///             // The request named another currency than the account's.
///         }
///     }
/// }
/// # }
/// ```
#[must_use]
pub fn client_messages(error: &ApiError) -> Vec<ClientMessage> {
    let body = error.__whole_body().as_bytes();
    let body = monobank_core::read_json::<AnyJson>(body).unwrap_or_default();
    // A field that came twice is read as `ApiError::code` reads it.
    let body = body.to_told_value();
    // Each entry is read on its own: one that is not an object carries no message and
    // is skipped, and an odd field leaves the rest of its message (see `ClientMessage`).
    let messages = |key: &str| -> Vec<ClientMessage> {
        body.get(key)
            .and_then(serde_json::Value::as_array)
            .into_iter()
            .flatten()
            .filter(|entry| entry.is_object())
            .filter_map(|entry| ClientMessage::deserialize(entry).ok())
            .collect()
    };
    let api = messages("apiClientMessages");
    if api.is_empty() {
        messages("tppMessages")
    } else {
        api
    }
}

/// Refuses a blank value before anything is sent: the bank would answer a vague 400.
pub(crate) fn require(value: &str, what: &'static str) -> Result<()> {
    if value.trim().is_empty() {
        Err(InvalidRequest::new(what).into())
    } else {
        Ok(())
    }
}

/// Refuses text longer than the spec's `maxLength` (in characters).
pub(crate) fn max_chars(value: &str, max: usize, what: &'static str) -> Result<()> {
    if value.chars().count() > max {
        Err(InvalidRequest::new(what).into())
    } else {
        Ok(())
    }
}

/// Stands in for personal data in `Debug`.
pub(crate) struct Redacted;

impl fmt::Debug for Redacted {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("***")
    }
}

/// `Some(***)` or `None`: whether an optional value is there, not what it is.
pub(crate) fn redact_opt<T>(value: Option<&T>) -> Option<Redacted> {
    value.map(|_| Redacted)
}

/// A name as its first letter and `***`: enough to tell two apart in a log. A name of
/// one letter would be shown whole, so it is `***`.
pub(crate) struct Initial<'a>(pub(crate) &'a str);

impl fmt::Debug for Initial<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut chars = self.0.chars();
        if let (Some(first), Some(_)) = (chars.next(), chars.next()) {
            write!(f, "{first}")?;
        }
        f.write_str("***")
    }
}

/// The first `head` and the last four characters, `***` between; `***` for a value too
/// short to hide anything.
pub(crate) struct Ends<'a> {
    value: &'a str,
    head: usize,
}

impl<'a> Ends<'a> {
    pub(crate) fn new(value: &'a str, head: usize) -> Self {
        Self { value, head }
    }
}

impl fmt::Debug for Ends<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        const TAIL: usize = 4;
        let count = self.value.len();
        if !self.value.is_ascii() || count <= self.head + TAIL + 2 {
            return f.write_str("***");
        }
        let head: String = self.value.chars().take(self.head).collect();
        let tail: String = self.value.chars().skip(count - TAIL).collect();
        write!(f, "{head}***{tail}")
    }
}

/// A URL as its origin and `/***` (an app scheme as `scheme://***`; one without `//`,
/// such as `myapp:done`, as `***`); empty as `""`, an unparsable one as `***`.
pub(crate) struct UrlOrigin<'a>(pub(crate) &'a str);

// Without `std` there is no URL parser here (`url` does not build for every chip), so
// the whole URL is hidden.
#[cfg(not(feature = "std"))]
impl fmt::Debug for UrlOrigin<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.0.is_empty() {
            f.write_str("\"\"")
        } else {
            f.write_str("***")
        }
    }
}

#[cfg(feature = "std")]
impl fmt::Debug for UrlOrigin<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Parsing alone can turn a path into a host (https:///x) or lift a nested
        // origin out of a blob URL. Require the authority in the original text.
        if let Ok(url) = Url::parse(self.0)
            && let Some((scheme, rest)) = self.0.split_once("://")
            && scheme.eq_ignore_ascii_case(url.scheme())
            && !rest.is_empty()
            && !rest.starts_with(['/', '\\', '\t', '\r', '\n'])
        {
            let origin = url.origin();
            if origin.is_tuple() {
                return write!(f, "{}/***", origin.ascii_serialization());
            }
            // An app URL can carry personal data even in its host.
            return write!(f, "{}://***", url.scheme());
        }
        if self.0.is_empty() {
            f.write_str("\"\"")
        } else {
            f.write_str("***")
        }
    }
}

/// A code the bank may send as a number: its text then; `None` for anything else.
pub(crate) fn lenient_code_text<'de, D>(
    deserializer: D,
) -> core::result::Result<Option<String>, D::Error>
where
    D: Deserializer<'de>,
{
    Ok(match serde_json::Value::deserialize(deserializer)? {
        serde_json::Value::String(text) => Some(text),
        serde_json::Value::Number(number) => Some(number.to_string()),
        _ => None,
    })
}

/// A list of text lines. A value that is not a list is one line, a value that is not
/// text is kept as its JSON text, and `null` is no line, so one odd row does not fail a
/// page.
pub(crate) fn lenient_lines<'de, D>(deserializer: D) -> core::result::Result<Vec<String>, D::Error>
where
    D: Deserializer<'de>,
{
    let line = |value| match value {
        serde_json::Value::Null => None,
        serde_json::Value::String(text) => Some(text),
        other => Some(other.to_string()),
    };
    Ok(match serde_json::Value::deserialize(deserializer)? {
        serde_json::Value::Array(values) => values.into_iter().filter_map(line).collect(),
        value => line(value).into_iter().collect(),
    })
}

/// A date of a statement row (`2024-01-01`), read leniently: anything that is not a
/// plain date becomes `None`, so one odd row does not fail a page.
pub(crate) fn lenient_date<'de, D>(
    deserializer: D,
) -> core::result::Result<Option<jiff::civil::Date>, D::Error>
where
    D: Deserializer<'de>,
{
    let Some(serde_json::Value::String(text)) =
        Option::<serde_json::Value>::deserialize(deserializer)?
    else {
        return Ok(None);
    };
    if text.len() != 10 {
        return Ok(None);
    }
    Ok(text.parse().ok())
}

/// An RFC 3339 time with an offset (`2024-01-16T16:49:51.123456789+02:00`), read
/// leniently as [`lenient_date`].
pub(crate) fn lenient_timestamp<'de, D>(
    deserializer: D,
) -> core::result::Result<Option<jiff::Timestamp>, D::Error>
where
    D: Deserializer<'de>,
{
    let Some(serde_json::Value::String(text)) =
        Option::<serde_json::Value>::deserialize(deserializer)?
    else {
        return Ok(None);
    };
    Ok(text.parse().ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What `serde_json` never hands over, another deserializer can.
    #[test]
    fn an_amount_from_a_128_bit_integer_or_no_number_at_all() {
        use serde::de::value::{Error, F64Deserializer, I128Deserializer, U128Deserializer};

        // Past 64 bits `Value` holds no number.
        assert!(decimal_text(I128Deserializer::<Error>::new(i128::MIN)).is_err());
        assert!(decimal_text(U128Deserializer::<Error>::new(u128::MAX)).is_err());
        for number in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert!(decimal_text(F64Deserializer::<Error>::new(number)).is_err());
        }
    }

    #[test]
    fn initials_hide_single_characters() {
        for (name, shown) in [("", "***"), ("A", "***"), ("Ї", "***"), ("Їж", "Ї***")] {
            assert_eq!(format!("{:?}", Initial(name)), shown);
        }
    }

    #[test]
    fn iban_mask_boundaries() {
        for (iban, shown) in [
            ("UA12345", "Iban(***)"),
            ("UA123456", "Iban(***)"),
            ("UA1234567", "Iban(UA***4567)"),
            ("UA123Ї4567", "Iban(***)"),
        ] {
            assert_eq!(format!("{:?}", Iban::new(iban)), shown);
        }
    }

    #[test]
    fn debug_hides_account_ids() {
        let id = AccountId::new("private-account");
        assert_eq!(format!("{id:?}"), "AccountId(***)");
        assert_eq!(format!("{id:#?}"), "AccountId(***)");
        assert_eq!(id.as_str(), "private-account");
    }

    /// Without a URL parser the whole URL is hidden; only an empty one shows as such.
    #[cfg(not(feature = "std"))]
    #[test]
    fn urls_are_hidden_whole_without_std() {
        for (url, shown) in [
            ("https://e.example:8443/s3cret?order=1042#x", "***"),
            ("http://ivan:secret@e.example/p", "***"),
            ("myapp://x", "***"),
            ("not a url", "***"),
            ("", "\"\""),
        ] {
            assert_eq!(format!("{:?}", UrlOrigin(url)), shown, "{url}");
        }
    }

    /// The same cases in every API crate: the origin of an http(s) URL, the scheme of
    /// an app URL with `//`, nothing of anything else.
    #[cfg(feature = "std")]
    #[test]
    fn url_origin_cases() {
        for (url, shown) in [
            (
                "https://e.example:8443/s3cret?order=1042#x",
                "https://e.example:8443/***",
            ),
            ("http://ivan:secret@e.example/p", "http://e.example/***"),
            ("", "\"\""),
            ("not a url", "***"),
            ("mailto:ivan@e.example", "***"),
            ("myapp://shop/x", "myapp://***"),
            ("HTTPS://Shop.Example:443/x", "https://shop.example/***"),
            ("https:x", "***"),
            ("https:/x/y", "***"),
            ("https:///x/y", "***"),
            ("http:///x", "***"),
            ("blob:https://h/x", "***"),
            ("file:///etc/passwd", "***"),
            ("MyApp://pay/1042?code=77", "myapp://***"),
            ("myapp:done", "***"),
            // A mistyped URL: its "scheme" is a user name.
            ("ivan:secret@host.example", "***"),
        ] {
            assert_eq!(format!("{:?}", UrlOrigin(url)), shown, "{url}");
        }
    }

    #[test]
    fn ibans_fit_the_spec_pattern_as_a_whole() {
        let longest = format!("UA41{}", "a".repeat(30));
        for good in [
            "UA413220010000026206347644036",
            "GB82WEST12345698765432",
            "UA411",
            longest.as_str(),
        ] {
            assert!(Iban::new(good).fits_pattern(), "{good}");
        }
        let too_long = format!("UA41{}", "1".repeat(31));
        for bad in [
            "",
            "UA41",
            "ua413220010000026206347644036",
            "U1413220010000026206347644036",
            "UA4A3220010000026206347644036",
            "UA41 3220 0100 0002 6206 3476 4403 6",
            "UA41-3220",
            "UA41322001000002620634764403Ї",
            "ЇA413220010000026206347644036",
            too_long.as_str(),
        ] {
            assert!(!Iban::new(bad).fits_pattern(), "{bad}");
        }
    }

    /// The redirect URI and links in `Debug` and logs: an http(s) origin, an app
    /// scheme's name only when `//` follows it (its "host" can carry anything), nothing
    /// of what is unparsable or has no `//`.
    #[cfg(feature = "std")]
    #[test]
    fn urls_show_only_their_origin_or_scheme() {
        for (url, shown) in [
            ("myapp://callback?code=x", "myapp://***"),
            ("com.example.app:/oauth2redirect", "***"),
            ("https://e.com/p?q", "https://e.com/***"),
            ("https://e.com:8443/p", "https://e.com:8443/***"),
            ("http://user:secret@e.com/p", "http://e.com/***"),
            ("myapp:done", "***"),
            ("", "\"\""),
            ("not a url", "***"),
        ] {
            assert_eq!(format!("{:?}", UrlOrigin(url)), shown, "{url}");
        }
    }

    #[test]
    fn request_ids_are_uuids() {
        #[cfg(feature = "std")]
        {
            let id = RequestId::random().unwrap();
            assert!(id.is_uuid(), "{id}");
        }
        assert!(RequestId::new("99391c7e-ad88-49ec-a2ad-99ddcb1f7721").is_uuid());
        for bad in [
            "",
            "99391c7e-ad88-49ec-a2ad-99ddcb1f772",
            "99391c7e-ad88-49ec-a2ad-99ddcb1f772g",
            "99391c7ead8849eca2ad99ddcb1f7721abcd",
            "99391c7e-ad88-49ec-a2ad-99ddcb1f7721\n",
        ] {
            assert!(!RequestId::new(bad).is_uuid(), "{bad:?}");
        }
    }

    #[test]
    fn amounts_are_exact_both_ways() {
        let money = Money::new(10_002, Currency::UAH);
        let amount = Amount::from_money(money).unwrap();
        assert_eq!(
            serde_json::to_value(&amount).unwrap(),
            serde_json::json!({"currency": "UAH", "amount": "100.02"})
        );
        assert_eq!(amount.money(), Some(money));
        let negative = Amount::from_money(Money::new(-5, Currency::UAH)).unwrap();
        assert_eq!(negative.amount, "-0.05");
        assert_eq!(
            Amount::from_money(Money::new(1250, Currency::JPY))
                .unwrap()
                .amount,
            "1250"
        );
        // The spec allows three decimals; UAH has two.
        let odd: Amount = serde_json::from_str(r#"{"currency":"UAH","amount":"1.005"}"#).unwrap();
        assert_eq!(odd.money(), None);
        let zeros: Amount = serde_json::from_str(r#"{"currency":"UAH","amount":"1.500"}"#).unwrap();
        assert_eq!(zeros.money(), Some(Money::new(150, Currency::UAH)));
        let unknown: Amount = serde_json::from_str(r#"{"currency":"XYZ","amount":"1"}"#).unwrap();
        assert_eq!(unknown.money(), None);
        assert!(Amount::from_money(Money::new(1, Currency::new(1).unwrap())).is_err());
    }

    #[test]
    fn amounts_keep_to_the_pattern_of_the_spec() {
        // `-?[0-9]{1,14}(\.[0-9]{1,3})?`: at most 14 integer digits, at most 3 decimals.
        let written = |minor: i64, currency: Currency| {
            Amount::from_money(Money::new(minor, currency)).map(|amount| amount.amount)
        };
        assert_eq!(
            written(9_999_999_999_999_999, Currency::UAH).unwrap(),
            "99999999999999.99"
        );
        assert_eq!(
            written(-9_999_999_999_999_999, Currency::UAH).unwrap(),
            "-99999999999999.99"
        );
        assert!(written(10_000_000_000_000_000, Currency::UAH).is_err());
        assert!(written(-10_000_000_000_000_000, Currency::UAH).is_err());
        assert!(written(i64::MAX, Currency::UAH).is_err());
        assert_eq!(
            written(99_999_999_999_999, Currency::JPY).unwrap(),
            "99999999999999"
        );
        assert!(written(100_000_000_000_000, Currency::JPY).is_err());
        assert_eq!(written(1_005, Currency::KWD).unwrap(), "1.005");
        // Four decimals, even when they end in zeros.
        assert!(written(12_345, Currency::CLF).is_err());
        assert!(written(10_000, Currency::CLF).is_err());
    }

    #[test]
    fn debug_masks_personal_data() {
        assert_eq!(
            format!("{:?}", Iban::new("UA413220010000026206347644036")),
            "Iban(UA***4036)"
        );
        let psu = Psu::new("203.0.113.7".parse().unwrap())
            .corporate(Iban::new("UA173220010000026002700000121"));
        let debug = format!("{psu:?}");
        assert!(!debug.contains("203.0.113.7"), "{debug}");
        assert!(!debug.contains("26002700000121"), "{debug}");
        assert!(debug.contains("corporate"), "{debug}");
        let link = Href {
            href: "https://ob.example/sca/abc?session=secret".to_owned(),
        };
        // Without `std` there is no URL parser to find the origin with.
        #[cfg(feature = "std")]
        let shown = "Href { href: https://ob.example/*** }";
        #[cfg(not(feature = "std"))]
        let shown = "Href { href: *** }";
        assert_eq!(format!("{link:?}"), shown);
        assert_eq!(format!("{:?}", Initial("Іваненко")), "І***");
        assert_eq!(format!("{:?}", redact_opt(Some(&1))), "Some(***)");
    }

    #[test]
    fn client_messages_reads_every_message() {
        let body = br#"{"apiClientMessages":[
            {"category":"ERROR","code":"CURRENCY_MISMATCH","text":"Currency mismatch: expected UAH, got USD"},
            {"category":"ERROR","code":"BAD_REQUEST"}]}"#;
        let error = api_error(
            "/v2/payments/{paymentProduct}",
            "/v2/payments/credit-transfers",
            400,
            body,
        );
        let messages = client_messages(&error);
        assert_eq!(messages.len(), 2);
        assert_eq!(messages[0].code, CURRENCY_MISMATCH);
        assert_eq!(messages[1].text, None);
        assert_eq!(error.code(), Some(CURRENCY_MISMATCH));
        let broken = br#"{"apiClientMessages":[{"code":"BAD_REQUEST","text":"no \ud83d"}]}"#;
        let broken = client_messages(&api_error("/v2/accounts", "/v2/accounts", 400, broken));
        assert_eq!(broken[0].text.as_deref(), Some("no \u{fffd}"));
        let html = api_error("/v2/accounts", "/v2/accounts", 502, b"<html></html>");
        assert!(client_messages(&html).is_empty());
    }

    /// The error the bank's answer `status` with `body` to a POST of `path` makes.
    fn api_error(route: &'static str, path: &str, status: u16, body: &[u8]) -> ApiError {
        let headers = monobank_core::Headers::new();
        let answer = monobank_core::Answer::new(
            monobank_core::StatusCode::from_u16(status).unwrap(),
            &headers,
            body,
        );
        ApiError::from_answer(monobank_core::Method::POST, route, path, &answer, None)
    }

    fn api_error_with(body: &str) -> ApiError {
        api_error(
            "/v2/payments/{paymentProduct}",
            "/v2/payments/credit-transfers",
            400,
            body.as_bytes(),
        )
    }

    #[test]
    fn a_field_that_came_twice_is_the_one_of_the_errors_code() {
        for (fields, code) in [
            (r#""code":"FIRST","code":"SECOND""#, "SECOND"),
            (r#""code":"FIRST","code":" ""#, "FIRST"),
            (r#""code":"FIRST","code":null"#, "FIRST"),
        ] {
            let body = format!(
                r#"{{"apiClientMessages":[{{{fields},"text":"t"}}],"apiClientMessages":[]}}"#
            );
            let error = api_error_with(&body);
            assert_eq!(error.code(), Some(code), "{fields}");
            let messages = client_messages(&error);
            assert_eq!(messages.len(), 1, "{fields}");
            assert_eq!(messages[0].code, code, "{fields}");
            assert_eq!(messages[0].text.as_deref(), Some("t"), "{fields}");
        }
    }

    #[test]
    fn a_message_without_a_category_is_kept() {
        let messages = client_messages(&api_error_with(
            r#"{"apiClientMessages":[{"code":"BAD_REQUEST","text":"no category"},
                {"category":"ERROR","code":"CURRENCY_MISMATCH"}]}"#,
        ));
        assert_eq!(messages.len(), 2);
        assert_eq!(messages[0].category, None);
        assert_eq!(messages[0].code, "BAD_REQUEST");
        assert_eq!(messages[0].text.as_deref(), Some("no category"));
        assert_eq!(messages[1].category.as_deref(), Some("ERROR"));
        assert_eq!(messages[1].code, CURRENCY_MISMATCH);
    }

    #[test]
    fn a_message_without_a_code_is_kept_with_an_empty_one() {
        let messages = client_messages(&api_error_with(
            r#"{"apiClientMessages":[{"category":"ERROR","text":"no code"}]}"#,
        ));
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0].code, "");
        assert_eq!(messages[0].category.as_deref(), Some("ERROR"));
        assert_eq!(messages[0].text.as_deref(), Some("no code"));
    }

    #[test]
    fn a_numeric_code_is_kept_as_its_text() {
        let error = api_error_with(
            r#"{"apiClientMessages":[{"category":"ERROR","code":1001,"text":"odd"},
                {"category":"ERROR","code":-2.5}]}"#,
        );
        let messages = client_messages(&error);
        assert_eq!(messages.len(), 2);
        assert_eq!(messages[0].code, "1001");
        assert_eq!(messages[0].text.as_deref(), Some("odd"));
        assert_eq!(messages[1].code, "-2.5");
        // The same text as the error's own code.
        assert_eq!(error.code(), Some("1001"));
    }

    #[test]
    fn a_field_of_another_type_is_left_out_and_the_rest_kept() {
        let messages = client_messages(&api_error_with(
            r#"{"apiClientMessages":[{"category":7,"code":{"a":1},"text":["x"]},
                {"category":null,"code":true,"text":"kept"}]}"#,
        ));
        assert_eq!(messages.len(), 2);
        assert_eq!(messages[0].category, None);
        assert_eq!(messages[0].code, "");
        assert_eq!(messages[0].text, None);
        assert_eq!(messages[1].category, None);
        assert_eq!(messages[1].code, "");
        assert_eq!(messages[1].text.as_deref(), Some("kept"));
    }

    #[test]
    fn entries_that_are_not_objects_are_skipped() {
        let messages = client_messages(&api_error_with(
            r#"{"apiClientMessages":[1,"text",null,[],{"category":"ERROR","code":"BAD_REQUEST"},false]}"#,
        ));
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0].code, "BAD_REQUEST");
        let none = client_messages(&api_error_with(r#"{"apiClientMessages":[1,null]}"#));
        assert!(none.is_empty());
        // A list that is not one, or a body that is not an object: nothing to read.
        assert!(
            client_messages(&api_error_with(r#"{"apiClientMessages":{"code":"X"}}"#)).is_empty()
        );
        assert!(client_messages(&api_error_with(r#"[{"code":"X"}]"#)).is_empty());
    }

    /// `ApiError::code`/`description` (core) and `client_messages()[0]` name the same
    /// message: the first entry that is an object, of `apiClientMessages`, else of
    /// `tppMessages`.
    #[test]
    fn the_error_and_the_messages_start_with_the_same_message() {
        for (body, code, text) in [
            (
                r#"{"apiClientMessages":[1,{"category":"ERROR","code":"X","text":"t"}]}"#,
                "X",
                "t",
            ),
            (
                r#"{"apiClientMessages":[1,{"code":"X","text":"t"}],"tppMessages":[{"code":"Y","text":"u"}]}"#,
                "X",
                "t",
            ),
            (
                r#"{"apiClientMessages":[1,"a",null],"tppMessages":[false,{"code":"Y","text":"u"}]}"#,
                "Y",
                "u",
            ),
            (
                r#"{"apiClientMessages":[],"tppMessages":[{"code":7,"text":"u"}]}"#,
                "7",
                "u",
            ),
        ] {
            let error = api_error_with(body);
            let messages = client_messages(&error);
            assert_eq!(error.code(), Some(code), "{body}");
            assert_eq!(error.description(), Some(text), "{body}");
            assert_eq!(
                messages.first().map(|m| m.code.as_str()),
                Some(code),
                "{body}"
            );
            assert_eq!(
                messages.first().and_then(|m| m.text.as_deref()),
                Some(text),
                "{body}"
            );
        }
    }

    #[test]
    fn berlin_group_messages_are_read_the_same_way() {
        let messages = client_messages(&api_error_with(
            r#"{"apiClientMessages":[null],"tppMessages":[5,{"code":42,"text":"bad cert"}]}"#,
        ));
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0].category, None);
        assert_eq!(messages[0].code, "42");
        assert_eq!(messages[0].text.as_deref(), Some("bad cert"));
    }

    #[test]
    fn lenient_times() {
        #[derive(Deserialize)]
        struct Row {
            #[serde(default, deserialize_with = "lenient_date")]
            on: Option<jiff::civil::Date>,
            #[serde(default, deserialize_with = "lenient_timestamp")]
            at: Option<jiff::Timestamp>,
        }
        let row: Row = serde_json::from_str(
            r#"{"on":"2024-01-01","at":"2006-01-02T15:04:05.999999999+07:00"}"#,
        )
        .unwrap();
        assert_eq!(row.on, Some(jiff::civil::date(2024, 1, 1)));
        assert_eq!(
            row.at.unwrap().to_string(),
            "2006-01-02T08:04:05.999999999Z"
        );
        // The spec's own example of the format is not a time.
        let odd: Row = serde_json::from_str(
            r#"{"on":"01.01.2024","at":"2006-01-02T15:04:05.999999999Z07:00"}"#,
        )
        .unwrap();
        assert_eq!((odd.on, odd.at), (None, None));
        let none: Row = serde_json::from_str(r#"{"on":null,"at":5}"#).unwrap();
        assert_eq!((none.on, none.at), (None, None));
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
