//! Every JSON field name a model's `Deserialize` asks for, found without a body: an
//! explorer deserializer offers each field the model names, a value of whatever type
//! the model asks, one element per array, every variant of an enum over several passes.
//! The API crates' tests run it over their models and check each name against the
//! vocabulary, so a name only Rust has (say `closed` of a jar) cannot make every report
//! on that body fail validation unnoticed.

use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::fmt;

use serde::de::{self, DeserializeOwned, DeserializeSeed, IntoDeserializer, Visitor};

/// The names `T` asks for that the vocabulary does not hold, sorted. Internal to the
/// SDK's crates, for their tests.
#[doc(hidden)]
#[must_use]
pub fn __names_outside_vocabulary<T: DeserializeOwned>() -> Vec<String> {
    let (names, gaps) = walk::<T>();
    let outside = names
        .into_iter()
        .filter(|name| !super::vocab::is_field(name))
        .map(str::to_owned);
    // A field no candidate value got through hides what follows it in its struct.
    let gaps = gaps
        .into_iter()
        .map(|(owner, field)| format!("(not walked past {owner}.{field})"));
    outside.chain(gaps).collect()
}

/// The deepest nesting walked: past it an option is `None` and an array or map empty,
/// so a recursive model ends there instead of failing.
const MAX_DEPTH: usize = 24;
const MAX_PASSES: usize = 512;

/// The values a leaf is offered, one more each time it refuses (a date refuses `"0"`,
/// an IBAN wants its country). A field that refuses all of them is left out, and its
/// struct then fails at its end, after its other fields were walked.
const STRINGS: &[&str] = &[
    "0",
    "2024-01-02T03:04:05Z",
    "2024-01-02",
    "2024-01-02T03:04:05",
    "UA213223130000026007233566001",
    "a",
    "1.00",
    "",
    "+380501234567",
    "00000000-0000-0000-0000-000000000000",
    "1234567890",
    "2024-01",
];

/// `serde_json`'s name for a `RawValue`: it is read from a map of one entry whose value is
/// the JSON text.
const RAW_VALUE: &str = "$serde_json::private::RawValue";
const RAW_TEXTS: &[&str] = &["\"0\"", "0", "42.00", "\"2024-01-02\""];
const INTEGERS: &[u64] = &[0, 1, 980, 1_700_000_000];

#[derive(Default)]
struct Walk {
    names: BTreeSet<&'static str>,
    /// Per field (struct name, JSON name): the candidate it is offered next.
    tries: HashMap<(&'static str, &'static str), usize>,
    /// Fields that refused every candidate: left out.
    skip: HashSet<(&'static str, &'static str)>,
    /// The innermost field whose value refused in this pass.
    failed_at: Option<(&'static str, &'static str)>,
    pass: usize,
}

thread_local! {
    static WALK: RefCell<Walk> = RefCell::default();
}

fn with<R>(f: impl FnOnce(&mut Walk) -> R) -> R {
    WALK.with(|walk| f(&mut walk.borrow_mut()))
}

#[cfg(test)]
fn names_of<T: DeserializeOwned>() -> BTreeSet<&'static str> {
    walk::<T>().0
}

/// The names `T` asks for, and the fields that refused every candidate.
fn walk<T: DeserializeOwned>() -> (
    BTreeSet<&'static str>,
    BTreeSet<(&'static str, &'static str)>,
) {
    with(|walk| *walk = Walk::default());
    let candidates = STRINGS.len().max(INTEGERS.len());
    let mut quiet = 0;
    for pass in 0..MAX_PASSES {
        let before = with(|walk| {
            walk.pass = pass;
            walk.failed_at = None;
            walk.names.len()
        });
        let _ = T::deserialize(Explorer::default());
        let progress = with(|walk| {
            let Some(failed) = walk.failed_at.take() else {
                return walk.names.len() != before;
            };
            let tried = walk.tries.entry(failed).or_default();
            *tried += 1;
            if *tried >= candidates {
                walk.skip.insert(failed);
            }
            true
        });
        // Several quiet passes in a row: every enum has shown its variants.
        quiet = if progress { 0 } else { quiet + 1 };
        if quiet > 16 {
            break;
        }
    }
    with(|walk| {
        let walk = std::mem::take(walk);
        (walk.names, walk.skip.into_iter().collect())
    })
}

