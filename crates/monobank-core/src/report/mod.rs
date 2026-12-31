//! Reports of what monobank did that the SDK does not describe or handle: a message for
//! the developer and a link that opens the SDK's issue form "Undocumented API
//! behaviour" (`.github/ISSUE_TEMPLATE/undocumented.yml`) with its fields filled in.
//! Without the `autoreport` feature nothing is sent: the issue is created only if someone
//! submits that form. With it the SDK also sends such a report by itself; the README says
//! what it holds and when it is not sent.
//!
//! Only the async client (`tokio` feature) makes reports; the blocking client does not.
//!
//! The SDK's crates make the description (`Undocumented`, internal); it must never hold
//! a value from a request or an answer (ids, amounts, names, IBANs), because the issue
//! is public. The one exception is an unknown enum value: the message and the link show
//! it when it is a short plain word (letters, digits and `_`, at most 32 bytes, fewer
//! than 5 digits), otherwise `?`. For a hidden field (`gender`, `documentType`) and a time
//! the SDK cannot read, no value is shown at all. Apps get the [`Report`], such as from the
//! personal webhook's `UnparsedEvent::report`.

use std::cell::OnceCell;
use std::collections::HashMap;
use std::fmt::{self, Write as _};
use std::sync::OnceLock;
use std::time::Instant;

use http::HeaderMap;
use serde::de::DeserializeOwned;

mod class;
#[cfg(test)]
#[allow(unreachable_pub, reason = "the test enum of `string_enum!` is public")]
mod contract_tests;
#[cfg(test)]
#[allow(unreachable_pub, reason = "the test enum of `string_enum!` is public")]
mod flow_tests;
#[cfg(any(test, feature = "__report-names"))]
#[allow(unreachable_pub, reason = "the test enum of `string_enum!` is public")]
mod names;
mod payload;
mod probe;
#[cfg(feature = "autoreport")]
mod send;
mod shape;
mod sighting;
mod state;
mod tree;
mod unread;
#[cfg(any(test, feature = "autoreport"))]
mod validate;
mod vocab;

#[cfg(feature = "__report-names")]
#[doc(hidden)]
pub use names::{
    __calls_in, __deserialize_models_in, __misread_by, __names_outside_vocabulary,
    __takes_a_refusal_for,
};
#[doc(hidden)]
pub use payload::Via;
use payload::{Behaviour, Env, What, own_base_url};
pub(crate) use payload::{Place, Seen};
pub(crate) use shape::Shape as BodyShape;
#[doc(hidden)]
pub use sighting::Sighting;
use tree::Node;
#[doc(hidden)]
pub use unread::{unread_reason, unread_report};
#[doc(hidden)]
pub use vocab::Action;

/// The page that opens a new issue in the SDK's repository.
const NEW_ISSUE: &str = "https://github.com/OlexiyOdarchuk/monobank-rs/issues/new";

/// The form the link opens; its field ids are those of go-monobank-sdk's form.
const FORM: &str = "undocumented.yml";

/// The longest [`Report::issue_url`], as in go-monobank-sdk: 6 KiB. Browsers, proxies
/// and GitHub take a few KiB of URL; a JSON shape is cut to stay within it.
pub const MAX_ISSUE_URL: usize = 6144;

/// The form's `sdk` for every report: the SDK and its (workspace) version, never a
/// crate's name. Not part of the API.
#[doc(hidden)]
pub const SDK: &str = concat!("monobank-rs ", env!("CARGO_PKG_VERSION"));

/// The form's `kind` for a body the SDK could not parse. The kinds are shared with
/// go-monobank-sdk; the others are `unexpected-status` and `new-field`. Not part of the
/// API.
#[doc(hidden)]
pub const KIND_UNPARSED: &str = "unparsed";

/// The form's `kind` for a value the SDK does not know, such as a business webhook's
/// `X-Bank-Event-Type`. The message and the link show an unknown value only when it is a
/// short plain word (letters, digits and `_`, at most 32 bytes, fewer than 5 digits),
/// otherwise `?`; for a hidden field (`gender`, `documentType`) and a time the SDK cannot
/// read, no value is shown at all. A business webhook's report gives only its class and
/// length. Not part of the API.
#[doc(hidden)]
pub const KIND_UNKNOWN_VALUE: &str = "unknown-value";

