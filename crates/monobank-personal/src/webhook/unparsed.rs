//! A signed event the SDK cannot parse: [`UnparsedEvent`], and the report that asks the
//! developer to tell the SDK about it.
//!
//! Nothing from the body may reach the reason, the report, the link, the logs or
//! `Debug`: the body holds the account, the balance, the counterparty's name and IBAN,
//! and the report is meant for a public issue. So the reason is not taken from
//! `serde_json`'s error, whose text can quote a value (`invalid type: string "UA21…"`),
//! nor from the messages of custom deserializers (jiff's error for a time out of range
//! quotes the number). The body is read again into a tree of its own ([`Node`]) and
//! decoded once more from that tree with a deserializer whose error type keeps only the
//! kind of the failure, the JSON type expected and the one that came, and the path of
//! known field names. A visitor's own `expecting` text is not kept: it can name the
//! SDK's types.

use alloc::borrow::Cow;
use alloc::collections::BTreeSet;
use core::cell::RefCell;
use core::fmt;
#[cfg(feature = "tokio")]
use core::fmt::Write as _;
#[cfg(feature = "tokio")]
use std::collections::HashSet;
#[cfg(feature = "std")]
use std::sync::OnceLock;
#[cfg(feature = "tokio")]
use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(feature = "tokio")]
use std::sync::{Arc, Mutex, PoisonError};

use serde::Deserialize;
use serde::de::value::BorrowedStrDeserializer;
use serde::de::{
    self, DeserializeSeed, Deserializer, Expected, MapAccess, SeqAccess, Unexpected, Visitor,
};
use serde_json::value::RawValue;
use sha2::{Digest as _, Sha256};

#[cfg(feature = "tokio")]
use monobank_core::report::{KIND_UNPARSED, Report, Shape as FormShape, Undocumented};

use monobank_core::webhook::{REPEATED_KEY, has_repeated_key};

use super::StatementEvent;
use super::event::{STATEMENT_ITEM, blank_id, hex};
use super::payment::{Head as Keys, Whole};
use super::text::body_text;
use crate::payment::PaymentStatus;
use crate::prelude::*;

#[cfg(feature = "tokio")]
/// The note that ends a shape cut to fit the link: a member in an object, an element
/// in an array, so the shape stays JSON.
const CUT: &str = "cut to fit the link";

#[cfg(feature = "tokio")]
/// Room the shape writer keeps free for a member (a known key and a type name), the
/// note and the brackets it still has to close.
const SHAPE_ROOM: usize = 128;

#[cfg(feature = "tokio")]
/// How many bodies [`UnparsedEvent::first_ignored`] remembers, so a stream of new
/// bodies cannot grow memory without end.
const MAX_IGNORED: usize = 1024;

/// What a JSON integer that fits no 64-bit type is called in the reason.
const BIG: &str = "a number outside the 64-bit range";

/// How deep the body is read, as deep as `serde_json` reads (128).
const MAX_DEPTH: usize = 128;

/// Half the longest reason: a longer one is cut to `2 * MAX_PATH` bytes and `...`.
const MAX_PATH: usize = 160;

/// A signed webhook event this SDK could not parse: a value of another JSON type than
/// the SDK expects (a fractional `amount`, `currencyCode: null`), a field it needs
/// missing, or a body that is not JSON. The bank signed it, so the receiver answers it 200 once your
/// handler succeeds, as any event, rather than 400, which would bring it back twice
/// and then switch the webhook off.
///
/// Store [`body`](Self::body) and alert someone: it is the bank's request byte for
/// byte, and nothing else is lost. Expect such events after the bank changes its
/// format, and send the [`report`](Self::report) so the SDK learns the new format.
///
/// `Debug` shows the reason and the body's length, never the body.
#[derive(Clone)]
pub struct UnparsedEvent {
    body: Vec<u8>,
    reason: String,
    /// Hex SHA-256 of the body: the dedup key.
    digest: String,
    /// Whether the app looked at the event (its body, reason or report), shared by
    /// clones. A handler that drops it unseen (a wildcard arm) gets the report logged.
    /// Relaxed: it publishes nothing but itself, and the receiver reads it after the
    /// handler's future (or task) has finished. Only with the receiver (`tokio`).
    #[cfg(feature = "tokio")]
    seen: Arc<AtomicBool>,
}

impl UnparsedEvent {
    /// The event the receiver makes of a signed `body` that [`parse`](super::parse)
    /// refused, with the [`reason`](Self::reason) found the same way. For tests of a
    /// handler's `Unparsed` arm; a body that parses gets the reason `the body could not
    /// be read`.
    ///
    /// ```
    /// use monobank_personal::webhook::UnparsedEvent;
    ///
    /// let event = UnparsedEvent::from_body(br#"{"type":"StatementItem","data":{}}"#);
    /// assert_eq!(event.reason(), "data.account: missing");
    /// ```
    #[must_use]
    pub fn from_body(body: &[u8]) -> Self {
        Self {
            body: body.to_vec(),
            reason: reason_of(body),
            digest: hex(&Sha256::digest(body)),
            #[cfg(feature = "tokio")]
            seen: Arc::new(AtomicBool::new(false)),
        }
    }

    /// The body of the request, byte for byte, as the bank sent and signed it. It holds
    /// personal data: the account, the amounts and balance, counterparties' names and
    /// IBANs.
    #[must_use]
    pub fn body(&self) -> &[u8] {
        self.mark_seen();
        &self.body
    }

    /// Why the SDK could not read the body: the field's path, the JSON type expected and
    /// the one that came, such as `data.statementItem.amount: expected an integer, got
    /// a number with a fraction or an exponent`. The path is made of the field names
    /// the SDK knows; it stops before a key it does not know. It never holds a value
    /// from the body, nor a name of the SDK's types.
    #[must_use]
    pub fn reason(&self) -> &str {
        self.mark_seen();
        &self.reason
    }

    /// A message for the developer asking to report the event, with a link that opens
    /// the issue form "Undocumented API behaviour" of the SDK's repository, filled in.
    /// Nothing is sent: the issue is created only if someone submits that form.
    ///
    /// The form gets (see [`monobank_core::report`]) `monobank-rs` and its version, the
    /// OS and architecture, the kind `unparsed`, the [`reason`](Self::reason), and the
    /// shape: the body as JSON with every value replaced by its JSON type
    /// (`{"amount":"number"}`). Keys are kept only when they are JSON field names the
    /// SDK's models read (`account`, `statementItem`, `amount`, ...), other keys are
    /// `"?"` (a key can be data, such as an account id). The top-level `type` is kept
    /// only when it is a type the SDK knows (`StatementItem`), else it is `"?"`. A body that is not JSON is reported by its
    /// length only. The link stays within 6 KiB (6144 bytes), as go-monobank-sdk's
    /// does: a larger shape is cut, still JSON, and ends with a member or an element
    /// that says so.
    ///
    /// ```
    /// # use monobank_personal::webhook::{WebhookEvent, UnparsedEvent};
    /// fn on_unparsed(event: &UnparsedEvent) {
    ///     // Store `event.body()` first; then:
    ///     let report = event.report();
    ///     eprintln!("{report}"); // the message, with the link
    ///     let _link = report.issue_url();
    /// }
    /// ```
    #[cfg(feature = "tokio")]
    #[must_use]
    pub fn report(&self) -> Report {
        self.mark_seen();
        self.unseen_report()
    }

    /// The receiver's key for redeliveries: `body|<hex SHA-256 of the body>`, as such a
    /// body has no transaction id that can be read.
    pub(crate) fn dedup_key(&self) -> String {
        format!("body|{}", self.digest)
    }

