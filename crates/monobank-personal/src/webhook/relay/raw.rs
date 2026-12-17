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
//! unescaping): then only the filters that test it fail to match. Every other key, and
//! everything else in the body, is skipped unread.

use std::borrow::Cow;
use std::fmt;
use std::marker::PhantomData;

use serde::Deserialize;
use serde::de::{Deserializer, IgnoredAny, MapAccess, SeqAccess, Visitor};
use serde_json::Value;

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
        let Ok(Object::Map(envelope)) = serde_json::from_slice::<Object<Envelope>>(body) else {
            return Self::default();
        };
        let statement_item =
            matches!(envelope.kind.once(), Some(Value::String(kind)) if kind == STATEMENT_ITEM);
        if !statement_item {
            return Self::default();
        }
        let Some(Object::Map(data)) = envelope.data.once() else {
            return Self {
                statement_item,
                ..Self::default()
            };
        };
        let account = match data.account.once() {
            Some(Value::String(account)) => Some(Cow::Owned(account)),
            _ => None,
        };
        let item = match data.statement_item.once() {
            Some(Object::Map(item)) => item,
            _ => Item::default(),
        };
        Self {
            statement_item,
            account,
            amount: item.amount.once().as_ref().and_then(Value::as_i64),
            currency_code: item.currency_code.once().as_ref().and_then(small),
            mcc: item.mcc.once().as_ref().and_then(small),
            hold: item.hold.once().as_ref().and_then(Value::as_bool),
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

/// A non-negative JSON integer that fits `u16`.
fn small(value: &Value) -> Option<u16> {
    u16::try_from(value.as_u64()?).ok()
}

/// One key of an object: absent, there once, or repeated.
#[derive(Default)]
enum Slot<T> {
    #[default]
    Absent,
    Once(T),
    Repeated,
}

impl<T> Slot<T> {
    fn put(&mut self, value: T) {
        *self = match self {
            Self::Absent => Self::Once(value),
            Self::Once(_) | Self::Repeated => Self::Repeated,
        };
    }

    fn once(self) -> Option<T> {
        match self {
            Self::Once(value) => Some(value),
            Self::Absent | Self::Repeated => None,
        }
    }
}

/// The keys read from one object; every other key is skipped.
trait Keys: Default {
    fn read<'de, A: MapAccess<'de>>(&mut self, key: &str, map: &mut A) -> Result<(), A::Error>;
}

/// The top level: `type` and `data`.
#[derive(Default)]
struct Envelope {
    kind: Slot<Value>,
    data: Slot<Object<Data>>,
}

impl Keys for Envelope {
    fn read<'de, A: MapAccess<'de>>(&mut self, key: &str, map: &mut A) -> Result<(), A::Error> {
        match key {
            "type" => self.kind.put(map.next_value()?),
            "data" => self.data.put(map.next_value()?),
            _ => {
                map.next_value::<IgnoredAny>()?;
            }
        }
        Ok(())
    }
}

/// `data`: `account` and `statementItem`.
#[derive(Default)]
struct Data {
    account: Slot<Value>,
    statement_item: Slot<Object<Item>>,
}

impl Keys for Data {
    fn read<'de, A: MapAccess<'de>>(&mut self, key: &str, map: &mut A) -> Result<(), A::Error> {
        match key {
            "account" => self.account.put(map.next_value()?),
            "statementItem" => self.statement_item.put(map.next_value()?),
            _ => {
                map.next_value::<IgnoredAny>()?;
            }
        }
        Ok(())
    }
}

/// `statementItem`: the four keys filters test.
#[derive(Default)]
struct Item {
    amount: Slot<Value>,
    currency_code: Slot<Value>,
    mcc: Slot<Value>,
    hold: Slot<Value>,
}

impl Keys for Item {
    fn read<'de, A: MapAccess<'de>>(&mut self, key: &str, map: &mut A) -> Result<(), A::Error> {
        let slot = match key {
            "amount" => &mut self.amount,
            "currencyCode" => &mut self.currency_code,
            "mcc" => &mut self.mcc,
            "hold" => &mut self.hold,
            _ => {
                map.next_value::<IgnoredAny>()?;
                return Ok(());
            }
        };
        slot.put(map.next_value()?);
        Ok(())
    }
}

/// An object read for its keys `T`, or any other JSON value (skipped), so a value of
/// the wrong type makes only its own keys missing, not the whole body unreadable.
enum Object<T> {
    Map(T),
    Other,
}

impl<'de, T: Keys> Deserialize<'de> for Object<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(ObjectVisitor(PhantomData))
    }
}

struct ObjectVisitor<T>(PhantomData<T>);

impl<'de, T: Keys> Visitor<'de> for ObjectVisitor<T> {
    type Value = Object<T>;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a JSON value")
    }

    fn visit_bool<E>(self, _: bool) -> Result<Self::Value, E> {
        Ok(Object::Other)
    }

    fn visit_i64<E>(self, _: i64) -> Result<Self::Value, E> {
        Ok(Object::Other)
    }

    fn visit_u64<E>(self, _: u64) -> Result<Self::Value, E> {
        Ok(Object::Other)
    }

    fn visit_f64<E>(self, _: f64) -> Result<Self::Value, E> {
        Ok(Object::Other)
    }

    fn visit_str<E>(self, _: &str) -> Result<Self::Value, E> {
        Ok(Object::Other)
    }

    fn visit_unit<E>(self) -> Result<Self::Value, E> {
        Ok(Object::Other)
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
        while seq.next_element::<IgnoredAny>()?.is_some() {}
        Ok(Object::Other)
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        let mut keys = T::default();
        // Unescaped, so `"\u0068old"` is a repeat of `hold`.
        while let Some(key) = map.next_key::<String>()? {
            keys.read(&key, &mut map)?;
        }
        Ok(Object::Map(keys))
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