/// What the SDK saw, described without a value from it. Internal to the SDK's crates
/// (hidden from the docs, may change in any release): apps get a [`Report`] from them,
/// such as `UnparsedEvent::report`. Made with [`Undocumented::new`];
/// more parts may come (the request, the answer), so it cannot be built by its fields.
#[derive(Debug, Clone, Copy)]
#[non_exhaustive]
#[doc(hidden)]
pub struct Undocumented<'a> {
    /// What kind of thing it is, the form's `kind`, such as `unparsed`.
    pub kind: &'a str,
    /// Where it was seen, the form's `where`, such as `webhook:statement`.
    pub location: &'a str,
    /// The first sentence of the message, such as `monobank sent an event this SDK
    /// could not read`.
    pub headline: &'a str,
    /// A short subject for the title: the field path. The title shows it in
    /// parentheses only when it is a path of JSON names, see [`is_path`]; anything else
    /// (`body`, empty) is left out.
    pub subject: &'a str,
    /// What happened, the form's `reason`: the field path, the JSON type expected and
    /// the one that came. No model type names.
    pub reason: &'a str,
    /// The form's `shape`.
    pub shape: Shape<'a>,
}

/// The form's `shape` field. Internal, as [`Undocumented`] is.
#[derive(Clone, Copy)]
#[non_exhaustive]
#[doc(hidden)]
pub enum Shape<'a> {
    /// JSON with a JSON type name as every leaf (`{"amount":"string"}`), written by the
    /// function for at most the given number of bytes. It must stay valid JSON when it
    /// has to stop early, and say so inside the JSON (a member or an element that says
    /// it was cut). The report asks for less until the link fits in [`MAX_ISSUE_URL`].
    Json(&'a dyn Fn(usize) -> String),
    /// A short text, kept whole, such as `(not JSON: 42 bytes)`.
    Text(&'a str),
}

impl fmt::Debug for Shape<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Json(_) => f.write_str("Json(..)"),
            Self::Text(text) => f.debug_tuple("Text").field(text).finish(),
        }
    }
}

impl<'a> Undocumented<'a> {
    /// A description from its parts; see the fields.
    #[must_use]
    pub fn new(
        kind: &'a str,
        location: &'a str,
        headline: &'a str,
        subject: &'a str,
        reason: &'a str,
        shape: Shape<'a>,
    ) -> Self {
        Self {
            kind,
            location,
            headline,
            subject,
            reason,
            shape,
        }
    }

    /// The message and the link. The link never grows past [`MAX_ISSUE_URL`]: the
    /// shape gets fewer bytes first; if that is not enough (long text), the shape's
    /// text, the subject, the place, the kind and last the reason are cut in that
    /// order, with `...`. The message keeps the reason whole.
    #[must_use]
    pub fn report(&self) -> Report {
        let mut budget = MAX_ISSUE_URL;
        let mut text = match self.shape {
            Shape::Json(_) => String::new(),
            Shape::Text(text) => text.to_owned(),
        };
        // In the order they are cut; the reason, the most useful, last.
        let mut fields = [self.subject, self.location, self.kind, self.reason].map(str::to_owned);
        loop {
            let shape = match self.shape {
                Shape::Json(write) => write(budget),
                Shape::Text(_) => text.clone(),
            };
            let [subject, location, kind, reason] = &fields;
            let issue_url = link(kind, location, subject, reason, &shape);
            let over = issue_url.len().saturating_sub(MAX_ISSUE_URL);
            // A byte is at most 3 in the link (`%7B`): this cuts at least a third of
            // what is needed; the loop goes on until it fits.
            let less = over.div_ceil(3);
            let cut = if over == 0 {
                false
            } else if matches!(self.shape, Shape::Json(_)) && budget > 0 {
                // From what was written, not from the room it had, so the writer runs
                // a few times only.
                budget = budget.min(shape.len()).saturating_sub(less);
                true
            } else {
                std::iter::once(&mut text)
                    .chain(fields.iter_mut())
                    .find(|field| !field.is_empty())
                    .map(|field| shorten(field, less))
                    .is_some()
            };
            if !cut {
                let message = format!(
                    "{}: {}.\nPlease report it so we can fix it (nothing is sent \
                     automatically):\n{issue_url}",
                    self.headline, self.reason
                );
                return Report { message, issue_url };
            }
        }
    }
}

/// Whether `subject` may be shown in the title, as go-monobank-sdk checks it: at
/// most 100 bytes of ASCII names (letters, digits, `_`, `-`) joined by `.`, no array
/// positions. A header's name (`X-Bank-Event-Type`) is one. The caller passes only
/// names the SDK knows (`body` is not one).
#[doc(hidden)]
#[must_use]
pub fn is_path(subject: &str) -> bool {
    subject.len() <= 100
        && subject != "body"
        && subject.split('.').all(|name| {
            !name.is_empty()
                && name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
        })
}

