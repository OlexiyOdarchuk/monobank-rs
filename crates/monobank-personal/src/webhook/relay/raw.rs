//! What a filter reads from an event: the keys of protocol `relay/1`, read from the body
//! as the bank sent it.
//!
//! A relay forwards the bank's bytes, so it must select by those bytes, not by what the
//! SDK's typed model makes of them: an event the bank signed is not dropped because
//! [`StatementItem`](crate::StatementItem) cannot read it (a required field missing, a
//! fractional amount, a repeated key), and a value is not read in a form the protocol
//! does not name (`"currencyCode": "980"` is text, not the number 980).
//!
//! Only `type`, `data`, `account`, `statementItem`, `amount`, `currencyCode`, `mcc` and
//! `hold` are read. Each is missing for the filter when it is absent, of another JSON
//! type, out of range, or appears more than once in its object (keys compared after
//! unescaping): then only the filters that test it fail to match.
//!
//! Each object is split into its members as raw text first, and each member is read on
//! its own: a value `serde_json` cannot hold as a number (`1e400`, an integer of 400
//! digits) makes only its own key missing, never the whole body unreadable.

use std::borrow::Cow;
use std::fmt;

use serde::de::{DeserializeSeed, Deserializer, MapAccess, SeqAccess, Visitor};
use serde_json::Value;
use serde_json::value::RawValue;

use crate::webhook::{StatementEvent, WebhookEvent};

/// The value of `type` for a transaction.
const STATEMENT_ITEM: &str = "StatementItem";

/// The keys of an event that filters read; `None` is a key that cannot be read.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct RawEvent<'a> {
    /// `type` is the string `"StatementItem"`. Any other event matches only the empty
    /// filter.
    pub(crate) statement_item: bool,
    /// `data.account`, a string.
    pub(crate) account: Option<Cow<'a, str>>,
    /// `data.statementItem.amount`, a JSON integer that fits `i64`.
    pub(crate) amount: Option<i64>,
    /// `data.statementItem.currencyCode`, a JSON integer from 0 to 65535 (a filter's
    /// codes go to 999, so a larger one matches none).
    pub(crate) currency_code: Option<u16>,
    /// `data.statementItem.mcc`, a JSON integer from 0 to 65535 (a filter's codes go to
    /// 9999).
    pub(crate) mcc: Option<u16>,
    /// `data.statementItem.hold`, `true` or `false`.
    pub(crate) hold: Option<bool>,
}

impl RawEvent<'static> {
    /// Reads the keys from a webhook body. A body that is not JSON, or not an object,
    /// gives an event of no type: it matches only the empty filter.
    pub(crate) fn from_body(body: &[u8]) -> Self {
        let Some([kind, data]) = body_members(body, ["type", "data"]) else {
            return Self::default();
        };
        let statement_item = kind
            .and_then(read::<String>)
            .is_some_and(|kind| kind == STATEMENT_ITEM);
        if !statement_item {
            return Self::default();
        }
        let [account, item] = data
            .and_then(|data| members(data, ["account", "statementItem"]))
            .unwrap_or_default();
        let [amount, currency_code, mcc, hold] = item
            .and_then(|item| members(item, ["amount", "currencyCode", "mcc", "hold"]))
            .unwrap_or_default();
        Self {
            statement_item,
            account: account.and_then(read::<String>).map(Cow::Owned),
            amount: amount
                .and_then(read::<Value>)
                .as_ref()
                .and_then(Value::as_i64),
            currency_code: currency_code
                .and_then(read::<Value>)
                .as_ref()
                .and_then(small),
            mcc: mcc.and_then(read::<Value>).as_ref().and_then(small),
            hold: hold.and_then(read::<bool>),
        }
    }
}

impl<'a> RawEvent<'a> {
    /// The keys of an event the SDK has read already, for a filter used in code.
    pub(crate) fn from_event(event: &'a WebhookEvent) -> Self {
        match event {
            WebhookEvent::StatementItem(event) => Self::from_statement(event),
            WebhookEvent::Unknown(_) => Self::default(),
        }
    }

    /// The keys of a transaction the SDK has read already.
    pub(crate) fn from_statement(event: &'a StatementEvent) -> Self {
        let item = &event.statement_item;
        Self {
            statement_item: true,
            account: Some(Cow::Borrowed(event.account.as_str())),
            amount: Some(item.amount),
            currency_code: Some(item.currency_code.numeric()),
            mcc: Some(item.mcc.code()),
            hold: Some(item.hold),
        }
    }
}

