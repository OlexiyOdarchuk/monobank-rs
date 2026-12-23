//! A signed payment event the SDK cannot read: [`UnparsedEvent`], and the report that
//! asks the developer to tell the SDK about it.
//!
//! Nothing from the body may reach the reason, the report or `Debug`: the body holds
//! the company's and the counterparty's IBANs, names and amounts, and the report is
//! meant for a public issue. So the reason is never taken from `serde_json`'s error,
//! whose text can quote a value (`invalid type: string "UA21…"`). It is found again
//! from the body read as a [`Value`]: the path of known field names, the JSON type the
//! SDK expects there (from [`FIELDS`]) and the one that came.

use std::fmt::{self, Write as _};

use jiff::Timestamp;
use monobank_core::report::{KIND_UNPARSED, Report, Shape, Undocumented};
use serde_json::Value;
use sha2::{Digest as _, Sha256};

use super::{DeliveryId, EventId, EventType};
use crate::DecimalAmount;

/// The note that ends a shape cut to fit the link, as in the personal receiver.
const CUT: &str = "cut to fit the link";

/// What the JSON type of a known field must be.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Object,
    String,
    Integer,
    /// A decimal amount: corp-api writes a JSON number; `DecimalAmount` also reads one
    /// in a string.
    Decimal,
    Boolean,
}

impl Kind {
    fn noun(self) -> &'static str {
        match self {
            Self::Object => "an object",
            Self::String => "a string",
            Self::Integer => "an integer",
            Self::Decimal => "a number",
            Self::Boolean => "a boolean",
        }
    }

    fn accepts(self, value: &Value) -> bool {
        match self {
            Self::Object => value.is_object(),
            Self::String => value.is_string(),
            Self::Integer => value.is_i64() || value.is_u64(),
            Self::Decimal => value.is_number() || value.is_string(),
            Self::Boolean => value.is_boolean(),
        }
    }
}

/// Every JSON field the receiver reads (`WebhookPayload` and `WebhookPayment` of the
/// corp-api spec, as [`Payment`](super::Payment) decodes them): its path, the JSON
/// type, and whether it must be there (an optional field may also be `null`). A
/// parent comes before its children. The test `fields_cover_the_spec_example` keeps
/// it in step with the spec's example.
const FIELDS: &[(&[&str], Kind, bool)] = &[
    (&["payment"], Kind::Object, true),
    (&["payment", "id"], Kind::String, true),
    (&["payment", "externalReference"], Kind::String, false),
    (&["payment", "time"], Kind::Integer, true),
    (&["payment", "completedTime"], Kind::Integer, false),
    (&["payment", "description"], Kind::String, false),
    (&["payment", "amount"], Kind::Decimal, true),
    (&["payment", "currencyCode"], Kind::String, true),
    (&["payment", "receiptId"], Kind::String, false),
    (&["payment", "salaryRegistryId"], Kind::String, false),
    (&["payment", "counterEdrpou"], Kind::String, false),
    (&["payment", "counterIban"], Kind::String, false),
    (&["payment", "companyIban"], Kind::String, false),
    (&["payment", "counterName"], Kind::String, false),
    (&["payment", "reverse"], Kind::Boolean, true),
    (&["payment", "status"], Kind::String, true),
    (&["payment", "ultimateDebit"], Kind::Object, false),
    (&["payment", "ultimateDebit", "name"], Kind::String, false),
    (&["payment", "ultimateDebit", "idCode"], Kind::String, false),
];

/// The keys the report's shape keeps: the field names above and the envelope's
/// `version`. Any other key could be data.
fn known_key(key: &str) -> bool {
    key == "version" || FIELDS.iter().any(|(path, ..)| path.last() == Some(&key))
}