    #[cfg(feature = "tokio")]
    /// The reason, without counting as the app's look at it.
    pub(crate) fn unseen_reason(&self) -> &str {
        &self.reason
    }

    #[cfg(feature = "tokio")]
    /// The body, without counting as the app's look at it.
    pub(crate) fn unseen_body(&self) -> &[u8] {
        &self.body
    }

    #[cfg(feature = "tokio")]
    /// The report, without counting as the app's look at it.
    pub(crate) fn unseen_report(&self) -> Report {
        let text = body_text(&self.body);
        let root = text.as_deref().and_then(|text| Node::read(text, 0));
        let not_json = format!("(not JSON: {} bytes)", self.body.len());
        // The path part of the reason, for the title; the report leaves out one that
        // is not a path (`body`, `the body is not JSON`).
        // Only a path of known names goes in the title, as in Go: no positions.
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
            Some(_) => FormShape::Json(&write),
            None => FormShape::Text(&not_json),
        };
        // Personal and corporate statement webhooks share this receiver and cannot be
        // told apart here, so both are `webhook:statement`.
        Undocumented::new(
            KIND_UNPARSED,
            "webhook:statement",
            "monobank sent an event this SDK could not read",
            subject,
            &self.reason,
            shape,
        )
        .report()
    }

    #[cfg(feature = "tokio")]
    /// Whether this is the first body of its kind the app ignored in this process:
    /// `true` once per body, for up to [`MAX_IGNORED`] bodies, then `false`.
    pub(crate) fn first_ignored(&self) -> bool {
        static IGNORED: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
        self.first_in(IGNORED.get_or_init(Mutex::default))
    }

    #[cfg(feature = "tokio")]
    /// Remembers this body in `ignored`; `true` if it was not there and there was room.
    fn first_in(&self, ignored: &Mutex<HashSet<String>>) -> bool {
        // Nothing that holds the lock can panic midway: a poisoned set is still whole.
        let mut ignored = ignored.lock().unwrap_or_else(PoisonError::into_inner);
        !ignored.contains(&self.digest)
            && ignored.len() < MAX_IGNORED
            && ignored.insert(self.digest.clone())
    }

    #[cfg(feature = "tokio")]
    /// What `Receiver::handle` logs at `warn` when the handler ignored the event: the
    /// report, with its long link, for the `first` time the body came (the bank
    /// redelivers and the relay repeats), a short line with the reason after that.
    pub(crate) fn ignored_line(&self, first: bool) -> String {
        if first {
            format!(
                "{} (the handler returned Ok without looking at WebhookEvent::Unparsed: \
                 store its body)",
                self.unseen_report()
            )
        } else {
            format!(
                "{} (the handler returned Ok without looking at WebhookEvent::Unparsed \
                 again for this body; its report was logged before: store its body)",
                self.reason
            )
        }
    }

    #[cfg(feature = "tokio")]
    /// Whether the app looked at this event or a clone of it.
    pub(crate) fn was_seen(&self) -> bool {
        self.seen.load(Ordering::Relaxed)
    }

    /// Counts as the app's look at it, so no report is logged. Nothing without the
    /// receiver (`tokio`), which is what reads it.
    pub(crate) fn mark_seen(&self) {
        #[cfg(feature = "tokio")]
        self.seen.store(true, Ordering::Relaxed);
    }
}

impl PartialEq for UnparsedEvent {
    fn eq(&self, other: &Self) -> bool {
        // The reason and the digest follow from the body.
        self.body == other.body
    }
}

impl Eq for UnparsedEvent {}

impl fmt::Debug for UnparsedEvent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("UnparsedEvent")
            .field("reason", &self.reason)
            .field("body_bytes", &self.body.len())
            .finish()
    }
}

/// Whether `key` is one of the JSON field names the SDK reads in a webhook event. Any
/// other key may be data: an account id or a name used as a key
/// (`{"accounts":{"kKGVoZuHWzqVoZuH":...}}`).
fn known_key(key: &str) -> bool {
    known_keys().contains(key)
}

/// The JSON field names of the webhook's models: the envelope's `type` and `data`, and
/// every name the derived `Deserialize` of [`StatementEvent`] and [`PaymentStatus`] asks for, read from it by a
/// [`Probe`], so a field added to a model is known without a list to keep up.
#[cfg(feature = "std")]
fn known_keys() -> &'static BTreeSet<&'static str> {
    static KEYS: OnceLock<BTreeSet<&'static str>> = OnceLock::new();
    KEYS.get_or_init(probe_keys)
}

/// Without `std` there is no `OnceLock` to keep the set in, so it is made again for each
/// key: only for a body that did not parse, from a few dozen field names.
#[cfg(not(feature = "std"))]
fn known_keys() -> BTreeSet<&'static str> {
    probe_keys()
}

fn probe_keys() -> BTreeSet<&'static str> {
    let keys = RefCell::new(BTreeSet::from(["type", "data"]));
    // Each ends in an error by design: only the names it asked for matter.
    let _ = StatementEvent::deserialize(Probe {
        keys: &keys,
        depth: 0,
    });
    let _ = PaymentStatus::deserialize(Probe {
        keys: &keys,
        depth: 0,
    });
    keys.into_inner()
}

/// A deserializer that records the field names a type's `Deserialize` asks for: each
/// struct gets every one of its fields, with a probe as the value, so nested structs
/// are asked too. Scalars get a zero or an empty string.
struct Probe<'k> {
    keys: &'k RefCell<BTreeSet<&'static str>>,
    depth: usize,
}

impl<'k> Probe<'k> {
    fn deeper(&self) -> Result<Self, Mismatch> {
        // Models do not nest this deep; a type that refers to itself stops here.
        if self.depth >= 16 {
            return Err(Mismatch::new(What::Deep));
        }
        Ok(Self {
            keys: self.keys,
            depth: self.depth + 1,
        })
    }
}

impl<'de> Deserializer<'de> for Probe<'_> {
    type Error = Mismatch;

    fn deserialize_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Mismatch> {
        visitor.visit_u64(0)
    }

    fn deserialize_bool<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Mismatch> {
        visitor.visit_bool(false)
    }

    fn deserialize_i64<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Mismatch> {
        visitor.visit_i64(0)
    }

    fn deserialize_f64<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Mismatch> {
        visitor.visit_f64(0.0)
    }

    fn deserialize_str<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Mismatch> {
        visitor.visit_borrowed_str("")
    }

    fn deserialize_string<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Mismatch> {
        visitor.visit_borrowed_str("")
    }

    fn deserialize_option<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Mismatch> {
        visitor.visit_some(self.deeper()?)
    }

    fn deserialize_newtype_struct<V: Visitor<'de>>(
        self,
        _name: &'static str,
        visitor: V,
    ) -> Result<V::Value, Mismatch> {
        visitor.visit_newtype_struct(self.deeper()?)
    }

    fn deserialize_seq<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Mismatch> {
        visitor.visit_seq(ProbeSeq(Some(self.deeper()?)))
    }

    fn deserialize_struct<V: Visitor<'de>>(
        self,
        _name: &'static str,
        fields: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, Mismatch> {
        self.keys.borrow_mut().extend(fields.iter().copied());
        let probe = self.deeper()?;
        visitor.visit_map(ProbeMap {
            fields: fields.iter(),
            probe,
        })
    }

    serde::forward_to_deserialize_any! {
        <W: Visitor<'de>>
        i8 i16 i32 i128 u8 u16 u32 u64 u128 f32 char bytes byte_buf unit unit_struct
        tuple tuple_struct map enum identifier ignored_any
    }
}