/// The time an event carries, in Unix seconds, read as leniently as the filters'
/// keys: `data.statementItem.time`, else `data.time`, each a JSON integer. For the
/// age check of an event the SDK cannot parse.
pub(crate) fn event_time(body: &[u8]) -> Option<i64> {
    let [data] = body_members(body, ["data"])?;
    let [item, time] = members(data?, ["statementItem", "time"])?;
    let integer = |raw: &RawValue| read::<Value>(raw).as_ref().and_then(Value::as_i64);
    item.and_then(|item| members(item, ["time"]))
        .and_then(|[time]| time.and_then(integer))
        .or_else(|| time.and_then(integer))
}

/// A non-negative JSON integer that fits `u16`.
fn small(value: &Value) -> Option<u16> {
    u16::try_from(value.as_u64()?).ok()
}

/// One member's raw text read as `T`; `None` when it is not one.
fn read<T: serde::de::DeserializeOwned>(raw: &RawValue) -> Option<T> {
    serde_json::from_str(raw.get()).ok()
}

/// [`members`] of a whole body, which must be JSON with nothing after the value.
fn body_members<'a, const N: usize>(
    body: &'a [u8],
    keys: [&str; N],
) -> Option<[Option<&'a RawValue>; N]> {
    let mut deserializer = serde_json::Deserializer::from_slice(body);
    let found = Members(keys).deserialize(&mut deserializer).ok()?;
    deserializer.end().ok()?;
    found
}

/// The members `keys` of the JSON object `raw`, each as raw text: `None` for a key that
/// is absent or appears more than once (compared after unescaping). `None` overall when
/// `raw` is not an object.
fn members<'a, const N: usize>(
    raw: &'a RawValue,
    keys: [&str; N],
) -> Option<[Option<&'a RawValue>; N]> {
    let mut deserializer = serde_json::Deserializer::from_str(raw.get());
    Members(keys).deserialize(&mut deserializer).ok()?
}

/// One key of an object: absent, there once, or repeated.
#[derive(Clone, Copy)]
enum Slot<T> {
    Absent,
    Once(T),
    Repeated,
}

/// Reads an object's members as raw text, keeping those named; any other value gives
/// `None`. Raw text is only scanned, so a number `serde_json` cannot hold does not fail
/// the object.
struct Members<'k, const N: usize>([&'k str; N]);

impl<'de, const N: usize> DeserializeSeed<'de> for Members<'_, N> {
    type Value = Option<[Option<&'de RawValue>; N]>;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Self::Value, D::Error> {
        deserializer.deserialize_any(self)
    }
}

