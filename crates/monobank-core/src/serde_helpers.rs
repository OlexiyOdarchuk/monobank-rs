//! `#[serde(with = "...")]` adapters for the banks' wire formats.
//!
//! ```
//! use jiff::Timestamp;
//! use monobank_core::serde_helpers;
//!
//! #[derive(serde::Deserialize)]
//! struct Row {
//!     #[serde(with = "serde_helpers::unix_seconds")]
//!     time: Timestamp,
//!     #[serde(default, with = "serde_helpers::unix_millis_option")]
//!     modified: Option<Timestamp>,
//!     #[serde(with = "serde_helpers::string_or_number")]
//!     amount: i64,
//! }
//!
//! let row: Row = serde_json::from_str(r#"{"time":1700000000,"amount":"150"}"#).unwrap();
//! assert_eq!(row.time.as_second(), 1_700_000_000);
//! assert_eq!(row.modified, None);
//! assert_eq!(row.amount, 150);
//! ```

use core::fmt;
use core::marker::PhantomData;
use core::str::FromStr;

use serde::de::{self, Deserializer, Visitor};
use serde::{Deserialize, Serialize, Serializer};

/// Unix time in seconds as `jiff::Timestamp`.
pub mod unix_seconds {
    use jiff::Timestamp;
    use serde::de::Error as _;
    use serde::{Deserialize, Deserializer, Serializer};

    /// Writes the timestamp as whole seconds.
    ///
    /// # Errors
    ///
    /// Whatever the serializer returns.
    pub fn serialize<S: Serializer>(value: &Timestamp, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_i64(value.as_second())
    }

    /// Reads an integer number of seconds.
    ///
    /// # Errors
    ///
    /// Not an integer, or outside the range of `Timestamp`.
    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Timestamp, D::Error> {
        let seconds = i64::deserialize(deserializer)?;
        Timestamp::from_second(seconds).map_err(D::Error::custom)
    }
}

/// Optional unix time in seconds; `null` or a missing field (with `#[serde(default)]`)
/// is `None`.
pub mod unix_seconds_option {
    use jiff::Timestamp;
    use serde::de::Error as _;
    use serde::{Deserialize, Deserializer, Serializer};

    /// Writes whole seconds, or `null`.
    ///
    /// # Errors
    ///
    /// Whatever the serializer returns.
    #[allow(clippy::ref_option, reason = "the signature serde's `with` requires")]
    pub fn serialize<S: Serializer>(
        value: &Option<Timestamp>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        match value {
            Some(ts) => serializer.serialize_some(&ts.as_second()),
            None => serializer.serialize_none(),
        }
    }

    /// Reads an integer number of seconds, or `null`.
    ///
    /// # Errors
    ///
    /// Not an integer, or outside the range of `Timestamp`.
    pub fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Option<Timestamp>, D::Error> {
        Option::<i64>::deserialize(deserializer)?
            .map(|s| Timestamp::from_second(s).map_err(D::Error::custom))
            .transpose()
    }
}

/// Unix time in milliseconds as `jiff::Timestamp`.
pub mod unix_millis {
    use jiff::Timestamp;
    use serde::de::Error as _;
    use serde::{Deserialize, Deserializer, Serializer};

    /// Writes the timestamp as whole milliseconds.
    ///
    /// # Errors
    ///
    /// Whatever the serializer returns.
    pub fn serialize<S: Serializer>(value: &Timestamp, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_i64(value.as_millisecond())
    }

    /// Reads an integer number of milliseconds.
    ///
    /// # Errors
    ///
    /// Not an integer, or outside the range of `Timestamp`.
    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Timestamp, D::Error> {
        let millis = i64::deserialize(deserializer)?;
        Timestamp::from_millisecond(millis).map_err(D::Error::custom)
    }
}

/// Optional unix time in milliseconds; `null` or a missing field (with
/// `#[serde(default)]`) is `None`.
pub mod unix_millis_option {
    use jiff::Timestamp;
    use serde::de::Error as _;
    use serde::{Deserialize, Deserializer, Serializer};

