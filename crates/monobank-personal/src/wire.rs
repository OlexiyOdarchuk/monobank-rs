//! How the models read values that are not as the spec draws them. What is `pub` here is
//! for `monobank-corporate`, through the hidden `__private`.

use monobank_core::__private;
use monobank_core::serde_helpers::{unix_millis_option, unix_seconds_option};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer};
use serde_json::Value;

use crate::Timestamp;
use crate::prelude::*;

/// `null` read as the default value, like a missing field (with `#[serde(default)]`): for
/// the lists of accounts and jars, where another form read as empty would hide them.
pub(crate) fn null_as_default<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Default + Deserialize<'de>,
{
    Ok(Option::<T>::deserialize(deserializer)?.unwrap_or_default())
}

/// A value of any shape: `None` when it does not read as a `T`, for a field that must not
/// fail the answer it is in.
///
/// # Errors
///
/// Only for a body that is not JSON.
pub fn readable<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: Deserializer<'de>,
    T: DeserializeOwned,
{
    if __private::probing() {
        // Not from a copy: the report names the place of what is new inside the value.
        let value = __private::leniently(|| Option::<T>::deserialize(deserializer));
        return Ok(value.ok().flatten());
    }
    let value = Option::<Value>::deserialize(deserializer)?;
    Ok(value.and_then(|value| serde_json::from_value(value).ok()))
}

/// A list of which each item is read by itself: one that does not read as a `T` is left
/// out, and another form than a list is empty. Only for a list that nobody counts.
///
/// # Errors
///
/// Only for a body that is not JSON.
pub fn readable_items<'de, D, T>(deserializer: D) -> Result<Vec<T>, D::Error>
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

/// [`readable`], with the default value for `None`: a text or a list of texts, where empty
/// says the same as missing.
///
/// # Errors
///
/// Only for a body that is not JSON.
pub fn readable_or_default<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Default + DeserializeOwned,
{
    Ok(readable(deserializer)?.unwrap_or_default())
}

/// Unix milliseconds, `None` when they do not read as a time.
pub(crate) fn readable_millis<'de, D>(deserializer: D) -> Result<Option<Timestamp>, D::Error>
where
    D: Deserializer<'de>,
{
    let value = Option::<Value>::deserialize(deserializer)?;
    Ok(value.and_then(|value| unix_millis_option::deserialize(value).ok().flatten()))
}

/// Unix seconds, `None` when they do not read as a time.
pub(crate) fn readable_seconds<'de, D>(deserializer: D) -> Result<Option<Timestamp>, D::Error>
where
    D: Deserializer<'de>,
{
    let value = Option::<Value>::deserialize(deserializer)?;
    Ok(value.and_then(|value| unix_seconds_option::deserialize(value).ok().flatten()))
}

/// A text the bank may send as a number (`counterEdrpou`: a string in this spec, a number
/// in an example of corp-api): either is read as text, anything else is `None`.
pub(crate) fn text_or_number<'de, D>(deserializer: D) -> Result<Option<String>, D::Error>
where
    D: Deserializer<'de>,
{
    Ok(match Option::<Value>::deserialize(deserializer)? {
        Some(Value::String(text)) => Some(text),
        Some(Value::Number(number)) => number.as_u64().map(|number| number.to_string()),
        _ => None,
    })
}