/// Makes `text` at least `less` bytes (and at least one) shorter: cut on a char
/// boundary and ended with `...`, or empty.
fn shorten(text: &mut String, less: usize) {
    let mut keep = text.len().saturating_sub(less.max(1) + 3);
    while !text.is_char_boundary(keep) {
        keep = keep.saturating_sub(1);
    }
    text.truncate(keep);
    if !text.is_empty() {
        text.push_str("...");
    }
}

/// The link that opens the form with these fields.
fn link(kind: &str, location: &str, subject: &str, reason: &str, shape: &str) -> String {
    let title = if is_path(subject) {
        format!("Undocumented behaviour: {kind} {location} ({subject})")
    } else {
        format!("Undocumented behaviour: {kind} {location}")
    };
    let platform = format!("{} {}", std::env::consts::OS, std::env::consts::ARCH);
    let mut url = format!("{NEW_ISSUE}?template={FORM}");
    for (name, value) in [
        ("title", title.as_str()),
        ("sdk", SDK),
        ("platform", platform.as_str()),
        ("kind", kind),
        ("where", location),
        ("reason", reason),
        ("shape", shape),
    ] {
        url.push('&');
        url.push_str(name);
        url.push('=');
        percent_encode(value, &mut url);
    }
    url
}

/// Percent-encodes everything but RFC 3986's unreserved characters, so the text is one
/// query value whatever it holds.
fn percent_encode(text: &str, out: &mut String) {
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            out.push(char::from(byte));
        } else {
            // Writing to a `String` never fails.
            let _ = write!(out, "%{byte:02X}");
        }
    }
}

/// A message for the developer asking to report what the SDK saw, and a link that opens
/// a prefilled issue. Neither holds a value from the request or the answer, except an
/// unknown enum value that is a short plain word (letters, digits and `_`, at most 32
/// bytes, fewer than 5 digits); any other shows as `?`. For a hidden field (`gender`,
/// `documentType`) and a time the SDK cannot read, no value is shown at all. `Display` is
/// the message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Report {
    message: String,
    issue_url: String,
}

impl Report {
    /// The text to show or log: what happened, a request to report it, and the link.
    #[must_use]
    pub fn message(&self) -> &str {
        &self.message
    }

    /// The link that opens the issue form with its fields filled in, percent-encoded,
    /// at most [`MAX_ISSUE_URL`] bytes.
    #[must_use]
    pub fn issue_url(&self) -> &str {
        &self.issue_url
    }
}

