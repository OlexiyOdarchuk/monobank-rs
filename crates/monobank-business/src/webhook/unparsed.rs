//! A signed payment event the SDK cannot read: [`UnparsedEvent`], and the report that
//! asks the developer to tell the SDK about it.
//!
//! Nothing from the body may reach the reason, the report or `Debug`: the body holds
//! the company's and the counterparty's IBANs, names and amounts, and the report is
//! meant for a public issue. So the reason is never taken from `serde_json`'s error,
//! whose text can quote a value (`invalid type: string "UA21…"`). It is found again
//! from the body read as a [`Node`]: the path of known field names, the JSON type the
//! SDK expects there (from [`FIELDS`]) and the one that came.
//!
//! [`Node`] is a copy of the small reader of the personal receiver's `unparsed.rs`
//! (an API crate cannot depend on another): numbers stay text, so `1e400`, which
//! `serde_json::Value` refuses, is still a number, and repeated keys are kept.

use std::borrow::Cow;
use std::fmt::{self, Write as _};

use jiff::Timestamp;
use monobank_core::report::{KIND_UNKNOWN_VALUE, KIND_UNPARSED, Report, Shape, Undocumented};
use serde::Deserialize as _;
use serde::de::{DeserializeSeed, Deserializer, IgnoredAny, MapAccess, Visitor};
use serde_json::value::RawValue;
use sha2::{Digest as _, Sha256};

use super::{DeliveryId, EventId, EventType, escape_key_part};
use crate::DecimalAmount;

/// The note that ends a shape cut to fit the link, as in the personal receiver.
const CUT: &str = "cut to fit the link";

/// How deep the body is read, as deep as `serde_json` reads (128).
const MAX_DEPTH: usize = 128;

/// What a JSON integer that fits no 64-bit type is called in the reason.
const BIG: &str = "a number outside the 64-bit range";

/// The header of the event type, as a reason and a report's title name it.
const TYPE_HEADER: &str = "X-Bank-Event-Type";

/// The most characters of an unknown event type a reason counts, as in
/// go-monobank-sdk's reports of a value the SDK does not know.
const MAX_VALUE_LENGTH: usize = 64;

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

    fn accepts(self, node: &Node<'_>) -> bool {
        match (self, node) {
            (Self::Object, Node::Object(_))
            | (Self::String, Node::Str)
            | (Self::Decimal, Node::Number(_) | Node::Str)
            | (Self::Boolean, Node::Bool) => true,
            (Self::Integer, Node::Number(text)) => integer(text).is_some(),
            _ => false,
        }
    }
}