struct ProbeSeq<'k>(Option<Probe<'k>>);

impl<'de> SeqAccess<'de> for ProbeSeq<'_> {
    type Error = Mismatch;

    fn next_element_seed<T: DeserializeSeed<'de>>(
        &mut self,
        seed: T,
    ) -> Result<Option<T::Value>, Mismatch> {
        self.0
            .take()
            .map(|probe| seed.deserialize(probe))
            .transpose()
    }
}

struct ProbeMap<'k> {
    fields: core::slice::Iter<'static, &'static str>,
    probe: Probe<'k>,
}

impl<'de> MapAccess<'de> for ProbeMap<'_> {
    type Error = Mismatch;

    fn next_key_seed<K: DeserializeSeed<'de>>(
        &mut self,
        seed: K,
    ) -> Result<Option<K::Value>, Mismatch> {
        self.fields
            .next()
            .map(|field| seed.deserialize(BorrowedStrDeserializer::<Mismatch>::new(field)))
            .transpose()
    }

    fn next_value_seed<V: DeserializeSeed<'de>>(&mut self, seed: V) -> Result<V::Value, Mismatch> {
        seed.deserialize(Probe {
            keys: self.probe.keys,
            depth: self.probe.depth,
        })
    }
}

#[cfg(feature = "tokio")]
/// The body with every value replaced by its JSON type, as JSON of at most `limit`
/// bytes (ASCII only). A longer one is cut: its innermost open object or array gets a
/// last member `"...":"cut to fit the link"` or element `"cut to fit the link"`, and
/// every open bracket is closed.
fn shape_of(root: &Node<'_>, limit: usize) -> String {
    let mut shape = Shape {
        out: String::new(),
        limit,
        open: 0,
        cut: false,
    };
    shape.write(root, true);
    shape.out
}

#[cfg(feature = "tokio")]
/// The event types whose name the shape shows, as go-monobank-sdk does: any other
/// `type` value is `"?"`, as an id of letters only (an account id such as
/// `kKGVoZuHWzqVoZuH`) looks like a name.
const KNOWN_TYPES: [&str; 1] = [STATEMENT_ITEM];

#[cfg(feature = "tokio")]
struct Shape {
    out: String,
    limit: usize,
    /// Brackets open, to be closed whatever happens.
    open: usize,
    cut: bool,
}

#[cfg(feature = "tokio")]
impl Shape {
    /// Whether another member or element fits with room for the note and the brackets;
    /// once one did not, none does.
    fn fits(&mut self) -> bool {
        if !self.cut && self.out.len() + self.open + SHAPE_ROOM > self.limit {
            self.cut = true;
        }
        !self.cut
    }