#[derive(Debug)]
enum Error {
    /// A leaf refused the value it was offered: the next pass offers another.
    Refused,
    /// A struct ended without a field, or the walk went too deep: nothing to retry.
    Stop,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("explorer")
    }
}

impl std::error::Error for Error {}

impl de::Error for Error {
    fn custom<M: fmt::Display>(_: M) -> Self {
        Self::Refused
    }

    fn missing_field(_: &'static str) -> Self {
        Self::Stop
    }
}

#[derive(Clone, Copy, Default)]
struct Explorer {
    depth: usize,
    /// Which candidate a leaf is offered: the field's count of refusals so far.
    attempt: usize,
}

impl Explorer {
    fn deeper(self) -> Self {
        Self {
            depth: self.depth + 1,
            attempt: self.attempt,
        }
    }

    fn string(self) -> &'static str {
        STRINGS.get(self.attempt).copied().unwrap_or("0")
    }

    fn integer(self) -> u64 {
        INTEGERS.get(self.attempt).copied().unwrap_or(0)
    }
}

impl<'de> de::Deserializer<'de> for Explorer {
    type Error = Error;

    fn deserialize_bool<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        visitor.visit_bool(self.attempt % 2 == 1)
    }

    fn deserialize_i64<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        visitor.visit_i64(i64::try_from(self.integer()).unwrap_or(0))
    }

    fn deserialize_u64<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        visitor.visit_u64(self.integer())
    }

    fn deserialize_f64<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        visitor.visit_u64(self.integer())
    }

    fn deserialize_str<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        visitor.visit_str(self.string())
    }

    fn deserialize_bytes<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        visitor.visit_bytes(self.string().as_bytes())
    }

    fn deserialize_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        // A model that takes any JSON (an untagged enum, a raw value): another JSON type,
        // then the other strings, each time it refuses.
        match self.attempt {
            1 => visitor.visit_u64(0),
            2 => visitor.visit_bool(false),
            3 => visitor.visit_unit(),
            _ => visitor.visit_str(self.string()),
        }
    }

    serde::forward_to_deserialize_any! { char }

    fn deserialize_i8<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        self.deserialize_i64(visitor)
    }

    fn deserialize_i16<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        self.deserialize_i64(visitor)
    }

    fn deserialize_i32<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        self.deserialize_i64(visitor)
    }

    fn deserialize_i128<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        self.deserialize_i64(visitor)
    }

    fn deserialize_u8<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        self.deserialize_u64(visitor)
    }

    fn deserialize_u16<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        self.deserialize_u64(visitor)
    }

    fn deserialize_u32<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        self.deserialize_u64(visitor)
    }

    fn deserialize_u128<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        self.deserialize_u64(visitor)
    }

    fn deserialize_f32<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        self.deserialize_f64(visitor)
    }

    fn deserialize_string<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        self.deserialize_str(visitor)
    }

    fn deserialize_identifier<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        self.deserialize_str(visitor)
    }

    fn deserialize_byte_buf<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        self.deserialize_bytes(visitor)
    }

    fn deserialize_ignored_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        visitor.visit_unit()
    }

    fn deserialize_option<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        if self.depth >= MAX_DEPTH {
            visitor.visit_none()
        } else {
            visitor.visit_some(self)
        }
    }

    fn deserialize_unit<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        visitor.visit_unit()
    }

    fn deserialize_unit_struct<V: Visitor<'de>>(
        self,
        _: &'static str,
        visitor: V,
    ) -> Result<V::Value, Error> {
        visitor.visit_unit()
    }

    fn deserialize_newtype_struct<V: Visitor<'de>>(
        self,
        name: &'static str,
        visitor: V,
    ) -> Result<V::Value, Error> {
        if name == RAW_VALUE {
            let text = RAW_TEXTS.get(self.attempt).copied().unwrap_or("0");
            return visitor.visit_map(de::value::MapDeserializer::new(std::iter::once((
                RAW_VALUE, text,
            ))));
        }
        visitor.visit_newtype_struct(self)
    }

    fn deserialize_seq<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        visitor.visit_seq(Items {
            left: usize::from(self.depth < MAX_DEPTH),
            item: self.deeper(),
        })
    }

    fn deserialize_tuple<V: Visitor<'de>>(self, len: usize, visitor: V) -> Result<V::Value, Error> {
        visitor.visit_seq(Items {
            left: len,
            item: self.deeper(),
        })
    }

    fn deserialize_tuple_struct<V: Visitor<'de>>(
        self,
        _: &'static str,
        len: usize,
        visitor: V,
    ) -> Result<V::Value, Error> {
        self.deserialize_tuple(len, visitor)
    }

    fn deserialize_map<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        // A map's keys are data: one entry, its value walked.
        visitor.visit_map(Fields {
            owner: "",
            fields: &[],
            at: usize::from(self.depth >= MAX_DEPTH),
            map_entry: true,
            value: self.deeper(),
        })
    }

    fn deserialize_struct<V: Visitor<'de>>(
        self,
        name: &'static str,
        fields: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, Error> {
        if self.depth >= MAX_DEPTH {
            return Err(Error::Stop);
        }
        with(|walk| walk.names.extend(fields.iter().copied()));
        visitor.visit_map(Fields {
            owner: name,
            fields,
            at: 0,
            map_entry: false,
            value: self.deeper(),
        })
    }

    fn deserialize_enum<V: Visitor<'de>>(
        self,
        _: &'static str,
        variants: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, Error> {
        // A different variant each pass, so each is walked.
        let pass = with(|walk| walk.pass);
        let variant = variants
            .get(pass % variants.len().max(1))
            .copied()
            .ok_or(Error::Stop)?;
        visitor.visit_enum(Variant {
            name: variant,
            value: self.deeper(),
        })
    }
}

