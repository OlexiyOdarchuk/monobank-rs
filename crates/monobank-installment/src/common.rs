//! Identifiers and personal data more than one group of calls uses.

use alloc::collections::BTreeMap;
use core::fmt;

use monobank_core::__private::is_probing;
use monobank_core::{
    Answer, ApiRequest, Call, Error, InvalidRequest, Result, StatusCode, decode_json, id_type,
    read_json,
};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer};
use serde_json::value::RawValue;
#[cfg(feature = "std")]
use url::Url;

use crate::money::scalar_text;
use crate::prelude::*;

id_type! {
    /// The bank's id of an order (`order_id`, a UUID), from
    /// [`Client::create_order`](crate::LinkClient::create_order) or, for a QR cart,
    /// [`Client::create_qr_cart`](crate::LinkClient::create_qr_cart). Callbacks carry it too.
    #[doc(alias = "order_id")]
    pub struct OrderId;
}

id_type! {
    /// Your own id of an order (`store_order_id`): 1 to 64 characters for
    /// [`Client::create_order`](crate::LinkClient::create_order), a UUID for a QR cart.
    ///
    /// It makes creating an order safe to repeat: the bank answers a second request
    /// with the same id with the order it already has.
    #[doc(alias = "store_order_id")]
    pub struct StoreOrderId;
}

id_type! {
    /// Your own id of a return (`store_return_id`).
    #[doc(alias = "store_return_id")]
    pub struct StoreReturnId;
}

id_type! {
    /// The id of one of your store's QR codes (`qr_id`), as the bank issued it.
    #[doc(alias = "qr_id")]
    pub struct QrId;
}

id_type! {
    #[no_debug]
    /// A phone number in international form (`client_phone`, `phone`,
    /// `seller_phone`): `+380501234567`.
    ///
    /// Personal data: `Debug` prints `Phone(***)`; `Display` and
    /// [`as_str`](Self::as_str) give the number. The calls that send it
    /// check its form first: `+` and then digits only, at most 15 (E.164).
    #[doc(alias = "client_phone")]
    #[doc(alias = "phone")]
    pub struct Phone;
}

impl fmt::Debug for Phone {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Phone(***)")
    }
}

impl Phone {
    /// Checks the form the bank accepts: `+`, then 1 to 15 digits.
    pub(crate) fn check(&self, what: &'static str) -> Result<()> {
        let digits = self.0.strip_prefix('+').unwrap_or_default();
        if digits.is_empty() || digits.len() > 15 || !digits.bytes().all(|b| b.is_ascii_digit()) {
            return Err(InvalidRequest::new(what).into());
        }
        Ok(())
    }
}

id_type! {
    #[no_debug]
    /// An IBAN (`iban`): the buyer's account, personal data. `Debug` prints the country
    /// and the last four characters (`Iban(UA***4321)`); `Display` and
    /// [`as_str`](Self::as_str) give the number.
    #[doc(alias = "iban")]
    pub struct Iban;
}

impl fmt::Debug for Iban {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Iban({:?})", Ends::new(&self.0, 2))
    }
}

id_type! {
    #[no_debug]
    /// A masked card number as the bank writes it (`maskedCard`:
    /// `5375 41** **** 1234`). `Debug` prints only the last four digits; `Display`
    /// and [`as_str`](Self::as_str) give the mask.
    #[doc(alias = "maskedCard")]
    pub struct MaskedCard;
}

impl fmt::Debug for MaskedCard {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "MaskedCard({:?})", Ends::new(&self.0, 0))
    }
}

/// Refuses a blank id before anything is sent: in a JSON body the bank would answer
/// with a vague 400.
pub(crate) fn require_id(value: &str, what: &'static str) -> Result<()> {
    if value.trim().is_empty() {
        Err(InvalidRequest::new(what).into())
    } else {
        Ok(())
    }
}

