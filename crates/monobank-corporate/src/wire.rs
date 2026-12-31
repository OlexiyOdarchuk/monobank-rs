//! How the models read what the bank may send in another form than the spec's.

use monobank_personal::Tin;
// An optional field of another form than the spec's reads as missing.
pub(crate) use monobank_personal::__private::{readable, readable_items, readable_or_default};
use serde::de::{self, DeserializeOwned};
use serde::{Deserialize, Deserializer};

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

/// [`tin_from_string_or_number`] for a field that must have one.
pub(crate) fn tin<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Tin, D::Error> {
    tin_from_string_or_number(deserializer)?.ok_or_else(|| de::Error::custom("tin is null"))
}

/// [`tin_from_string_or_number`] for a field that may be missing: `None` for a value of
/// another form too.
pub(crate) fn optional_tin<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<Tin>, D::Error> {
    let value = Option::<serde_json::Value>::deserialize(deserializer)?;
    Ok(value.and_then(|value| tin_from_string_or_number(value).ok().flatten()))
}

/// A text of which an empty one says the same as none; `None` for a value of another form
/// too.
pub(crate) fn filled<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: Deserializer<'de>,
    T: From<String>,
{
    let text: Option<String> = readable(deserializer)?;
    Ok(text.filter(|text| !text.is_empty()).map(T::from))
}

/// An id, a link or a status that must say something: blank is as wrong as missing.
pub(crate) fn not_blank<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: From<String>,
{
    let text = String::deserialize(deserializer)?;
    if monobank_core::is_blank(&text) {
        monobank_core::__private::note_missing();
        return Err(de::Error::custom("a blank id, link or status"));
    }
    Ok(T::from(text))
}

/// A field nothing depends on: a value of another form reads as missing, and counts
/// for the report of undocumented behaviour.
pub(crate) fn lenient<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: Deserializer<'de>,
    T: DeserializeOwned,
{
    let value = Option::<serde_json::Value>::deserialize(deserializer)?;
    Ok(value.and_then(|value| {
        T::deserialize(value)
            .map_err(|_| monobank_core::__private::note_unknown_unshown(""))
            .ok()
    }))
}

/// [`lenient`] for a list of texts; an item that is `null` is left out.
pub(crate) fn lenient_list<'de, D, T>(deserializer: D) -> Result<Vec<T>, D::Error>
where
    D: Deserializer<'de>,
    T: DeserializeOwned,
{
    let items = lenient::<_, Vec<Option<T>>>(deserializer)?;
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