    /// `top`: the node is the body, whose `type` may be shown.
    fn write(&mut self, node: &Node<'_>, top: bool) {
        match node {
            Node::Object(members) => {
                self.out.push('{');
                self.open += 1;
                for (at, (key, value)) in members.iter().enumerate() {
                    let comma = if at > 0 { "," } else { "" };
                    if !self.fits() {
                        let _ = write!(self.out, r#"{comma}"...":"{CUT}""#);
                        break;
                    }
                    let key = key.as_deref().filter(|key| known_key(key));
                    let _ = write!(self.out, r#"{comma}"{}":"#, key.unwrap_or("?"));
                    match value {
                        Node::Str(Some(text)) if top && key == Some("type") => {
                            let shown = if KNOWN_TYPES.contains(&text.as_ref()) {
                                text.as_ref()
                            } else {
                                "?"
                            };
                            let _ = write!(self.out, r#""{shown}""#);
                        }
                        _ => self.write(value, false),
                    }
                    if self.cut {
                        break;
                    }
                }
                self.open -= 1;
                self.out.push('}');
            }
            Node::Array(items) => {
                self.out.push('[');
                self.open += 1;
                for (at, item) in items.iter().enumerate() {
                    let comma = if at > 0 { "," } else { "" };
                    if !self.fits() {
                        let _ = write!(self.out, r#"{comma}"{CUT}""#);
                        break;
                    }
                    self.out.push_str(comma);
                    self.write(item, false);
                    if self.cut {
                        break;
                    }
                }
                self.open -= 1;
                self.out.push(']');
            }
            scalar => {
                let _ = write!(self.out, r#""{}""#, scalar.kind());
            }
        }
    }
}

/// A JSON value as read for the reason and the shape: numbers kept as their text (so
/// `1e400` is a number, not an error), strings that are not Unicode marked, repeated
/// keys and their order kept.
enum Node<'a> {
    Null,
    Bool(bool),
    /// The number as written.
    Number(&'a str),
    /// `None`: not valid Unicode (a lone surrogate, or bytes that are not UTF-8).
    Str(Option<Cow<'a, str>>),
    Array(Vec<Node<'a>>),
    /// Keys are `None` when not valid Unicode.
    Object(Vec<(Option<Cow<'a, str>>, Node<'a>)>),
    /// Nested deeper than [`MAX_DEPTH`]: not read.
    Deep,
}

impl<'a> Node<'a> {
    /// Reads one JSON value from `raw`, which [`body_text`] found to be JSON. Each level
    /// is split into its members as raw text, as the relay's reader does.
    fn read(raw: &'a str, depth: usize) -> Option<Self> {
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
            b'"' => Self::Str(serde_json::from_str::<String>(raw).ok().map(Cow::Owned)),
            b't' => Self::Bool(true),
            b'f' => Self::Bool(false),
            b'n' => Self::Null,
            _ => Self::Number(raw),
        };
        Some(node)
    }

    /// The JSON kind, as the shape writes it.
    #[cfg(feature = "tokio")]
    fn kind(&self) -> &'static str {
        match self {
            Self::Null => "null",
            Self::Bool(_) => "boolean",
            Self::Number(_) => "number",
            Self::Str(_) => "string",
            Self::Array(_) => "array",
            Self::Object(_) => "object",
            Self::Deep => "nested too deep",
        }
    }

    /// The JSON kind, as the reason names it.
    fn noun(&self) -> &'static str {
        match self {
            Self::Null => "null",
            Self::Bool(_) => "a boolean",
            Self::Number(_) => "a number",
            Self::Str(_) => "a string",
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
        Ok(core::str::from_utf8(key).ok().map(Cow::Borrowed))
    }

    fn visit_bytes<E>(self, key: &[u8]) -> Result<Self::Value, E> {
        Ok(core::str::from_utf8(key)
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

/// Why `body` does not parse, as [`UnparsedEvent::reason`] says it.
fn reason_of(body: &[u8]) -> String {
    let root = body_text(body).and_then(|text| {
        Node::read(&text, 0).map(|root| match &root {
            Node::Object(_) => find(&root)
                .or_else(|| repeated(&root, &Path::root()))
                .map(|mismatch| mismatch.reason()),
            other => Some(format!("body: expected an object, got {}", other.noun())),
        })
    });
    match root {
        None => "the body is not JSON".to_owned(),
        Some(Some(reason)) => reason,
        // `parse` refused what this reading accepts: say what can be said.
        Some(None) if core::str::from_utf8(body).is_err() => {
            "the body holds bytes that are not UTF-8".to_owned()
        }
        // Deeper than the tree goes.
        Some(None) if has_repeated_key(body) => REPEATED_KEY.to_owned(),
        Some(None) => "the body could not be read".to_owned(),
    }
}

/// The first failure of `parse`'s steps, decoded from `root`.
fn find(root: &Node<'_>) -> Option<Mismatch> {
    #[derive(Deserialize)]
    struct Head {
        #[serde(rename = "type")]
        event_type: String,
    }
    #[derive(Deserialize)]
    struct Body<T> {
        data: T,
    }
    #[derive(Deserialize)]
    struct Other {
        /// What `parse` reads it as, so what fails there fails here.
        #[allow(dead_code, reason = "only decoded, for its errors")]
        data: Option<serde_json::Value>,
    }

    if Keys::deserialize(De::root(root)).is_ok_and(|keys| keys.is_payment()) {
        return match Whole::deserialize(De::root(root)) {
            Ok(whole) => whole
                .blank()
                .map(|field| Mismatch::new(What::Empty(field)))
                .or_else(|| PaymentStatus::deserialize(De::root(root)).err()),
            Err(mismatch) => Some(mismatch),
        };
    }
    let head = match Head::deserialize(De::root(root)) {
        Ok(head) => head,
        Err(mismatch) => return Some(mismatch),
    };
    if head.event_type == STATEMENT_ITEM {
        match Body::<StatementEvent>::deserialize(De::root(root)) {
            Ok(body) => blank_id(&body.data).map(|field| Mismatch::new(What::Empty(field))),
            Err(mismatch) => Some(mismatch),
        }
    } else {
        Other::deserialize(De::root(root)).err()
    }
}

/// The first object of `node`, at `path`, with a key twice. The key may be data: it is not
/// named.
fn repeated(node: &Node<'_>, path: &Path) -> Option<Mismatch> {
    match node {
        Node::Object(members) => {
            let mut keys = BTreeSet::new();
            // Keys that are not Unicode are compared by `has_repeated_key` only.
            let twice = |key: &Option<Cow<'_, str>>| {
                key.as_deref()
                    .is_some_and(|key| !keys.insert(key.to_owned()))
            };
            if members.iter().map(|(key, _)| key).any(twice) {
                return Some(Mismatch::new(What::Repeated("?")).at(path));
            }
            members
                .iter()
                .find_map(|(key, value)| repeated(value, &path.key(key.as_deref())))
        }
        Node::Array(items) => items
            .iter()
            .enumerate()
            .find_map(|(at, item)| repeated(item, &path.index(at))),
        _ => None,
    }
}

/// A decoding failure without a value from the body: where, and what kind.
#[derive(Debug)]
struct Mismatch {
    /// The path of field names, set by the innermost level that saw the error.
    path: Option<Path>,
    what: What,
}

/// Where a value is: known field names and indices (`data.statementItem.amount`,
/// `[1]`). It stops at the first key the SDK does not know or that is not Unicode: such
/// a key can be data (an account id), and a path that went on past it would name a
/// place that is not there.
#[derive(Debug, Clone)]
struct Path {
    text: String,
    open: bool,
}

impl Path {
    fn root() -> Self {
        Self {
            text: String::new(),
            open: true,
        }
    }

    fn key(&self, key: Option<&str>) -> Self {
        match key.filter(|key| known_key(key)) {
            Some(key) if self.open && self.text.is_empty() => Self {
                text: key.to_owned(),
                open: true,
            },
            Some(key) if self.open => Self {
                text: format!("{}.{key}", self.text),
                open: true,
            },
            _ => Self {
                text: self.text.clone(),
                open: false,
            },
        }
    }

    fn index(&self, at: usize) -> Self {
        if self.open {
            Self {
                text: format!("{}[{at}]", self.text),
                open: true,
            }
        } else {
            self.clone()
        }
    }
}

#[derive(Debug)]
enum What {
    /// `expected` is a JSON type (`an integer`), or `None` when the visitor's
    /// `expecting` is not one of serde's.
    Type {
        expected: Option<&'static str>,
        got: &'static str,
    },
    /// The JSON type was right, the value was not.
    Value {
        got: &'static str,
    },
    Length,
    Field,
    Missing(&'static str),
    Repeated(&'static str),
    /// The whole path of a text that must say something.
    Empty(&'static str),
    OutOfRange,
    /// An integer where one is right, with a value that cannot be (a currency of 1000).
    IntegerOutOfRange,
    NotUnicode,
    Deep,
    /// A custom deserializer's error: its message may quote the value, so it is dropped.
    Other,
}

impl Mismatch {
    fn new(what: What) -> Self {
        Self { path: None, what }
    }

    /// Sets the path unless a deeper level did.
    fn at(mut self, path: &Path) -> Self {
        if self.path.is_none() {
            self.path = Some(path.clone());
        }
        self
    }

    /// [`at`](Self::at) `node`'s path. A custom deserializer's own error about an integer it
    /// took means a value that cannot be, such as a time past the calendar.
    fn at_node(mut self, node: &Node<'_>, path: &Path) -> Self {
        if self.path.is_none()
            && matches!(self.what, What::Other)
            && matches!(node, Node::Number(text) if !text.contains(['.', 'e', 'E']))
        {
            self.what = What::IntegerOutOfRange;
        }
        self.at(path)
    }

    /// Says what came was `got` (a fact the visitor could not know).
    fn got(mut self, got: &'static str) -> Self {
        if let What::Type { got: old, .. } | What::Value { got: old } = &mut self.what {
            *old = got;
        }
        self
    }

    fn reason(&self) -> String {
        let root = Path::root();
        let at = self.path.as_ref().unwrap_or(&root);
        let path = at.text.as_str();
        // A missing or repeated field is named by the struct, so it is a known name;
        // it is added only where the path still names real places.
        let field = |name: &str| match path {
            "" if !at.open => "body".to_owned(),
            _ if !at.open => path.to_owned(),
            "" => name.to_owned(),
            _ => format!("{path}.{name}"),
        };
        let path = if path.is_empty() { "body" } else { path };
        let mut reason = match &self.what {
            What::Type {
                expected: Some(expected),
                got,
            } => format!("{path}: expected {expected}, got {got}"),
            What::Type {
                expected: None,
                got,
            } => format!("{path}: got {got}, a JSON type this SDK does not accept here"),
            What::Value { got } => format!("{path}: {got} this SDK does not accept"),
            What::Length => format!("{path}: an array of a length this SDK does not accept"),
            What::Field => format!("{path}: a field this SDK does not accept"),
            What::Missing(name) => format!("{}: missing", field(name)),
            What::Repeated(name) => format!("{}: repeated", field(name)),
            What::Empty(name) => format!("{name}: empty"),
            What::OutOfRange => format!("{path}: a number out of range"),
            What::IntegerOutOfRange => format!("{path}: an integer out of range"),
            What::NotUnicode => format!("{path}: a string that is not valid Unicode"),
            What::Deep => format!("{path}: nested deeper than {MAX_DEPTH} levels"),
            What::Other => format!("{path}: a value this SDK does not accept"),
        };
        // Paths are known field names and indices: ASCII.
        if reason.len() > 2 * MAX_PATH {
            let mut keep = 2 * MAX_PATH;
            while !reason.is_char_boundary(keep) {
                keep = keep.saturating_sub(1);
            }
            reason.truncate(keep);
            reason.push_str("...");
        }
        reason
    }
}

impl fmt::Display for Mismatch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.reason())
    }
}

impl core::error::Error for Mismatch {}

impl de::Error for Mismatch {
    fn custom<T: fmt::Display>(_message: T) -> Self {
        Self::new(What::Other)
    }

    fn invalid_type(unexpected: Unexpected<'_>, expected: &dyn Expected) -> Self {
        Self::new(What::Type {
            expected: json_type(expected),
            got: noun(&unexpected),
        })
    }

    fn invalid_value(unexpected: Unexpected<'_>, _expected: &dyn Expected) -> Self {
        Self::new(match unexpected {
            Unexpected::Unsigned(_) | Unexpected::Signed(_) => What::IntegerOutOfRange,
            _ => What::Value {
                got: noun(&unexpected),
            },
        })
    }

    fn invalid_length(_len: usize, _expected: &dyn Expected) -> Self {
        Self::new(What::Length)
    }

    fn unknown_variant(_variant: &str, _expected: &'static [&'static str]) -> Self {
        Self::new(What::Value { got: "a string" })
    }

    fn unknown_field(_field: &str, _expected: &'static [&'static str]) -> Self {
        Self::new(What::Field)
    }

    fn missing_field(field: &'static str) -> Self {
        Self::new(What::Missing(field))
    }

    fn duplicate_field(field: &'static str) -> Self {
        Self::new(What::Repeated(field))
    }
}

/// The JSON type a visitor expects, from serde's own `expecting` texts. Any other text
/// (`struct StatementItem`, a custom visitor's) is not shown: it names the SDK's types,
/// not JSON.
fn json_type(expected: &dyn Expected) -> Option<&'static str> {
    let text = expected.to_string();
    let json = match text.as_str() {
        "i8" | "i16" | "i32" | "i64" | "i128" | "isize" | "u8" | "u16" | "u32" | "u64" | "u128"
        | "usize" => "an integer",
        "f32" | "f64" => "a number",
        "a boolean" => "a boolean",
        "a string" | "a borrowed string" | "a character" => "a string",
        "a sequence" => "an array",
        "a map" => "an object",
        _ if text.starts_with("struct ") => "an object",
        _ if text.starts_with("tuple") => "an array",
        _ => return None,
    };
    Some(json)
}

/// The kind of what came, without its value.
fn noun(unexpected: &Unexpected<'_>) -> &'static str {
    match unexpected {
        Unexpected::Bool(_) => "a boolean",
        Unexpected::Unsigned(_) | Unexpected::Signed(_) => "an integer",
        Unexpected::Float(_) => "a number with a fraction or an exponent",
        Unexpected::Char(_) | Unexpected::Str(_) => "a string",
        Unexpected::Bytes(_) => "bytes",
        Unexpected::Unit => "null",
        Unexpected::Option => "an optional value",
        Unexpected::NewtypeStruct => "a newtype struct",
        Unexpected::Seq => "an array",
        Unexpected::Map => "an object",
        Unexpected::Enum
        | Unexpected::UnitVariant
        | Unexpected::NewtypeVariant
        | Unexpected::TupleVariant
        | Unexpected::StructVariant => "an enum",
        Unexpected::Other(_) => "another value",
    }
}

/// Decodes from a [`Node`], with [`Mismatch`] for errors.
struct De<'n, 'a> {
    node: &'n Node<'a>,
    path: Path,
}

impl<'n, 'a> De<'n, 'a> {
    fn root(node: &'n Node<'a>) -> Self {
        Self {
            node,
            path: Path::root(),
        }
    }
}

/// A number as `serde_json` gives it to a visitor: a non-negative integer as `u64`, a
/// negative one as `i64`, anything else (a fraction, an exponent, `-0`, too many
/// digits) as `f64`, and one `f64` cannot hold as an error.
fn number<'de, V: Visitor<'de>>(text: &str, visitor: V) -> Result<V::Value, Mismatch> {
    let float = text.bytes().any(|b| matches!(b, b'.' | b'e' | b'E')) || text == "-0";
    if !float {
        if let Ok(number) = text.parse::<u64>() {
            return visitor.visit_u64(number);
        }
        if let Ok(number) = text.parse::<i64>() {
            return visitor.visit_i64(number);
        }
    }
    match text.parse::<f64>() {
        // An integer without a fraction or an exponent that fits no 64-bit type:
        // `serde_json` hands it over as `f64` too, but the reason says what it is.
        Ok(number) if number.is_finite() && !float => visitor
            .visit_f64(number)
            .map_err(|mismatch: Mismatch| mismatch.got(BIG)),
        Ok(number) if number.is_finite() => visitor.visit_f64(number),
        _ => Err(Mismatch::new(What::OutOfRange)),
    }
}

impl<'n, 'a: 'n> Deserializer<'n> for De<'n, 'a> {
    type Error = Mismatch;

    fn deserialize_any<V: Visitor<'n>>(self, visitor: V) -> Result<V::Value, Mismatch> {
        let result = match self.node {
            Node::Null => visitor.visit_unit(),
            Node::Bool(value) => visitor.visit_bool(*value),
            Node::Number(text) => number(text, visitor),
            Node::Str(Some(text)) => visitor.visit_borrowed_str(text.as_ref()),
            Node::Str(None) => Err(Mismatch::new(What::NotUnicode)),
            Node::Array(items) => visitor.visit_seq(Seq {
                items: items.iter().enumerate(),
                path: &self.path,
            }),
            Node::Object(members) => visitor.visit_map(Map {
                members: members.iter(),
                value: None,
                path: &self.path,
            }),
            Node::Deep => Err(Mismatch::new(What::Deep)),
        };
        result.map_err(|mismatch| mismatch.at_node(self.node, &self.path))
    }

    fn deserialize_option<V: Visitor<'n>>(self, visitor: V) -> Result<V::Value, Mismatch> {
        match self.node {
            Node::Null => visitor
                .visit_none::<Mismatch>()
                .map_err(|mismatch: Mismatch| mismatch.at(&self.path)),
            _ => visitor.visit_some(self),
        }
    }

    fn deserialize_newtype_struct<V: Visitor<'n>>(
        self,
        _name: &'static str,
        visitor: V,
    ) -> Result<V::Value, Mismatch> {
        visitor.visit_newtype_struct(self)
    }

    fn deserialize_enum<V: Visitor<'n>>(
        self,
        _name: &'static str,
        _variants: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, Mismatch> {
        match self.node {
            Node::Str(Some(text)) => visitor
                .visit_enum(BorrowedStrDeserializer::<Mismatch>::new(text.as_ref()))
                .map_err(|mismatch: Mismatch| mismatch.at(&self.path)),
            _ => self.deserialize_any(visitor),
        }
    }

    fn deserialize_ignored_any<V: Visitor<'n>>(self, visitor: V) -> Result<V::Value, Mismatch> {
        visitor.visit_unit()
    }

    serde::forward_to_deserialize_any! {
        <W: Visitor<'n>>
        bool i8 i16 i32 i64 i128 u8 u16 u32 u64 u128 f32 f64 char str string bytes
        byte_buf unit unit_struct seq tuple tuple_struct map struct identifier
    }
}

struct Seq<'n, 'a, 'p> {
    items: core::iter::Enumerate<core::slice::Iter<'n, Node<'a>>>,
    path: &'p Path,
}

