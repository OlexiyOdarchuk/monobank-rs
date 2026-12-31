//! How the bank's answers are read: what must be there and what may be missing.
//!
//! An answer to a call that changes something needs its id and its status, a row of money
//! also its amount and currency. Without one of them the answer is
//! [`Error::Decode`](crate::Error::Decode), never a value made up. Everything else is an
//! `Option`: missing, `null` and unreadable are `None`, so one odd field does not lose the
//! id of a payment that was made.

use core::fmt;

use jiff::Timestamp;
use monobank_core::__private::{is_probing, note_unknown_unshown};
use monobank_core::{ApiRequest, Call};
use serde::de::{DeserializeOwned, Error as _, MapAccess, SeqAccess, Unexpected, Visitor};
use serde::{Deserialize, Deserializer};
use serde_json::Value;

use crate::prelude::*;

/// A model read from a JSON object only. serde's derive also reads a struct from an
/// array, so `[]` would be a model whose every optional field is missing.
pub(crate) struct Object<T>(pub(crate) T);

impl<'de, T: Deserialize<'de>> Deserialize<'de> for Object<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        T::deserialize(ObjectOnly(deserializer)).map(Self)
    }
}

/// Hands a struct's visitor over in a wrapper that refuses an array.
struct ObjectOnly<D>(D);

impl<'de, D: Deserializer<'de>> Deserializer<'de> for ObjectOnly<D> {
    type Error = D::Error;

    fn deserialize_struct<V: Visitor<'de>>(
        self,
        name: &'static str,
        fields: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, D::Error> {
        self.0
            .deserialize_struct(name, fields, ObjectVisitor(visitor))
    }

    // Only derived structs are read through it.
    fn deserialize_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, D::Error> {
        self.0.deserialize_any(visitor)
    }

    serde::forward_to_deserialize_any! {
        bool i8 i16 i32 i64 i128 u8 u16 u32 u64 u128 f32 f64 char str string bytes byte_buf
        option unit unit_struct newtype_struct seq tuple tuple_struct map enum identifier
        ignored_any
    }
}

struct ObjectVisitor<V>(V);

impl<'de, V: Visitor<'de>> Visitor<'de> for ObjectVisitor<V> {
    type Value = V::Value;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a JSON object")
    }

    fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<V::Value, A::Error> {
        self.0.visit_map(map)
    }

    fn visit_seq<A: SeqAccess<'de>>(self, _: A) -> Result<V::Value, A::Error> {
        Err(A::Error::invalid_type(Unexpected::Seq, &self))
    }
}

/// A call whose answer is a JSON object, `T`; an error of the bank in its place is
/// [`Error::Api`](crate::Error::Api), never a `T` with nothing in it.
pub(crate) fn json<T: DeserializeOwned + 'static>(request: ApiRequest) -> Call<T> {
    object(request).with_refusals()
}

fn object<T: DeserializeOwned + 'static>(request: ApiRequest) -> Call<T> {
    Call::json(request).map(|Object(answer)| answer)
}

/// A call that changes something and answers with `T`. `note` ends the text of every error
/// that leaves the outcome open and says what to check; a decode error also names the id
/// of what was made: the `id` field of the answer.
pub(crate) fn of_write<T: DeserializeOwned + 'static>(
    request: ApiRequest,
    note: &'static str,
    id: &'static str,
) -> Call<T> {
    object(request.changes_state(note))
        .with_decode_id(id)
        .with_refusals()
}

/// The `{"list": [...]}` wrapper of the bank's list answers; a missing or `null` list
/// is an empty one.
#[derive(Deserialize)]
#[serde(bound(deserialize = "T: Deserialize<'de>"))]
pub(crate) struct ListBody<T> {
    #[serde(default = "Vec::new", deserialize_with = "null_as_default")]
    pub(crate) list: Vec<T>,
}

/// A call whose answer is a [`ListBody`].
pub(crate) fn list<T: DeserializeOwned + 'static>(request: ApiRequest) -> Call<Vec<T>> {
    json(request).map(|body: ListBody<T>| body.list)
}

/// `null` read as the default value, like a missing field: the bank writes
/// `"cancelList": null` and `"cancelList": []` for the same thing.
pub(crate) fn null_as_default<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Default + Deserialize<'de>,
{
    Ok(Option::<T>::deserialize(deserializer)?.unwrap_or_default())
}

/// An id, a status or an address the answer is no use without: an empty or blank one is
/// refused, as a missing one is.
pub(crate) fn not_blank<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de> + fmt::Display,
{
    let value = T::deserialize(deserializer)?;
    if monobank_core::is_blank(&value.to_string()) {
        return Err(D::Error::custom("an empty or blank value"));
    }
    Ok(value)
}

