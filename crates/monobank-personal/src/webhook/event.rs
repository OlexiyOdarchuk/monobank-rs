//! What the bank sends to the webhook: `{"type": ..., "data": ...}`.

use alloc::borrow::Cow;
use core::fmt;

use monobank_core::webhook::{DedupKey, InvalidBody, refuse_repeated_keys};
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;
use sha2::{Digest as _, Sha256};

use super::payment::{PaymentEvent, is_payment};
use super::unparsed::UnparsedEvent;
use crate::client_info::AccountId;
use crate::prelude::*;
use crate::statement::StatementItem;

/// The value of `type` for a transaction.
pub(super) const STATEMENT_ITEM: &str = "StatementItem";

/// An event the bank sent to the webhook, from [`parse`] or a
/// [`Receiver`](super::Receiver).
///
/// The spec documents one type, `StatementItem`: a new transaction on one of the
/// client's accounts or jars, and one body without a type, the final state of a
/// [`Payment`](Self::Payment). A transfer between two of the client's own
/// accounts gives two events, one per account (observed on 2026-12-16). Another type
/// the bank may add later is [`Unknown`](Self::Unknown), not an error, so a new kind
/// of event never makes the receiver answer 400. A signed body the SDK cannot parse
/// reaches the handler as [`Unparsed`](Self::Unparsed): store it and alert, and send
/// its [report](UnparsedEvent::report). So does one that names a key twice, or has no
/// transaction or payment id, status, amount or currency: it never looks like a payment.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
#[allow(
    clippy::large_enum_variant,
    reason = "one event per request, moved once into the handler; a Box would only make matching clumsier"
)]
pub enum WebhookEvent {
    /// `type: "StatementItem"`: a transaction.
    StatementItem(StatementEvent),
    /// The final state of a payment made through the API without a callback URL of its
    /// own, on a personal webhook. It has no `type`.
    Payment(PaymentEvent),
    /// A `type` the SDK does not know yet, with its `data` as JSON.
    Unknown(UnknownEvent),
    /// A signed body the SDK cannot parse (a value of another JSON type, a field
    /// missing, not JSON at all), with its raw bytes and the reason. Only a
    /// [`Receiver`](super::Receiver) gives it; [`parse`] returns an error instead.
    Unparsed(UnparsedEvent),
}

impl WebhookEvent {
    /// The `type` of the event as the bank sent it, such as `"StatementItem"`; empty
    /// for a [`Payment`](Self::Payment), which has none, and for
    /// [`Unparsed`](Self::Unparsed), whose type could not be read as such.
    #[must_use]
    pub fn event_type(&self) -> &str {
        match self {
            Self::StatementItem(_) => STATEMENT_ITEM,
            Self::Unknown(event) => event.event_type(),
            Self::Payment(_) | Self::Unparsed(_) => "",
        }
    }

    /// The transaction, if the event is one.
    #[must_use]
    pub fn as_statement_item(&self) -> Option<&StatementEvent> {
        match self {
            Self::StatementItem(event) => Some(event),
            Self::Payment(_) | Self::Unknown(_) | Self::Unparsed(_) => None,
        }
    }

    /// The final state of a payment, if the event is one.
    #[must_use]
    pub fn as_payment(&self) -> Option<&PaymentEvent> {
        match self {
            Self::Payment(event) => Some(event),
            Self::StatementItem(_) | Self::Unknown(_) | Self::Unparsed(_) => None,
        }
    }
}

/// How redeliveries are recognised:
///
/// - a transaction: `account|id`, the account and the transaction's `id`. The account
///   was made part of it because one transfer between the client's own accounts gives
///   two events, one per account, and nothing then said their ids differ. monobank's
///   support said on 2026-12-23 that transaction ids are unique, also across a client's
///   accounts; the account stays in the key all the same.
/// - a [`Payment`](WebhookEvent::Payment): `payment|<hex SHA-256 of the body>`.
/// - an [`Unknown`](WebhookEvent::Unknown) event: `unknown|<type>|<hex SHA-256 of
///   its data as sent>`, so a replay of a type the SDK does not know yet is not
///   processed again. One without `data` has no key and is always new.
/// - an [`Unparsed`](WebhookEvent::Unparsed) event: `body|<hex SHA-256 of the body>`,
///   as nothing in it can be read reliably.
///
/// In a store each begins with the API's name, `personal|` or `corporate|`, so receivers
/// of several APIs can share one.
///
/// Never use `X-Sign` as the key: one event has several valid signatures (raw or DER,
/// either `s`).
impl DedupKey for WebhookEvent {
    fn dedup_key(&self) -> Option<Cow<'_, str>> {
        match self {
            Self::StatementItem(event) => {
                let account = event.account.as_str();
                let id = event.statement_item.id.as_str();
                if account.is_empty() || id.is_empty() {
                    None
                } else {
                    Some(Cow::Owned(format!("{account}|{id}")))
                }
            }
            Self::Payment(event) => Some(Cow::Owned(event.dedup_key())),
            Self::Unknown(event) => event.dedup_key.as_deref().map(Cow::Borrowed),
            Self::Unparsed(event) => Some(Cow::Owned(event.dedup_key())),
        }
    }
}