impl<'de, const N: usize> Visitor<'de> for Members<'_, N> {
    type Value = Option<[Option<&'de RawValue>; N]>;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a JSON value")
    }

    fn visit_bool<E>(self, _: bool) -> Result<Self::Value, E> {
        Ok(None)
    }

    fn visit_i64<E>(self, _: i64) -> Result<Self::Value, E> {
        Ok(None)
    }

    fn visit_u64<E>(self, _: u64) -> Result<Self::Value, E> {
        Ok(None)
    }

    fn visit_f64<E>(self, _: f64) -> Result<Self::Value, E> {
        Ok(None)
    }

    fn visit_str<E>(self, _: &str) -> Result<Self::Value, E> {
        Ok(None)
    }

    fn visit_unit<E>(self) -> Result<Self::Value, E> {
        Ok(None)
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
        while seq.next_element::<&RawValue>()?.is_some() {}
        Ok(None)
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        let mut slots = [Slot::Absent; N];
        // Unescaped, so `"\u0068old"` is a repeat of `hold`.
        while let Some(key) = map.next_key::<Cow<'de, str>>()? {
            let value = map.next_value::<&'de RawValue>()?;
            if let Some(slot) = self
                .0
                .iter()
                .position(|name| *name == key)
                .and_then(|at| slots.get_mut(at))
            {
                *slot = match slot {
                    Slot::Absent => Slot::Once(value),
                    Slot::Once(_) | Slot::Repeated => Slot::Repeated,
                };
            }
        }
        Ok(Some(slots.map(|slot| match slot {
            Slot::Once(value) => Some(value),
            Slot::Absent | Slot::Repeated => None,
        })))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(body: &str) -> RawEvent<'static> {
        RawEvent::from_body(body.as_bytes())
    }

    fn item(fields: &str) -> RawEvent<'static> {
        read(&format!(
            r#"{{"type":"StatementItem","data":{{"account":"a","statementItem":{{{fields}}}}}}}"#
        ))
    }

    #[test]
    fn reads_the_keys_filters_use() {
        let e = item(r#""id":"t","amount":-95000,"currencyCode":980,"mcc":5411,"hold":true"#);
        assert_eq!(
            e,
            RawEvent {
                statement_item: true,
                account: Some(Cow::Borrowed("a")),
                amount: Some(-95_000),
                currency_code: Some(980),
                mcc: Some(5411),
                hold: Some(true),
            }
        );
    }

    #[test]
    fn a_key_of_the_wrong_type_or_range_is_missing_and_only_it() {
        for fields in [
            r#""amount":100.5"#,
            r#""amount":100.0"#,
            r#""amount":-0"#,
            r#""amount":1e2"#,
            r#""amount":"100""#,
            r#""amount":9223372036854775808"#,
            r#""currencyCode":"980""#,
            r#""currencyCode":"UAH""#,
            r#""currencyCode":-1"#,
            r#""currencyCode":65536"#,
            r#""mcc":null"#,
            r#""mcc":65536"#,
            r#""mcc":[5411]"#,
            r#""hold":"false""#,
            r#""hold":0"#,
            r#""hold":null"#,
        ] {
            let e = item(fields);
            assert_eq!(e.account.as_deref(), Some("a"), "{fields}");
            assert_eq!(
                (e.amount, e.currency_code, e.mcc, e.hold),
                (None, None, None, None),
                "{fields}"
            );
        }
        // The other keys are still read.
        let e = item(r#""amount":1.5,"currencyCode":980,"mcc":5411,"hold":false"#);
        assert_eq!(
            (e.amount, e.currency_code, e.mcc, e.hold),
            (None, Some(980), Some(5411), Some(false))
        );
        let e = item(r#""amount":-9223372036854775808"#);
        assert_eq!(e.amount, Some(i64::MIN));
        let e = read(r#"{"type":"StatementItem","data":{"account":980}}"#);
        assert_eq!(e.account, None);
    }

    #[test]
    fn a_number_serde_json_cannot_hold_makes_only_its_own_key_missing() {
        let digits = "9".repeat(400);
        for huge in ["1e400", "-1e400", digits.as_str()] {
            // In a key filters read: that key only.
            let e = item(&format!(
                r#""amount":{huge},"currencyCode":980,"mcc":5411,"hold":false"#
            ));
            assert_eq!(
                (
                    e.account.as_deref(),
                    e.amount,
                    e.currency_code,
                    e.mcc,
                    e.hold
                ),
                (Some("a"), None, Some(980), Some(5411), Some(false)),
                "{huge}"
            );
            let e = item(&format!(r#""mcc":{huge},"hold":true"#));
            assert_eq!((e.mcc, e.hold), (None, Some(true)), "{huge}");
            let e = read(&format!(
                r#"{{"type":"StatementItem","data":{{"account":{huge},"statementItem":{{"mcc":1}}}}}}"#
            ));
            assert_eq!(
                (e.statement_item, e.account, e.mcc),
                (true, None, Some(1)),
                "{huge}"
            );
            let e = read(&format!(
                r#"{{"type":"StatementItem","data":{{"account":"a","statementItem":{huge}}}}}"#
            ));
            assert_eq!(
                (e.statement_item, e.account.as_deref(), e.mcc),
                (true, Some("a"), None),
                "{huge}"
            );
            // Anywhere else: nothing.
            let e = item(&format!(r#""balance":{huge},"mcc":1,"extra":[{huge}]"#));
            assert_eq!(
                (e.account.as_deref(), e.mcc),
                (Some("a"), Some(1)),
                "{huge}"
            );
            let e = read(&format!(
                r#"{{"type":"StatementItem","x":{huge},"data":{{"account":"a","y":{{"z":{huge}}}}}}}"#
            ));
            assert_eq!(e.account.as_deref(), Some("a"), "{huge}");
        }
    }

    #[test]
    fn the_time_is_read_as_leniently_as_the_keys() {
        let at = |body: &str| event_time(body.as_bytes());
        assert_eq!(
            at(
                r#"{"type":"StatementItem","data":{"account":1e400,"statementItem":{"amount":1e400,"time":1554466347}}}"#
            ),
            Some(1_554_466_347)
        );
        assert_eq!(
            at(r#"{"type":"X","data":{"statementItem":{"time":1e400},"time":5}}"#),
            Some(5)
        );
        assert_eq!(at(r#"{"type":"X","data":{"time":7}}"#), Some(7));
        assert_eq!(
            at(r#"{"data":{"statementItem":{"time":1,"time":1}}}"#),
            None
        );
        assert_eq!(at(r#"{"data":{"statementItem":{"time":"1"}}}"#), None);
        assert_eq!(at("not json"), None);
    }

    #[test]
    fn a_repeated_key_is_missing_and_only_it() {
        let e = item(r#""mcc":5411,"amount":-1,"mcc":5411,"hold":false"#);
        assert_eq!((e.mcc, e.amount, e.hold), (None, Some(-1), Some(false)));
        // Compared after unescaping.
        let e = item(r#""hold":true,"\u0068old":true,"mcc":1"#);
        assert_eq!((e.hold, e.mcc), (None, Some(1)));
        // A key repeated three times is still repeated.
        let e = item(r#""hold":true,"hold":true,"hold":true"#);
        assert_eq!(e.hold, None);
        // A repeated `account` or `statementItem` makes its own keys missing.
        let e = read(
            r#"{"type":"StatementItem","data":{"account":"a","account":"a","statementItem":{"mcc":1}}}"#,
        );
        assert_eq!((e.account, e.mcc), (None, Some(1)));
        let e = read(
            r#"{"type":"StatementItem","data":{"account":"a","statementItem":{"mcc":1},"statementItem":{"mcc":1}}}"#,
        );
        assert_eq!((e.account.as_deref(), e.mcc), (Some("a"), None));
        // A repeated `data` or `type`: nothing a filter tests is there.
        let e = read(r#"{"type":"StatementItem","data":{"account":"a"},"data":{"account":"a"}}"#);
        assert_eq!(
            e,
            RawEvent {
                statement_item: true,
                ..RawEvent::default()
            }
        );
        let e = read(r#"{"type":"StatementItem","type":"StatementItem","data":{"account":"a"}}"#);
        assert_eq!(e, RawEvent::default());
        // Keys of other names, repeated or not, change nothing.
        let e = item(r#""id":"t","id":"t","mcc":1,"description":"x","description":"y""#);
        assert_eq!(e.mcc, Some(1));
    }

    #[test]
    fn other_types_and_bodies_that_are_not_events_have_no_keys() {
        for body in [
            r#"{"type":"AccountUpdate","data":{"account":"a","statementItem":{"mcc":1}}}"#,
            r#"{"type":"statementitem","data":{"account":"a"}}"#,
            r#"{"type":null,"data":{"account":"a"}}"#,
            r#"{"data":{"account":"a"}}"#,
            r#"[{"type":"StatementItem"}]"#,
            r#"{"type":"StatementItem","data":{}} trailing"#,
            "not json",
            "",
        ] {
            assert_eq!(read(body), RawEvent::default(), "{body}");
        }
        // `data` or `statementItem` of another JSON type: the type is still read.
        for body in [
            r#"{"type":"StatementItem","data":[{"account":"a"}]}"#,
            r#"{"type":"StatementItem","data":null}"#,
            r#"{"type":"StatementItem"}"#,
        ] {
            assert_eq!(
                read(body),
                RawEvent {
                    statement_item: true,
                    ..RawEvent::default()
                },
                "{body}"
            );
        }
        let e = read(r#"{"type":"StatementItem","data":{"account":"a","statementItem":"x"}}"#);
        assert_eq!(e.account.as_deref(), Some("a"));
        assert_eq!(e.mcc, None);
    }

    #[test]
    fn the_typed_event_gives_the_same_keys_as_its_body() {
        let body = r#"{"type":"StatementItem","data":{"account":"kKGVoZuHWzqVoZuH","statementItem":{"id":"ZuHWzqkKGVo=","time":1554466347,"description":"Покупка щастя","mcc":7997,"originalMcc":7997,"hold":false,"amount":-95000,"operationAmount":-95000,"currencyCode":980,"commissionRate":0,"cashbackAmount":19000,"balance":10050000}}}"#;
        let event = crate::webhook::parse(body.as_bytes()).unwrap();
        assert_eq!(RawEvent::from_event(&event), read(body));
    }
}