struct Items {
    left: usize,
    item: Explorer,
}

impl<'de> de::SeqAccess<'de> for Items {
    type Error = Error;

    fn next_element_seed<S: DeserializeSeed<'de>>(
        &mut self,
        seed: S,
    ) -> Result<Option<S::Value>, Error> {
        if self.left == 0 {
            return Ok(None);
        }
        self.left -= 1;
        seed.deserialize(self.item).map(Some)
    }
}

struct Fields {
    owner: &'static str,
    fields: &'static [&'static str],
    at: usize,
    map_entry: bool,
    value: Explorer,
}

impl<'de> de::MapAccess<'de> for Fields {
    type Error = Error;

    fn next_key_seed<K: DeserializeSeed<'de>>(
        &mut self,
        seed: K,
    ) -> Result<Option<K::Value>, Error> {
        if self.map_entry {
            if self.at > 0 {
                return Ok(None);
            }
            self.at = 1;
            return seed.deserialize(Explorer::default()).map(Some);
        }
        loop {
            let Some(field) = self.fields.get(self.at).copied() else {
                return Ok(None);
            };
            self.at += 1;
            let skipped = with(|walk| walk.skip.contains(&(self.owner, field)));
            if !skipped {
                return seed.deserialize(field.into_deserializer()).map(Some);
            }
        }
    }

    fn next_value_seed<S: DeserializeSeed<'de>>(&mut self, seed: S) -> Result<S::Value, Error> {
        if self.map_entry {
            return seed.deserialize(self.value);
        }
        let at = self
            .at
            .checked_sub(1)
            .and_then(|at| self.fields.get(at))
            .map(|field| (self.owner, *field));
        let attempt = at.map_or(0, |at| {
            with(|walk| walk.tries.get(&at).copied().unwrap_or(0))
        });
        let value = seed.deserialize(Explorer {
            attempt,
            ..self.value
        });
        if let (Err(Error::Refused), Some(at)) = (&value, at) {
            // The innermost refusal is set first; the ones it causes outside keep it.
            with(|walk| {
                walk.failed_at.get_or_insert(at);
            });
        }
        value
    }
}

struct Variant {
    name: &'static str,
    value: Explorer,
}