/// An RFC 3339 time, or `None` for a missing, empty or unreadable one.
pub(crate) fn date<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<Timestamp>, D::Error> {
    let Some(value) = Option::<Value>::deserialize(deserializer)? else {
        return Ok(None);
    };
    let text = value.as_str().unwrap_or_default();
    let time = text.parse().ok();
    if time.is_none() && !text.is_empty() {
        // For the report of undocumented behaviour, without the value.
        note_unknown_unshown(text);
    }
    Ok(time)
}

/// A code or a number kept as text (`errCode`, `rrn`): a whole number is taken as its
/// digits, and anything that is neither is `None`.
pub(crate) fn text<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: Deserializer<'de>,
    T: From<String>,
{
    Ok(match Option::<Value>::deserialize(deserializer)? {
        Some(Value::String(text)) => Some(T::from(text)),
        // A fraction, or a number past 64 bits, has already lost digits.
        Some(Value::Number(n)) if n.is_i64() || n.is_u64() => Some(T::from(n.to_string())),
        _ => None,
    })
}

/// A field of the type `T`, or `None` for a missing, `null` or unreadable one. Not for
/// what decides about money: there an unreadable value fails the answer.
pub(crate) fn lenient<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: Deserializer<'de>,
    T: DeserializeOwned,
{
    if is_probing() {
        return Option::<T>::deserialize(deserializer);
    }
    let value = Option::<Value>::deserialize(deserializer)?;
    Ok(value.and_then(|value| T::deserialize(value).ok()))
}

/// [`lenient`] for a model inside another (`paymentInfo`): `[]`, which PHP writes for an
/// empty object, is `None` too.
pub(crate) fn nested<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: Deserializer<'de>,
    T: DeserializeOwned,
{
    Ok(lenient(deserializer)?.map(|Object(value)| value))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug, PartialEq, Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Part {
        #[serde(default, deserialize_with = "text")]
        rrn: Option<String>,
    }

    #[derive(Debug, PartialEq, Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Whole {
        #[serde(deserialize_with = "not_blank")]
        id: String,
        #[serde(default, deserialize_with = "date")]
        at: Option<Timestamp>,
        #[serde(default, deserialize_with = "nested")]
        part: Option<Part>,
        #[serde(default, deserialize_with = "lenient")]
        count: Option<u64>,
    }

    fn read(json: &str) -> Option<Whole> {
        serde_json::from_str::<Object<Whole>>(json)
            .ok()
            .map(|o| o.0)
    }

    #[test]
    fn an_object_only_and_an_id_that_is_there() {
        for json in [
            "[]",
            r#"["i"]"#,
            "null",
            "1",
            "{}",
            r#"{"id":null}"#,
            r#"{"id":""}"#,
            r#"{"id":" \t"}"#,
            r#"{"id":7}"#,
        ] {
            assert_eq!(read(json), None, "{json}");
        }
        assert_eq!(read(r#"{"id":"i"}"#).unwrap().id, "i");
    }

    #[test]
    fn everything_else_may_be_missing_or_unreadable() {
        for odd in [
            "null",
            r#""""#,
            "[]",
            "5",
            "true",
            r#""yesterday""#,
            "{\"rrn\":[]}",
        ] {
            let whole = read(&format!(r#"{{"id":"i","at":{odd},"part":{odd}}}"#)).unwrap();
            assert_eq!(whole.at, None, "{odd}");
            assert!(whole.part.is_none_or(|part| part.rrn.is_none()), "{odd}");
        }
        for odd in ["null", r#""""#, "[]", "-5", "true", "{}", "1.5"] {
            let whole = read(&format!(r#"{{"id":"i","count":{odd}}}"#)).unwrap();
            assert_eq!(whole.count, None, "{odd}");
        }
        let whole = read(
            r#"{"id":"i","at":"2026-12-16T12:00:00+02:00","part":{"rrn":"060189181768"},"count":2}"#,
        )
        .unwrap();
        assert_eq!(whole.at, "2026-12-16T10:00:00Z".parse().ok());
        assert_eq!(whole.part.unwrap().rrn.as_deref(), Some("060189181768"));
        assert_eq!(whole.count, Some(2));
    }

    #[test]
    fn a_number_is_read_as_its_digits() {
        let rrn = |json: &str| {
            serde_json::from_str::<Part>(&format!(r#"{{"rrn":{json}}}"#))
                .unwrap()
                .rrn
        };
        assert_eq!(rrn("59").as_deref(), Some("59"));
        assert_eq!(
            rrn("18446744073709551615").as_deref(),
            Some("18446744073709551615")
        );
        assert_eq!(rrn(r#""""#).as_deref(), Some(""));
        // Digits would be lost.
        for json in ["18446744073709551616", "1.5", "true", "[]", "{}", "null"] {
            assert_eq!(rrn(json), None, "{json}");
        }
    }
}