    /// Writes whole milliseconds, or `null`.
    ///
    /// # Errors
    ///
    /// Whatever the serializer returns.
    #[allow(clippy::ref_option, reason = "the signature serde's `with` requires")]
    pub fn serialize<S: Serializer>(
        value: &Option<Timestamp>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        match value {
            Some(ts) => serializer.serialize_some(&ts.as_millisecond()),
            None => serializer.serialize_none(),
        }
    }

    /// Reads an integer number of milliseconds, or `null`.
    ///
    /// # Errors
    ///
    /// Not an integer, or outside the range of `Timestamp`.
    pub fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Option<Timestamp>, D::Error> {
        Option::<i64>::deserialize(deserializer)?
            .map(|ms| Timestamp::from_millisecond(ms).map_err(D::Error::custom))
            .transpose()
    }
}

/// An integer the bank sends either as a JSON number or as a string (`150` or
/// `"150"`). Written back as a number.
pub mod string_or_number {
    use super::{Deserialize, Deserializer, FromStr, Serialize, Serializer, StringOrNumber};

    /// Writes the value as a number.
    ///
    /// # Errors
    ///
    /// Whatever the serializer returns.
    pub fn serialize<S: Serializer, T: Serialize>(
        value: &T,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        value.serialize(serializer)
    }

    /// Reads a number or a string holding one.
    ///
    /// # Errors
    ///
    /// Neither an integer nor a string of one, or out of the range of `T`.
    pub fn deserialize<'de, D, T>(deserializer: D) -> Result<T, D::Error>
    where
        D: Deserializer<'de>,
        T: FromStr + TryFrom<i64> + TryFrom<u64>,
    {
        StringOrNumber::<T>::deserialize(deserializer).map(|v| v.0)
    }
}

/// Optional [`string_or_number`]; `null` or a missing field (with `#[serde(default)]`)
/// is `None`.
pub mod string_or_number_option {
    use super::{Deserialize, Deserializer, FromStr, Serialize, Serializer, StringOrNumber};

    /// Writes the value as a number, or `null`.
    ///
    /// # Errors
    ///
    /// Whatever the serializer returns.
    #[allow(clippy::ref_option, reason = "the signature serde's `with` requires")]
    pub fn serialize<S: Serializer, T: Serialize>(
        value: &Option<T>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        value.serialize(serializer)
    }

    /// Reads a number, a string holding one, or `null`.
    ///
    /// # Errors
    ///
    /// Neither an integer, a string of one nor `null`, or out of the range of `T`.
    pub fn deserialize<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
    where
        D: Deserializer<'de>,
        T: FromStr + TryFrom<i64> + TryFrom<u64>,
    {
        Option::<StringOrNumber<T>>::deserialize(deserializer).map(|v| v.map(|v| v.0))
    }
}

struct StringOrNumber<T>(T);

impl<'de, T> Deserialize<'de> for StringOrNumber<T>
where
    T: FromStr + TryFrom<i64> + TryFrom<u64>,
{
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(StringOrNumberVisitor(PhantomData))
    }
}

struct StringOrNumberVisitor<T>(PhantomData<T>);

impl<T> Visitor<'_> for StringOrNumberVisitor<T>
where
    T: FromStr + TryFrom<i64> + TryFrom<u64>,
{
    type Value = StringOrNumber<T>;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("an integer, or a string holding one")
    }

    fn visit_i64<E: de::Error>(self, v: i64) -> Result<Self::Value, E> {
        T::try_from(v)
            .map(StringOrNumber)
            .map_err(|_| E::custom("integer out of range"))
    }

    fn visit_u64<E: de::Error>(self, v: u64) -> Result<Self::Value, E> {
        T::try_from(v)
            .map(StringOrNumber)
            .map_err(|_| E::custom("integer out of range"))
    }

    fn visit_str<E: de::Error>(self, v: &str) -> Result<Self::Value, E> {
        v.trim()
            .parse()
            .map(StringOrNumber)
            .map_err(|_| E::custom("a string that is not an integer"))
    }
}