/// The bank's envelope for the types it sends, `{"type": ..., "data": ...}`, with an
/// [`Unknown`](WebhookEvent::Unknown) event's `data` written as it was sent; the body of a
/// [`Payment`](WebhookEvent::Payment) as it was sent; and the SDK's
/// own `{"unparsed": "<base64 of the body>"}` for an [`Unparsed`](WebhookEvent::Unparsed)
/// one, whose body may not be JSON at all (maintainer, 2026-12-24, #102). So an event
/// can go through a queue: `Deserialize` reads the envelope as [`parse`] does and
/// rebuilds an unparsed event with [`UnparsedEvent::from_body`].
///
/// The form is JSON: use it with `serde_json` (`to_string`, `to_value` and back). The
/// [dedup key](DedupKey) belongs to the delivery and is made before the event is
/// handed on: after a trip through `serde_json::Value`, which does not keep the
/// spacing of `data`, an unknown event's key may differ, while the event is still equal
/// to the one sent ([`UnknownEvent`] compares its type and data).
///
/// The form uses the bank's field names, not the bank's exact bytes: a transaction
/// comes back with the fields the SDK models (a missing `description` as `""`, fields
/// it does not model dropped); only an unknown event's `data` is written as sent.
///
/// Serializing an [`Unparsed`](WebhookEvent::Unparsed) event marks it as seen, as
/// [`UnparsedEvent::body`] does: it hands the body over to whoever stores it (a
/// queue), so [`Receiver::handle`](super::Receiver::handle) does not warn that the
/// handler ignored it (decided while the maintainer was away, 2026-12-24).
impl Serialize for WebhookEvent {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeStruct as _;
        match self {
            Self::StatementItem(event) => {
                let mut out = serializer.serialize_struct("WebhookEvent", 2)?;
                out.serialize_field("type", STATEMENT_ITEM)?;
                out.serialize_field("data", event)?;
                out.end()
            }
            Self::Payment(event) => event.raw().serialize(serializer),
            Self::Unknown(event) => {
                let mut out = serializer
                    .serialize_struct("WebhookEvent", 1 + usize::from(event.raw.is_some()))?;
                out.serialize_field("type", &event.event_type)?;
                match &event.raw {
                    Some(raw) => out.serialize_field("data", raw)?,
                    None => out.skip_field("data")?,
                }
                out.end()
            }
            Self::Unparsed(event) => {
                use base64::Engine as _;
                let mut out = serializer.serialize_struct("WebhookEvent", 1)?;
                // `body()` marks it as seen: the body goes to whoever stores the form.
                let body = base64::engine::general_purpose::STANDARD.encode(event.body());
                out.serialize_field(UNPARSED, &body)?;
                out.end()
            }
        }
    }
}

/// The key of the SDK's form of an unparsed event.
const UNPARSED: &str = "unparsed";

impl<'de> Deserialize<'de> for WebhookEvent {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        use serde::de::Error as _;

        #[derive(Deserialize)]
        struct Form<'a> {
            #[serde(rename = "type", borrow, default)]
            event_type: Option<&'a RawValue>,
            #[serde(borrow, default)]
            unparsed: Option<Cow<'a, str>>,
        }

        // The whole text first, so `parse` reads the envelope exactly as it reads the
        // bank's body, and an unknown event keeps its `data` as written.
        let raw = Box::<RawValue>::deserialize(deserializer)?;
        let form: Form<'_> = serde_json::from_str(raw.get())
            .map_err(|_| D::Error::custom("not a webhook event: expected a JSON object"))?;
        match (form.event_type, form.unparsed) {
            (None, Some(body)) => {
                use base64::Engine as _;
                let body = base64::engine::general_purpose::STANDARD
                    .decode(body.as_bytes())
                    .map_err(|_| D::Error::custom("the unparsed event's body is not base64"))?;
                Ok(Self::Unparsed(UnparsedEvent::from_body(&body)))
            }
            (Some(_), Some(_)) => Err(D::Error::custom(
                "not a webhook event: both `type` and `unparsed`",
            )),
            // `InvalidBody` never quotes the body.
            _ => parse(raw.get().as_bytes()).map_err(D::Error::custom),
        }
    }
}

