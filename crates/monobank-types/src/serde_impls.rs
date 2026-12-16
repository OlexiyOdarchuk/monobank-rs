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
    /// From a number (`980`) or from text: an alpha-3 code (`"UAH"`) or a number in text
    /// (`"980"`), as [`Currency::from_str`](core::str::FromStr::from_str) reads them.
    ///
    /// A number that is not in the ISO table is accepted too. Needs a self-describing
    /// format (JSON, and others like it), because the type of the value decides how it is
    /// read.
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(CurrencyVisitor)
    }
}

struct CurrencyVisitor;

impl Visitor<'_> for CurrencyVisitor {
    type Value = Currency;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("an ISO 4217 currency: a number (980) or text (\"UAH\", \"980\")")
    }

    fn visit_u64<E: de::Error>(self, value: u64) -> Result<Currency, E> {
        u16::try_from(value)
            .map(Currency::new)
            .map_err(|_| E::invalid_value(Unexpected::Unsigned(value), &self))
    }

    fn visit_i64<E: de::Error>(self, value: i64) -> Result<Currency, E> {
        u16::try_from(value)
            .map(Currency::new)
            .map_err(|_| E::invalid_value(Unexpected::Signed(value), &self))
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
    use serde::de::IntoDeserializer;
    use serde::de::value::{Error as ValueError, StrDeserializer};
    use serde::ser::{self, Impossible};

    use super::*;

    fn currency_from_number(value: i64) -> Result<Currency, ValueError> {
        Currency::deserialize(IntoDeserializer::<ValueError>::into_deserializer(value))
    }

    fn currency_from_unsigned(value: u64) -> Result<Currency, ValueError> {
        Currency::deserialize(IntoDeserializer::<ValueError>::into_deserializer(value))
    }

    fn currency_from_text(value: &str) -> Result<Currency, ValueError> {
        Currency::deserialize(StrDeserializer::<ValueError>::new(value))
    }

    fn mcc_from_number(value: u64) -> Result<Mcc, ValueError> {
        Mcc::deserialize(IntoDeserializer::<ValueError>::into_deserializer(value))
    }

    #[test]
    fn currency_reads_numbers() {
        assert_eq!(currency_from_unsigned(980), Ok(Currency::UAH));
        assert_eq!(currency_from_number(840), Ok(Currency::USD));
        assert_eq!(currency_from_unsigned(7777), Ok(Currency::new(7777)));
        assert_eq!(currency_from_unsigned(0), Ok(Currency::new(0)));
        assert_eq!(currency_from_unsigned(65535), Ok(Currency::new(65535)));
        let narrow =
            Currency::deserialize(IntoDeserializer::<ValueError>::into_deserializer(980_u16));
        assert_eq!(narrow, Ok(Currency::UAH));
    }

    #[test]
    fn currency_rejects_numbers_that_do_not_fit() {
        assert!(currency_from_unsigned(65536).is_err());
        assert!(currency_from_unsigned(u64::MAX).is_err());
        assert!(currency_from_number(-980).is_err());
        assert!(currency_from_number(i64::MIN).is_err());
    }

    #[test]
    fn currency_reads_alpha3_and_numbers_in_text() {
        assert_eq!(currency_from_text("UAH"), Ok(Currency::UAH));
        assert_eq!(currency_from_text("980"), Ok(Currency::UAH));
        assert_eq!(currency_from_text("036"), Ok(Currency::AUD));
        assert_eq!(currency_from_text("7777"), Ok(Currency::new(7777)));
    }

    #[test]
    fn currency_rejects_bad_text_naming_the_expected_forms() {
        for bad in ["", "uah", "XYZ", "-980", "98a", "65536"] {
            assert!(currency_from_text(bad).is_err(), "{bad:?}");
        }
        let message = currency_from_text("XYZ").err().map(|e| e.to_string());
        assert_eq!(
            message.as_deref(),
            Some(
                "invalid value: string \"XYZ\", expected an ISO 4217 currency: \
                 a number (980) or text (\"UAH\", \"980\")"
            )
        );
    }

    #[test]
    fn mcc_reads_numbers() {
        assert_eq!(mcc_from_number(5411), Ok(Mcc::new(5411)));
        assert_eq!(mcc_from_number(0), Ok(Mcc::new(0)));
        assert_eq!(mcc_from_number(65535), Ok(Mcc::new(65535)));
        assert!(mcc_from_number(65536).is_err());
    }

    #[test]
    fn mcc_does_not_read_text() {
        assert!(Mcc::deserialize(StrDeserializer::<ValueError>::new("5411")).is_err());
    }

    #[test]
    fn both_serialize_as_numbers() {
        assert_eq!(Currency::UAH.serialize(U16Only), Ok(980));
        assert_eq!(Currency::new(7777).serialize(U16Only), Ok(7777));
        assert_eq!(Mcc::new(5411).serialize(U16Only), Ok(5411));
        assert_eq!(Mcc::new(742).serialize(U16Only), Ok(742));
    }

    // A serializer that accepts only `u16` and returns it: enough to see what `Serialize`
    // writes, without a format crate. Every other method is a failure, so a change of the
    // impl to text or a struct fails the test.
    struct U16Only;

    #[derive(Debug, PartialEq)]
    struct Unsupported;

    impl fmt::Display for Unsupported {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("not a u16")
        }
    }

    impl core::error::Error for Unsupported {}

    impl ser::Error for Unsupported {
        fn custom<T: fmt::Display>(_message: T) -> Self {
            Self
        }
    }

    macro_rules! unsupported {
        ($($method:ident($ty:ty);)*) => {
            $(fn $method(self, _: $ty) -> Result<u16, Unsupported> { Err(Unsupported) })*
        };
    }

    impl Serializer for U16Only {
        type Ok = u16;
        type Error = Unsupported;
        type SerializeSeq = Impossible<u16, Unsupported>;
        type SerializeTuple = Impossible<u16, Unsupported>;
        type SerializeTupleStruct = Impossible<u16, Unsupported>;
        type SerializeTupleVariant = Impossible<u16, Unsupported>;
        type SerializeMap = Impossible<u16, Unsupported>;
        type SerializeStruct = Impossible<u16, Unsupported>;
        type SerializeStructVariant = Impossible<u16, Unsupported>;

        fn serialize_u16(self, value: u16) -> Result<u16, Unsupported> {
            Ok(value)
        }

        unsupported! {
            serialize_bool(bool);
            serialize_i8(i8);
            serialize_i16(i16);
            serialize_i32(i32);
            serialize_i64(i64);
            serialize_u8(u8);
            serialize_u32(u32);
            serialize_u64(u64);
            serialize_f32(f32);
            serialize_f64(f64);
            serialize_char(char);
            serialize_str(&str);
            serialize_bytes(&[u8]);
            serialize_unit_struct(&'static str);
        }

        fn serialize_none(self) -> Result<u16, Unsupported> {
            Err(Unsupported)
        }

        fn serialize_some<T: ?Sized + Serialize>(self, _: &T) -> Result<u16, Unsupported> {
            Err(Unsupported)
        }

        fn serialize_unit(self) -> Result<u16, Unsupported> {
            Err(Unsupported)
        }

        fn serialize_unit_variant(
            self,
            _: &'static str,
            _: u32,
            _: &'static str,
        ) -> Result<u16, Unsupported> {
            Err(Unsupported)
        }

        fn serialize_newtype_struct<T: ?Sized + Serialize>(
            self,
            _: &'static str,
            _: &T,
        ) -> Result<u16, Unsupported> {
            Err(Unsupported)
        }

        fn serialize_newtype_variant<T: ?Sized + Serialize>(
            self,
            _: &'static str,
            _: u32,
            _: &'static str,
            _: &T,
        ) -> Result<u16, Unsupported> {
            Err(Unsupported)
        }

        fn serialize_seq(self, _: Option<usize>) -> Result<Self::SerializeSeq, Unsupported> {
            Err(Unsupported)
        }

        fn serialize_tuple(self, _: usize) -> Result<Self::SerializeTuple, Unsupported> {
            Err(Unsupported)
        }

        fn serialize_tuple_struct(
            self,
            _: &'static str,
            _: usize,
        ) -> Result<Self::SerializeTupleStruct, Unsupported> {
            Err(Unsupported)
        }

        fn serialize_tuple_variant(
            self,
            _: &'static str,
            _: u32,
            _: &'static str,
            _: usize,
        ) -> Result<Self::SerializeTupleVariant, Unsupported> {
            Err(Unsupported)
        }

        fn serialize_map(self, _: Option<usize>) -> Result<Self::SerializeMap, Unsupported> {
            Err(Unsupported)
        }

        fn serialize_struct(
            self,
            _: &'static str,
            _: usize,
        ) -> Result<Self::SerializeStruct, Unsupported> {
            Err(Unsupported)
        }

        fn serialize_struct_variant(
            self,
            _: &'static str,
            _: u32,
            _: &'static str,
            _: usize,
        ) -> Result<Self::SerializeStructVariant, Unsupported> {
            Err(Unsupported)
        }
    }
}
