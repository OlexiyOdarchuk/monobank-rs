//! A JSON value of any shape, kept as it came: an object with a field twice still has it
//! twice, where `serde_json::Value` keeps the last one.

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::cell::{Cell, RefCell};
use core::fmt;

use serde::de::value::{MapDeserializer, StrDeserializer};
use serde::de::{self, DeserializeOwned, DeserializeSeed, MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer};
use serde_json::Value;

use crate::error::last;
use crate::rows::RowErrorKind;

/// `serde_json`'s names for the maps of one entry in which it hands over a raw value and,
/// with its feature `arbitrary_precision`, a number.
pub(crate) const RAW_VALUE: &str = "$serde_json::private::RawValue";
const NUMBER: &str = "$serde_json::private::Number";

/// What a lenient decoder keeps of a field that may have any form, until it knows whether
/// the model can read it. Costs what a `serde_json::Value` does.
#[derive(Debug, Clone, PartialEq)]
pub struct AnyJson(Kind);

#[derive(Debug, Clone, PartialEq)]
enum Kind {
    /// Never a list or an object.
    Plain(Value),
    List(Vec<AnyJson>),
    /// In the order they came, repeated ones too.
    Object(Vec<(String, AnyJson)>),
}

impl Default for AnyJson {
    fn default() -> Self {
        Self(Kind::Plain(Value::Null))
    }
}

impl AnyJson {
    /// The value, if it is no list and no object.
    #[must_use]
    pub fn plain(&self) -> Option<&Value> {
        match &self.0 {
            Kind::Plain(value) => Some(value),
            _ => None,
        }
    }

    /// The text of a string.
    #[must_use]
    pub fn as_str(&self) -> Option<&str> {
        self.plain()?.as_str()
    }

    /// Whether it is an object.
    #[must_use]
    pub fn is_object(&self) -> bool {
        matches!(self.0, Kind::Object(_))
    }

    /// Whether it is an empty or blank text.
    #[must_use]
    pub fn is_blank(&self) -> bool {
        self.as_str().is_some_and(crate::is_blank)
    }

    /// The items of a list, none for anything else.
    pub(crate) fn items(&self) -> &[Self] {
        match &self.0 {
            Kind::List(items) => items,
            _ => &[],
        }
    }

    /// The fields of an object, none for anything else.
    pub(crate) fn fields(&self) -> &[(String, Self)] {
        match &self.0 {
            Kind::Object(fields) => fields,
            _ => &[],
        }
    }