/// A new transaction: the `data` of a `StatementItem` event.
///
/// `statement_item` is the row as [`Client::statement`](crate::Client::statement)
/// gives it; the currency of its `amount` and `balance` is the account's, which is
/// not in the event (see [`StatementItem`]). `Debug` hides the account id and the
/// row's personal data.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
pub struct StatementEvent {
    /// The account or jar the transaction is on (`account`).
    pub account: AccountId,
    /// The transaction (`statementItem`).
    pub statement_item: StatementItem,
}

/// An event of a `type` the SDK does not know yet.
///
/// `Debug` shows the type only: `data` may hold personal data. Two events are equal
/// when their type and data are; the dedup key is not compared, as it depends on how
/// the data was written (see [`WebhookEvent`]'s `Serialize`).
#[derive(Clone)]
pub struct UnknownEvent {
    event_type: String,
    data: serde_json::Value,
    /// `data` as sent, written back by `Serialize`; `None` without data.
    raw: Option<Box<RawValue>>,
    /// `unknown|<type>|<hex SHA-256 of the raw data>`, made while the raw data is at
    /// hand; `None` without data.
    dedup_key: Option<String>,
}

impl UnknownEvent {
    /// The `type` as the bank sent it.
    #[must_use]
    pub fn event_type(&self) -> &str {
        &self.event_type
    }

    /// The `data`, or `null` if the event had none.
    #[must_use]
    pub fn data(&self) -> &serde_json::Value {
        &self.data
    }
}

impl PartialEq for UnknownEvent {
    fn eq(&self, other: &Self) -> bool {
        self.event_type == other.event_type && self.data == other.data
    }
}

impl fmt::Debug for UnknownEvent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("UnknownEvent")
            .field("event_type", &self.event_type)
            .finish_non_exhaustive()
    }
}

/// Reads an event from the body of a webhook.
///
/// It does not check the signature: call it only on a body that
/// [`verify`](super::verify) accepted, or use [`Receiver`](super::Receiver), which
/// does both. The body is `{"type": "StatementItem", "data": {"account": "...",
/// "statementItem": {...}}}` (the spec, `POST /personal/webhook`); another `type` is
/// kept as [`WebhookEvent::Unknown`], and an object with a `paymentId` and no `type` is a
/// [`WebhookEvent::Payment`].
///
/// ```
/// use monobank_personal::webhook::{WebhookEvent, parse};
///
/// let body = r#"{"type":"StatementItem","data":{"account":"kKGVoZuHWzqVoZuH",
///     "statementItem":{"id":"ZuHWzqkKGVo=","time":1554466347,"description":"Покупка щастя",
///     "mcc":7997,"originalMcc":7997,"hold":false,"amount":-95000,"operationAmount":-95000,
///     "currencyCode":980,"commissionRate":0,"cashbackAmount":19000,"balance":10050000}}}"#;
/// let event = parse(body.as_bytes())?;
/// let WebhookEvent::StatementItem(event) = event else {
///     return Ok(());
/// };
/// assert_eq!(event.statement_item.amount, -95000);
/// # Ok::<(), monobank_core::webhook::InvalidBody>(())
/// ```
///
/// # Errors
///
/// [`InvalidBody`] if the body is not JSON, has neither a `type` nor a `paymentId`, names
/// a key twice in one object at any depth (one the SDK does not read too), or is a transaction or a payment of another shape or without its id. Its `Display` and `Debug` never quote the body.
pub fn parse(body: &[u8]) -> Result<WebhookEvent, InvalidBody> {
    let event = read(body)?;
    // Whether the models read the key or not; those that keep raw JSON do not look.
    refuse_repeated_keys(body)?;
    Ok(event)
}

