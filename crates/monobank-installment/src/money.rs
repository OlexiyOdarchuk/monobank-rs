//! Amounts as the installment API writes them: hryvnias as JSON decimals (`2499.99`),
//! read from the number's text, never through `f64`.

use core::fmt;
use core::str::FromStr;

use monobank_types::{Currency, Money};
use serde::de::Error as _;
use serde::ser::Error as _;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::value::RawValue;

use crate::prelude::*;

/// The most a decimal exponent may move the point. Far past any amount that fits
/// `i64` kopecks; it bounds the work a hostile `1e999999999` could ask for.
const MAX_EXPONENT: i64 = 40;

/// Why an amount from the bank could not be read. Never quotes the value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AmountError {
    /// Not a decimal number (`"abc"`, `"1."`, `".5"`, `"1,5"`, an empty string).
    Invalid,
    /// A non-zero digit after the kopecks (`2.505`): it would be lost.
    TooManyDecimals,
    /// Past `i64` kopecks.
    Overflow,
}

impl fmt::Display for AmountError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Invalid => "the amount is not a decimal number",
            Self::TooManyDecimals => "the amount has a non-zero digit after the kopecks",
            Self::Overflow => "the amount is too large",
        })
    }
}

/// A decimal number split into its parts, checked against the JSON number grammar
/// (`-?(0|[1-9][0-9]*)(\.[0-9]+)?([eE][+-]?[0-9]+)?`), with leading zeros also
/// allowed when it came in a string.
struct Decimal<'a> {
    negative: bool,
    whole: &'a str,
    fraction: &'a str,
    exponent: i64,
}

impl<'a> Decimal<'a> {
    fn parse(text: &'a str) -> Result<Self, AmountError> {
        let (negative, rest) = match text.strip_prefix('-') {
            Some(rest) => (true, rest),
            None => (false, text),
        };
        let (number, exponent) = match rest.find(['e', 'E']) {
            Some(at) => {
                let (number, exp) = rest.split_at(at);
                (number, parse_exponent(exp.get(1..).unwrap_or_default())?)
            }
            None => (rest, 0),
        };
        let (whole, fraction) = match number.split_once('.') {
            Some((whole, fraction)) => {
                if fraction.is_empty() {
                    return Err(AmountError::Invalid);
                }
                (whole, fraction)
            }
            None => (number, ""),
        };
        let digits = |s: &str| s.bytes().all(|b| b.is_ascii_digit());
        if whole.is_empty() || !digits(whole) || !digits(fraction) {
            return Err(AmountError::Invalid);
        }
        Ok(Self {
            negative,
            whole,
            fraction,
            exponent,
        })
    }

    /// The value in units of `10^-scale`: kopecks for `scale` 2. A non-zero digit
    /// below that unit is an error, not rounded away.
    fn scaled(&self, scale: i64) -> Result<i64, AmountError> {
        // Every digit, whole part first; the point sits `fraction.len()` from the end.
        // Moving it by `exponent + scale` gives the integer, padded with zeros or with
        // digits cut off at the end (which must then be zeros).
        let fraction_len = i64::try_from(self.fraction.len()).map_err(|_| AmountError::Invalid)?;
        let shift = self
            .exponent
            .checked_add(scale)
            .and_then(|s| s.checked_sub(fraction_len))
            .ok_or(AmountError::Overflow)?;
        let all = self.whole.bytes().chain(self.fraction.bytes());
        let total = self.whole.len() + self.fraction.len();
        let (keep, pad) = if shift >= 0 {
            (
                total,
                usize::try_from(shift).map_err(|_| AmountError::Overflow)?,
            )
        } else {
            let cut = usize::try_from(shift.unsigned_abs()).map_err(|_| AmountError::Overflow)?;
            if all
                .clone()
                .skip(total.saturating_sub(cut))
                .any(|b| b != b'0')
            {
                return Err(AmountError::TooManyDecimals);
            }
            (total.saturating_sub(cut), 0)
        };
        let mut value: i64 = 0;
        for byte in all.take(keep).chain(core::iter::repeat_n(b'0', pad)) {
            let digit = i64::from(byte.wrapping_sub(b'0'));
            let shifted = value.checked_mul(10).ok_or(AmountError::Overflow)?;
            // Built with the sign applied, so `i64::MIN` kopecks still reads.
            value = if self.negative {
                shifted.checked_sub(digit)
            } else {
                shifted.checked_add(digit)
            }
            .ok_or(AmountError::Overflow)?;
        }
        Ok(value)
    }
}