/// Refuses a `result_callback` before anything is sent, by the rule of the other URLs the
/// bank calls: `https`, plain `http` only to this machine (for local tests), a host, and
/// nothing a parser would read another way than it is written, as the bank gets the text.
/// `allow_insecure` lifts the rule about `https` only. The errors do not hold the URL.
///
/// Without `std` there is no URL parser (url does not build for every chip): only a plain
/// ASCII host and a possible port pass, and the bank checks the rest.
pub(crate) fn check_callback_url(url: &str, allow_insecure: bool) -> Result<()> {
    const WHAT: &str = "the result callback URL (result_callback)";
    #[cfg(feature = "std")]
    use monobank_core::ensure_url_as_written as ensure;
    #[cfg(not(feature = "std"))]
    use monobank_core::ensure_url_text_as_written as ensure;

    ensure(url, WHAT)?;
    let invalid = || InvalidRequest::new(format!("{WHAT} is not a valid absolute URL"));
    // After `ensure` the parser reads the scheme and the host as the text has them.
    #[cfg(feature = "std")]
    Url::parse(url).map_err(|_| invalid())?;
    let (scheme, rest) = url.split_once("://").ok_or_else(invalid)?;
    let authority = rest.split(['/', '?']).next().unwrap_or_default();
    let (host, port) = match authority.split_once(']') {
        Some((v6, port)) => (v6.trim_start_matches('['), port),
        None => authority.split_at(authority.find(':').unwrap_or(authority.len())),
    };
    // The parser refuses such a port too; without `std` this is the only check of it.
    let odd_port = match port.strip_prefix(':') {
        Some(digits) => !digits.is_empty() && digits.parse::<u16>().is_err(),
        None => !port.is_empty(),
    };
    if host.is_empty() || odd_port || (cfg!(not(feature = "std")) && !authority.is_ascii()) {
        return Err(invalid().into());
    }
    if scheme.eq_ignore_ascii_case("https") {
        return Ok(());
    }
    if !scheme.eq_ignore_ascii_case("http") {
        return Err(InvalidRequest::new(format!("{WHAT} must be https")).into());
    }
    if allow_insecure || monobank_core::is_this_machine(host) {
        return Ok(());
    }
    Err(InvalidRequest::new(format!(
        "{WHAT} is plain http to another machine: the callbacks would travel unencrypted \
         (use https, or allow it for development: allow_insecure_result_callback(true))"
    ))
    .into())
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

/// A name as its first letter and `***`.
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

/// An optional name as [`Initial`].
pub(crate) fn initial_opt(value: Option<&String>) -> Option<Initial<'_>> {
    value.map(|v| Initial(v))
}

/// A URL as its origin and `/***`: the path or query of a callback URL may carry an
/// order number or a secret. A scheme with no origin of its own (`myshop://`) shows
/// only the scheme, as `myshop://***`.
pub(crate) struct UrlOrigin<'a>(pub(crate) &'a str);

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

/// Without `std` there is no URL parser (url does not build for every chip), so
/// nothing of the URL is shown.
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

/// A list the bank may send as `null`: read as empty.
pub(crate) fn null_as_default<'de, D, T>(deserializer: D) -> core::result::Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Default + Deserialize<'de>,
{
    Ok(Option::<T>::deserialize(deserializer)?.unwrap_or_default())
}

/// A date or a time of an answer: read, or the text the bank sent when this SDK cannot
/// read it (another form, an offset or `Z` on a time), so that one odd value neither
/// fails a whole answer (a report of hundreds of rows) nor is lost. A missing value,
/// `null` and a blank string are no value at all.
///
/// Written back (`Serialize`) as the text that was not read, or in the bank's form.
///
/// ```
/// use monobank_installment::{BankTime, Date};
///
/// fn day(value: &BankTime<Date>) -> String {
///     match value {
///         BankTime::Read(date) => date.to_string(),
///         other => format!("as sent: {}", other.unread().unwrap_or_default()),
///     }
/// }
/// ```
#[derive(Clone, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum BankTime<T> {
    /// The value, as the bank wrote it: no time zone is applied.
    Read(T),
    /// The text of a value that could not be read (of a number or an object, its JSON).
    Unread(String),
}

impl<T: fmt::Debug> fmt::Debug for BankTime<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Read(value) => f.debug_tuple("Read").field(value).finish(),
            Self::Unread(text) => {
                // The JSON of an object, a list or a number may hold anything.
                let not_a_string = serde_json::from_str::<serde_json::Value>(text)
                    .is_ok_and(|value| !value.is_string());
                let mut tuple = f.debug_tuple("Unread");
                if not_a_string {
                    tuple.field(&Redacted)
                } else {
                    tuple.field(text)
                }
                .finish()
            }
        }
    }
}

impl<T: Copy> BankTime<T> {
    /// The value, if it was read.
    #[must_use]
    pub fn get(&self) -> Option<T> {
        match self {
            Self::Read(value) => Some(*value),
            Self::Unread(_) => None,
        }
    }

    /// The text of a value that could not be read.
    #[must_use]
    pub fn unread(&self) -> Option<&str> {
        match self {
            Self::Read(_) => None,
            Self::Unread(text) => Some(text),
        }
    }
}

impl<T: fmt::Display> serde::Serialize for BankTime<T> {
    fn serialize<S: serde::Serializer>(
        &self,
        serializer: S,
    ) -> core::result::Result<S::Ok, S::Error> {
        match self {
            Self::Read(value) => serializer.collect_str(value),
            Self::Unread(text) => serializer.serialize_str(text),
        }
    }
}