/// A signed payment event this SDK could not read: a field of another JSON type than
/// the spec gives (a string `amount`, `reverse: null`), a field missing, an empty
/// payment id, or a body that is not JSON. The bank signed it, so the receiver answers
/// it 200 once your handler succeeds, as any event. A 400 would lose it: corp-api
/// does not retry a 4xx other than 408 and 429.
///
/// Store [`body`](Self::body) and alert someone: it is the bank's request byte for
/// byte, and nothing else is lost. Expect such events after the bank changes its
/// format, and send the [`report`](Self::report) so the SDK learns the new format.
/// The signed headers ([`kind`](Self::kind), the ids, the time) were checked like any
/// event's.
///
/// `Debug` shows the reason and the body's length, never the body.
#[derive(Clone)]
pub struct UnparsedEvent {
    body: Vec<u8>,
    reason: String,
    event_id: EventId,
    delivery_id: DeliveryId,
    kind: EventType,
    timestamp: Timestamp,
}

impl UnparsedEvent {
    pub(super) fn new(
        body: &[u8],
        event_id: EventId,
        delivery_id: DeliveryId,
        kind: EventType,
        timestamp: Timestamp,
    ) -> Self {
        Self {
            body: body.to_vec(),
            reason: reason_of(body),
            event_id,
            delivery_id,
            kind,
            timestamp,
        }
    }

    /// The body of the request, byte for byte, as the bank sent and signed it. It holds
    /// the company's and counterparties' data: IBANs, names, amounts.
    #[must_use]
    pub fn body(&self) -> &[u8] {
        &self.body
    }

    /// Why the SDK could not read the body: the field's path, the JSON type expected
    /// and the one that came, such as `payment.amount: expected a number, got a
    /// string`, or `payment.id: empty`, `the body is not JSON`. It never holds a value
    /// from the body.
    #[must_use]
    pub fn reason(&self) -> &str {
        &self.reason
    }

    /// The event's identifier (`X-Bank-Event-Id`).
    #[must_use]
    pub fn event_id(&self) -> &EventId {
        &self.event_id
    }

    /// The delivery attempt (`X-Bank-Delivery-Id`).
    #[must_use]
    pub fn delivery_id(&self) -> &DeliveryId {
        &self.delivery_id
    }

    /// The direction (`X-Bank-Event-Type`).
    #[must_use]
    pub fn kind(&self) -> &EventType {
        &self.kind
    }

    /// When the bank signed the event (`X-Bank-Timestamp`).
    #[must_use]
    pub fn timestamp(&self) -> Timestamp {
        self.timestamp
    }

    /// A message for the developer asking to report the event, with a link that opens
    /// the issue form "Undocumented API behaviour" of the SDK's repository, filled in.
    /// Nothing is sent: the issue is created only if someone submits that form.
    ///
    /// The form gets (see [`monobank_core::report`]) `monobank-rs` and its version, the
    /// OS and architecture, the kind `unparsed`, the place `webhook:business`, the
    /// [`reason`](Self::reason), and the shape: the body as JSON with every value
    /// replaced by its JSON type (`{"amount":"number"}`). Keys are kept only when they
    /// are field names the SDK reads; other keys are `"?"`. A body that is not JSON is
    /// reported by its length only. A shape too long for the link is cut, still JSON,
    /// and says so.
    #[must_use]
    pub fn report(&self) -> Report {
        let root = serde_json::from_slice::<Value>(&self.body).ok();
        let not_json = format!("(not JSON: {} bytes)", self.body.len());
        let path = self.reason.split_once(": ").map_or("", |(path, _)| path);
        let subject = if path.split('.').all(known_key) {
            path
        } else {
            ""
        };
        let write = |limit: usize| {
            root.as_ref()
                .map(|root| shape_of(root, limit))
                .unwrap_or_default()
        };
        let shape = match &root {
            Some(_) => Shape::Json(&write),
            None => Shape::Text(&not_json),
        };
        Undocumented::new(
            KIND_UNPARSED,
            "webhook:business",
            "monobank sent a payment event this SDK could not read",
            subject,
            &self.reason,
            shape,
        )
        .report()
    }