/// Every JSON field the receiver reads (`WebhookEvent` and `WebhookPayment` of the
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
/// the spec gives (`amount: "PRIVATE"`, `reverse: null`), a field missing or
/// repeated, an empty payment id, currency or status, a currency that is a number and no
/// code (`"0"`, `"1000"`), a body that is not JSON, or an `X-Bank-Event-Type`
/// the spec does not list (what such a payment means for the company is not known,
/// however well its body reads). The bank signed it, so the receiver answers it 200
/// once your handler succeeds, as any event. A 400 would lose it: corp-api does not
/// retry a 4xx other than 408 and 429.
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
        let reason = if matches!(kind, EventType::Unknown(_)) {
            unknown_type_reason(kind.as_str())
        } else {
            reason_of(body)
        };
        Self {
            body: body.to_vec(),
            reason,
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

    /// Why the SDK could not read the event: the field's path, the JSON type expected
    /// and the one that came, such as `payment.amount: expected a number, got a
    /// string`, or `payment.id: empty`, `the body is not JSON`; for an event type the
    /// spec does not list, `X-Bank-Event-Type: a value the SDK does not know (class
    /// other, length 17)`. The texts are go-monobank-sdk's. It never holds a value
    /// from the body or the event type.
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
    /// OS and architecture, the kind (`unparsed`, or `unknown-value` for an event type
    /// the spec does not list), the place `webhook:business`, the
    /// [`reason`](Self::reason), and the shape: the body as JSON with every value
    /// replaced by its JSON type (`{"amount":"number"}`). Keys are kept only when they
    /// are field names the SDK reads; other keys are `"?"`. A body that is not JSON is
    /// reported by its length only. A shape too long for the link is cut, still JSON,
    /// and says so.
    #[must_use]
    pub fn report(&self) -> Report {
        let text = json_text(&self.body);
        let root = text.and_then(|text| Node::read(text, 0));
        let not_json = format!("(not JSON: {} bytes)", self.body.len());
        let unknown_type = matches!(self.kind, EventType::Unknown(_));
        let path = self.reason.split_once(": ").map_or("", |(path, _)| path);
        let (kind, headline, subject) = if unknown_type {
            (
                KIND_UNKNOWN_VALUE,
                "monobank sent a payment event of a type this SDK does not know",
                TYPE_HEADER,
            )
        } else if path.split('.').all(known_key) {
            (
                KIND_UNPARSED,
                "monobank sent a payment event this SDK could not read",
                path,
            )
        } else {
            (
                KIND_UNPARSED,
                "monobank sent a payment event this SDK could not read",
                "",
            )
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
            kind,
            "webhook:business",
            headline,
            subject,
            &self.reason,
            shape,
        )
        .report()
    }

    /// The receiver's key for redeliveries: `body|<X-Bank-Event-Type>|<hex SHA-256 of
    /// the body>`, the type with `%` and `|` percent-encoded, as such a body has no
    /// payment that can be read. A redelivery repeats the type and the body byte for
    /// byte (its new ids and time are in the headers), while the incoming and the
    /// outgoing leg of one transfer differ in the type. Two `|`, where a payment's key
    /// has three, so the two kinds of key never meet.
    pub(super) fn dedup_key(&self) -> String {
        let mut key = format!("body|{}|", escape_key_part(self.kind.as_str()));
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

/// The body as text if it is JSON and UTF-8. Syntax only: numbers are not converted,
/// so one out of every range still counts.
fn json_text(body: &[u8]) -> Option<&str> {
    let text = std::str::from_utf8(body).ok()?;
    let mut deserializer = serde_json::Deserializer::from_str(text);
    IgnoredAny::deserialize(&mut deserializer).ok()?;
    deserializer.end().ok()?;
    Some(text)
}

/// The value of an integer's text, if it is an integer that fits 64 bits.
fn integer(text: &str) -> Option<i128> {
    text.parse::<i64>()
        .map(i128::from)
        .or_else(|_| text.parse::<u64>().map(i128::from))
        .ok()
}

/// A JSON value as read for the reason and the shape: numbers kept as their text (so
/// `1e400` is a number, not an error), repeated keys and their order kept. Copied in
/// small from the personal receiver.
pub(super) enum Node<'a> {
    Null,
    Bool,
    /// The number as written.
    Number(&'a str),
    Str,
    /// A string with an escape that is no Unicode character (a lone surrogate,
    /// `"\ud800"`), which no Rust string holds.
    NotUnicode,
    Array(Vec<Node<'a>>),
    /// Keys are `None` when not valid Unicode.
    Object(Vec<(Option<Cow<'a, str>>, Node<'a>)>),
    /// Nested deeper than [`MAX_DEPTH`]: not read.
    Deep,
}

impl<'a> Node<'a> {
    /// Reads one JSON value from `raw`, which [`json_text`] found to be JSON. Each level
    /// is split into its members as raw text.
    pub(super) fn read(raw: &'a str, depth: usize) -> Option<Self> {
        let raw = raw.trim_matches([' ', '\t', '\n', '\r']);
        let node = match raw.as_bytes().first()? {
            b'{' | b'[' if depth >= MAX_DEPTH => Self::Deep,
            b'{' => {
                let mut deserializer = serde_json::Deserializer::from_str(raw);
                let members = deserializer.deserialize_map(Members).ok()?;
                let mut nodes = Vec::with_capacity(members.len());
                for (key, value) in members {
                    nodes.push((key, Self::read(value.get(), depth + 1)?));
                }
                Self::Object(nodes)
            }
            b'[' => {
                let items: Vec<&RawValue> = serde_json::from_str(raw).ok()?;
                let mut nodes = Vec::with_capacity(items.len());
                for item in items {
                    nodes.push(Self::read(item.get(), depth + 1)?);
                }
                Self::Array(nodes)
            }
            b'"' if serde_json::from_str::<String>(raw).is_ok() => Self::Str,
            b'"' => Self::NotUnicode,
            b't' | b'f' => Self::Bool,
            b'n' => Self::Null,
            _ => Self::Number(raw),
        };
        Some(node)
    }

    /// The members named `key`, in the body's order.
    fn members(&self, key: &str) -> Vec<&Node<'a>> {
        let members = match self {
            Self::Object(members) => members.as_slice(),
            _ => &[],
        };
        members
            .iter()
            .filter(|(name, _)| name.as_deref() == Some(key))
            .map(|(_, node)| node)
            .collect()
    }

    /// The first member named `key`.
    fn get(&self, key: &str) -> Option<&Node<'a>> {
        self.members(key).first().copied()
    }

    /// The JSON kind, as the shape writes it.
    fn kind(&self) -> &'static str {
        match self {
            Self::Null => "null",
            Self::Bool => "boolean",
            Self::Number(_) => "number",
            Self::Str | Self::NotUnicode => "string",
            Self::Array(_) => "array",
            Self::Object(_) => "object",
            Self::Deep => "nested too deep",
        }
    }

    /// The JSON kind, as the reason names it.
    fn noun(&self) -> &'static str {
        match self {
            Self::Null => "null",
            Self::Bool => "a boolean",
            Self::Number(text) if integer(text).is_some() => "an integer",
            Self::Number(text) if text.bytes().all(|b| b.is_ascii_digit() || b == b'-') => BIG,
            Self::Number(_) => "a number with a fraction or an exponent",
            Self::Str | Self::NotUnicode => "a string",
            Self::Array(_) => "an array",
            Self::Object(_) | Self::Deep => "an object",
        }
    }
}

