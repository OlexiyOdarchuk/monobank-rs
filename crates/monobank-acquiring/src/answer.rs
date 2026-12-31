//! How the bank's answers are read: what must be there and what may be missing.
//!
//! An answer to a call that changes something needs its id and its status, a row of money
//! also its amount and currency. Without one of them the answer is
//! [`Error::Decode`](crate::Error::Decode), never a value made up. Everything else is an
//! `Option`: missing, `null` and unreadable are `None`, so one odd field does not lose the
//! id of a payment that was made.

use core::fmt;

use jiff::Timestamp;
use monobank_core::__private::{
    AnyJson, is_probing, leniently, note_misfit, note_missing, note_not_integer, note_not_string,
    note_unknown_unshown,
};
#[cfg(any(feature = "tokio", feature = "blocking"))]
use monobank_core::Rows;
use monobank_core::{ApiRequest, Call, DecodeError, ListOf, Method, StatusCode};
use serde::de::{DeserializeOwned, Error as _, MapAccess, SeqAccess, Unexpected, Visitor};
use serde::{Deserialize, Deserializer};
use serde_json::Value;

use monobank_types::Currency;

use crate::common::CardToken;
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

/// A call whose answer is a JSON object, `T`. An error of the bank in its place is
/// [`Error::Api`](crate::Error::Api) by the rule for every call
/// ([`ApiError::is_refusal`](monobank_core::ApiError::is_refusal)), never a `T` with
/// nothing in it.
pub(crate) fn json<T: DeserializeOwned + 'static>(request: ApiRequest) -> Call<T> {
    Call::json(request).map(|Object(answer)| answer)
}

/// A call that changes something and answers with `T`. `note` ends the text of every error
/// that leaves the outcome open and says what to check; a decode error also names the id
/// of what was made: the `id` field of the answer. A success with an `errCode` is the bank's
/// refusal whatever else it has, and names that id too.
pub(crate) fn of_write<T: DeserializeOwned + 'static>(
    request: ApiRequest,
    note: &'static str,
    id: &'static str,
) -> Call<T> {
    json(request.changes_state(note)).with_answer_id(id)
}

/// An [`of_write`] that charges a card. The answer tells of the payment, and its `errCode`
/// why the payment failed, so beside data the code is part of the answer and not a refusal.
pub(crate) fn of_payment<T: DeserializeOwned + 'static>(
    request: ApiRequest,
    note: &'static str,
) -> Call<T> {
    of_write(request, note, "invoiceId").with_code_in_data()
}

/// The `{"list": [...]}` wrapper of the bank's list answers. The list must be there: an
/// answer without it would read as "nothing". A `null` one is empty, as the bank writes it.
#[derive(Deserialize)]
#[serde(bound(deserialize = "T: Deserialize<'de>"))]
pub(crate) struct ListBody<T> {
    #[serde(deserialize_with = "null_as_default")]
    pub(crate) list: Vec<T>,
}

/// A call whose answer is a [`ListBody`].
pub(crate) fn list<T: DeserializeOwned + 'static>(request: ApiRequest) -> Call<Vec<T>> {
    with_list::<_, T>(request, "list").map(|body: ListBody<T>| body.list)
}

/// The rows, `T`, of the list `field`. An error of one names it by the bank's ids.
fn rows_of<T: DeserializeOwned>(field: &'static str) -> [ListOf; 1] {
    [ListOf::new::<T>(field).with_ids(&["invoiceId", "rrn", "subscriptionId"])]
}

/// [`json`] of a list of `T` in the answer's `field`. The error names a row that cannot be
/// read.
pub(crate) fn with_list<P, T>(request: ApiRequest, field: &'static str) -> Call<P>
where
    P: DeserializeOwned + 'static,
    T: DeserializeOwned,
{
    Call::json(request)
        .naming_rows(rows_of::<T>(field))
        .map(|Object(answer)| answer)
}

/// [`with_list`] for a walk: the rows that cannot be read come beside the others.
#[cfg(any(feature = "tokio", feature = "blocking"))]
pub(crate) fn with_rows<P, T>(request: ApiRequest, field: &'static str) -> Call<Rows<P>>
where
    P: DeserializeOwned + 'static,
    T: DeserializeOwned,
{
    Call::json_rows(request, rows_of::<T>(field)).map(|rows| rows.map(|Object(page)| page))
}

/// An answer whose spec requires no field, but which says something only with one of them.
pub(crate) trait Tells {
    /// Whether it has a status, an id or an amount.
    fn tells(&self) -> bool;
}

/// A `T` that [tells](Tells::tells) something: `{}` and `{"message": ...}` do not.
pub(crate) struct Telling<T>(T);

impl<'de, T: Deserialize<'de> + Tells> Deserialize<'de> for Telling<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let Object(answer) = Object::<T>::deserialize(deserializer)?;
        if answer.tells() {
            Ok(Self(answer))
        } else {
            Err(D::Error::missing_field("status"))
        }
    }
}