impl fmt::Display for Report {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

/// The largest body a report reads (Go's `maxScan`); a longer one is reported without
/// its shape.
const MAX_SCAN: usize = 256 * 1024;

/// Called by `string_enum!` before it reads its value: the probe marks the place as an
/// enum. Not part of the API.
#[doc(hidden)]
pub fn __note_enum() {
    probe::note_enum();
}

/// Whether a probe runs on this thread. Not part of the API.
#[doc(hidden)]
#[must_use]
pub fn __is_probing() -> bool {
    probe::is_running()
}

/// Called by a decoder, on a probe, for a field the call can't do without that came blank
/// or as the value that means none: it did not come. Not part of the API.
#[doc(hidden)]
pub fn __note_missing() {
    probe::note_missing();
}

/// Called by a decoder, on a probe, for a value that does not fit a field the spec types
/// as an integer, which the decoder's own type cannot tell. Not part of the API.
#[doc(hidden)]
pub fn __note_not_integer(value: &serde_json::Value) {
    probe::note_mistyped(vocab::JsonType::INTEGER, json_type(value));
}

/// As [`__note_not_integer`], for a field the spec types as a string. Not part of the
/// API.
#[doc(hidden)]
pub fn __note_not_string(value: &serde_json::Value) {
    probe::note_mistyped(vocab::JsonType::STRING, json_type(value));
}

/// Called by `string_enum!` when it kept a value as `Unknown`. Not part of the API.
#[doc(hidden)]
pub fn __note_unknown(value: &str) {
    probe::note_unknown(value, true);
}

/// Whether a probe reads the body now. Not part of the API.
#[doc(hidden)]
#[must_use]
pub fn __probing() -> bool {
    probe::probing()
}

/// Reads a field that may be of any form. Not part of the API.
#[doc(hidden)]
pub fn __leniently<R>(read: impl FnOnce() -> R) -> R {
    probe::leniently(read)
}

/// [`__leniently`], reporting what does not fit as [`__note_misfit`] does. Not part of the
/// API.
#[doc(hidden)]
pub fn __leniently_noted<R>(read: impl FnOnce() -> R) -> R {
    probe::leniently_noted(read)
}

/// A value of another form than its field's, which the model reads as missing: reported
/// with its JSON type and nothing else. Not part of the API.
#[doc(hidden)]
pub fn __note_misfit(value: &serde_json::Value) {
    probe::note_misfit(json_type(value));
}

/// As [`__note_unknown`], for an enum whose values a report leaves out. Not part of the
/// API.
#[doc(hidden)]
pub fn __note_unknown_unshown(value: &str) {
    probe::note_unknown(value, false);
}

/// The JSON type of `value`, as a report names it.
fn json_type(value: &serde_json::Value) -> vocab::JsonType {
    use serde_json::Value;

    match value {
        Value::Null => vocab::JsonType::NULL,
        Value::Bool(_) => vocab::JsonType::BOOLEAN,
        Value::Number(n) if n.is_f64() => vocab::JsonType::NUMBER,
        Value::Number(_) => vocab::JsonType::INTEGER,
        Value::String(_) => vocab::JsonType::STRING,
        Value::Array(_) => vocab::JsonType::ARRAY,
        Value::Object(_) => vocab::JsonType::OBJECT,
    }
}

/// A value the model reads more loosely than its type (a time) and could not read: an
/// unknown value without its text, with the JSON type it came as. Not part of the API.
#[doc(hidden)]
pub fn __note_unreadable(value: &serde_json::Value) {
    let got = json_type(value);
    match value {
        serde_json::Value::String(text) => probe::note_unknown_as(text, false, got),
        other => probe::note_unknown_as(&other.to_string(), false, got),
    }
}

/// The shape of a request body the SDK sends: struct field names and JSON types only.
pub(crate) fn shape_of<T: serde::Serialize + ?Sized>(value: &T) -> Option<BodyShape> {
    shape::of_value(value)
}

/// Watches a decode for enum values kept as `Unknown`. Internal to the SDK's crates.
#[doc(hidden)]
#[must_use]
pub struct DecodeWatch(probe::Watch);

impl fmt::Debug for DecodeWatch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("DecodeWatch")
    }
}

impl DecodeWatch {
    /// Starts watching this thread's decodes until the watch is dropped.
    pub fn start() -> Self {
        Self(probe::Watch::start())
    }

    /// Whether an `Unknown` value was made since the watch started.
    #[must_use]
    pub fn saw_unknown(&self) -> bool {
        self.0.saw_unknown()
    }
}

/// What a call or a receiver made of a body.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Outcome {
    /// It decoded; `unknown` says an enum value was kept as `Unknown`.
    Decoded { unknown: bool },
    /// It did not decode, and this is what the SDK did.
    Failed(Action),
}

/// Whether `place` is looked at now for new fields of `model`: on the first answer and
/// again an hour after the last look, for each model, as two calls of one endpoint read
/// its answer with two. Listed places need no allocation or lock; others go to the
/// bounded map in `state`.
fn first_look(place: Place<'_>, model: &'static str, now: u64) -> bool {
    let (method, path) = match place {
        Place::Request { method, route } => (Some(method), route),
        Place::Webhook(kind) => (None, kind),
    };
    vocab::first_look(method, path, model, now)
        .unwrap_or_else(|| state::first_look(&format!("{} {model}", place_name(place)), now))
}

/// Gives back the look [`first_look`] took for an answer that could not be looked at.
fn give_back_look(place: Place<'_>, model: &'static str) {
    let (method, path) = match place {
        Place::Request { method, route } => (Some(method), route),
        Place::Webhook(kind) => (None, kind),
    };
    if vocab::give_back_look(method, path, model).is_none() {
        state::give_back_look(&format!("{} {model}", place_name(place)));
    }
}

/// Seconds since the process first asked, for [`first_look`].
fn process_seconds() -> u64 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_secs()
}

/// Whether a look at a webhook of `kind` for fields `T` does not have is due. It is
/// taken when the report is made, not now.
fn may_have_new_fields<T>(kind: &'static str) -> bool {
    cfg!(feature = "autoreport")
        && !vocab::webhook_looked_at(kind, std::any::type_name::<T>(), process_seconds())
}

/// The place as a report names it.
fn place_name(place: Place<'_>) -> String {
    match place {
        Place::Request { method, route } => format!("{method} {route}"),
        Place::Webhook(kind) => kind.to_owned(),
    }
}

