//! Identifiers and personal data more than one group of calls uses.

use core::fmt;

use monobank_core::{InvalidRequest, Result, id_type};
use serde::{Deserialize, Deserializer};
#[cfg(feature = "std")]
use url::Url;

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
        if let Some(first) = self.0.chars().next() {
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
        match Url::parse(self.0) {
            // http(s), ws(s) and ftp: scheme, host and port.
            Ok(url) if url.origin().is_tuple() => {
                write!(f, "{}/***", url.origin().ascii_serialization())
            }
            // An app's own scheme (`myapp://`) has an opaque origin (`null`), and its
            // "host" or path can carry anything: the scheme only. Without `//` after
            // the colon the "scheme" may be a user name of a mistyped URL
            // (`ivan:secret@host`), so nothing is shown.
            Ok(url) if has_authority(self.0, url.scheme()) => {
                write!(f, "{}://***", url.scheme())
            }
            _ if self.0.is_empty() => f.write_str("\"\""),
            _ => f.write_str("***"),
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

/// Whether `text` is `scheme://...`: the parser lowercases the scheme, and ASCII case
/// does not change its length.
#[cfg(feature = "std")]
fn has_authority(text: &str, scheme: &str) -> bool {
    text.get(scheme.len()..)
        .is_some_and(|rest| rest.starts_with("://"))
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
        let count = self.value.chars().count();
        if count <= self.head + TAIL + 2 {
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

/// A bank time without an offset (`2024-01-16T16:49:51`, Kyiv time), read leniently:
/// one odd value must not fail a whole answer (a report of hundreds of rows).
///
/// The text is kept as written (no time zone is applied). A value with an offset or
/// `Z` (`...Z`, `...+02:00`) becomes `None` rather than being read as Kyiv time with
/// the offset dropped, and so do an empty string, a non-string and any text that is
/// not a date and time. Offsets are never interpreted.
pub(crate) fn lenient_civil_time<'de, D>(
    deserializer: D,
) -> core::result::Result<Option<jiff::civil::DateTime>, D::Error>
where
    D: Deserializer<'de>,
{
    let Some(serde_json::Value::String(text)) =
        Option::<serde_json::Value>::deserialize(deserializer)?
    else {
        return Ok(None);
    };
    // jiff ignores a numeric offset when it parses a civil time; refuse it here.
    let has_offset = text
        .split_once(['T', 't', ' '])
        .is_some_and(|(_, time)| time.contains(['Z', 'z', '+', '-', '[']));
    if has_offset {
        return Ok(None);
    }
    Ok(text.parse().ok())
}

/// A bank date (`2024-01-15`), read leniently as [`lenient_civil_time`]: anything
/// that is not a plain date becomes `None`.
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

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Deserialize)]
    struct Times {
        #[serde(default, deserialize_with = "lenient_civil_time")]
        at: Option<jiff::civil::DateTime>,
        #[serde(default, deserialize_with = "lenient_date")]
        on: Option<jiff::civil::Date>,
    }

    fn at(json: &str) -> Option<jiff::civil::DateTime> {
        serde_json::from_str::<Times>(&format!(r#"{{"at":{json}}}"#))
            .unwrap()
            .at
    }

    fn on(json: &str) -> Option<jiff::civil::Date> {
        serde_json::from_str::<Times>(&format!(r#"{{"on":{json}}}"#))
            .unwrap()
            .on
    }

    #[test]
    fn civil_times_are_read_leniently() {
        let expected = jiff::civil::date(2024, 1, 16).at(16, 49, 51, 0);
        assert_eq!(at(r#""2024-01-16T16:49:51""#), Some(expected));
        assert_eq!(
            at(r#""2024-01-16T16:49:51.25""#),
            Some(jiff::civil::date(2024, 1, 16).at(16, 49, 51, 250_000_000))
        );
        for odd in [
            r#""2024-01-16T16:49:51Z""#,
            r#""2024-01-16T16:49:51+02:00""#,
            r#""2024-01-16T16:49:51-05:00""#,
            r#""2024-01-16T16:49:51[Europe/Kyiv]""#,
            r#""""#,
            r#""garbage""#,
            r#""2024-13-45T99:00:00""#,
            "1705416591",
            "null",
            "{}",
        ] {
            assert_eq!(at(odd), None, "{odd}");
        }
        assert!(serde_json::from_str::<Times>("{}").unwrap().at.is_none());
    }

    #[test]
    fn dates_are_read_leniently() {
        assert_eq!(on(r#""2024-01-15""#), Some(jiff::civil::date(2024, 1, 15)));
        for odd in [
            r#""2024-01-15T00:00:00""#,
            r#""2024-01-15Z""#,
            r#""""#,
            r#""15.01.2024""#,
            "20240115",
            "null",
        ] {
            assert_eq!(on(odd), None, "{odd}");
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