    /// The values of the field `key`, in order.
    pub(crate) fn all<'a>(&'a self, key: &str) -> impl DoubleEndedIterator<Item = &'a Self> {
        let named = move |(name, _): &&(String, Self)| name == key;
        self.fields().iter().filter(named).map(|(_, value)| value)
    }

    /// The value of the field `key`, if it came once.
    #[must_use]
    pub fn once(&self, key: &str) -> Option<&Self> {
        let mut values = self.all(key);
        values.next().filter(|_| values.next().is_none())
    }

    /// The value as `serde_json` has it, with the last of a repeated field.
    #[must_use]
    pub fn to_value(&self) -> Value {
        match &self.0 {
            Kind::Plain(value) => value.clone(),
            Kind::List(items) => items.iter().map(Self::to_value).collect(),
            Kind::Object(fields) => fields
                .iter()
                .map(|(key, value)| (key.clone(), value.to_value()))
                .collect(),
        }
    }

    /// The first of `names` that came more than once.
    #[must_use]
    pub fn repeated(&self, names: &[&'static str]) -> Option<&'static str> {
        let twice = |name: &&&str| self.all(name).nth(1).is_some();
        names.iter().find(twice).copied()
    }

    /// The value as `serde_json` has it, by the rule for the bank's error bodies: of a
    /// repeated field the last value that says something, else the last.
    #[must_use]
    pub fn to_told_value(&self) -> Value {
        match &self.0 {
            Kind::Plain(value) => value.clone(),
            Kind::List(items) => items.iter().map(Self::to_told_value).collect(),
            Kind::Object(fields) => fields
                .iter()
                .filter_map(|(key, _)| Some((key.clone(), last(self, key)?.to_told_value())))
                .collect(),
        }
    }

    /// The value as a `T`, `None` if it does not read as one.
    ///
    /// # Errors
    ///
    /// A field that `T` reads came twice in one object: it can't be known which value is
    /// right.
    pub fn loosely<T: DeserializeOwned, E: de::Error>(&self) -> Result<Option<T>, E> {
        if let Kind::Plain(value) = &self.0 {
            return Ok(T::deserialize(value).ok());
        }
        // A read ends at the first value that does not fit. Before such a `T` is given up,
        // that value is left out and the rest is looked at for a repeated field, to the end:
        // each read goes past one more value, and in a list past those before it too, so a
        // long list with many of them is not read from its start each time.
        let pass = Pass::default();
        loop {
            match T::deserialize(Reader {
                json: self,
                pass: &pass,
            }) {
                Ok(value) if pass.is_first() => return Ok(Some(value)),
                Err(Misread::Repeated(field)) => return Err(E::duplicate_field(field)),
                _ => {}
            }
            match pass.failed.take() {
                Some(at) => pass.left_out.borrow_mut().insert(at),
                None => return Ok(None),
            };
        }
    }

    /// The value as a `T`.
    ///
    /// # Errors
    ///
    /// It does not read as one, or a field that `T` reads came twice in one object.
    pub fn strictly<T: DeserializeOwned, E: de::Error>(&self) -> Result<T, E> {
        if let Kind::Plain(value) = &self.0 {
            return T::deserialize(value).map_err(E::custom);
        }
        let pass = Pass::default();
        T::deserialize(Reader {
            json: self,
            pass: &pass,
        })
        .map_err(|misread| match misread {
            Misread::Repeated(field) => E::duplicate_field(field),
            Misread::Missing(field) => E::missing_field(field),
            Misread::Other(why) => E::custom(why),
        })
    }

    /// Why the value, an object, is no `T`: the kind and the field, with the ones it is
    /// inside of. Only names that the model has. A repeated field counts before anything else
    /// that does not fit, as in [`loosely`](Self::loosely).
    pub(crate) fn misfit<T: DeserializeOwned>(&self) -> (RowErrorKind, Option<String>) {
        let pass = Pass::default();
        let mut first = None;
        loop {
            let read = T::deserialize(Reader {
                json: self,
                pass: &pass,
            });
            let (kind, last) = match read {
                Err(Misread::Repeated(field)) => (RowErrorKind::RepeatedField, Some(field)),
                Err(Misread::Missing(field)) => (RowErrorKind::MissingField, Some(field)),
                Err(Misread::Other(_)) | Ok(_) => (RowErrorKind::Unreadable, None),
            };
            let mut path = pass.path.take();
            path.reverse();
            path.extend(last);
            let why = (kind, (!path.is_empty()).then(|| path.join(".")));
            if kind == RowErrorKind::RepeatedField {
                return why;
            }
            let first = first.get_or_insert(why);
            match pass.failed.take() {
                Some(at) => pass.left_out.borrow_mut().insert(at),
                None => return core::mem::replace(first, (kind, None)),
            };
        }
    }
}

/// The field that a decode error calls repeated.
pub(crate) fn repeated_field(error: &serde_json::Error) -> Option<String> {
    // The text of `serde::de::Error::duplicate_field`; the field is a name of the model.
    let text = error.to_string();
    let (field, _) = text.strip_prefix("duplicate field `")?.split_once('`')?;
    Some(field.into())
}

impl<'de> Deserialize<'de> for AnyJson {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(AnyVisitor)
    }
}

struct AnyVisitor;