fn read(body: &[u8]) -> Result<WebhookEvent, InvalidBody> {
    #[derive(Deserialize)]
    struct Head<'a> {
        #[serde(rename = "type", borrow)]
        event_type: Cow<'a, str>,
    }
    #[derive(Deserialize)]
    struct Body<T> {
        data: T,
    }

    if is_payment(body) {
        return PaymentEvent::read(body).map(WebhookEvent::Payment);
    }
    // Two passes over a body of a few kilobytes: the first finds the type, so the
    // second reports errors at their place in the body.
    let head: Head<'_> = serde_json::from_slice(body).map_err(InvalidBody::json)?;
    if head.event_type == STATEMENT_ITEM {
        let body: Body<StatementEvent> = serde_json::from_slice(body).map_err(InvalidBody::json)?;
        if blank_id(&body.data).is_some() {
            return Err(InvalidBody::new(
                "the account or the transaction's id is empty",
            ));
        }
        Ok(WebhookEvent::StatementItem(body.data))
    } else {
        #[derive(Deserialize)]
        struct Raw<'a> {
            #[serde(borrow)]
            data: Option<&'a RawValue>,
        }
        let raw: Raw<'_> = serde_json::from_slice(body).map_err(InvalidBody::json)?;
        let (data, dedup_key) = match raw.data {
            None => (serde_json::Value::Null, None),
            Some(raw) => {
                let data = serde_json::from_str(raw.get()).map_err(InvalidBody::json)?;
                // The bytes as sent, not the parsed value: the key must not depend on
                // how this version of the SDK would write the JSON.
                let digest = Sha256::digest(raw.get().as_bytes());
                let key = format!("unknown|{}|{}", head.event_type, hex(&digest));
                (data, Some(key))
            }
        };
        Ok(WebhookEvent::Unknown(UnknownEvent {
            event_type: head.event_type.into_owned(),
            data,
            raw: raw.data.map(RawValue::to_owned),
            dedup_key,
        }))
    }
}

/// The id of a transaction event that is there and names nothing, by its path. Without
/// both, a redelivery could not be told from another transaction.
pub(super) fn blank_id(event: &StatementEvent) -> Option<&'static str> {
    if event.account.as_str().trim().is_empty() {
        Some("data.account")
    } else if event.statement_item.id.as_str().trim().is_empty() {
        Some("data.statementItem.id")
    } else {
        None
    }
}

/// Lowercase hex of `bytes`.
pub(super) fn hex(bytes: &[u8]) -> String {
    use core::fmt::Write as _;
    let mut text = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        // Writing to a `String` never fails.
        let _ = write!(text, "{byte:02x}");
    }
    text
}

#[cfg(test)]
mod tests {
    use monobank_types::Currency;

    use crate::Money;
    use crate::payment::PaymentState;
    use crate::webhook::UnparsedEvent;

    use super::*;

    /// The spec's example of `StatementItem` in the envelope the spec describes.
    const SPEC_EVENT: &str = r#"{"type":"StatementItem","data":{"account":"kKGVoZuHWzqVoZuH","statementItem":{"id":"ZuHWzqkKGVo=","time":1554466347,"description":"Покупка щастя","mcc":7997,"originalMcc":7997,"hold":false,"amount":-95000,"operationAmount":-95000,"currencyCode":980,"commissionRate":0,"cashbackAmount":19000,"balance":10050000,"comment":"За каву","receiptId":"XXXX-XXXX-XXXX-XXXX","invoiceId":"2103.в.27","counterEdrpou":"3096889974","counterIban":"UA898999980000355639201001404","counterName":"ТОВАРИСТВО З ОБМЕЖЕНОЮ ВІДПОВІДАЛЬНІСТЮ «ВОРОНА»"}}}"#;

    #[test]
    fn parses_the_spec_example() {
        let event = parse(SPEC_EVENT.as_bytes()).unwrap();
        assert_eq!(event.event_type(), "StatementItem");
        let item = event.as_statement_item().unwrap();
        assert_eq!(item.account.as_str(), "kKGVoZuHWzqVoZuH");
        let row = &item.statement_item;
        assert_eq!(row.id.as_str(), "ZuHWzqkKGVo=");
        assert_eq!(row.time.as_second(), 1_554_466_347);
        assert_eq!(row.amount, -95_000);
        assert_eq!(row.currency_code, Currency::UAH);
        assert_eq!(row.comment.as_deref(), Some("За каву"));
        assert_eq!(
            event.dedup_key().as_deref(),
            Some("kKGVoZuHWzqVoZuH|ZuHWzqkKGVo=")
        );
    }