    /// The receiver's key for redeliveries: `body|<hex SHA-256 of the body>`, as such a
    /// body has no payment that can be read. A redelivery repeats the body byte for
    /// byte (its new ids and time are in the headers).
    pub(super) fn dedup_key(&self) -> String {
        let mut key = String::from("body|");
        for byte in Sha256::digest(&self.body) {
            let _ = write!(key, "{byte:02x}");
        }
        key
    }
}

impl PartialEq for UnparsedEvent {
    fn eq(&self, other: &Self) -> bool {
        self.body == other.body
            && self.event_id == other.event_id
            && self.delivery_id == other.delivery_id
            && self.kind == other.kind
            && self.timestamp == other.timestamp
    }
}

impl Eq for UnparsedEvent {}

impl fmt::Debug for UnparsedEvent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("UnparsedEvent")
            .field("reason", &self.reason)
            .field("body_bytes", &self.body.len())
            .field("kind", &self.kind)
            .field("event_id", &self.event_id)
            .finish_non_exhaustive()
    }
}

fn noun(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "a boolean",
        Value::Number(n) if n.is_i64() || n.is_u64() => "an integer",
        Value::Number(_) => "a number with a fraction or an exponent",
        Value::String(_) => "a string",
        Value::Array(_) => "an array",
        Value::Object(_) => "an object",
    }
}

/// Why `body` was not read as a payment event. The checks run in [`FIELDS`] order, so
/// the first field that is wrong is named; what the JSON types allow but the SDK
/// still refuses (an empty id, a time out of range) is checked after them.
pub(super) fn reason_of(body: &[u8]) -> String {
    if std::str::from_utf8(body).is_err() {
        return "the body holds bytes that are not UTF-8".to_owned();
    }
    let Ok(root) = serde_json::from_slice::<Value>(body) else {
        return "the body is not JSON".to_owned();
    };
    if !root.is_object() {
        return format!("body: expected an object, got {}", noun(&root));
    }
    for &(path, kind, required) in FIELDS {
        let name = path.join(".");
        let Some((field, parents)) = path.split_last() else {
            continue;
        };
        // A missing or null optional parent was already accepted: nothing below it.
        let Some(parent) = parents.iter().try_fold(&root, |node, key| node.get(key)) else {
            continue;
        };
        if !parent.is_object() {
            continue;
        }
        match parent.get(field) {
            None if required => return format!("{name}: missing"),
            Some(Value::Null) if !required => {}
            Some(value) if !kind.accepts(value) => {
                return format!("{name}: expected {}, got {}", kind.noun(), noun(value));
            }
            _ => {}
        }
    }
    let payment = root.get("payment");
    let field = |name: &str| payment.and_then(|p| p.get(name));
    for name in ["id", "status"] {
        if field(name)
            .and_then(Value::as_str)
            .is_some_and(|s| s.trim().is_empty())
        {
            return format!("payment.{name}: empty");
        }
    }
    for name in ["time", "completedTime"] {
        if let Some(seconds) = field(name).and_then(Value::as_i64)
            && Timestamp::from_second(seconds).is_err()
        {
            return format!("payment.{name}: an integer out of range");
        }
        if field(name).is_some_and(Value::is_u64) && field(name).and_then(Value::as_i64).is_none() {
            return format!("payment.{name}: an integer out of range");
        }
    }
    #[derive(serde::Deserialize)]
    struct Amount {
        #[allow(dead_code, reason = "only whether it decodes matters")]
        amount: DecimalAmount,
    }
    #[derive(serde::Deserialize)]
    struct Envelope {
        #[allow(dead_code, reason = "only whether it decodes matters")]
        payment: Amount,
    }
    // From the body, not the `Value`: `DecimalAmount` reads the number's text.
    if serde_json::from_slice::<Envelope>(body).is_err() {
        return match field("amount") {
            Some(Value::Number(_)) => "payment.amount: a number out of range".to_owned(),
            Some(value) => format!("payment.amount: expected a number, got {}", noun(value)),
            None => "payment.amount: missing".to_owned(),
        };
    }
    "the body could not be read".to_owned()
}