impl<'de> Visitor<'de> for AnyVisitor {
    type Value = AnyJson;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("any JSON")
    }

    fn visit_unit<E>(self) -> Result<AnyJson, E> {
        Ok(AnyJson::default())
    }

    fn visit_none<E>(self) -> Result<AnyJson, E> {
        Ok(AnyJson::default())
    }

    fn visit_some<D: Deserializer<'de>>(self, deserializer: D) -> Result<AnyJson, D::Error> {
        AnyJson::deserialize(deserializer)
    }

    fn visit_bool<E>(self, v: bool) -> Result<AnyJson, E> {
        Ok(AnyJson(Kind::Plain(v.into())))
    }

    fn visit_i64<E>(self, v: i64) -> Result<AnyJson, E> {
        Ok(AnyJson(Kind::Plain(v.into())))
    }

    fn visit_u64<E>(self, v: u64) -> Result<AnyJson, E> {
        Ok(AnyJson(Kind::Plain(v.into())))
    }

    fn visit_f64<E>(self, v: f64) -> Result<AnyJson, E> {
        Ok(AnyJson(Kind::Plain(v.into())))
    }

    fn visit_str<E>(self, v: &str) -> Result<AnyJson, E> {
        Ok(AnyJson(Kind::Plain(v.into())))
    }

    fn visit_string<E>(self, v: String) -> Result<AnyJson, E> {
        Ok(AnyJson(Kind::Plain(v.into())))
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<AnyJson, A::Error> {
        let mut items = Vec::new();
        while let Some(item) = seq.next_element()? {
            items.push(item);
        }
        Ok(AnyJson(Kind::List(items)))
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<AnyJson, A::Error> {
        let mut fields: Vec<(String, AnyJson)> = Vec::new();
        while let Some(key) = map.next_key::<String>()? {
            fields.push((key, map.next_value()?));
        }
        if let [(key, number)] = fields.as_slice()
            && key == NUMBER
            && numbers_are_maps()
            && let Some(Ok(number)) = number.as_str().map(serde_json::from_str)
        {
            return Ok(AnyJson(Kind::Plain(Value::Number(number))));
        }
        Ok(AnyJson(Kind::Object(fields)))
    }
}

/// Whether `serde_json` hands a number over as a map ([`NUMBER`]): with its feature
/// `arbitrary_precision`, which also reads a number that no `f64` holds. Without it an object
/// with that key is an object like any other; with it one that has nothing but a number's text
/// there can't be told from the number.
fn numbers_are_maps() -> bool {
    serde_json::from_str::<serde_json::Number>("1e999").is_ok()
}

/// Why a list or an object is not a `T`.
#[derive(Debug)]
enum Misread {
    Repeated(&'static str),
    Missing(&'static str),
    Other(String),
}

impl fmt::Display for Misread {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Repeated(field) => write!(f, "duplicate field `{field}`"),
            Self::Missing(field) => write!(f, "missing field `{field}`"),
            Self::Other(why) => f.write_str(why),
        }
    }
}

impl core::error::Error for Misread {}

impl de::Error for Misread {
    fn custom<T: fmt::Display>(why: T) -> Self {
        Self::Other(why.to_string())
    }

    fn duplicate_field(field: &'static str) -> Self {
        Self::Repeated(field)
    }

    fn missing_field(field: &'static str) -> Self {
        Self::Missing(field)
    }
}

/// One read of a value.
#[derive(Default)]
struct Pass {
    /// The values that did not fit in the reads before, which this one goes past.
    left_out: RefCell<BTreeSet<*const AnyJson>>,
    /// By list, how many of its first items the reads before went through.
    done: RefCell<BTreeMap<*const AnyJson, usize>>,
    /// The innermost value that does not fit in this one.
    failed: Cell<Option<*const AnyJson>>,
    /// The fields of the models that lead to it, the innermost first.
    path: RefCell<Vec<&'static str>>,
}

impl Pass {
    /// Whether nothing is left out yet.
    fn is_first(&self) -> bool {
        self.left_out.borrow().is_empty()
    }

    fn leaves_out(&self, json: &AnyJson) -> bool {
        self.left_out.borrow().contains(&core::ptr::from_ref(json))
    }

    fn read<'de, S: DeserializeSeed<'de>>(
        &self,
        json: &'de AnyJson,
        seed: S,
    ) -> Result<S::Value, Misread> {
        seed.deserialize(Reader { json, pass: self })
            .inspect_err(|_| {
                self.failed.set(self.failed.get().or(Some(json)));
            })
    }
}

struct Reader<'de, 'p> {
    json: &'de AnyJson,
    pass: &'p Pass,
}

/// A plain value goes to `serde_json`'s own deserializer, anything else to
/// `deserialize_any`, whose visitor says what does not fit.
macro_rules! plain {
    ($($method:ident)*) => {$(
        fn $method<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Misread> {
            match &self.json.0 {
                Kind::Plain(value) => value.$method(visitor).map_err(de::Error::custom),
                _ => self.deserialize_any(visitor),
            }
        }
    )*};
}

impl<'de> Deserializer<'de> for Reader<'de, '_> {
    type Error = Misread;

    fn deserialize_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Misread> {
        let pass = self.pass;
        match &self.json.0 {
            Kind::Plain(value) => value.deserialize_any(visitor).map_err(de::Error::custom),
            Kind::List(items) => {
                let list = core::ptr::from_ref(self.json);
                let done = pass.done.borrow().get(&list).copied().unwrap_or_default();
                visitor.visit_seq(Items {
                    items: items.iter().enumerate().skip(done),
                    list,
                    pass,
                })
            }
            Kind::Object(fields) => visitor.visit_map(Fields {
                fields: fields.iter(),
                names: &[],
                value: None,
                pass,
            }),
        }
    }

    plain! {
        deserialize_bool deserialize_i8 deserialize_i16 deserialize_i32 deserialize_i64
        deserialize_i128 deserialize_u8 deserialize_u16 deserialize_u32 deserialize_u64
        deserialize_u128 deserialize_f32 deserialize_f64 deserialize_char deserialize_str
        deserialize_string deserialize_bytes deserialize_byte_buf deserialize_unit
        deserialize_seq deserialize_map deserialize_identifier
    }

    fn deserialize_option<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Misread> {
        match self.json.plain() {
            Some(Value::Null) => visitor.visit_none(),
            _ => visitor.visit_some(self),
        }
    }

    fn deserialize_unit_struct<V: Visitor<'de>>(
        self,
        _: &'static str,
        visitor: V,
    ) -> Result<V::Value, Misread> {
        self.deserialize_unit(visitor)
    }

    fn deserialize_newtype_struct<V: Visitor<'de>>(
        self,
        name: &'static str,
        visitor: V,
    ) -> Result<V::Value, Misread> {
        if name == RAW_VALUE {
            let text = self.json.to_value().to_string();
            return visitor.visit_map(MapDeserializer::new(core::iter::once((RAW_VALUE, text))));
        }
        visitor.visit_newtype_struct(self)
    }

    fn deserialize_tuple<V: Visitor<'de>>(self, _: usize, visitor: V) -> Result<V::Value, Misread> {
        self.deserialize_seq(visitor)
    }

    fn deserialize_tuple_struct<V: Visitor<'de>>(
        self,
        _: &'static str,
        _: usize,
        visitor: V,
    ) -> Result<V::Value, Misread> {
        self.deserialize_seq(visitor)
    }

    fn deserialize_struct<V: Visitor<'de>>(
        self,
        _: &'static str,
        fields: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, Misread> {
        // First, as the struct's own visitor ends at a value that does not fit.
        let repeated = |field: &&&str| self.json.all(field).nth(1).is_some();
        match (fields.iter().find(repeated), &self.json.0) {
            (Some(field), _) => Err(Misread::Repeated(field)),
            (None, Kind::Object(object)) => visitor.visit_map(Fields {
                fields: object.iter(),
                names: fields,
                value: None,
                pass: self.pass,
            }),
            _ => self.deserialize_any(visitor),
        }
    }

    fn deserialize_enum<V: Visitor<'de>>(
        self,
        name: &'static str,
        variants: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, Misread> {
        self.json
            .to_value()
            .deserialize_enum(name, variants, visitor)
            .map_err(de::Error::custom)
    }

    fn deserialize_ignored_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Misread> {
        visitor.visit_unit()
    }
}