/// How many of an answer's unknown values are looked at: those already reported cost a
/// draft and a hash each, for every answer.
const MAX_UNKNOWN_LOOKED_AT: usize = 256;

/// How many unknown values not reported before one answer or delivery may report; so
/// many new fields too.
const MAX_NEW_PER_ANSWER: usize = 4;

/// Looks at a body decoded (or not) into `T` and reports what does not match: the
/// first field that does not fit, enum values kept as `Unknown` (with `unknown_action`)
/// and, with `autoreport` and a look due for this place and model, keys the model
/// does not read, but for the top-level keys in `known`. The fast path costs nothing:
/// the body is read again only when something happened.
pub(crate) fn check_body<T: DeserializeOwned>(
    seen: &Seen<'_>,
    body: &[u8],
    outcome: Outcome,
    unknown_action: Action,
    known: &'static [&'static str],
) {
    state::guard(|| {
        let (decoded, unknown) = match outcome {
            Outcome::Decoded { unknown } => (true, unknown),
            Outcome::Failed(_) => (false, false),
        };
        // A body too long to be looked at takes no look.
        let new_fields = cfg!(feature = "autoreport")
            && decoded
            && body.len() <= MAX_SCAN
            && first_look(seen.place, std::any::type_name::<T>(), process_seconds());
        if decoded && !unknown && !new_fields {
            return;
        }
        // A failure that named no place is looked at again a minute later.
        let unplaced_key = match outcome {
            Outcome::Failed(action) => Some(format!(
                "{}\0{}\0{}",
                place_name(seen.place),
                action.as_str(),
                std::any::type_name::<T>()
            )),
            Outcome::Decoded { .. } => None,
        };
        let now = Instant::now();
        if unplaced_key
            .as_deref()
            .is_some_and(|key| state::unplaced_lately(key, now))
        {
            return;
        }
        // A body that ends in the middle of a value broke off on the way: that is the
        // network, not the bank.
        if matches!(outcome, Outcome::Failed(_)) && tree::broke_off(body) {
            return;
        }
        let too_long = body.len() > MAX_SCAN;
        let tree = if too_long { None } else { Node::read(body) };
        let Some(tree) = tree else {
            if new_fields {
                give_back_look(seen.place, std::any::type_name::<T>());
            }
            if let Some(key) = &unplaced_key {
                state::unplaced(key, now);
            }
            if let Outcome::Failed(action) = outcome {
                let what = What::Unparsed(None);
                let draft = Behaviour::draft(Env::current(), what, action, seen);
                notice_new(draft, || (None, too_long));
            }
            return;
        };
        let found = probe::probe::<T>(&tree, known);
        // An answer with the bank's `errCode` says itself why a field did not come.
        if matches!(seen.place, Place::Request { .. })
            && matches!(outcome, Outcome::Failed(_))
            && found.mismatch.as_ref().is_some_and(|m| m.missing)
            && tree.has_err_code()
        {
            return;
        }
        // Built for the first report that is new, if any.
        let shape = OnceCell::new();
        let body = || {
            let (shape, cut) = shape.get_or_init(|| shape::of_tree(&tree, &found.schema));
            (Some(shape.clone()), *cut)
        };
        let draft =
            |what: What, action: Action| Behaviour::draft(Env::current(), what, action, seen);
        let report = |what: What, action: Action| notice_new(draft(what, action), body);
        if let Outcome::Failed(action) = outcome {
            if let (None, Some(key)) = (&found.mismatch, &unplaced_key) {
                state::unplaced(key, now);
            }
            report(What::Unparsed(found.mismatch.clone()), action);
            return;
        }
        // Counted after the ones already reported, so that the rest of an answer that
        // stays the same are heard of the next times.
        let mut new = 0;
        for (path, value) in found.unknown.iter().take(MAX_UNKNOWN_LOOKED_AT) {
            if new == MAX_NEW_PER_ANSWER {
                break;
            }
            let shown = !found.unshown.contains(path);
            let got = found
                .unknown_types
                .get(&(path.clone(), value.clone()))
                .copied();
            let (path, value) = (path.clone(), value.clone());
            let mut noticed = draft(What::UnknownValue { path, value }, unknown_action);
            if let Some(got) = got {
                noticed = noticed.came_as(got);
            }
            let report = if shown {
                noticed
            } else {
                noticed.without_value()
            };
            new += usize::from(notice_new(report, body));
        }
        if new_fields {
            // Counted as the unknown values are: the rest are found at the next look.
            let mut new = 0;
            for (path, got) in &found.new_fields {
                if new == MAX_NEW_PER_ANSWER {
                    break;
                }
                let (path, got) = (path.clone(), *got);
                new += usize::from(report(
                    What::NewField { path, got },
                    Action::DecodedAsUnknown,
                ));
            }
        }
    });
}