fn parse_exponent(text: &str) -> Result<i64, AmountError> {
    let (negative, digits) = match text.as_bytes().first() {
        Some(b'-') => (true, text.get(1..).unwrap_or_default()),
        Some(b'+') => (false, text.get(1..).unwrap_or_default()),
        _ => (false, text),
    };
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return Err(AmountError::Invalid);
    }
    let trimmed = digits.trim_start_matches('0');
    // A long exponent is no amount; refuse it before it can cost anything.
    let value: i64 = if trimmed.is_empty() {
        0
    } else if trimmed.len() > 4 {
        return Err(AmountError::Overflow);
    } else {
        trimmed.parse().map_err(|_| AmountError::Invalid)?
    };
    if value > MAX_EXPONENT {
        return Err(AmountError::Overflow);
    }
    Ok(if negative { -value } else { value })
}

/// The text of a JSON number or the contents of a JSON string, as the bank sent it.
pub(crate) fn scalar_text(raw: &RawValue) -> Result<String, serde_json::Error> {
    let text = raw.get();
    if text.starts_with('"') {
        serde_json::from_str::<String>(text)
    } else {
        Ok(text.to_owned())
    }
}

/// Reads hryvnias (`"2499.99"`, `2499.99`, `25e2`) into kopecks, exactly.
pub(crate) fn parse_hryvnias(text: &str) -> Result<Money, AmountError> {
    Decimal::parse(text)?
        .scaled(2)
        .map(|kopecks| Money::new(kopecks, Currency::UAH))
}

/// Kopecks as hryvnias with two decimals: `2499.99`, `0.10`, `-0.05`.
pub(crate) fn format_hryvnias(kopecks: i64) -> String {
    let sign = if kopecks < 0 { "-" } else { "" };
    let magnitude = kopecks.unsigned_abs();
    format!("{sign}{}.{:02}", magnitude / 100, magnitude % 100)
}

/// `#[serde(with = "uah")]`: a [`Money`] in hryvnias as a JSON decimal number.
///
/// Writes `2499.99` (always two decimals), reads a number or a numeric string from
/// its text. Exact only with `serde_json` and JSON text, which is what the SDK uses.
/// Reading from a `serde_json::Value` or another format refuses the field. Writing
/// through `serde_json::to_value` does not fail, but the number goes through `f64`
/// there: exact below about 10^13 hryvnias, rounded past that.
pub(crate) mod uah {
    use serde::ser::Error as _;

    use super::{
        Currency, Deserialize, Deserializer, Money, RawValue, Serialize, Serializer,
        format_hryvnias, parse_hryvnias, scalar_text,
    };
    use crate::prelude::*;

    pub(crate) fn serialize<S: Serializer>(
        money: &Money,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        if money.currency() != Currency::UAH {
            return Err(S::Error::custom(
                "installment amounts are in hryvnias (UAH)",
            ));
        }
        RawValue::from_string(format_hryvnias(money.minor()))
            .map_err(S::Error::custom)?
            .serialize(serializer)
    }

    pub(crate) fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Money, D::Error> {
        let raw = Box::<RawValue>::deserialize(deserializer)?;
        let text = scalar_text(&raw).map_err(serde::de::Error::custom)?;
        parse_hryvnias(&text).map_err(serde::de::Error::custom)
    }
}

/// `#[serde(default, with = "uah_option")]`: an optional [`uah`] amount; `null` or a
/// missing field is `None`.
pub(crate) mod uah_option {
    use super::{
        Deserialize, Deserializer, Money, RawValue, Serializer, parse_hryvnias, scalar_text,
    };
    use crate::prelude::*;

    #[allow(
        clippy::ref_option,
        reason = "serde's `with` passes the field by reference"
    )]
    pub(crate) fn serialize<S: Serializer>(
        money: &Option<Money>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        match money {
            Some(money) => super::uah::serialize(money, serializer),
            None => serializer.serialize_none(),
        }
    }

    pub(crate) fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Option<Money>, D::Error> {
        let Some(raw) = Option::<Box<RawValue>>::deserialize(deserializer)? else {
            return Ok(None);
        };
        let text = scalar_text(&raw).map_err(serde::de::Error::custom)?;
        parse_hryvnias(&text)
            .map(Some)
            .map_err(serde::de::Error::custom)
    }
}