/// The shape of `value`: JSON with each leaf replaced by its JSON type and each
/// unknown key by `"?"`, at most `limit` bytes when it can be. A shape too long is
/// written less deep; containers below the cut are `{"...":"cut to fit the link"}`
/// or `["cut to fit the link"]`, so it stays JSON and says it was cut. At depth 0 it
/// is that note alone, which may exceed a tiny `limit`.
pub(super) fn shape_of(value: &Value, limit: usize) -> String {
    let mut depth = depth_of(value);
    loop {
        let mut out = String::new();
        write_shape(value, depth, &mut out);
        if out.len() <= limit || depth == 0 {
            return out;
        }
        depth -= 1;
    }
}

fn depth_of(value: &Value) -> usize {
    match value {
        Value::Object(map) => 1 + map.values().map(depth_of).max().unwrap_or(0),
        Value::Array(items) => 1 + items.iter().map(depth_of).max().unwrap_or(0),
        _ => 0,
    }
}

fn write_shape(value: &Value, depth: usize, out: &mut String) {
    match value {
        Value::Object(map) if depth == 0 && !map.is_empty() => {
            let _ = write!(out, r#"{{"...":"{CUT}"}}"#);
        }
        Value::Array(items) if depth == 0 && !items.is_empty() => {
            let _ = write!(out, r#"["{CUT}"]"#);
        }
        Value::Object(map) => {
            // Sorted by the key as shown: `Value` keeps the body's order only when some
            // crate in the build turns on `serde_json/preserve_order`, and the report
            // should not change with that.
            let mut members: Vec<_> = map
                .iter()
                .map(|(key, value)| (if known_key(key) { key.as_str() } else { "?" }, value))
                .collect();
            members.sort_by_key(|&(key, _)| key);
            out.push('{');
            for (i, (key, value)) in members.into_iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                let _ = write!(out, "\"{key}\":");
                write_shape(value, depth.saturating_sub(1), out);
            }
            out.push('}');
        }
        Value::Array(items) => {
            out.push('[');
            for (i, value) in items.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                write_shape(value, depth.saturating_sub(1), out);
            }
            out.push(']');
        }
        Value::Null => out.push_str(r#""null""#),
        Value::Bool(_) => out.push_str(r#""boolean""#),
        Value::Number(_) => out.push_str(r#""number""#),
        Value::String(_) => out.push_str(r#""string""#),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every key of the spec's example (corp-api 1.0.2, `WebhookPayload`) is a field the
    /// reason and the shape know.
    #[test]
    fn fields_cover_the_spec_example() {
        let example: Value = serde_json::from_str(
            r#"{"version":1,"payment":{"id":"p","externalReference":"e","time":1,
            "completedTime":1,"description":"d","amount":1.0,"currencyCode":"UAH",
            "receiptId":"r","salaryRegistryId":"s","counterEdrpou":"1","counterIban":"U",
            "companyIban":"U","counterName":"n","reverse":false,"status":"DONE",
            "ultimateDebit":{"name":"n","idCode":"1"}}}"#,
        )
        .unwrap_or(Value::Null);
        fn keys(value: &Value, out: &mut Vec<String>) {
            if let Value::Object(map) = value {
                for (key, value) in map {
                    out.push(key.clone());
                    keys(value, out);
                }
            }
        }
        let mut all = Vec::new();
        keys(&example, &mut all);
        // `version`, `payment`, its 16 fields and the 2 of `ultimateDebit`.
        assert_eq!(all.len(), 20);
        for key in all {
            assert!(known_key(&key), "{key}");
        }
    }
}