/// [`check_body`] for the model a [`Call`](crate::Call) decodes into, kept without its
/// type: the call's parse step may map the model to another type.
#[derive(Clone, Copy)]
pub(crate) struct ModelCheck {
    check: fn(&Seen<'_>, &[u8], Outcome, Action, &'static [&'static str]),
    /// The one status whose answers are the model; `None` for every expected status.
    only: Option<u16>,
    /// Top-level keys the endpoint documents and the model does not read.
    known: &'static [&'static str],
}

impl ModelCheck {
    /// The check of `T`, for every expected status.
    pub(crate) fn of<T: DeserializeOwned>() -> Self {
        Self {
            check: check_body::<T>,
            only: None,
            known: &[],
        }
    }

    /// The check of `T`, only for answers with `status`: a call that also expects
    /// another status (an error the parse step reads) has another body there.
    pub(crate) fn on<T: DeserializeOwned>(status: u16) -> Self {
        Self {
            check: check_body::<T>,
            only: Some(status),
            known: &[],
        }
    }

    /// The same check, with `names` not counted as new fields.
    pub(crate) fn knowing(mut self, names: &'static [&'static str]) -> Self {
        self.known = names;
        self
    }

    /// Runs it.
    pub(crate) fn check(self, seen: &Seen<'_>, body: &[u8], outcome: Outcome, action: Action) {
        if self.only.is_some_and(|status| status != seen.status) {
            return;
        }
        (self.check)(seen, body, outcome, action, self.known);
    }
}

/// The `errCode`s of relay/1 (`plans/webhook-relay.md`): what a relay that stands in for
/// the bank's address answers on its own. monobank-personal's tests compare the list with
/// the codes its relay uses.
#[doc(hidden)]
pub const RELAY_CODES: [&str; 17] = [
    "BAD_FILTER",
    "BAD_REQUEST",
    "BANK_UNAVAILABLE",
    "FORBIDDEN",
    "INTERNAL_ERROR",
    "KEY_FULL",
    "METHOD_NOT_ALLOWED",
    "NOT_FOUND",
    "OUT_OF_SCOPE",
    "PULL_IN_PROGRESS",
    "RATE_LIMITED",
    "SHUTTING_DOWN",
    "TARGET_ADDRESS_FORBIDDEN",
    "TARGET_CHECK_FAILED",
    "TOO_MANY_KEYS",
    "TOO_MANY_TARGETS",
    "UNAUTHORIZED",
];

/// Reports an error answer whose status the spec does not list for the route, or whose
/// body is in no format the SDK knows (`known_format` false). Not reported: 401, 403,
/// 404 on a path with an id, 429, every 5xx, a body that is not JSON, routes the spec
/// does not cover, a 400 in a known format on a route whose spec lists no 4xx, and a
/// refusal of a relay ([`RELAY_CODES`]) when the application set the base URL.
pub(crate) fn check_status(seen: &Seen<'_>, body: &[u8], known_format: bool) {
    state::guard(|| {
        let Place::Request { route, .. } = seen.place else {
            return;
        };
        let Some(listed) = vocab::route(&place_name(seen.place)) else {
            return;
        };
        let status = seen.status;
        let excluded = matches!(status, 401 | 403 | 429)
            || status >= 500
            || (status == 404 && route.contains('{'));
        if listed.statuses.is_empty() || excluded || body.trim_ascii().is_empty() {
            return;
        }
        // A spec that names no 4xx at all says nothing about mistakes in a request: a
        // 400 is the ordinary answer to one.
        let ordinary = status == 400 && !listed.statuses.iter().any(|s| (400..500).contains(s));
        if known_format && (ordinary || listed.statuses.contains(&status)) {
            return;
        }
        let Some(tree) = (body.len() <= MAX_SCAN).then(|| Node::read(body)).flatten() else {
            return;
        };
        if own_base_url(seen.options) && tree.is_relay_refusal() {
            return;
        }
        let what = What::UnexpectedStatus(tree.json_type());
        let action = Action::ReturnedApiError;
        let draft = Behaviour::draft(Env::current(), what, action, seen);
        notice_new(draft, || {
            let (shape, cut) = shape::of_tree(&tree, &HashMap::new());
            (Some(shape), cut)
        });
    });
}