/// An object's members as raw text, keys read as bytes (so a lone surrogate in a key
/// is a key that is not Unicode, not an error).
struct Members;

impl<'de> Visitor<'de> for Members {
    type Value = Vec<(Option<Cow<'de, str>>, &'de RawValue)>;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a JSON object")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        let mut members = Vec::new();
        while let Some(key) = map.next_key_seed(KeyText)? {
            members.push((key, map.next_value::<&'de RawValue>()?));
        }
        Ok(members)
    }
}

struct KeyText;

impl<'de> DeserializeSeed<'de> for KeyText {
    type Value = Option<Cow<'de, str>>;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Self::Value, D::Error> {
        deserializer.deserialize_bytes(self)
    }
}

impl<'de> Visitor<'de> for KeyText {
    type Value = Option<Cow<'de, str>>;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("an object key")
    }

    fn visit_borrowed_bytes<E>(self, key: &'de [u8]) -> Result<Self::Value, E> {
        Ok(std::str::from_utf8(key).ok().map(Cow::Borrowed))
    }

    fn visit_bytes<E>(self, key: &[u8]) -> Result<Self::Value, E> {
        Ok(std::str::from_utf8(key)
            .ok()
            .map(|key| Cow::Owned(key.to_owned())))
    }

    fn visit_borrowed_str<E>(self, key: &'de str) -> Result<Self::Value, E> {
        Ok(Some(Cow::Borrowed(key)))
    }

    fn visit_str<E>(self, key: &str) -> Result<Self::Value, E> {
        Ok(Some(Cow::Owned(key.to_owned())))
    }
}