/// Reads a [`BankTime`] with `parse`.
fn lenient<'de, D, T>(
    deserializer: D,
    parse: impl FnOnce(&str) -> Option<T>,
) -> core::result::Result<Option<BankTime<T>>, D::Error>
where
    D: Deserializer<'de>,
{
    let text = match Option::<serde_json::Value>::deserialize(deserializer)? {
        None => return Ok(None),
        Some(serde_json::Value::String(text)) if text.trim().is_empty() => return Ok(None),
        Some(serde_json::Value::String(text)) => text,
        Some(other) => return Ok(Some(BankTime::Unread(other.to_string()))),
    };
    Ok(Some(match parse(&text) {
        Some(value) => BankTime::Read(value),
        None => BankTime::Unread(text),
    }))
}

/// A bank time without an offset (`2024-01-16T16:49:51`, Kyiv time). A value with an
/// offset or `Z` (`...Z`, `...+02:00`) is kept as text rather than being read as Kyiv
/// time with the offset dropped: offsets are never interpreted.
pub(crate) fn lenient_civil_time<'de, D>(
    deserializer: D,
) -> core::result::Result<Option<BankTime<jiff::civil::DateTime>>, D::Error>
where
    D: Deserializer<'de>,
{
    lenient(deserializer, |text| {
        // jiff ignores a numeric offset when it parses a civil time; refuse it here.
        let has_offset = text
            .split_once(['T', 't', ' '])
            .is_some_and(|(_, time)| time.contains(['Z', 'z', '+', '-', '[']));
        (!has_offset).then(|| text.parse().ok()).flatten()
    })
}

/// A bank date (`2024-01-15`), as [`lenient_civil_time`]: anything that is not a plain
/// date is kept as text.
pub(crate) fn lenient_date<'de, D>(
    deserializer: D,
) -> core::result::Result<Option<BankTime<jiff::civil::Date>>, D::Error>
where
    D: Deserializer<'de>,
{
    lenient(deserializer, |text| {
        (text.len() == 10).then(|| text.parse().ok()).flatten()
    })
}

/// A field of an answer that is neither money nor an id, or `None` for one that is missing,
/// `null` or cannot be read, so that one odd field does not lose a report. A number may
/// come in a string.
pub(crate) fn lenient_number<'de, D, T>(
    deserializer: D,
) -> core::result::Result<Option<T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de> + core::str::FromStr,
{
    if is_probing() {
        return Option::<T>::deserialize(deserializer);
    }
    Ok(scalar(deserializer)?.and_then(|text| text.trim().parse().ok()))
}

/// [`lenient_number`] for a text (an invoice's number): a JSON number is kept as its
/// digits, all of them.
pub(crate) fn lenient_text<'de, D>(
    deserializer: D,
) -> core::result::Result<Option<String>, D::Error>
where
    D: Deserializer<'de>,
{
    if is_probing() {
        return Option::<String>::deserialize(deserializer);
    }
    scalar(deserializer)
}

/// The text of a JSON string or number, `None` for anything else.
fn scalar<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> core::result::Result<Option<String>, D::Error> {
    let raw = Option::<Box<RawValue>>::deserialize(deserializer)?;
    Ok(raw
        .filter(|raw| {
            raw.get()
                .starts_with(|c: char| c == '"' || c == '-' || c.is_ascii_digit())
        })
        .and_then(|raw| scalar_text(&raw).ok()))
}

/// A text a callback or an answer can do without: `None` for one that is missing or no text,
/// so that it does not cost the state it stands beside.
pub(crate) fn only_text<'de, D, T>(deserializer: D) -> core::result::Result<Option<T>, D::Error>
where
    D: Deserializer<'de>,
    T: DeserializeOwned,
{
    if is_probing() {
        return Option::<T>::deserialize(deserializer);
    }
    let value = Option::<serde_json::Value>::deserialize(deserializer)?;
    Ok(value
        .filter(serde_json::Value::is_string)
        .and_then(|text| T::deserialize(text).ok()))
}

/// A call whose answer `T` has rows of money, each an `R`, in the list `field`: the decode
/// error of a row that cannot be read names its number.
pub(crate) fn with_rows<T, R>(request: ApiRequest, field: &'static str) -> Call<T>
where
    T: DeserializeOwned + 'static,
    R: DeserializeOwned,
{
    let (method, route) = (*request.method(), request.route());
    Call::new(request, move |answer: &Answer<'_>| {
        decode_json::<T>(method, route, answer).map_err(|error| match error {
            Error::Decode(error) => Error::Decode(match odd_row::<R>(field, answer.body()) {
                Some(number) => error.with_item(number),
                None => error,
            }),
            other => other,
        })
    })
    .with_model_on::<T>(StatusCode::OK)
}