/// Reports what a webhook receiver saw in a signed body: an unparsed body (`outcome`
/// `Failed` with the receiver's action), or enum values kept as `Unknown`, given the
/// receiver's model `T`. `kind` is the webhook's `where` (`webhook:acquiring`);
/// `answer` the status the receiver answered. Receivers give it through a [`Sighting`].
fn webhook<T: DeserializeOwned>(
    kind: &'static str,
    via: &Via,
    headers: &HeaderMap,
    body: &[u8],
    answer: u16,
    failed: Option<Action>,
    saw_unknown: bool,
) {
    let seen = webhook_seen(kind, via, headers, answer);
    let outcome = match failed {
        Some(action) => Outcome::Failed(action),
        None => Outcome::Decoded {
            unknown: saw_unknown,
        },
    };
    check_body::<T>(&seen, body, outcome, Action::DecodedAsUnknown, &[]);
}

/// Reports a webhook event of a type the SDK does not know: `unknown-value` at `path`
/// (the event's `type`), answered 200 to the handler.
fn webhook_unknown_type(
    kind: &'static str,
    via: &Via,
    headers: &HeaderMap,
    body: &[u8],
    path: &'static str,
    value: &str,
) {
    // An empty field is no news, as in an enum field of a model.
    if value.trim().is_empty() {
        return;
    }
    state::guard(|| {
        let seen = webhook_seen(kind, via, headers, 200);
        let what = What::UnknownValue {
            path: path.to_owned(),
            value: value.to_owned(),
        };
        let action = Action::Answered200ToOnUnknownType;
        let draft = Behaviour::draft(Env::current(), what, action, &seen);
        notice_new(draft, || {
            let tree = (body.len() <= MAX_SCAN).then(|| Node::read(body)).flatten();
            match &tree {
                Some(tree) => {
                    let (shape, cut) = shape::of_tree(tree, &HashMap::new());
                    (Some(shape), cut)
                }
                None => (None, body.len() > MAX_SCAN),
            }
        });
    });
}

fn webhook_seen<'a>(
    kind: &'static str,
    via: &'a Via,
    headers: &'a HeaderMap,
    answer: u16,
) -> Seen<'a> {
    Seen {
        place: Place::Webhook(kind),
        options: &[],
        attempt: 1,
        query: &[],
        request_body: None,
        status: 0,
        headers,
        answer,
        via,
    }
}