/// Why `body` was not read as a payment event. The checks run in [`FIELDS`] order, so
/// the first field that is wrong is named; what the JSON types allow but the SDK
/// still refuses (an empty id or currency, a currency or time out of range) is checked after them.
pub(super) fn reason_of(body: &[u8]) -> String {
    if std::str::from_utf8(body).is_err() {
        return "the body holds bytes that are not UTF-8".to_owned();
    }
    let Some(root) = json_text(body).and_then(|text| Node::read(text, 0)) else {
        return "the body is not JSON".to_owned();
    };
    if !matches!(root, Node::Object(_)) {
        return format!("body: expected an object, got {}", root.noun());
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
        if !matches!(parent, Node::Object(_)) {
            continue;
        }
        // serde's derive refuses a field that comes twice.
        if parent.members(field).len() > 1 {
            return format!("{name}: duplicate field");
        }
        match parent.get(field) {
            None if required => return format!("{name}: missing"),
            Some(Node::Null) if !required => {}
            Some(node) if !kind.accepts(node) => {
                let got = match node {
                    Node::NotUnicode if kind == Kind::String => {
                        "a string that is not valid Unicode"
                    }
                    node => node.noun(),
                };
                return format!("{name}: expected {}, got {got}", kind.noun());
            }
            _ => {}
        }
    }
    let field = |name: &str| root.get("payment").and_then(|p| p.get(name));
    for name in ["id", "currencyCode", "status"] {
        if matches!(field(name), Some(Node::Str)) && blank_string(body, name) {
            return format!("payment.{name}: empty");
        }
    }
    if payment_strings(body)
        .and_then(|payment| payment.currency_code)
        .is_some_and(|code| super::is_number_but_no_code(&code))
    {
        return "payment.currencyCode: an integer out of range".to_owned();
    }
    for name in ["time", "completedTime"] {
        if let Some(Node::Number(text)) = field(name)
            && let Some(seconds) = integer(text)
            && i64::try_from(seconds).map_or(true, |s| Timestamp::from_second(s).is_err())
        {
            return format!("payment.{name}: an integer out of range");
        }
    }
    // From the body: `DecimalAmount` reads the number's text.
    if decodes::<AmountEnvelope>(body).is_none() {
        return match field("amount") {
            Some(Node::Number(_)) => "payment.amount: a number out of range".to_owned(),
            Some(node) => format!("payment.amount: expected a number, got {}", node.noun()),
            None => "payment.amount: missing".to_owned(),
        };
    }
    if monobank_core::webhook::has_repeated_key(body) {
        return monobank_core::webhook::REPEATED_KEY.to_owned();
    }
    "the body could not be read".to_owned()
}

#[derive(serde::Deserialize)]
pub(crate) struct AmountEnvelope {
    #[allow(dead_code, reason = "only whether it decodes matters")]
    payment: Amount,
}

#[derive(serde::Deserialize)]
pub(crate) struct Amount {
    #[allow(dead_code, reason = "only whether it decodes matters")]
    #[serde(deserialize_with = "super::amount")]
    amount: DecimalAmount,
}

/// The reason for an event type the spec does not list: its length (at most
/// [`MAX_VALUE_LENGTH`]) and how it is written, never the value. Go's class of such a
/// value is `other` whenever it holds a character other than an ASCII letter, a digit
/// or `_`, and a well-formed type always holds the `.` of `payment.`.
fn unknown_type_reason(kind: &str) -> String {
    let length = kind.chars().count().min(MAX_VALUE_LENGTH);
    format!("{TYPE_HEADER}: a value the SDK does not know (class other, length {length})")
}

#[derive(serde::Deserialize)]
pub(crate) struct Strings {
    payment: StringFields,
}

#[derive(serde::Deserialize)]
pub(crate) struct StringFields {
    #[serde(default)]
    id: Option<String>,
    #[serde(default, rename = "currencyCode")]
    currency_code: Option<String>,
    #[serde(default)]
    status: Option<String>,
}

fn decodes<'a, T: serde::Deserialize<'a>>(body: &'a [u8]) -> Option<T> {
    serde_json::from_slice(body).ok()
}

/// The strings of the payment whose values are looked at. The [`Node`] keeps none, so they
/// are read again here; they stay inside [`reason_of`].
fn payment_strings(body: &[u8]) -> Option<StringFields> {
    decodes::<Strings>(body).map(|strings| strings.payment)
}