/// A call whose answer is a [`Telling`] one.
pub(crate) fn telling<T: DeserializeOwned + Tells + 'static>(request: ApiRequest) -> Call<T> {
    json(request).map(|Telling(answer)| answer)
}

/// `call`, refused as undecodable when its answer names another object in `field` than the
/// one `asked` for. `id_of` gives the answer's id, `None` if it did not come. The error
/// names the other id, so only for the bank's own ones.
pub(crate) fn about<T: 'static>(
    call: Call<T>,
    field: &'static str,
    asked: &str,
    id_of: fn(&T) -> Option<&str>,
) -> Call<T> {
    let route = call.request().route();
    let asked = asked.to_owned();
    call.and_then(move |answer| match id_of(&answer) {
        Some(id) if id != asked => {
            let named = serde_json::json!({ field: id }).to_string();
            let error = another_object(route).with_id_from(field, named.as_bytes());
            Err(monobank_core::Error::Decode(error))
        }
        _ => Ok(answer),
    })
}

/// The answer to a read of `route` is about another object. No body is kept.
pub(crate) fn another_object(route: &'static str) -> DecodeError {
    let source = serde_json::Error::custom("the answer is about another object than asked for");
    DecodeError::new(Method::GET, route, StatusCode::OK, source, b"")
}

/// A list that may be missing, `null` as an empty one: for an answer that says elsewhere
/// whether there is anything.
pub(crate) fn maybe_list<'de, D, T>(deserializer: D) -> Result<Option<Vec<T>>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    null_as_default(deserializer).map(Some)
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

/// An id of the bank: a whole number is taken as its digits; an empty or blank one is
/// refused, as a missing one is.
pub(crate) fn id<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: From<String>,
{
    let value = Option::<Value>::deserialize(deserializer)?;
    if is_probing() {
        // Blank or `null` did not come, another type did.
        match &value {
            None => note_missing(),
            Some(Value::String(text)) if monobank_core::is_blank(text) => note_missing(),
            Some(value) if text_of(Some(value.clone())).is_none() => note_not_string(value),
            Some(_) => {}
        }
    }
    text_of(value)
        .map(T::from)
        .ok_or_else(|| D::Error::custom("an id that is missing or not an id"))
}

/// [`not_blank`] for a card's token.
pub(crate) fn card_token<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<CardToken, D::Error> {
    let token = CardToken::deserialize(deserializer)?;
    if monobank_core::is_blank(token.expose_secret()) {
        note_missing();
        return Err(D::Error::custom("an empty or blank value"));
    }
    Ok(token)
}

/// A status or an address the answer is no use without: an empty or blank one is refused,
/// as a missing one is.
pub(crate) fn not_blank<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de> + fmt::Display,
{
    let value = T::deserialize(deserializer)?;
    if monobank_core::is_blank(&value.to_string()) {
        note_missing();
        return Err(D::Error::custom("an empty or blank value"));
    }
    Ok(value)
}

/// Whether a date is in the year 1: some servers write "no date" as
/// `0001-01-01T00:00:00Z`. A precaution, not seen from the bank: read as a date, it would
/// make two payments one for `reconcile`.
fn is_no_date(text: &str) -> bool {
    text.trim_start().starts_with("0001-")
}

/// [`text`] for a date kept as the bank wrote it; one in the year 1 is `None`.
pub(crate) fn date_text<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<String>, D::Error> {
    let date: Option<String> = text(deserializer)?;
    Ok(date.filter(|date| !is_no_date(date)))
}

/// An RFC 3339 time, or `None` for a missing, empty or unreadable one and for one in the
/// year 1.
pub(crate) fn date<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<Timestamp>, D::Error> {
    let Some(value) = Option::<Value>::deserialize(deserializer)? else {
        return Ok(None);
    };
    let text = value.as_str().unwrap_or_default();
    let time = text.parse().ok().filter(|_| !is_no_date(text));
    if time.is_none() && !text.is_empty() {
        // For the report of undocumented behaviour, without the value.
        note_unknown_unshown(text);
    }
    Ok(time)
}

/// A code or a number kept as text (`errCode`, `rrn`): a whole number is taken as its
/// digits, and anything that is neither is `None`, as is an empty or blank text.
pub(crate) fn text<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: Deserializer<'de>,
    T: From<String>,
{
    Ok(text_of(Option::<Value>::deserialize(deserializer)?).map(T::from))
}

/// The text [`text`] takes from `value`.
fn text_of(value: Option<Value>) -> Option<String> {
    match value {
        Some(Value::String(text)) if !monobank_core::is_blank(&text) => Some(text),
        // A fraction, or a number past 64 bits, has already lost digits.
        Some(Value::Number(n)) if n.is_i64() || n.is_u64() => Some(n.to_string()),
        _ => None,
    }
}

