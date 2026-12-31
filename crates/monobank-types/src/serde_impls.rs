//! `Serialize` and `Deserialize` for `Currency` and `Mcc` (feature `serde`).
//!
//! Both are numbers on the wire, as the bank sends them (`"currencyCode": 980`,
//! `"mcc": 5411`). `Currency` also reads the text forms corp-api sends. `Money` has no
//! impl: the bank sends an amount and a currency as two fields of the parent object, and
//! each API crate builds the `Money` from them.

use core::fmt;

use serde::de::{self, Deserialize, Deserializer, Unexpected, Visitor};
use serde::ser::{Serialize, Serializer};

use crate::{Currency, Mcc};

impl Serialize for Currency {
    /// As the ISO 4217 number: `980`.
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_u16(self.numeric())
    }
}

impl<'de> Deserialize<'de> for Currency {
    /// From a number (`980`) or, in a human-readable format such as JSON, also from text:
    /// an alpha-3 code (`"UAH"`) or a number in text (`"980"`), as
    /// [`Currency::from_str`](core::str::FromStr::from_str) reads them.
    ///
    /// A number from 1 to 999 that is not in the ISO table is accepted too; 0 and anything
    /// above 999 are refused, as a number and as text. A compact binary format
    /// (bincode, postcard) gets only the number it was written with: it cannot tell
    /// text from a number, so it is not asked to.
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        if deserializer.is_human_readable() {
            deserializer.deserialize_any(CurrencyVisitor)
        } else {
            let code = u16::deserialize(deserializer)?;
            Currency::try_from(code).map_err(de::Error::custom)
        }
    }
}

struct CurrencyVisitor;

impl Visitor<'_> for CurrencyVisitor {
    type Value = Currency;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("an ISO 4217 currency: a number from 1 to 999 (980) or text (\"UAH\", \"980\")")
    }

    fn visit_u64<E: de::Error>(self, value: u64) -> Result<Currency, E> {
        u16::try_from(value)
            .ok()
            .and_then(Currency::new)
            .ok_or_else(|| E::invalid_value(Unexpected::Unsigned(value), &self))
    }

    fn visit_i64<E: de::Error>(self, value: i64) -> Result<Currency, E> {
        u16::try_from(value)
            .ok()
            .and_then(Currency::new)
            .ok_or_else(|| E::invalid_value(Unexpected::Signed(value), &self))
    }

    fn visit_str<E: de::Error>(self, value: &str) -> Result<Currency, E> {
        value
            .parse()
            .map_err(|_| E::invalid_value(Unexpected::Str(value), &self))
    }
}

impl Serialize for Mcc {
    /// As the number: `5411`.
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_u16(self.code())
    }
}

impl<'de> Deserialize<'de> for Mcc {
    /// From a number that fits `u16`, listed in ISO 18245 or not.
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        u16::deserialize(deserializer).map(Mcc::new)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use proptest::prelude::*;
    use serde::de::value::Error as ValueError;

    use super::*;
    use crate::Category;

    fn currency(json: &str) -> Result<Currency, serde_json::Error> {
        serde_json::from_str(json)
    }

    fn mcc(json: &str) -> Result<Mcc, serde_json::Error> {
        serde_json::from_str(json)
    }

    #[test]
    fn currency_reads_json_numbers() {
        assert_eq!(currency("980").ok(), Some(Currency::UAH));
        assert_eq!(currency("840").ok(), Some(Currency::USD));
        assert_eq!(currency("777").ok(), Currency::new(777));
        assert_eq!(currency("1").ok(), Currency::new(1));
        assert_eq!(currency("999").ok(), Some(Currency::XXX));
    }