    #[test]
    fn debug_hides_personal_data() {
        let event = parse(SPEC_EVENT.as_bytes()).unwrap();
        let shown = format!("{event:?}");
        for private in ["kKGVoZuHWzqVoZuH", "Покупка", "За каву", "ВОРОНА", "XXXX-"]
        {
            assert!(!shown.contains(private), "{private} in {shown}");
        }
        let unknown = parse(br#"{"type":"Other","data":{"name":"Taras Shevchenko"}}"#).unwrap();
        let shown = format!("{unknown:?}");
        assert!(!shown.contains("Taras"), "{shown}");
        assert!(shown.contains("Other"), "{shown}");
    }

    #[test]
    fn unknown_types_are_kept() {
        let event = parse(br#"{"type":"CardBlocked","data":{"card":"x"}}"#).unwrap();
        let WebhookEvent::Unknown(unknown) = &event else {
            panic!("{event:?}");
        };
        assert_eq!(unknown.event_type(), "CardBlocked");
        assert_eq!(unknown.data()["card"], "x");
        // SHA-256 of `{"card":"x"}`, the data as sent.
        assert_eq!(
            event.dedup_key().as_deref(),
            Some(
                "unknown|CardBlocked|5f177d04df515280007c78e9a074c9c4935f65b7d7fa7cd79d4c4e7f514294e2"
            )
        );
        // Other data, or the same data written otherwise, is another key.
        let other = parse(br#"{"type":"CardBlocked","data":{"card":"y"}}"#).unwrap();
        assert_ne!(other.dedup_key(), event.dedup_key());
        let spaced = parse(br#"{"type":"CardBlocked","data":{"card": "x"}}"#).unwrap();
        assert_ne!(spaced.dedup_key(), event.dedup_key());
        // No data at all is still an event, without a key.
        let event = parse(br#"{"type":"Ping"}"#).unwrap();
        assert_eq!(event.event_type(), "Ping");
        assert_eq!(event.dedup_key(), None);
        // The type is matched exactly.
        let event = parse(br#"{"type":"statementitem","data":{}}"#).unwrap();
        assert!(matches!(event, WebhookEvent::Unknown(_)));
    }

    /// The body of `/personal/payment/status` (the spec's `ClientPaymentStatus`).
    const PAYMENT: &str = r#"{"paymentId":"p-1","externalId":"order-7","status":"success","amount":15000,"ccy":980,"purpose":"Taras Shevchenko","modified":"2026-12-18T10:00:00Z"}"#;

    #[test]
    fn the_final_state_of_a_payment_is_an_event_of_its_own() {
        let event = parse(PAYMENT.as_bytes()).unwrap();
        assert_eq!(event.event_type(), "");
        assert!(event.as_statement_item().is_none());
        let payment = event.as_payment().unwrap();
        assert_eq!(payment.status().payment_id.as_str(), "p-1");
        assert_eq!(payment.status().status, PaymentState::Success);
        assert_eq!(payment.amount(), Money::new(15_000, Currency::UAH));
        // The digest is `sha256sum`'s.
        assert_eq!(
            event.dedup_key().as_deref(),
            Some("payment|b7e94c966a38f6d21ca948bf0fa02074f9810b2a8485a9b646f5663ee20ffd62")
        );
        let shown = format!("{event:?}");
        assert!(
            !shown.contains("Taras") && !shown.contains("15000"),
            "{shown}"
        );
        // Through a queue, as sent.
        let form = serde_json::to_string(&event).unwrap();
        assert_eq!(form, PAYMENT);
        assert_eq!(serde_json::from_str::<WebhookEvent>(&form).unwrap(), event);
        // The four it cannot do without are enough.
        let least = r#"{"paymentId":"p-1","status":"failed","amount":1,"ccy":980}"#;
        assert!(parse(least.as_bytes()).unwrap().as_payment().is_some());
        // With a `type` it is an event of that type.
        let typed =
            r#"{"type":"Payment","paymentId":"p-1","status":"success","amount":1,"ccy":980}"#;
        assert!(matches!(
            parse(typed.as_bytes()),
            Ok(WebhookEvent::Unknown(_))
        ));
    }

    #[test]
    fn a_payment_without_its_id_status_amount_or_currency_is_none() {
        for (from, to, reason) in [
            (r#""p-1""#, r#"" ""#, "paymentId: empty"),
            (r#""p-1""#, "null", "paymentId: expected a string, got null"),
            (r#""success""#, r#""""#, "status: empty"),
            (r#""status":"success","#, "", "status: missing"),
            (r#""amount":15000,"#, "", "amount: missing"),
            ("15000", "null", "amount: expected an integer, got null"),
            (
                "15000",
                r#""15000""#,
                "amount: expected an integer, got a string",
            ),
            (r#""ccy":980,"#, "", "ccy: missing"),
            ("980", "0", "ccy: an integer this SDK does not accept"),
            ("980", "1000", "ccy: an integer this SDK does not accept"),
            (
                r#""amount":15000"#,
                r#""amount":15000,"amount":1"#,
                "amount: repeated",
            ),
            (
                r#""paymentId":"p-1""#,
                r#""paymentId":"p-1","paymentId":"p-2""#,
                "paymentId: repeated",
            ),
        ] {
            assert!(PAYMENT.contains(from));
            let body = PAYMENT.replacen(from, to, 1);
            assert!(parse(body.as_bytes()).is_err(), "{body}");
            let event = UnparsedEvent::from_body(body.as_bytes());
            assert_eq!(event.reason(), reason, "{body}");
        }
    }

    #[test]
    fn a_transaction_without_an_id_is_no_event() {
        for (from, reason) in [
            ("ZuHWzqkKGVo=", "data.statementItem.id: empty"),
            ("kKGVoZuHWzqVoZuH", "data.account: empty"),
        ] {
            let body = SPEC_EVENT.replacen(from, " ", 1);
            assert!(parse(body.as_bytes()).is_err());
            assert_eq!(UnparsedEvent::from_body(body.as_bytes()).reason(), reason);
        }
    }

    #[test]
    fn a_key_that_came_twice_is_no_event_however_deep() {
        for (body, reason) in [
            (
                SPEC_EVENT.replacen(r#""amount":-95000"#, r#""amount":-95000,"amount":95000"#, 1),
                "data.statementItem.amount: repeated",
            ),
            (
                // The reason is the first thing that stops the reader, here the `null`.
                SPEC_EVENT.replacen(r#""data":{"#, r#""data":null,"data":{"#, 1),
                "data: expected an object, got null",
            ),
            (
                r#"{"type":"Other","data":{"id":1,"id":2}}"#.to_owned(),
                "data.?: repeated",
            ),
            (
                r#"{"type":"Other","data":[{"name":{"id":1,"id":2}}]}"#.to_owned(),
                "data[0]: repeated",
            ),
            (
                r#"{"type":"Other","data":1,"data":2}"#.to_owned(),
                "data: repeated",
            ),
            // Keys the SDK does not read, in an event it does.
            (
                SPEC_EVENT.replacen('{', r#"{"x":1,"x":2,"#, 1),
                "?: repeated",
            ),
            (
                SPEC_EVENT.replacen(r#""data":{"#, r#""data":{"x":{"y":1,"y":2},"#, 1),
                "data: repeated",
            ),
            (
                PAYMENT.replacen('{', r#"{"x":[{"y":1,"\u0079":2}],"#, 1),
                "body: repeated",
            ),
        ] {
            assert!(parse(body.as_bytes()).is_err(), "{body}");
            assert_eq!(
                UnparsedEvent::from_body(body.as_bytes()).reason(),
                reason,
                "{body}"
            );
        }
        // One name in two objects is no repeat.
        let body = r#"{"type":"Other","data":[{"id":1},{"id":1,"in":{"id":1}}]}"#;
        assert!(parse(body.as_bytes()).is_ok());
    }

    #[test]
    fn malformed_bodies_are_errors_without_their_content() {
        for body in [
            &b"not json"[..],
            b"",
            b"[]",
            br#"{"data":{}}"#,
            br#"{"type":"StatementItem"}"#,
            br#"{"type":"StatementItem","data":{"account":"a"}}"#,
            br#"{"type":"StatementItem","data":{"account":"a","statementItem":{"id":"Taras Shevchenko"}}}"#,
            br#"{"type":7}"#,
        ] {
            let error = parse(body).unwrap_err();
            let shown = format!("{error} {error:?}");
            assert!(!shown.contains("Taras"), "{shown}");
        }
    }

    #[test]
    fn an_escaped_type_is_read() {
        // `\u0049` is `I`: the type is compared after JSON unescaping.
        let event = parse(br#"{"type":"Statement\u0049tem","data":{"account":"a","statementItem":{"id":"i","time":1,"mcc":1,"originalMcc":1,"hold":false,"amount":1,"operationAmount":1,"currencyCode":980,"commissionRate":0,"cashbackAmount":0,"balance":1}}}"#).unwrap();
        assert!(event.as_statement_item().is_some());
        assert_eq!(event.dedup_key().as_deref(), Some("a|i"));
    }

    /// Every variant, as JSON text and through `serde_json::Value` (what Laravel's
    /// queue does): the same value comes back. The expected forms are the bank's
    /// envelope (the spec, `POST /personal/webhook`) and, for an unparsed body, the
    /// SDK's own `{"unparsed": base64}` (maintainer, 2026-12-24).
    fn every_variant() -> Vec<(&'static str, WebhookEvent)> {
        vec![
            ("spec example", parse(SPEC_EVENT.as_bytes()).unwrap()),
            (
                "unknown with data",
                parse(br#"{"type":"CardBlocked","data":{"card":"x","n":[1,2.5,null]}}"#).unwrap(),
            ),
            (
                "unknown with spaced data",
                parse(br#"{"type":"CardBlocked","data":{"card": "x"}}"#).unwrap(),
            ),
            (
                "unknown without data",
                parse(br#"{"type":"Ping"}"#).unwrap(),
            ),
            (
                "unparsed JSON",
                WebhookEvent::Unparsed(UnparsedEvent::from_body(
                    br#"{"type":"StatementItem","data":{}}"#,
                )),
            ),
            (
                "unparsed, not JSON",
                WebhookEvent::Unparsed(UnparsedEvent::from_body(b"{not json")),
            ),
            (
                "unparsed, not UTF-8",
                WebhookEvent::Unparsed(UnparsedEvent::from_body(&[0xff, 0x00, 0xfe, b'{'])),
            ),
            (
                "unparsed, empty",
                WebhookEvent::Unparsed(UnparsedEvent::from_body(b"")),
            ),
        ]
    }

    #[test]
    fn every_variant_round_trips_through_text_and_value() {
        for (name, event) in every_variant() {
            let text = serde_json::to_string(&event).unwrap();
            let back: WebhookEvent = serde_json::from_str(&text).unwrap();
            assert_eq!(back, event, "{name}: text");
            // As text, even the dedup key comes back.
            assert_eq!(back.dedup_key(), event.dedup_key(), "{name}: key");

            let value = serde_json::to_value(&event).unwrap();
            let back: WebhookEvent = serde_json::from_value(value).unwrap();
            assert_eq!(back, event, "{name}: value");
        }
    }

    /// Found by the `personal_parse` fuzz target: a number in an unknown event's data
    /// that is not exactly an `f64` (here an integer past `u64`) must be read to the same
    /// `f64` from the bank's text and from the shortest text of that `f64`, which the
    /// value form carries. `serde_json`'s default float reading can be one step off.
    #[test]
    fn an_unknown_event_with_an_inexact_number_round_trips_through_a_value() {
        let body = br#"{"type":"rdBlocked","data":{"card":"x","n":[1,3.5,22222222222222222222222222222222222222222222222222222222222222225,0.1,1.7976931348623157e308,5e-324,null]}}"#;
        let event = parse(body).unwrap();
        let value = serde_json::to_value(&event).unwrap();
        let back: WebhookEvent = serde_json::from_value(value).unwrap();
        assert_eq!(back, event);
        let text = serde_json::to_string(&back).unwrap();
        let again: WebhookEvent = serde_json::from_str(&text).unwrap();
        assert_eq!(again, event);
    }

    #[test]
    fn the_known_types_are_written_in_the_banks_form() {
        let event = parse(SPEC_EVENT.as_bytes()).unwrap();
        let written: serde_json::Value = serde_json::to_value(&event).unwrap();
        let sent: serde_json::Value = serde_json::from_str(SPEC_EVENT).unwrap();
        assert_eq!(written, sent);

        // An unknown type keeps its data as sent, byte for byte.
        let body = r#"{"type":"CardBlocked","data":{"card": "x"}}"#;
        let event = parse(body.as_bytes()).unwrap();
        assert_eq!(serde_json::to_string(&event).unwrap(), body);
        let event = parse(br#"{"type":"Ping"}"#).unwrap();
        assert_eq!(serde_json::to_string(&event).unwrap(), r#"{"type":"Ping"}"#);
        // What the bank sends is read as `parse` reads it.
        let read: WebhookEvent = serde_json::from_str(SPEC_EVENT).unwrap();
        assert_eq!(read, parse(SPEC_EVENT.as_bytes()).unwrap());
    }

    #[test]
    fn an_unparsed_body_is_written_as_base64() {
        let event = WebhookEvent::Unparsed(UnparsedEvent::from_body(b"{not json"));
        assert_eq!(
            serde_json::to_string(&event).unwrap(),
            r#"{"unparsed":"e25vdCBqc29u"}"#
        );
        let WebhookEvent::Unparsed(back) =
            serde_json::from_str(r#"{"unparsed":"e25vdCBqc29u"}"#).unwrap()
        else {
            panic!("not unparsed");
        };
        assert_eq!(back.body(), b"{not json");
        assert_eq!(
            back.reason(),
            UnparsedEvent::from_body(b"{not json").reason()
        );
    }

    #[test]
    fn unknown_events_are_equal_by_type_and_data_not_by_key() {
        // The key is the delivery's: the same data written otherwise is another key,
        // but the same event.
        let compact = parse(br#"{"type":"CardBlocked","data":{"card":"x"}}"#).unwrap();
        let spaced = parse(br#"{"type":"CardBlocked","data":{"card": "x"}}"#).unwrap();
        assert_ne!(compact.dedup_key(), spaced.dedup_key());
        assert_eq!(compact, spaced);
        let other = parse(br#"{"type":"CardBlocked","data":{"card":"y"}}"#).unwrap();
        assert_ne!(compact, other);
        let renamed = parse(br#"{"type":"CardLost","data":{"card":"x"}}"#).unwrap();
        assert_ne!(compact, renamed);
    }

    #[test]
    fn what_is_neither_form_is_refused_without_its_content() {
        for text in [
            "{}",
            "[]",
            "\"Taras Shevchenko\"",
            r#"{"data":{"name":"Taras Shevchenko"}}"#,
            r#"{"type":"StatementItem"}"#,
            r#"{"type":"StatementItem","data":{"account":"Taras Shevchenko"}}"#,
            r#"{"unparsed":"Taras Shevchenko!"}"#,
            r#"{"unparsed":7}"#,
            r#"{"type":"Ping","unparsed":"e30="}"#,
        ] {
            let error = serde_json::from_str::<WebhookEvent>(text).unwrap_err();
            let shown = format!("{error} {error:?}");
            assert!(!shown.contains("Taras"), "{text}: {shown}");
        }
    }

    #[test]
    fn serializing_an_unparsed_event_marks_it_as_seen() {
        // The receiver warns about an unparsed event its handler did not look at;
        // handing it to a queue (serializing a clone of it, as laravel-rust does) is a
        // look.
        for write in [
            |event: &WebhookEvent| drop(serde_json::to_string(event).unwrap()),
            |event: &WebhookEvent| drop(serde_json::to_value(event).unwrap()),
        ] {
            let unparsed = UnparsedEvent::from_body(b"{not json");
            assert!(!unparsed.was_seen());
            let event = WebhookEvent::Unparsed(unparsed.clone());
            write(&event);
            assert!(unparsed.was_seen(), "the receiver would warn");
        }
    }

    /// Any JSON value without floats (whose text form is not this test's subject).
    fn json_value() -> impl proptest::strategy::Strategy<Value = serde_json::Value> {
        use proptest::prelude::*;
        let leaf = prop_oneof![
            Just(serde_json::Value::Null),
            any::<bool>().prop_map(serde_json::Value::from),
            any::<i64>().prop_map(serde_json::Value::from),
            any::<String>().prop_map(serde_json::Value::from),
        ];
        leaf.prop_recursive(3, 24, 4, |inner| {
            prop_oneof![
                proptest::collection::vec(inner.clone(), 0..4).prop_map(serde_json::Value::from),
                proptest::collection::btree_map(any::<String>(), inner, 0..4)
                    .prop_map(|map| serde_json::Value::Object(map.into_iter().collect())),
            ]
        })
    }

    mod props {
        use proptest::prelude::*;
        use proptest::test_runner::TestCaseError;

        use super::*;

        proptest! {
            #[test]
            fn any_unparsed_body_round_trips(body in proptest::collection::vec(any::<u8>(), 0..512)) {
                let event = WebhookEvent::Unparsed(UnparsedEvent::from_body(&body));
                let text = serde_json::to_string(&event).unwrap();
                let value = serde_json::to_value(&event).unwrap();
                let backs: [WebhookEvent; 2] = [
                    serde_json::from_str(&text).unwrap(),
                    serde_json::from_value(value).unwrap(),
                ];
                for back in backs {
                    let WebhookEvent::Unparsed(back) = back else {
                        return Err(TestCaseError::fail("not unparsed"));
                    };
                    prop_assert_eq!(back.body(), &body[..]);
                }
            }

            #[test]
            fn any_unknown_event_round_trips(
                event_type in any::<String>().prop_filter("a known type", |t| t != STATEMENT_ITEM),
                data in json_value(),
            ) {
                // `json!` escapes what needs escaping in the type and the data.
                let body = serde_json::json!({"type": event_type, "data": data}).to_string();
                let event = parse(body.as_bytes()).unwrap();
                let text = serde_json::to_string(&event).unwrap();
                let value = serde_json::to_value(&event).unwrap();
                let backs: [WebhookEvent; 2] = [
                    serde_json::from_str(&text).unwrap(),
                    serde_json::from_value(value).unwrap(),
                ];
                for back in backs {
                    prop_assert_eq!(&back, &event);
                    let WebhookEvent::Unknown(back) = back else {
                        return Err(TestCaseError::fail("not unknown"));
                    };
                    prop_assert_eq!(back.event_type(), event_type.as_str());
                    prop_assert_eq!(back.data(), &data);
                }
            }
        }
    }
}