struct Items<'de, 'p> {
    items: core::iter::Skip<core::iter::Enumerate<core::slice::Iter<'de, AnyJson>>>,
    list: *const AnyJson,
    pass: &'p Pass,
}

impl<'de> SeqAccess<'de> for Items<'de, '_> {
    type Error = Misread;

    fn next_element_seed<S: DeserializeSeed<'de>>(
        &mut self,
        seed: S,
    ) -> Result<Option<S::Value>, Misread> {
        let pass = self.pass;
        let Some((at, item)) = self.items.find(|(_, item)| !pass.leaves_out(item)) else {
            return Ok(None);
        };
        pass.read(item, seed).map(Some).inspect_err(|_| {
            pass.done.borrow_mut().insert(self.list, at);
        })
    }
}

struct Fields<'de, 'p> {
    fields: core::slice::Iter<'de, (String, AnyJson)>,
    /// The names that the model has for them, none for a map.
    names: &'static [&'static str],
    /// The value to read next, with its name.
    value: Option<(Option<&'static str>, &'de AnyJson)>,
    pass: &'p Pass,
}

impl<'de> MapAccess<'de> for Fields<'de, '_> {
    type Error = Misread;

    fn next_key_seed<S: DeserializeSeed<'de>>(
        &mut self,
        seed: S,
    ) -> Result<Option<S::Value>, Misread> {
        let pass = self.pass;
        let Some((key, value)) = self.fields.find(|(_, value)| !pass.leaves_out(value)) else {
            return Ok(None);
        };
        let name = self.names.iter().find(|name| **name == key.as_str());
        self.value = Some((name.copied(), value));
        seed.deserialize(StrDeserializer::new(key)).map(Some)
    }

    fn next_value_seed<S: DeserializeSeed<'de>>(&mut self, seed: S) -> Result<S::Value, Misread> {
        let value = self.value.take();
        let (name, value) =
            value.ok_or_else(|| Misread::Other("a value without its key".into()))?;
        // What failed before and was made up for is not on the way to what fails now.
        let before = self.pass.path.borrow().len();
        let read = self.pass.read(value, seed);
        let mut path = self.pass.path.borrow_mut();
        match read {
            Ok(_) => path.truncate(before),
            Err(_) => path.extend(name),
        }
        read
    }
}