    #[test]
    fn currency_reads_json_text_in_both_forms() {
        assert_eq!(currency(r#""UAH""#).ok(), Some(Currency::UAH));
        assert_eq!(currency(r#""980""#).ok(), Some(Currency::UAH));
        assert_eq!(currency(r#""036""#).ok(), Some(Currency::AUD));
        assert_eq!(currency(r#""36""#).ok(), Some(Currency::AUD));
        assert_eq!(currency(r#""777""#).ok(), Currency::new(777));
    }

    #[test]
    fn currency_rejects_what_is_not_a_currency() {
        for bad in [
            "0",
            "-0",
            "-1",
            "-980",
            "1000",
            "7777",
            "65535",
            "65536",
            // 980 and 1 after a wrap to 16 bits.
            "66516",
            "65537",
            "18446744073709551615",
            "980.0",
            "980.5",
            "1e3",
            "null",
            "true",
            "[980]",
            "{}",
            r#""uah""#,
            r#""XYZ""#,
            r#""""#,
            r#""-980""#,
            r#""0""#,
            r#""000""#,
            r#""1000""#,
            r#""7777""#,
            r#""980.0""#,
            r#""65536""#,
            r#"" 980""#,
        ] {
            assert!(currency(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn currency_error_names_the_expected_forms() {
        let message = currency(r#""XYZ""#).err().map(|e| e.to_string());
        assert!(
            message.as_deref().is_some_and(|m| m.starts_with(
                "invalid value: string \"XYZ\", expected an ISO 4217 currency: \
                 a number from 1 to 999 (980) or text (\"UAH\", \"980\")"
            )),
            "{message:?}"
        );
    }

    #[test]
    fn mcc_reads_json_numbers() {
        assert_eq!(mcc("5411").ok(), Some(Mcc::new(5411)));
        assert_eq!(mcc("742").ok(), Some(Mcc::new(742)));
        assert_eq!(mcc("0").ok(), Some(Mcc::new(0)));
        assert_eq!(mcc("65535").ok(), Some(Mcc::new(65535)));
    }

    #[test]
    fn mcc_rejects_what_is_not_a_code() {
        for bad in ["65536", "-1", "5411.0", "null", r#""5411""#, "[]"] {
            assert!(mcc(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn both_serialize_as_json_numbers() {
        assert_eq!(
            serde_json::to_string(&Currency::UAH).ok().as_deref(),
            Some("980")
        );
        assert_eq!(
            serde_json::to_string(&Currency::new(777)).ok().as_deref(),
            Some("777")
        );
        assert_eq!(
            serde_json::to_string(&Mcc::new(5411)).ok().as_deref(),
            Some("5411")
        );
        assert_eq!(
            serde_json::to_string(&Mcc::new(742)).ok().as_deref(),
            Some("742")
        );
    }

    #[test]
    fn a_statement_row_of_the_personal_api() {
        #[derive(serde::Deserialize)]
        struct Row {
            amount: i64,
            #[serde(rename = "currencyCode")]
            currency_code: Currency,
            mcc: Mcc,
        }
        let json = r#"{"amount": -12550, "currencyCode": 980, "mcc": 5411, "extra": 1}"#;
        let row: Row = serde_json::from_str(json).expect("a row");
        assert_eq!(row.amount, -12550);
        assert_eq!(row.currency_code, Currency::UAH);
        assert_eq!(row.mcc.category(), Category::Groceries);
    }

    #[test]
    fn a_corp_api_row_with_the_currency_as_text() {
        #[derive(serde::Deserialize)]
        struct Row {
            #[serde(rename = "currencyCode")]
            currency_code: Currency,
        }
        for json in [r#"{"currencyCode": "UAH"}"#, r#"{"currencyCode": "980"}"#] {
            let row: Row = serde_json::from_str(json).expect("a row");
            assert_eq!(row.currency_code, Currency::UAH, "{json}");
        }
    }

    #[test]
    fn json_object_keys_work_for_both() {
        // `{"980": ..}`: the key is text, so this goes through the text path.
        let totals = BTreeMap::from([(Currency::UAH, 100_i64), (Currency::USD, 7)]);
        let json = serde_json::to_string(&totals).expect("serializes");
        assert_eq!(json, r#"{"840":7,"980":100}"#);
        let back: BTreeMap<Currency, i64> = serde_json::from_str(&json).expect("reads back");
        assert_eq!(back, totals);

        let by_mcc: BTreeMap<Mcc, u8> = serde_json::from_str(r#"{"5411": 1}"#).expect("keys");
        assert_eq!(by_mcc, BTreeMap::from([(Mcc::new(5411), 1)]));
    }

    #[test]
    fn every_table_currency_survives_json() {
        for currency in crate::currency::known() {
            let json = serde_json::to_string(&currency).expect("serializes");
            assert_eq!(serde_json::from_str::<Currency>(&json).ok(), Some(currency));
        }
    }

    // A deserializer like the one of bincode or postcard: it cannot tell what is in the
    // data (`deserialize_any` fails) and it is not human readable. It holds the `u16`
    // that `Serialize` wrote, so a test shows the compact path asks only for a `u16`.
    struct Compact(u16);

    impl<'de> Deserializer<'de> for Compact {
        type Error = ValueError;

        fn deserialize_any<V: Visitor<'de>>(self, _: V) -> Result<V::Value, ValueError> {
            Err(de::Error::custom("not self-describing"))
        }

        fn deserialize_u16<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, ValueError> {
            visitor.visit_u16(self.0)
        }

        fn is_human_readable(&self) -> bool {
            false
        }

        serde::forward_to_deserialize_any! {
            bool i8 i16 i32 i64 i128 u8 u32 u64 u128 f32 f64 char str string bytes
            byte_buf option unit unit_struct newtype_struct seq tuple tuple_struct map
            struct enum identifier ignored_any
        }
    }

    #[test]
    fn compact_formats_read_back_the_number_they_wrote() {
        assert_eq!(
            Currency::deserialize(Compact(980)).ok(),
            Some(Currency::UAH)
        );
        assert_eq!(Currency::deserialize(Compact(777)).ok(), Currency::new(777));
        for code in [0, 1000, 7777, u16::MAX] {
            assert!(Currency::deserialize(Compact(code)).is_err(), "{code}");
        }
        assert_eq!(Mcc::deserialize(Compact(5411)).ok(), Some(Mcc::new(5411)));
    }

    proptest! {
        #[test]
        fn any_code_survives_json_and_the_compact_path(code in any::<u16>()) {
            // `None` for a number that is no code: every way in refuses it alike.
            let currency = Currency::new(code);
            prop_assert_eq!(serde_json::from_str::<Currency>(&code.to_string()).ok(), currency);
            prop_assert_eq!(serde_json::from_str::<Currency>(&format!("\"{code}\"")).ok(), currency);
            prop_assert_eq!(Currency::deserialize(Compact(code)).ok(), currency);

            let mcc = Mcc::new(code);
            let json = serde_json::to_string(&mcc).expect("serializes");
            prop_assert_eq!(&json, &code.to_string());
            prop_assert_eq!(serde_json::from_str::<Mcc>(&json).ok(), Some(mcc));
            prop_assert_eq!(Mcc::deserialize(Compact(code)).ok(), Some(mcc));
        }

        // As a number, and as the text of `Display` or of the number.
        #[test]
        fn what_a_currency_writes_reads_back(code in 1_u16..=999) {
            let currency = Currency::new(code).expect("a code");
            let json = serde_json::to_string(&currency).expect("serializes");
            prop_assert_eq!(&json, &code.to_string());
            prop_assert_eq!(serde_json::from_str::<Currency>(&json).ok(), Some(currency));
            let as_alpha_or_number = format!("\"{currency}\"");
            let as_number = format!("\"{code}\"");
            prop_assert_eq!(serde_json::from_str::<Currency>(&as_alpha_or_number).ok(), Some(currency));
            prop_assert_eq!(serde_json::from_str::<Currency>(&as_number).ok(), Some(currency));
        }
    }
}