impl<'n, 'a: 'n> SeqAccess<'n> for Seq<'n, 'a, '_> {
    type Error = Mismatch;

    fn next_element_seed<T: DeserializeSeed<'n>>(
        &mut self,
        seed: T,
    ) -> Result<Option<T::Value>, Mismatch> {
        let Some((at, node)) = self.items.next() else {
            return Ok(None);
        };
        let path = self.path.index(at);
        seed.deserialize(De {
            node,
            path: path.clone(),
        })
        .map(Some)
        .map_err(|mismatch| mismatch.at_node(node, &path))
    }
}

struct Map<'n, 'a, 'p> {
    members: core::slice::Iter<'n, (Option<Cow<'a, str>>, Node<'a>)>,
    /// The value of the key just read, and its path.
    value: Option<(&'n Node<'a>, Path)>,
    path: &'p Path,
}

impl<'n, 'a: 'n> MapAccess<'n> for Map<'n, 'a, '_> {
    type Error = Mismatch;

    fn next_key_seed<K: DeserializeSeed<'n>>(
        &mut self,
        seed: K,
    ) -> Result<Option<K::Value>, Mismatch> {
        let Some((key, value)) = self.members.next() else {
            return Ok(None);
        };
        let path = self.path.key(key.as_deref());
        let Some(key) = key else {
            return Err(Mismatch::new(What::NotUnicode).at(&path));
        };
        let read = seed
            .deserialize(BorrowedStrDeserializer::<Mismatch>::new(key.as_ref()))
            .map_err(|mismatch| mismatch.at(&path));
        self.value = Some((value, path));
        read.map(Some)
    }

    fn next_value_seed<V: DeserializeSeed<'n>>(&mut self, seed: V) -> Result<V::Value, Mismatch> {
        let Some((node, path)) = self.value.take() else {
            return Err(Mismatch::new(What::Other).at(self.path));
        };
        seed.deserialize(De {
            node,
            path: path.clone(),
        })
        .map_err(|mismatch| mismatch.at_node(node, &path))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::webhook::WebhookEvent;
    use monobank_core::report::MAX_ISSUE_URL;

    /// A transaction with `fields` in `statementItem` after the required ones, or in
    /// their place where `fields` names them.
    fn item(fields: &str) -> String {
        let mut members: Vec<(String, String)> = [
            ("id", r#""ZuHWzqkKGVo=""#),
            ("time", "1554466347"),
            ("description", r#""Покупка щастя""#),
            ("mcc", "7997"),
            ("originalMcc", "7997"),
            ("hold", "false"),
            ("amount", "-95000"),
            ("operationAmount", "-95000"),
            ("currencyCode", "980"),
            ("commissionRate", "0"),
            ("cashbackAmount", "19000"),
            ("balance", "10050000"),
        ]
        .into_iter()
        .map(|(key, value)| (key.to_owned(), value.to_owned()))
        .collect();
        // `"key":value` pairs, split naively at `,"`. A value that holds `,"` is split
        // too, but its pieces name no field above and are joined back as they were.
        for pair in fields.split(r#",""#).filter(|pair| !pair.is_empty()) {
            let pair = pair.trim_start_matches('"');
            let (key, value) = pair.split_once(r#"":"#).unwrap();
            match members.iter_mut().find(|(name, _)| name == key) {
                Some(member) => member.1 = value.to_owned(),
                None => members.push((key.to_owned(), value.to_owned())),
            }
        }
        let item: Vec<String> = members
            .iter()
            .map(|(key, value)| format!(r#""{key}":{value}"#))
            .collect();
        format!(
            r#"{{"type":"StatementItem","data":{{"account":"kKGVoZuHWzqVoZuH","statementItem":{{{}}}}}}}"#,
            item.join(",")
        )
    }

    fn reason(body: &str) -> String {
        assert!(super::super::parse(body.as_bytes()).is_err(), "{body}");
        reason_of(body.as_bytes())
    }

    #[test]
    fn a_key_twice_below_the_depth_that_is_read_is_said_without_a_path() {
        let deep = |inner: &str| {
            let list = format!("{}{inner}{}", "[".repeat(200), "]".repeat(200));
            item(&format!(r#""new":{list}"#))
        };
        assert_eq!(
            reason(&deep(r#"{"x":1,"x":2}"#)),
            "the body has a key twice"
        );
        assert!(crate::webhook::parse(deep(r#"{"x":1}"#).as_bytes()).is_ok());
    }

    #[test]
    fn the_reason_names_the_path_and_the_kinds() {
        assert_eq!(
            reason(&item(r#""amount":-95000.5"#)),
            "data.statementItem.amount: expected an integer, got a number with a \
             fraction or an exponent"
        );
        assert_eq!(
            reason(&item(r#""amount":"-95000""#)),
            "data.statementItem.amount: expected an integer, got a string"
        );
        assert_eq!(
            reason(&item(r#""amount":null"#)),
            "data.statementItem.amount: expected an integer, got null"
        );
        assert_eq!(
            reason(&item(r#""currencyCode":70000"#)),
            "data.statementItem.currencyCode: an integer out of range"
        );
        for code in ["0", "1000", "-980"] {
            assert_eq!(
                reason(&item(&format!(r#""currencyCode":{code}"#))),
                "data.statementItem.currencyCode: an integer out of range"
            );
        }
        assert_eq!(
            reason(&item(r#""currencyCode":"1000""#)),
            "data.statementItem.currencyCode: a string this SDK does not accept"
        );
        // Out of jiff's range: jiff's message quotes the number, so it is dropped.
        assert_eq!(
            reason(&item(r#""time":99999999999999"#)),
            "data.statementItem.time: an integer out of range"
        );
        assert_eq!(
            reason(r#"{"type":"StatementItem","data":{"account":"a"}}"#),
            "data.statementItem: missing"
        );
        assert_eq!(
            reason(r#"{"type":"StatementItem","data":{"account":"a","statementItem":{"id":"i"}}}"#),
            "data.statementItem.time: missing"
        );
        assert_eq!(reason(r#"{"data":{}}"#), "type: missing");
        assert_eq!(
            reason(r#"{"type":7}"#),
            "type: expected a string, got an integer"
        );
        assert_eq!(reason("[]"), "body: expected an object, got an array");
        assert_eq!(reason("not json"), "the body is not JSON");
        assert_eq!(reason(""), "the body is not JSON");
        assert_eq!(
            reason(r#"{"type":"StatementItem","type":"StatementItem","data":{}}"#),
            "type: repeated"
        );
        assert_eq!(
            reason(&item(r#""amount":1e400"#)),
            "data.statementItem.amount: a number out of range"
        );
        assert_eq!(
            reason(r#"{"type":"Other","data":{"list":[1,{"amount":1e400}]}}"#),
            "data: a number out of range"
        );
        assert_eq!(
            reason(r#"{"type":"Other","data":{"UA213223130000026007233566001":1e400}}"#),
            "data: a number out of range"
        );
        assert_eq!(
            reason(r#"{"type":"StatementItem","data":{"account":"\ud800"}}"#),
            "data.account: a string that is not valid Unicode"
        );
        assert_eq!(
            reason(&item(r#""currencyCode":"XYZ""#)),
            "data.statementItem.currencyCode: a string this SDK does not accept"
        );
        // A struct's name is not shown, only the JSON type.
        assert_eq!(
            reason(r#"{"type":"StatementItem","data":{"account":"a","statementItem":7}}"#),
            "data.statementItem: expected an object, got an integer"
        );
        assert_eq!(
            reason(&item(r#""amount":99999999999999999999"#)),
            "data.statementItem.amount: expected an integer, got a number outside the \
             64-bit range"
        );
    }

    #[test]
    fn a_body_that_is_not_utf8_is_named_so() {
        let mut body = item("").into_bytes();
        let at = body.windows(4).position(|w| w == "По".as_bytes()).unwrap();
        body[at] = 0xff;
        assert!(super::super::parse(&body).is_err());
        let reason = reason_of(&body);
        assert!(
            reason == "the body holds bytes that are not UTF-8" || reason.contains("description"),
            "{reason}"
        );
    }

    /// The shape of `body` within `limit` bytes, checked to be JSON; `None` when the
    /// body is not JSON.
    fn shape(body: &[u8], limit: usize) -> Option<String> {
        let text = body_text(body)?;
        let root = Node::read(&text, 0)?;
        let shape = shape_of(&root, limit);
        assert!(
            serde_json::from_str::<serde_json::Value>(&shape).is_ok(),
            "{shape}"
        );
        Some(shape)
    }

    #[test]
    fn the_shape_is_json_with_the_keys_and_the_type_only() {
        let full = MAX_ISSUE_URL;
        let s = shape(item(r#""amount":1.5"#).as_bytes(), full).unwrap();
        assert!(s.starts_with(
            r#"{"type":"StatementItem","data":{"account":"string","statementItem":{"#
        ));
        assert!(s.contains(r#""amount":"number""#), "{s}");
        assert!(s.contains(r#""hold":"boolean""#), "{s}");
        // The type only when the SDK knows it, and only at the top.
        for (value, shown) in [
            ("StatementItem", "StatementItem"),
            ("CardBlocked", "?"),
            ("kKGVoZuHWzqVoZuH", "?"),
            ("statementitem", "?"),
            ("UA21 3223", "?"),
            ("", "?"),
        ] {
            let body = format!(r#"{{"type":"{value}","data":{{"type":"StatementItem"}}}}"#);
            assert_eq!(
                shape(body.as_bytes(), full).unwrap(),
                format!(r#"{{"type":"{shown}","data":{{"type":"string"}}}}"#),
                "{value}"
            );
        }
        let s = shape(br#"{"type":7,"x":[null,true,[],{}]}"#, full).unwrap();
        assert_eq!(s, r#"{"type":"number","?":["null","boolean",[],{}]}"#);
        // A key that is data, even one of plain letters, is `?`.
        let s = shape(
            br#"{"type":"StatementItem","data":{"accounts":{"kKGVoZuHWzqVoZuH":{"amount":1}}}}"#,
            full,
        )
        .unwrap();
        assert_eq!(
            s,
            r#"{"type":"StatementItem","data":{"?":{"?":{"amount":"number"}}}}"#
        );
        // Deep nesting stops at serde_json's depth (whose reader then refuses the
        // shape as too deep, so it is checked by hand here).
        let deep = format!("{}1{}", "[".repeat(200), "]".repeat(200));
        let root = Node::read(&deep, 0).unwrap();
        let s = shape_of(&root, full);
        let inner = format!("{}\"nested too deep\"{}", "[".repeat(128), "]".repeat(128));
        assert_eq!(s, inner);
        assert!(shape(b"nope", full).is_none());
        // Cut, it is still JSON and says so, in an object or in an array.
        let body = item(r#""amount":1.5"#);
        for limit in [0, 10, 130, 200, 300] {
            let s = shape(body.as_bytes(), limit).unwrap();
            assert!(s.len() <= limit.max(SHAPE_ROOM), "{limit}: {s}");
            assert!(s.contains(r#""...":"cut to fit the link""#), "{s}");
        }
        let s = shape(format!("[{}1]", "1,".repeat(500)).as_bytes(), 300).unwrap();
        assert!(s.ends_with(r#","cut to fit the link"]"#), "{s}");
        assert!(s.len() <= 300, "{s}");
    }

    #[test]
    fn debug_shows_the_reason_and_the_length_only() {
        let body = item(r#""amount":1.5,"counterName":"Тарас Шевченко""#);
        let event = UnparsedEvent::from_body(body.as_bytes());
        let shown = format!("{event:?}");
        assert!(!shown.contains("Тарас"), "{shown}");
        assert!(!shown.contains("kKGVoZuHWzqVoZuH"), "{shown}");
        assert!(shown.contains(&body.len().to_string()), "{shown}");
        assert!(!event.was_seen(), "Debug is not a look at the event");
        assert_eq!(
            event.dedup_key(),
            format!("body|{}", hex(&Sha256::digest(body.as_bytes())))
        );
    }

    /// Every value of [`private_body`] that must stay out of the report.
    const PRIVATE: [&str; 6] = [
        "UA213223130000026007233566001",
        "Тарас Шевченко",
        "95000",
        "За каву",
        "kKGVoZuHWzqVoZuH",
        "3096889974",
    ];

    /// A transaction full of personal data, also inside arrays and as a key, with an
    /// amount as text so the SDK cannot parse it.
    fn private_body() -> String {
        item(
            r#""amount":"-95000","counterIban":"UA213223130000026007233566001","counterName":"Тарас Шевченко","comment":"За каву","counterEdrpou":"3096889974","extra":["UA213223130000026007233566001","Тарас Шевченко",{"comment":"За каву","sum":-95000}],"UA213223130000026007233566001":{"За каву":"kKGVoZuHWzqVoZuH"},"accounts":{"kKGVoZuHWzqVoZuH":{"balance":1}}"#,
        )
    }

    fn encoded(text: &str) -> String {
        let mut out = String::new();
        for byte in text.bytes() {
            if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) {
                out.push(char::from(byte));
            } else {
                let _ = write!(out, "%{byte:02X}");
            }
        }
        out
    }

    fn assert_private(shown: &str) {
        for value in PRIVATE {
            assert!(!shown.contains(value), "{value} in {shown}");
            assert!(!shown.contains(&encoded(value)), "{value} in {shown}");
        }
    }

    /// The link's query, checked to be percent-encoded, as names and decoded values.
    fn params(url: &str) -> Vec<(String, String)> {
        let query = url
            .strip_prefix("https://github.com/OlexiyOdarchuk/monobank-rs/issues/new")
            .unwrap()
            .strip_prefix('?')
            .unwrap();
        query
            .split('&')
            .map(|pair| {
                let (name, value) = pair.split_once('=').unwrap();
                assert!(
                    value
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"-._~%".contains(&b)),
                    "{name}={value}"
                );
                let mut bytes = Vec::new();
                let mut rest = value.as_bytes();
                while let Some((&byte, tail)) = rest.split_first() {
                    if byte == b'%' {
                        let hex = std::str::from_utf8(&tail[..2]).unwrap();
                        bytes.push(u8::from_str_radix(hex, 16).unwrap());
                        rest = &tail[2..];
                    } else {
                        bytes.push(byte);
                        rest = tail;
                    }
                }
                (name.to_owned(), String::from_utf8(bytes).unwrap())
            })
            .collect()
    }

    /// The value of the form field `name` in the link.
    fn param(url: &str, name: &str) -> String {
        params(url)
            .into_iter()
            .find(|(n, _)| n == name)
            .map(|(_, value)| value)
            .unwrap()
    }

    #[test]
    fn the_link_fills_the_issue_form_by_its_field_ids() {
        let event = UnparsedEvent::from_body(item(r#""amount":1.5"#).as_bytes());
        let url = event.report().issue_url().to_owned();
        let names: Vec<String> = params(&url).into_iter().map(|(name, _)| name).collect();
        // The ids of `.github/ISSUE_TEMPLATE/undocumented.yml`, the same in Go.
        assert_eq!(
            names,
            [
                "template", "title", "sdk", "platform", "kind", "where", "reason", "shape"
            ]
        );
        assert_eq!(param(&url, "template"), "undocumented.yml");
        assert_eq!(param(&url, "kind"), "unparsed");
        assert_eq!(param(&url, "where"), "webhook:statement");
        assert_eq!(
            param(&url, "title"),
            "Undocumented behaviour: unparsed webhook:statement (data.statementItem.amount)"
        );
        assert_eq!(
            param(&url, "sdk"),
            concat!("monobank-rs ", env!("CARGO_PKG_VERSION"))
        );
        assert_eq!(
            param(&url, "platform"),
            format!("{} {}", std::env::consts::OS, std::env::consts::ARCH)
        );
        assert_eq!(
            param(&url, "reason"),
            "data.statementItem.amount: expected an integer, got a number with a \
             fraction or an exponent"
        );
        assert!(
            param(&url, "shape").starts_with(
                r#"{"type":"StatementItem","data":{"account":"string","statementItem":{"id":"string","#
            ),
            "{url}"
        );
    }

    #[test]
    fn the_report_holds_no_value_from_the_body() {
        let body = private_body();
        assert!(super::super::parse(body.as_bytes()).is_err());
        let event = UnparsedEvent::from_body(body.as_bytes());
        let report = event.report();
        assert_private(report.message());
        assert_private(report.issue_url());
        for (_, value) in params(report.issue_url()) {
            assert_private(&value);
        }
        assert_private(&format!("{event:?} {report:?} {report}"));
        assert_private(event.reason());
        assert_eq!(
            event.reason(),
            "data.statementItem.amount: expected an integer, got a string"
        );
        // What it does hold: the shape with known keys only.
        assert!(
            param(report.issue_url(), "shape").contains(
                r#""?":["string","string",{"comment":"string","?":"number"}],"?":{"?":"string"},"?":{"?":{"balance":"number"}}"#
            ),
            "{}",
            report.issue_url()
        );
        assert!(report.message().starts_with(
            "monobank sent an event this SDK could not read: data.statementItem.amount: \
             expected an integer, got a string.\nPlease report it so we can fix it \
             (nothing is sent automatically):\nhttps://github.com/OlexiyOdarchuk/monobank-rs/issues/new?template=undocumented.yml&"
        ));
        assert!(report.message().ends_with(report.issue_url()));
    }

    #[test]
    fn a_body_that_is_not_json_is_reported_by_its_length() {
        let body = "IBAN UA213223130000026007233566001, Тарас Шевченко, 95000, За каву";
        let report = UnparsedEvent::from_body(body.as_bytes()).report();
        assert_private(report.issue_url());
        assert_private(report.message());
        assert_eq!(
            param(report.issue_url(), "shape"),
            format!("(not JSON: {} bytes)", body.len())
        );
        assert_eq!(
            param(report.issue_url(), "title"),
            "Undocumented behaviour: unparsed webhook:statement"
        );
        assert!(report.message().contains("the body is not JSON"));
    }

    #[test]
    fn the_link_is_cut_in_its_shape_only_to_fit_6_kib() {
        let fields: Vec<String> = (0..2000)
            .map(|at| format!(r#"{{"amount":[1,true,null,{at}]}}"#))
            .collect();
        // Spliced in by hand: `item` splits its fields at `,"`.
        let body = item(r#""amount":1.5"#).replace(
            r#""balance":10050000"#,
            &format!(r#""balance":10050000,"extra":[{}]"#, fields.join(",")),
        );
        let event = UnparsedEvent::from_body(body.as_bytes());
        let url = event.report().issue_url().to_owned();
        assert_eq!(MAX_ISSUE_URL, 6144);
        assert!(url.len() <= MAX_ISSUE_URL, "{}", url.len());
        assert!(
            url.len() > MAX_ISSUE_URL - 600,
            "cut no more than needed: {}",
            url.len()
        );
        let shape = param(&url, "shape");
        assert!(shape.contains("cut to fit the link"), "{shape}");
        assert!(
            serde_json::from_str::<serde_json::Value>(&shape).is_ok(),
            "{shape}"
        );
        // The other fields are whole.
        assert_eq!(
            param(&url, "reason"),
            "data.statementItem.amount: expected an integer, got a number with a fraction or \
             an exponent"
        );
        assert_eq!(
            param(&url, "title"),
            "Undocumented behaviour: unparsed webhook:statement (data.statementItem.amount)"
        );
        // A small event is not cut.
        let url = UnparsedEvent::from_body(item(r#""amount":1.5"#).as_bytes())
            .report()
            .issue_url()
            .to_owned();
        assert!(!param(&url, "shape").contains("cut"), "{url}");
    }

    #[test]
    fn the_full_report_is_logged_once_per_body_and_1024_bodies_at_most() {
        let ignored = Mutex::default();
        let event = UnparsedEvent::from_body(item(r#""amount":1.5"#).as_bytes());
        assert!(event.first_in(&ignored));
        assert!(!event.first_in(&ignored), "the same body again");
        let same = UnparsedEvent::from_body(event.unseen_body());
        assert!(!same.first_in(&ignored), "another event of the same body");
        let first = event.ignored_line(true);
        assert!(first.contains(event.unseen_report().issue_url()), "{first}");
        let again = event.ignored_line(false);
        assert!(!again.contains("https://"), "{again}");
        assert!(again.starts_with(event.unseen_reason()), "{again}");
        assert!(again.contains("logged before"), "{again}");
        // Room for 1024 bodies, then nothing new is remembered.
        for at in 1..MAX_IGNORED {
            assert!(UnparsedEvent::from_body(format!("{at}x").as_bytes()).first_in(&ignored));
        }
        assert_eq!(MAX_IGNORED, 1024);
        let late = UnparsedEvent::from_body(b"late");
        assert!(!late.first_in(&ignored));
        assert!(!late.first_in(&ignored));
        assert_eq!(ignored.lock().unwrap().len(), MAX_IGNORED);
        assert!(!event.first_in(&ignored), "an old body is still known");
    }

    #[test]
    fn the_title_names_a_path_of_known_names_only() {
        let title = |body: &str| {
            param(
                UnparsedEvent::from_body(body.as_bytes())
                    .report()
                    .issue_url(),
                "title",
            )
        };
        assert_eq!(
            title(&item(r#""amount":1.5"#)),
            "Undocumented behaviour: unparsed webhook:statement (data.statementItem.amount)"
        );
        // A position stays in the reason, not in the title.
        let body = r#"{"type":"Other","data":[1e400]}"#;
        assert_eq!(reason(body), "data[0]: a number out of range");
        assert_eq!(
            title(body),
            "Undocumented behaviour: unparsed webhook:statement"
        );
        assert_eq!(
            title(r#"{"type":"StatementItem","data":7}"#),
            "Undocumented behaviour: unparsed webhook:statement (data)"
        );
    }

    #[test]
    fn a_look_at_any_clone_counts() {
        let event = UnparsedEvent::from_body(b"x");
        let clone = event.clone();
        assert!(!event.was_seen());
        let _ = format!("{clone:?}");
        let _ = event.unseen_report();
        assert!(!event.was_seen());
        let _ = clone.body();
        assert!(event.was_seen());
        assert_eq!(event, clone);
    }

    #[test]
    fn the_known_keys_are_every_field_of_the_models() {
        // Every key of the spec's example event, read from the models' `Deserialize`.
        for key in [
            "type",
            "data",
            "account",
            "statementItem",
            "id",
            "time",
            "description",
            "mcc",
            "originalMcc",
            "hold",
            "amount",
            "operationAmount",
            "currencyCode",
            "commissionRate",
            "cashbackAmount",
            "balance",
            "comment",
            "receiptId",
            "invoiceId",
            "counterEdrpou",
            "counterIban",
            "counterName",
        ] {
            assert!(known_key(key), "{key}");
        }
        for key in ["kKGVoZuHWzqVoZuH", "accounts", "UAH", "Amount", ""] {
            assert!(!known_key(key), "{key}");
        }
        // Every key the model writes is one its `Deserialize` asks for, so a field added
        // to it is known without a list to keep up.
        let body = item("");
        let event = super::super::parse(body.as_bytes()).unwrap();
        let WebhookEvent::StatementItem(event) = event else {
            panic!("{event:?}");
        };
        let written = serde_json::to_value(&event).unwrap();
        for key in written.as_object().unwrap().keys() {
            assert!(known_key(key), "{key}");
        }
        for key in written["statementItem"].as_object().unwrap().keys() {
            assert!(known_key(key), "{key}");
        }
    }
}