impl<'de> de::EnumAccess<'de> for Variant {
    type Error = Error;
    type Variant = Explorer;

    fn variant_seed<S: DeserializeSeed<'de>>(self, seed: S) -> Result<(S::Value, Explorer), Error> {
        let name: de::value::StrDeserializer<'_, Error> = self.name.into_deserializer();
        Ok((seed.deserialize(name)?, self.value))
    }
}

impl<'de> de::VariantAccess<'de> for Explorer {
    type Error = Error;

    fn unit_variant(self) -> Result<(), Error> {
        Ok(())
    }

    fn newtype_variant_seed<S: DeserializeSeed<'de>>(self, seed: S) -> Result<S::Value, Error> {
        seed.deserialize(self)
    }

    fn tuple_variant<V: Visitor<'de>>(self, len: usize, visitor: V) -> Result<V::Value, Error> {
        de::Deserializer::deserialize_tuple(self, len, visitor)
    }

    fn struct_variant<V: Visitor<'de>>(
        self,
        fields: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, Error> {
        de::Deserializer::deserialize_struct(self, "", fields, visitor)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use serde::Deserialize;

    use super::*;

    crate::string_enum! {
        /// A kind.
        pub enum Kind {
            /// One.
            One = "one",
        }
    }

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    #[allow(dead_code, reason = "only walked")]
    struct Item {
        item_id: String,
        kind: Kind,
        #[serde(rename = "amountMinor")]
        amount: i64,
        refused: Refuses,
        after_refused: Option<Inner>,
    }

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    #[allow(dead_code, reason = "only walked")]
    struct Inner {
        deep_name: Vec<u8>,
        by_key: HashMap<String, Leaf>,
    }

    #[derive(Deserialize)]
    #[allow(dead_code, reason = "only walked")]
    struct Leaf {
        leaf: bool,
    }

    /// A value type that takes only a date, as a `jiff` date refuses `"0"`.
    struct Refuses;

    impl<'de> Deserialize<'de> for Refuses {
        fn deserialize<D: de::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
            let text = String::deserialize(deserializer)?;
            if text == "2024-01-02" {
                Ok(Self)
            } else {
                Err(de::Error::custom("not a date"))
            }
        }
    }

    #[derive(Deserialize)]
    #[allow(dead_code, reason = "only walked")]
    enum Event {
        Created { created_at: u64 },
        Changed(Leaf),
        Gone,
    }

    #[derive(Deserialize)]
    #[allow(dead_code, reason = "only walked")]
    struct Page {
        items: Vec<Item>,
        event: Event,
        next: Option<Box<Page>>,
    }

    #[test]
    fn every_name_is_found_past_picky_leaves_maps_recursion_and_enum_variants() {
        let names: Vec<&str> = names_of::<Page>().into_iter().collect();
        assert_eq!(
            names,
            [
                "afterRefused",
                "amountMinor",
                "byKey",
                "created_at",
                "deepName",
                "event",
                "itemId",
                "items",
                "kind",
                "leaf",
                "next",
                "refused",
            ]
        );
    }

    #[test]
    fn names_outside_the_vocabulary_are_listed() {
        #[derive(Deserialize)]
        #[allow(dead_code, reason = "only walked")]
        struct Odd {
            amount: i64,
            #[serde(rename = "notAFieldOfAnyModelXyz")]
            odd: bool,
        }
        assert_eq!(
            __names_outside_vocabulary::<Odd>(),
            ["notAFieldOfAnyModelXyz"]
        );
    }

    #[test]
    fn a_leaf_no_candidate_gets_through_is_listed() {
        struct Never;

        impl<'de> Deserialize<'de> for Never {
            fn deserialize<D: de::Deserializer<'de>>(_: D) -> Result<Self, D::Error> {
                Err(de::Error::custom("never"))
            }
        }

        #[derive(Deserialize)]
        #[allow(dead_code, reason = "only walked")]
        struct Odd {
            amount: Never,
            balance: Option<bool>,
        }
        assert_eq!(
            __names_outside_vocabulary::<Odd>(),
            ["(not walked past Odd.amount)"]
        );
    }
}