/// A field a model can do without and the SDK wants to hear of when it is odd: `None` when
/// it is missing, `null` or blank, and also when it does not read as a `T`, which a report
/// of undocumented behaviour then names with the JSON type it came as
/// ([`note_misfit`](crate::__private::note_misfit)). For a single value, not an object: the
/// report does not look inside. Internal to the SDK's crates.
///
/// # Errors
///
/// The deserializer's own, and a field that a `T` reads and that came twice.
#[doc(hidden)]
pub fn readable_or_noted<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: Deserializer<'de>,
    T: de::DeserializeOwned,
{
    let value = Option::<crate::any_json::AnyJson>::deserialize(deserializer)?;
    let Some(value) = value.filter(|value| !value.is_blank()) else {
        return Ok(None);
    };
    let read = value.loosely()?;
    if read.is_none() {
        crate::__private::note_misfit(&value.to_value());
    }
    Ok(read)
}

#[cfg(test)]
mod tests {
    use jiff::Timestamp;
    use serde::{Deserialize, Serialize};

    #[derive(Debug, PartialEq, Serialize, Deserialize)]
    struct Times {
        #[serde(with = "super::unix_seconds")]
        s: Timestamp,
        #[serde(default, with = "super::unix_seconds_option")]
        so: Option<Timestamp>,
        #[serde(with = "super::unix_millis")]
        ms: Timestamp,
        #[serde(default, with = "super::unix_millis_option")]
        mso: Option<Timestamp>,
    }

    #[derive(Debug, PartialEq, Serialize, Deserialize)]
    struct Numbers {
        #[serde(with = "super::string_or_number")]
        a: i64,
        #[serde(with = "super::string_or_number")]
        b: u32,
        #[serde(default, with = "super::string_or_number_option")]
        c: Option<i64>,
    }

    #[test]
    fn unix_times_round_trip() {
        let json = r#"{"s":1700000000,"so":1700000001,"ms":1700000000123,"mso":null}"#;
        let t: Times = serde_json::from_str(json).unwrap();
        assert_eq!(t.s.as_second(), 1_700_000_000);
        assert_eq!(t.so.unwrap().as_second(), 1_700_000_001);
        assert_eq!(t.ms.as_millisecond(), 1_700_000_000_123);
        assert_eq!(t.mso, None);
        assert_eq!(serde_json::to_string(&t).unwrap(), json);
        let missing: Times = serde_json::from_str(r#"{"s":0,"ms":0}"#).unwrap();
        assert_eq!(missing.so, None);
        assert!(serde_json::from_str::<Times>(r#"{"s":"x","ms":0}"#).is_err());
        assert!(serde_json::from_str::<Times>(r#"{"s":9223372036854775807,"ms":0}"#).is_err());
    }

    #[test]
    fn string_or_number() {
        let n: Numbers = serde_json::from_str(r#"{"a":"-15","b":7,"c":"3"}"#).unwrap();
        assert_eq!(
            n,
            Numbers {
                a: -15,
                b: 7,
                c: Some(3)
            }
        );
        assert_eq!(
            serde_json::to_string(&n).unwrap(),
            r#"{"a":-15,"b":7,"c":3}"#
        );
        let n: Numbers = serde_json::from_str(r#"{"a":1,"b":"2","c":null}"#).unwrap();
        assert_eq!(n.c, None);
        let n: Numbers = serde_json::from_str(r#"{"a":1,"b":"2"}"#).unwrap();
        assert_eq!(n.c, None);
        for bad in [
            r#"{"a":"x","b":1}"#,
            r#"{"a":1,"b":-1}"#,
            r#"{"a":1,"b":"4294967296"}"#,
            r#"{"a":1.5,"b":1}"#,
        ] {
            assert!(serde_json::from_str::<Numbers>(bad).is_err(), "{bad}");
        }
    }
}