/// The number, from 1, of the first row of the list `field` that is no `R`.
fn odd_row<R: DeserializeOwned>(field: &str, body: &[u8]) -> Option<usize> {
    let mut answer: BTreeMap<String, Box<RawValue>> = read_json(body).ok()?;
    let rows: Vec<Box<RawValue>> = serde_json::from_str(answer.remove(field)?.get()).ok()?;
    let odd = rows
        .iter()
        .position(|row| read_json::<R>(row.get().as_bytes()).is_err())?;
    Some(odd + 1)
}

/// An id or a state of an answer, which is no use empty or blank: a decode error then,
/// as for a missing one.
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

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Deserialize)]
    struct Times {
        #[serde(default, deserialize_with = "lenient_civil_time")]
        at: Option<BankTime<jiff::civil::DateTime>>,
        #[serde(default, deserialize_with = "lenient_date")]
        on: Option<BankTime<jiff::civil::Date>>,
    }

    fn at(json: &str) -> Option<BankTime<jiff::civil::DateTime>> {
        serde_json::from_str::<Times>(&format!(r#"{{"at":{json}}}"#))
            .unwrap()
            .at
    }

    fn on(json: &str) -> Option<BankTime<jiff::civil::Date>> {
        serde_json::from_str::<Times>(&format!(r#"{{"on":{json}}}"#))
            .unwrap()
            .on
    }

    /// What `json` (a string, or any other value) is kept as when it cannot be read.
    fn kept<T>(json: &str) -> Option<BankTime<T>> {
        Some(BankTime::Unread(json.trim_matches('"').to_owned()))
    }

    #[test]
    fn civil_times_are_read_leniently() {
        let expected = jiff::civil::date(2024, 1, 16).at(16, 49, 51, 0);
        assert_eq!(
            at(r#""2024-01-16T16:49:51""#),
            Some(BankTime::Read(expected))
        );
        assert_eq!(
            at(r#""2024-01-16T16:49:51.25""#),
            Some(BankTime::Read(jiff::civil::date(2024, 1, 16).at(
                16,
                49,
                51,
                250_000_000
            )))
        );
        for odd in [
            r#""2024-01-16T16:49:51Z""#,
            r#""2024-01-16T16:49:51+02:00""#,
            r#""2024-01-16T16:49:51-05:00""#,
            r#""2024-01-16T16:49:51[Europe/Kyiv]""#,
            r#""garbage""#,
            r#""2024-13-45T99:00:00""#,
            "1705416591",
            "{}",
        ] {
            assert_eq!(at(odd), kept(odd), "{odd}");
        }
        for none in [r#""""#, r#""  ""#, "null"] {
            assert_eq!(at(none), None, "{none}");
        }
        assert!(serde_json::from_str::<Times>("{}").unwrap().at.is_none());
    }

    #[test]
    fn dates_are_read_leniently() {
        assert_eq!(
            on(r#""2024-01-15""#),
            Some(BankTime::Read(jiff::civil::date(2024, 1, 15)))
        );
        for odd in [
            r#""2024-01-15T00:00:00""#,
            r#""2024-01-15Z""#,
            r#""15.01.2024""#,
            "20240115",
        ] {
            assert_eq!(on(odd), kept(odd), "{odd}");
        }
        for none in [r#""""#, "null"] {
            assert_eq!(on(none), None, "{none}");
        }
    }

    #[test]
    fn phone_form() {
        for good in ["+380501234567", "+1", "+123456789012345"] {
            assert!(Phone::new(good).check("x").is_ok(), "{good}");
        }
        for bad in [
            "",
            "+",
            "380501234567",
            "+38 050",
            "+38050123456a",
            "++380",
            "+1234567890123456",
        ] {
            assert!(Phone::new(bad).check("x").is_err(), "{bad}");
        }
    }

    #[test]
    fn debug_masks_personal_data() {
        assert_eq!(format!("{:?}", Phone::new("+380501234567")), "Phone(***)");
        assert_eq!(format!("{:?}", Phone::new("+38050")), "Phone(***)");
        assert_eq!(
            format!("{:?}", Iban::new("UA213223130000026007233566001")),
            "Iban(UA***6001)"
        );
        assert_eq!(
            format!("{:?}", MaskedCard::new("5375 41** **** 1234")),
            "MaskedCard(***1234)"
        );
        assert_eq!(format!("{:?}", MaskedCard::new("1234")), "MaskedCard(***)");
        assert_eq!(format!("{:?}", Initial("Олександр")), "О***");
        assert_eq!(format!("{:?}", redact_opt(Some(&1))), "Some(***)");
        assert!(require_id(" ", "x").is_err());
        assert!(require_id("a", "x").is_ok());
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