/// Whether the string `payment.<name>` is blank.
fn blank_string(body: &[u8], name: &str) -> bool {
    let Some(payment) = payment_strings(body) else {
        return false;
    };
    let value = match name {
        "id" => payment.id,
        "currencyCode" => payment.currency_code,
        _ => payment.status,
    };
    value.is_some_and(|value| value.trim().is_empty())
}

/// The shape of the JSON `text`, or `None` if it is not JSON; see [`shape_of`].
#[cfg(test)]
pub(super) fn shape_of_text(text: &str, limit: usize) -> Option<String> {
    json_text(text.as_bytes())
        .and_then(|text| Node::read(text, 0))
        .map(|root| shape_of(&root, limit))
}

/// The shape of `root`: JSON with each leaf replaced by its JSON type and each
/// unknown key by `"?"`, at most `limit` bytes when it can be. A shape too long is
/// written less deep; containers below the cut are `{"...":"cut to fit the link"}`
/// or `["cut to fit the link"]`, so it stays JSON and says it was cut. At depth 0 it
/// is that note alone, which may exceed a tiny `limit`.
fn shape_of(root: &Node<'_>, limit: usize) -> String {
    let mut depth = depth_of(root);
    loop {
        let out = write_shape(root, depth);
        if out.len() <= limit || depth == 0 {
            return out;
        }
        depth -= 1;
    }
}

fn depth_of(node: &Node<'_>) -> usize {
    match node {
        Node::Object(members) => 1 + members.iter().map(|(_, n)| depth_of(n)).max().unwrap_or(0),
        Node::Array(items) => 1 + items.iter().map(depth_of).max().unwrap_or(0),
        _ => 0,
    }
}

fn write_shape(node: &Node<'_>, depth: usize) -> String {
    match node {
        Node::Object(members) if depth == 0 && !members.is_empty() => {
            format!(r#"{{"...":"{CUT}"}}"#)
        }
        Node::Array(items) if depth == 0 && !items.is_empty() => format!(r#"["{CUT}"]"#),
        Node::Object(members) => {
            // Sorted by the key as shown, then by the shape written for it: neither the
            // names of unknown keys nor the body's order (which `serde_json` keeps only
            // with `preserve_order`) may change the report.
            let mut written: Vec<(&str, String)> = members
                .iter()
                .map(|(key, node)| {
                    let key = match key.as_deref() {
                        Some(key) if known_key(key) => key,
                        _ => "?",
                    };
                    (key, write_shape(node, depth.saturating_sub(1)))
                })
                .collect();
            written.sort();
            let members: Vec<String> = written
                .into_iter()
                .map(|(key, shape)| format!("\"{key}\":{shape}"))
                .collect();
            format!("{{{}}}", members.join(","))
        }
        Node::Array(items) => {
            let items: Vec<String> = items
                .iter()
                .map(|node| write_shape(node, depth.saturating_sub(1)))
                .collect();
            format!("[{}]", items.join(","))
        }
        scalar => format!("\"{}\"", scalar.kind()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every key of the spec's example (corp-api 1.0.2, `WebhookEvent`) is a field the
    /// reason and the shape know.
    #[test]
    fn fields_cover_the_spec_example() {
        let text = r#"{"version":1,"payment":{"id":"p","externalReference":"e","time":1,
            "completedTime":1,"description":"d","amount":1.0,"currencyCode":"UAH",
            "receiptId":"r","salaryRegistryId":"s","counterEdrpou":"1","counterIban":"U",
            "companyIban":"U","counterName":"n","reverse":false,"status":"DONE",
            "ultimateDebit":{"name":"n","idCode":"1"}}}"#;
        fn keys(node: &Node<'_>, out: &mut Vec<String>) {
            if let Node::Object(members) = node {
                for (key, node) in members {
                    out.push(key.as_deref().unwrap_or_default().to_owned());
                    keys(node, out);
                }
            }
        }
        let mut all = Vec::new();
        if let Some(root) = Node::read(text, 0) {
            keys(&root, &mut all);
        }
        // `version`, `payment`, its 16 fields and the 2 of `ultimateDebit`.
        assert_eq!(all.len(), 20);
        for key in all {
            assert!(known_key(&key), "{key}");
        }
    }
}
