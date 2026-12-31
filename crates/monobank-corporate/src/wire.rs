//! How the models read what the bank may send in another form than the spec's.

use monobank_core::__private::{self, AnyJson};
use monobank_personal::Tin;
use serde::de::{self, DeserializeOwned};
use serde::{Deserialize, Deserializer};
use serde_json::Value;

use crate::prelude::*;

/// A list or a text that is `null` reads as if it were missing. Not for ids and
/// amounts: those stay errors.
pub(crate) fn null_as_default<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Default + Deserialize<'de>,
{
    Ok(Option::deserialize(deserializer)?.unwrap_or_default())
}

/// A taxpayer number as text: the spec types it as a string, and a number is read too.
fn tin_from_string_or_number<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<Tin>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Wire {
        Text(String),
        Number(u64),
    }
    Ok(
        Option::<Wire>::deserialize(deserializer)?.map(|wire| match wire {
            Wire::Text(text) => Tin::new(text),
            Wire::Number(number) => Tin::new(number.to_string()),
        }),
    )
}

/// [`tin_from_string_or_number`] for a field that may be missing: `None` for a blank one
/// and, as [`readable`] says, for a value of another form.
pub(crate) fn optional_tin<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<Tin>, D::Error> {
    let Some(value) = Option::<Value>::deserialize(deserializer)? else {
        return Ok(None);
    };
    let tin = tin_from_string_or_number(&value)
        .inspect_err(|_| __private::note_misfit(&value))
        .ok()
        .flatten();
    Ok(tin.filter(|tin| !monobank_core::is_blank(tin.as_str())))
}

/// An optional field: a value of another form than the spec's reads as missing, so that it
/// does not fail the answer, and is reported as undocumented behaviour: the field's name
/// and the value's JSON type, nothing else of it. A repeated field in it fails the answer.
pub(crate) fn readable<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: Deserializer<'de>,
    T: DeserializeOwned,
{
    if __private::probing() {
        // Not from a copy: the report names the place of what is odd inside the value.
        let value = __private::leniently_noted(|| Option::<T>::deserialize(deserializer));
        return Ok(value.ok().flatten());
    }
    let Some(value) = Option::<AnyJson>::deserialize(deserializer)? else {
        return Ok(None);
    };
    let read = value.loosely()?;
    if read.is_none() {
        __private::note_misfit(&value.to_value());
    }
    Ok(read)
}

/// A list of which each item is [`readable`] by itself: one that is not is left out. Only
/// for a list that nobody counts.
pub(crate) fn readable_items<'de, D, T>(deserializer: D) -> Result<Vec<T>, D::Error>
where
    D: Deserializer<'de>,
    T: DeserializeOwned,
{
    struct Item<T>(Option<T>);

    impl<'de, T: DeserializeOwned> Deserialize<'de> for Item<T> {
        fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
            readable(deserializer).map(Self)
        }
    }

    let items: Option<Vec<Item<T>>> = readable(deserializer)?;
    Ok(items
        .into_iter()
        .flatten()
        .filter_map(|item| item.0)
        .collect())
}

/// [`readable`], with the default value for `None`: a text, where empty says the same as
/// missing.
pub(crate) fn readable_or_default<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Default + DeserializeOwned,
{
    Ok(readable(deserializer)?.unwrap_or_default())
}

/// A [`readable`] text of which a blank one says the same as none.
pub(crate) fn filled<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: Deserializer<'de>,
    T: From<String>,
{
    let text: Option<String> = readable(deserializer)?;
    Ok(text
        .filter(|text| !monobank_core::is_blank(text))
        .map(T::from))
}

/// An id, a link or a status that must say something: blank is as wrong as missing.
pub(crate) fn not_blank<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: From<String>,
{
    let text = String::deserialize(deserializer)?;
    if monobank_core::is_blank(&text) {
        __private::note_missing();
        return Err(de::Error::custom("a blank id, link or status"));
    }
    Ok(T::from(text))
}

/// [`readable`] for a list of texts; an item that is `null` is left out.
pub(crate) fn readable_list<'de, D, T>(deserializer: D) -> Result<Vec<T>, D::Error>
where
    D: Deserializer<'de>,
    T: DeserializeOwned,
{
    let items = readable::<_, Vec<Option<T>>>(deserializer)?;
    Ok(items.unwrap_or_default().into_iter().flatten().collect())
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