/// Gives `draft` with the answer's shape, from `body`, unless it was given already:
/// then neither the shape nor the payload is built. Returns whether it was new.
fn notice_new(draft: Behaviour, body: impl FnOnce() -> (Option<BodyShape>, bool)) -> bool {
    if state::known(&draft) {
        return false;
    }
    let (shape, cut) = body();
    state::notice(&draft.with_body(shape, cut))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_seconds_of_the_process_go_on() {
        let before = process_seconds();
        std::thread::sleep(std::time::Duration::from_millis(1100));
        assert!(process_seconds() > before);
    }

    /// The link's query as names and decoded values, checked to be percent-encoded.
    fn params(url: &str) -> Vec<(String, String)> {
        let query = url
            .strip_prefix(NEW_ISSUE)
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

    fn sample(shape: Shape<'_>) -> Undocumented<'_> {
        Undocumented::new(
            KIND_UNPARSED,
            "webhook:statement",
            "monobank sent an event this SDK could not read",
            "data.amount",
            "data.amount: expected an integer, got a string",
            shape,
        )
    }

    /// A shape of `count` members, valid JSON within `budget`.
    fn members(count: usize) -> impl Fn(usize) -> String {
        move |budget| {
            let mut out = String::from("{");
            for at in 0..count {
                if at > 0 {
                    out.push(',');
                }
                if out.len() + 40 > budget {
                    out.push_str(r#""...":"cut to fit the link"}"#);
                    return out;
                }
                out.push_str(r#""amount":"number""#);
            }
            out.push('}');
            out
        }
    }

    #[test]
    fn the_link_fills_the_form_by_its_field_ids() {
        let report = sample(Shape::Json(&members(1))).report();
        let params = params(report.issue_url());
        let names: Vec<&str> = params.iter().map(|(name, _)| name.as_str()).collect();
        assert_eq!(
            names,
            [
                "template", "title", "sdk", "platform", "kind", "where", "reason", "shape"
            ]
        );
        let value = |name: &str| {
            params
                .iter()
                .find(|(n, _)| n == name)
                .map(|(_, v)| v.as_str())
                .unwrap()
        };
        assert_eq!(value("template"), "undocumented.yml");
        assert_eq!(
            value("title"),
            "Undocumented behaviour: unparsed webhook:statement (data.amount)"
        );
        assert_eq!(
            value("sdk"),
            concat!("monobank-rs ", env!("CARGO_PKG_VERSION"))
        );
        assert_eq!(
            value("platform"),
            format!("{} {}", std::env::consts::OS, std::env::consts::ARCH)
        );
        assert_eq!(value("kind"), "unparsed");
        assert_eq!(value("where"), "webhook:statement");
        assert_eq!(
            value("reason"),
            "data.amount: expected an integer, got a string"
        );
        assert_eq!(value("shape"), r#"{"amount":"number"}"#);
        assert_eq!(
            report.message(),
            format!(
                "monobank sent an event this SDK could not read: data.amount: expected an \
                 integer, got a string.\nPlease report it so we can fix it (nothing \
                 is sent automatically):\n{}",
                report.issue_url()
            )
        );
        assert_eq!(report.to_string(), report.message());
        // The form has those ids.
        let form = include_str!("../../../../.github/ISSUE_TEMPLATE/undocumented.yml");
        for id in ["sdk", "platform", "kind", "where", "reason", "shape"] {
            // By line: a Windows checkout has CRLF.
            assert!(
                form.lines().any(|line| line.trim() == format!("id: {id}")),
                "{id}"
            );
        }
    }

    #[test]
    fn only_a_json_shape_is_cut_to_fit_6_kib() {
        let write = members(2000);
        let report = sample(Shape::Json(&write)).report();
        let url = report.issue_url();
        assert_eq!(MAX_ISSUE_URL, 6144);
        assert!(url.len() <= MAX_ISSUE_URL, "{}", url.len());
        assert!(
            url.len() > MAX_ISSUE_URL - 200,
            "cut too much: {}",
            url.len()
        );
        let shape = params_last(url);
        assert!(
            shape.ends_with(r#","...":"cut to fit the link"}"#),
            "{shape}"
        );
        let _: serde_json::Value = serde_json::from_str(&shape).unwrap();
        assert_eq!(
            params(url)[6].1,
            "data.amount: expected an integer, got a string"
        );
        // A text shape is kept whole, and a small JSON one is not cut.
        let report = sample(Shape::Text("(not JSON: 42 bytes)")).report();
        assert_eq!(params_last(report.issue_url()), "(not JSON: 42 bytes)");
        let report = sample(Shape::Json(&members(2))).report();
        assert_eq!(
            params_last(report.issue_url()),
            r#"{"amount":"number","amount":"number"}"#
        );
    }

    #[test]
    fn the_link_never_passes_6_kib() {
        let long = "data.amount: ".to_owned() + &"й".repeat(4000);
        let text = "ї".repeat(3000);
        let write = members(2000);
        for shape in [Shape::Json(&write), Shape::Text(&text)] {
            let mut undocumented = sample(shape);
            undocumented.reason = &long;
            undocumented.subject = &long;
            let report = undocumented.report();
            let url = report.issue_url();
            assert!(url.len() <= MAX_ISSUE_URL, "{}", url.len());
            assert!(url.len() > MAX_ISSUE_URL - 100, "{}", url.len());
            // Cut on a char boundary: every value decodes as UTF-8.
            let params = params(url);
            assert!(params[6].1.ends_with("..."), "{}", params[6].1);
            assert!(report.message().contains(&long));
        }
    }

    #[test]
    fn only_a_path_goes_in_the_title() {
        // A header's name is a subject too, as go-monobank-sdk shows it (business
        // webhooks: an `X-Bank-Event-Type` the SDK does not know).
        assert_eq!(KIND_UNKNOWN_VALUE, "unknown-value");
        for path in [
            "data",
            "data.statementItem.amount",
            "a_b",
            "X-Bank-Event-Type",
        ] {
            assert!(is_path(path), "{path}");
        }
        let long = "a".repeat(101);
        for other in [
            "",
            "body",
            "data.",
            ".a",
            "a[]",
            "a[0]",
            "data.list[1].a",
            "a b",
            "й",
            "data.?",
            "[1]",
            &long,
        ] {
            assert!(!is_path(other), "{other}");
        }
        let mut undocumented = sample(Shape::Text("(not JSON: 3 bytes)"));
        undocumented.subject = "body";
        let report = undocumented.report();
        assert_eq!(
            params(report.issue_url())[1].1,
            "Undocumented behaviour: unparsed webhook:statement"
        );
    }

    fn params_last(url: &str) -> String {
        params(url).pop().unwrap().1
    }
}