/// A percent as the bank wrote it (`commission_percent`: `2.5`), kept exact: the
/// digits of the number, not an `f64`.
///
/// Read it with [`as_str`](Self::as_str) or `Display`; parse it with your decimal type
/// if you compute with it. `Deserialize` takes a JSON number or a numeric string from
/// JSON text; `Serialize` writes the number back.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct Percent(String);

impl Percent {
    /// The number as the bank wrote it: `2.5`.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Percent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Percent({})", self.0)
    }
}

impl fmt::Display for Percent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// The text is not a decimal number.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct ParsePercentError;

impl fmt::Display for ParsePercentError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("not a decimal number")
    }
}

impl core::error::Error for ParsePercentError {}

impl FromStr for Percent {
    type Err = ParsePercentError;

    /// A decimal number in JSON form: `2.5`, `10`, `-0.5`, `25e-1`; not `007.5` or
    /// `+5`, which JSON does not allow and so could not be written back.
    fn from_str(text: &str) -> Result<Self, Self::Err> {
        Decimal::parse(text).map_err(|_| ParsePercentError)?;
        serde_json::from_str::<serde_json::Number>(text).map_err(|_| ParsePercentError)?;
        Ok(Self(text.to_owned()))
    }
}

impl Serialize for Percent {
    fn serialize<Ser: Serializer>(&self, serializer: Ser) -> Result<Ser::Ok, Ser::Error> {
        RawValue::from_string(self.0.clone())
            .map_err(Ser::Error::custom)?
            .serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for Percent {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = Box::<RawValue>::deserialize(deserializer)?;
        let text = scalar_text(&raw).map_err(D::Error::custom)?;
        text.parse()
            .map_err(|_| D::Error::custom("the percent is not a decimal number"))
    }
}

/// An amount of the guarantee letter: the text exactly as the bank sent it, which its
/// signature covers, and the [`Money`] it stands for.
///
/// The bank signs the letter's values "as they came in the answer" (`3500.00` stays
/// `3500.00`, not `3500`), so [`GuaranteeLetter::signed_string`] uses
/// [`as_received`](Self::as_received); compute with [`money`](Self::money).
///
/// [`GuaranteeLetter::signed_string`]: crate::guarantee::GuaranteeLetter::signed_string
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LetterAmount {
    text: String,
    money: Option<Money>,
}

impl LetterAmount {
    /// The amount as the bank wrote it: the number's text, or the contents of a
    /// string (`"3500.00"` gives `3500.00`).
    #[must_use]
    pub fn as_received(&self) -> &str {
        &self.text
    }

    /// The amount in hryvnias, or `None` if the text is not an exact amount of
    /// hryvnias (empty, `3500.005`, `3 500,00`): the text is still kept for the
    /// signature.
    #[must_use]
    pub fn money(&self) -> Option<Money> {
        self.money
    }
}

impl Serialize for LetterAmount {
    /// Writes the text back as a JSON string, so it reads back the same.
    fn serialize<Ser: Serializer>(&self, serializer: Ser) -> Result<Ser::Ok, Ser::Error> {
        serializer.serialize_str(&self.text)
    }
}

impl<'de> Deserialize<'de> for LetterAmount {
    /// A JSON number or string. Text that is not an exact amount of hryvnias has no
    /// [`money`](Self::money) but is kept, so one odd amount does not fail the letter
    /// and the signed string stays as the bank made it. Other JSON (`true`, objects)
    /// is an error.
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = Box::<RawValue>::deserialize(deserializer)?;
        if !raw
            .get()
            .starts_with(['"', '-', '0', '1', '2', '3', '4', '5', '6', '7', '8', '9'])
        {
            return Err(D::Error::custom("an amount must be a number or a string"));
        }
        let text = scalar_text(&raw).map_err(D::Error::custom)?;
        let money = parse_hryvnias(&text).ok();
        Ok(Self { text, money })
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    #[derive(Debug, PartialEq, Serialize, Deserialize)]
    struct Wire {
        #[serde(with = "uah")]
        sum: Money,
        #[serde(default, with = "uah_option", skip_serializing_if = "Option::is_none")]
        nds: Option<Money>,
    }

    fn uah(kopecks: i64) -> Money {
        Money::new(kopecks, Currency::UAH)
    }