#[cfg(test)]
mod tests {
    use alloc::collections::BTreeMap;
    use alloc::vec;

    use super::*;

    #[derive(Debug, PartialEq, Deserialize)]
    struct Inner {
        amount: i64,
        #[serde(default)]
        ccy: Option<u16>,
        #[serde(default)]
        rest: BTreeMap<String, i64>,
    }

    #[derive(Debug, PartialEq, Deserialize)]
    struct Outer {
        name: String,
        #[serde(default)]
        inner: Option<Inner>,
        #[serde(default)]
        rows: Vec<Inner>,
    }

    fn any(json: &str) -> AnyJson {
        serde_json::from_str(json).unwrap()
    }

    fn loosely(json: &str) -> Result<Option<Outer>, String> {
        any(json)
            .loosely::<Outer, serde_json::Error>()
            .map_err(|e| e.to_string())
    }

    #[test]
    fn a_repeated_field_is_an_error_and_any_other_misfit_is_none() {
        for (json, field) in [
            (r#"{"name":"a","name":"a"}"#, "name"),
            (r#"{"name":"a","inner":{"amount":1,"amount":2}}"#, "amount"),
            (
                r#"{"name":"a","rows":[{"amount":1},{"amount":1,"ccy":1,"ccy":null}]}"#,
                "ccy",
            ),
            // Behind what does not fit, at any place of it.
            (r#"{"name":5,"name":"a"}"#, "name"),
            (r#"{"name":5,"inner":{"amount":1,"amount":2}}"#, "amount"),
            (
                r#"{"name":"a","inner":{"amount":"x","ccy":1,"ccy":2}}"#,
                "ccy",
            ),
            (
                r#"{"rows":[{"amount":"x"},{},7,{"amount":1,"amount":1}]}"#,
                "amount",
            ),
        ] {
            assert_eq!(
                loosely(json),
                Err(alloc::format!("duplicate field `{field}`")),
                "{json}"
            );
            let strict = any(json).strictly::<Outer, serde_json::Error>();
            assert!(strict.is_err(), "{json}");
        }
        for json in [
            "[]",
            "5",
            "\"a\"",
            "null",
            "{}",
            r#"{"name":5}"#,
            r#"{"name":5,"x":1,"x":2}"#,
            r#"{"name":"a","inner":7}"#,
            r#"{"name":"a","rows":[{"amount":"x"},{"amount":1}]}"#,
        ] {
            assert_eq!(loosely(json), Ok(None), "{json}");
        }
    }

    #[test]
    fn what_nobody_reads_may_come_twice() {
        let read = loosely(
            r#"{"name":"a","x":1,"x":{"y":1,"y":2},
                "inner":{"amount":1,"rest":{"k":1,"k":2},"x":1,"x":2}}"#,
        );
        let inner = Inner {
            amount: 1,
            ccy: None,
            rest: BTreeMap::from([("k".into(), 2)]),
        };
        let outer = Outer {
            name: "a".into(),
            inner: Some(inner),
            rows: vec![],
        };
        assert_eq!(read, Ok(Some(outer)));
    }

    #[test]
    fn it_reads_what_a_value_reads() {
        fn same<T: DeserializeOwned + PartialEq + fmt::Debug>(json: &str) {
            let value: Value = serde_json::from_str(json).unwrap();
            assert_eq!(any(json).to_value(), value, "{json}");
            let read = any(json).loosely::<T, serde_json::Error>().unwrap();
            assert_eq!(read, T::deserialize(value).ok(), "{json}");
        }
        #[derive(Debug, PartialEq, Deserialize)]
        enum Letter {
            A,
            B(u8),
        }
        for json in [
            "null",
            "true",
            "0",
            "-1",
            "255",
            "1.5",
            "18446744073709551615",
            "1e400",
            "\"a\"",
            "\"\"",
            "\"A\"",
            "[]",
            "[1,2]",
            "[\"a\",null]",
            "{}",
            r#"{"B":7}"#,
            r#"{"a":1}"#,
        ] {
            if serde_json::from_str::<Value>(json).is_err() {
                assert!(serde_json::from_str::<AnyJson>(json).is_err());
                continue;
            }
            same::<bool>(json);
            same::<u8>(json);
            same::<i64>(json);
            same::<f64>(json);
            same::<char>(json);
            same::<String>(json);
            same::<Option<String>>(json);
            same::<Vec<Option<String>>>(json);
            same::<(u8, u8)>(json);
            same::<BTreeMap<String, i64>>(json);
            same::<Letter>(json);
            same::<Inner>(json);
            same::<()>(json);
        }
    }

    /// Asks for a value as `serde_json`'s `RawValue` does.
    struct Raw(String);

    impl<'de> Deserialize<'de> for Raw {
        fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
            struct RawVisitor;

            impl<'de> Visitor<'de> for RawVisitor {
                type Value = Raw;

                fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                    f.write_str("a raw value")
                }

                fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Raw, A::Error> {
                    let (key, text) = map.next_entry::<String, String>()?.unwrap();
                    assert_eq!(key, RAW_VALUE);
                    Ok(Raw(text))
                }
            }

            deserializer.deserialize_newtype_struct(RAW_VALUE, RawVisitor)
        }
    }

    #[test]
    fn a_raw_value_is_its_text() {
        let raw = any(r#"[1,{"a":null}]"#).strictly::<Raw, serde_json::Error>();
        assert_eq!(raw.unwrap().0, r#"[1,{"a":null}]"#);
    }

    #[test]
    fn a_repeated_field_is_found_behind_any_number_of_misfits() {
        let bad = vec![r#"{"amount":"x"},{"amount":1},7"#; 20_000].join(",");
        let read = |last: &str| loosely(&alloc::format!(r#"{{"name":"a","rows":[{bad},{last}]}}"#));
        assert_eq!(read(r#"{"amount":1}"#), Ok(None));
        let repeated = Err("duplicate field `ccy`".into());
        assert_eq!(read(r#"{"amount":1,"ccy":1,"ccy":1}"#), repeated);
        assert_eq!(read(r#"{"amount":"x","ccy":1,"ccy":1}"#), repeated);
    }

    #[test]
    fn the_key_that_serde_json_gives_a_number_is_a_key_like_any_other() {
        for json in [
            r#"{"$serde_json::private::Number":7}"#,
            r#"{"$serde_json::private::Number":"x"}"#,
            r#"{"$serde_json::private::Number":"5","a":1}"#,
            r#"{"a":1,"$serde_json::private::Number":"5"}"#,
        ] {
            let read = any(json);
            assert!(read.is_object(), "{json}");
            assert_eq!(read.fields().len(), json.matches(':').count() - 4, "{json}");
        }
        let alone = any(r#"{"$serde_json::private::Number":"5"}"#);
        assert_eq!(alone.is_object(), !numbers_are_maps());
        assert!(any("5").plain().is_some_and(Value::is_number));
    }

    #[test]
    fn the_told_value_has_the_last_value_that_says_something() {
        let json = any(r#"{"a":1,"a":2,"b":"x","b":" ","c":[{"d":"y","d":null}],"e":null,"e":""}"#);
        let told: Value =
            serde_json::from_str(r#"{"a":2,"b":"x","c":[{"d":"y"}],"e":""}"#).unwrap();
        assert_eq!(json.to_told_value(), told);
        assert_eq!(json.repeated(&["c", "e", "a"]), Some("e"));
        assert_eq!(json.repeated(&["c"]), None);
    }

    #[test]
    fn a_field_is_given_once_or_not_at_all() {
        let json = any(r#"{"a":1,"b":1,"b":1,"b":2}"#);
        assert_eq!(json.once("a"), Some(&any("1")));
        assert_eq!(json.once("b"), None);
        assert_eq!(json.once("c"), None);
        assert_eq!(json.all("b").next_back(), Some(&any("2")));
        assert_eq!(any("[1]").once("a"), None);
    }

    #[test]
    fn the_repeated_field_of_an_error() {
        let error = serde_json::from_str::<Inner>(r#"{"amount":1,"amount":2}"#).unwrap_err();
        assert_eq!(repeated_field(&error).as_deref(), Some("amount"));
        // Not what a value says.
        let error = serde_json::from_str::<u8>(r#""duplicate field `x`""#).unwrap_err();
        assert_eq!(repeated_field(&error), None);
    }
}