/// A field of the type `T`, or `None` for a missing, `null` or blank one. An unreadable
/// one fails the answer: for what decides about money.
pub(crate) fn optional<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: Deserializer<'de>,
    T: DeserializeOwned,
{
    if is_probing() {
        return Option::<T>::deserialize(deserializer);
    }
    match Option::<AnyJson>::deserialize(deserializer)? {
        Some(value) if !value.is_blank() => value.strictly().map(Some),
        _ => Ok(None),
    }
}

/// The currency of an amount. 0 is no currency.
pub(crate) fn currency<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Currency, D::Error> {
    if !is_probing() {
        return Currency::deserialize(deserializer);
    }
    // For a report: the spec types a `ccy` as an integer, whatever other forms the SDK
    // reads, and one that is `null`, blank or 0 did not come.
    let value = Option::<Value>::deserialize(deserializer)?.filter(|value| !is_blank(value));
    let currency = match &value {
        Some(value) if !is_zero(value) => read_or_note(value),
        _ => {
            note_missing();
            None
        }
    };
    // Any currency keeps the probe walking past a `ccy` that did not fit.
    Ok(currency.unwrap_or(Currency::XXX))
}

/// The currency of a refund, or `None` for a missing, `null` or blank one and for 0, which
/// is reported as undocumented behaviour. Any other value that is no currency fails the
/// answer: it decides about money.
pub(crate) fn refund_currency<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<Currency>, D::Error> {
    let Some(value) = Option::<Value>::deserialize(deserializer)?.filter(|value| !is_blank(value))
    else {
        return Ok(None);
    };
    if is_zero(&value) {
        note_misfit(&value);
        return Ok(None);
    }
    if is_probing() {
        return Ok(read_or_note(&value));
    }
    Currency::deserialize(&value)
        .map(Some)
        .map_err(D::Error::custom)
}

/// The currency in `value`, or `None` and a note for the report's probe.
fn read_or_note(value: &Value) -> Option<Currency> {
    Currency::deserialize(value)
        .inspect_err(|_| note_not_integer(value))
        .ok()
}

/// Whether a text says nothing, as a missing one does.
fn is_blank(value: &Value) -> bool {
    value.as_str().is_some_and(monobank_core::is_blank)
}

/// Whether a code is 0, as a number or as text (`"0"`, `"000"`): no currency came.
pub(crate) fn is_zero(value: &Value) -> bool {
    match value {
        Value::String(text) => !text.is_empty() && text.bytes().all(|b| b == b'0'),
        value => value.as_u64() == Some(0),
    }
}

/// A field of the type `T`, or `None` for a missing, `null`, blank or unreadable one. Not for
/// what decides about money: there an unreadable value fails the answer. A repeated field in
/// it does too.
pub(crate) fn lenient<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: Deserializer<'de>,
    T: DeserializeOwned,
{
    if is_probing() {
        // What does not fit here does not fail the answer, so a report does not blame it.
        return Ok(leniently(|| Option::<T>::deserialize(deserializer))
            .ok()
            .flatten());
    }
    match Option::<AnyJson>::deserialize(deserializer)? {
        Some(value) if !value.is_blank() => value.loosely(),
        _ => Ok(None),
    }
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
        assert_eq!(rrn(r#""""#), None);
        // Digits would be lost.
        for json in ["18446744073709551616", "1.5", "true", "[]", "{}", "null"] {
            assert_eq!(rrn(json), None, "{json}");
        }
    }
}

#[cfg(all(test, feature = "tokio"))]
mod report_tests {
    use monobank_core::report::unread_reason;

    use super::*;

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Made {
        #[serde(default, rename = "invoiceId", deserialize_with = "id")]
        _invoice_id: String,
    }

    #[test]
    fn an_id_of_another_type_did_come() {
        for (value, reason) in [
            ("true", "invoiceId: expected a string, got a boolean"),
            ("1.5", "invoiceId: expected a string, got a number"),
            ("[]", "invoiceId: expected a string, got an array"),
            ("{}", "invoiceId: expected a string, got an object"),
            ("null", "invoiceId: missing"),
            (r#"" ""#, "invoiceId: missing"),
        ] {
            let body = format!(r#"{{"invoiceId":{value}}}"#);
            assert_eq!(unread_reason::<Made>(body.as_bytes()), reason, "{value}");
        }
    }

    #[derive(Deserialize)]
    struct Paid {
        #[serde(default, rename = "amount", deserialize_with = "lenient")]
        _amount: Option<i64>,
        #[serde(
            default,
            rename = "ccy",
            deserialize_with = "monobank_core::serde_helpers::readable_or_noted"
        )]
        _ccy: Option<Currency>,
        #[serde(rename = "status")]
        _status: String,
    }

    #[test]
    fn what_is_read_leniently_is_not_why_the_answer_failed() {
        for body in [r#"{"amount":"x"}"#, r#"{"ccy":"zz"}"#, r#"{"ccy":true}"#] {
            assert_eq!(
                unread_reason::<Paid>(body.as_bytes()),
                "status: missing",
                "{body}"
            );
        }
    }
}