    fn read(json: &str) -> Result<Money, serde_json::Error> {
        serde_json::from_str::<Wire>(&format!(r#"{{"sum":{json}}}"#)).map(|w| w.sum)
    }

    #[test]
    fn writes_two_decimals() {
        for (kopecks, text) in [
            (249_999, "2499.99"),
            (10, "0.10"),
            (0, "0.00"),
            (-5, "-0.05"),
            (150_000, "1500.00"),
            (i64::MIN, "-92233720368547758.08"),
            (i64::MAX, "92233720368547758.07"),
        ] {
            let json = serde_json::to_string(&Wire {
                sum: uah(kopecks),
                nds: None,
            })
            .unwrap();
            assert_eq!(json, format!(r#"{{"sum":{text}}}"#));
        }
    }

    #[test]
    fn reads_the_digits_exactly() {
        for (json, kopecks) in [
            ("2499.99", 249_999),
            ("0.10", 10),
            ("0.1", 10),
            ("1500", 150_000),
            ("1500.00", 150_000),
            ("1.500", 150),
            ("\"2499.99\"", 249_999),
            ("\"007.5\"", 750),
            ("-0.05", -5),
            ("2.5e3", 250_000),
            ("25E-1", 250),
            ("1234.5e-1", 12_345),
            ("92233720368547758.07", i64::MAX),
            ("-92233720368547758.08", i64::MIN),
            // Exactly where f64 would round: 2^53 + 1 kopecks.
            ("90071992547409.93", 9_007_199_254_740_993),
        ] {
            assert_eq!(read(json).unwrap(), uah(kopecks), "{json}");
        }
    }

    #[test]
    fn refuses_what_is_not_an_amount() {
        // Each of these Go read as some amount (installment/money.go:141).
        for json in [
            "\"1.00x\"",
            "\"1.001abc\"",
            "\"-+5\"",
            "\"1.\"",
            "\".5\"",
            "\"1.-5\"",
            "\"1.+5\"",
            "\"\"",
            "\"1,5\"",
            "\" 1\"",
            "1.005",
            "2.505",
            "92233720368547758.08",
            "99999999999999999",
            "1e41",
            "1e99999999999",
            "true",
            "null",
            "{}",
        ] {
            assert!(read(json).is_err(), "{json}");
        }
    }

    #[test]
    fn optional_amounts() {
        let w: Wire = serde_json::from_str(r#"{"sum":1,"nds":null}"#).unwrap();
        assert_eq!(w.nds, None);
        let w: Wire = serde_json::from_str(r#"{"sum":1}"#).unwrap();
        assert_eq!(w.nds, None);
        let w: Wire = serde_json::from_str(r#"{"sum":1,"nds":416.67}"#).unwrap();
        assert_eq!(w.nds, Some(uah(41_667)));
        let json = serde_json::to_string(&w).unwrap();
        assert_eq!(json, r#"{"sum":1.00,"nds":416.67}"#);
    }

    #[test]
    fn refuses_to_write_another_currency() {
        let wire = Wire {
            sum: Money::new(100, Currency::USD),
            nds: None,
        };
        assert!(serde_json::to_string(&wire).is_err());
    }

    #[test]
    fn percents_stay_as_written() {
        let p: Percent = serde_json::from_str("2.50").unwrap();
        assert_eq!(p.as_str(), "2.50");
        assert_eq!(serde_json::to_string(&p).unwrap(), "2.50");
        let p: Percent = serde_json::from_str("\"2.5\"").unwrap();
        assert_eq!(p.to_string(), "2.5");
        assert_eq!(format!("{p:?}"), "Percent(2.5)");
        assert!(serde_json::from_str::<Percent>("\"x\"").is_err());
        assert!("1.".parse::<Percent>().is_err());
        assert!("25e-1".parse::<Percent>().is_ok());
        assert!("0.5".parse::<Percent>().is_ok());
        for bad in ["007.5", "+5", "05", " 2.5", ""] {
            assert!(bad.parse::<Percent>().is_err(), "{bad}");
        }
        assert!(serde_json::from_str::<Percent>("\"007.5\"").is_err());
    }

    #[test]
    fn letter_amounts_keep_their_text() {
        let a: LetterAmount = serde_json::from_str("3500.00").unwrap();
        assert_eq!(a.as_received(), "3500.00");
        assert_eq!(a.money(), Some(uah(350_000)));
        let a: LetterAmount = serde_json::from_str("\"0.00\"").unwrap();
        assert_eq!(a.as_received(), "0.00");
        assert_eq!(a.money(), Some(uah(0)));
        let a: LetterAmount = serde_json::from_str("\"\"").unwrap();
        assert_eq!((a.as_received(), a.money()), ("", None));
        // Odd text keeps the letter readable and the signed string intact.
        for odd in ["\"abc\"", "\"3 500,00\"", "3500.005"] {
            let a: LetterAmount = serde_json::from_str(odd).unwrap();
            assert_eq!(a.money(), None, "{odd}");
        }
        let a: LetterAmount = serde_json::from_str("\"3 500,00\"").unwrap();
        assert_eq!(a.as_received(), "3 500,00");
        assert!(serde_json::from_str::<LetterAmount>("true").is_err());
        assert!(serde_json::from_str::<LetterAmount>("{}").is_err());
        let a: LetterAmount = serde_json::from_str("\"\"").unwrap();
        let back: LetterAmount = serde_json::from_str(&serde_json::to_string(&a).unwrap()).unwrap();
        assert_eq!(back, a);
    }

    proptest! {
        #[test]
        fn every_kopeck_value_round_trips(kopecks in any::<i64>()) {
            let wire = Wire { sum: uah(kopecks), nds: Some(uah(kopecks)) };
            let json = serde_json::to_string(&wire).unwrap();
            let back: Wire = serde_json::from_str(&json).unwrap();
            prop_assert_eq!(back, wire);
        }

        #[test]
        fn written_text_is_hryvnias_and_two_digits(kopecks in any::<i64>()) {
            let text = format_hryvnias(kopecks);
            let (whole, fraction) = text.trim_start_matches('-').split_once('.').unwrap();
            prop_assert_eq!(fraction.len(), 2);
            let digits: i128 = format!("{whole}{fraction}").parse().unwrap();
            let expected = i128::from(kopecks).abs();
            prop_assert_eq!(digits, expected);
        }

        #[test]
        fn any_two_decimal_text_reads_as_its_digits(
            whole in 0u64..100_000_000_000_000,
            fraction in 0u8..100,
        ) {
            let text = format!("{whole}.{fraction:02}");
            let kopecks = i64::try_from(whole).unwrap() * 100 + i64::from(fraction);
            prop_assert_eq!(read(&text).unwrap(), uah(kopecks));
            prop_assert_eq!(read(&format!("\"{text}\"")).unwrap(), uah(kopecks));
        }

        #[test]
        fn exponent_forms_agree(kopecks in -1_000_000_000_000i64..1_000_000_000_000, exp in 0i64..6) {
            // kopecks * 10^-2 written as mantissa e exponent.
            let mantissa = format_hryvnias(kopecks);
            let shifted = format!("{}e{exp}", mantissa);
            let expected = kopecks.checked_mul(10i64.pow(u32::try_from(exp).unwrap()));
            match expected {
                Some(k) => prop_assert_eq!(read(&shifted).unwrap(), uah(k)),
                None => prop_assert!(read(&shifted).is_err()),
            }
        }

        #[test]
        fn matches_an_i128_reference(
            negative in any::<bool>(),
            whole in "[0-9]{1,20}",
            fraction in proptest::option::of("[0-9]{1,6}"),
            exp in proptest::option::of(-12i64..=12),
        ) {
            let mut text = String::from(if negative { "-" } else { "" });
            text.push_str(&whole);
            let fraction = fraction.unwrap_or_default();
            if !fraction.is_empty() {
                text.push('.');
                text.push_str(&fraction);
            }
            if let Some(exp) = exp {
                text.push('e');
                text.push_str(&exp.to_string());
            }
            // The digits as one integer, and where the kopeck point sits from its end.
            let digits: i128 = format!("{whole}{fraction}").parse().unwrap();
            let shift = exp.unwrap_or(0) + 2 - i64::try_from(fraction.len()).unwrap();
            let pow = |n: i64| 10i128.checked_pow(u32::try_from(n).unwrap());
            let expected = if shift >= 0 {
                pow(shift).and_then(|p| digits.checked_mul(p))
            } else {
                let p = pow(-shift).unwrap();
                (digits % p == 0).then(|| digits / p)
            }
            .map(|k| if negative { -k } else { k })
            .and_then(|k| i64::try_from(k).ok());
            match expected {
                Some(k) => prop_assert_eq!(parse_hryvnias(&text).unwrap(), uah(k), "{}", text),
                None => prop_assert!(parse_hryvnias(&text).is_err(), "{}", text),
            }
        }
    }
}
