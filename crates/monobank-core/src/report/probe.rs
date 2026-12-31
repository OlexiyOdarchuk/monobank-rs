//! The probe: decodes a model from a body's [`Node`] tree with a deserializer of its own,
//! to learn what the model is without a list to keep up. serde's derive tells it the
//! field names at each place (`deserialize_struct`'s `fields`, aliases included); a
//! map's keys are data. On the way it records the first field that does not fit (its
//! path and JSON types, never the decoder's message, which can quote a value), the
//! values `string_enum!` kept as `Unknown`, and the keys the model did not ask for.
//!
//! A leaf of the wrong type is recorded and then given a value of the type asked for, so
//! the rest of the body is still walked and the shape keeps its names. A value of the
//! right type that the model still refuses (an integer out of range, a date it cannot
//! read) stops the walk there.
//!
//! The state lives in a thread-local while the probe runs: `string_enum!`'s
//! `Deserialize` reports to it ([`note_enum`], [`note_unknown`]) without a deserializer
//! of its own to talk to. Deserialization is synchronous, so the thread is the probe's.
//! Borrows of the state never span a call into the model's code.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::fmt;

use serde::de::value::StrDeserializer;
use serde::de::{
    self, DeserializeOwned, DeserializeSeed, Deserializer, EnumAccess, IntoDeserializer, MapAccess,
    SeqAccess, VariantAccess, Visitor,
};

use super::tree::Node;
use super::vocab::{HIDDEN_VALUE_FIELDS, JsonType, describes_a_person};
use crate::any_json::RAW_VALUE;

/// One step of a path inside the body.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Seg {
    /// A field of a model, by its JSON name.
    Name(&'static str),
    /// An element of an array.
    Elem,
    /// A value of a map: the key is data, kept only when it names a hidden field.
    MapValue(Option<&'static str>),
    /// A key the model does not read.
    Unknown,
}

/// What the model expects at a place, as the probe learned it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Schema {
    /// An object read by these field names, in the model's order.
    Struct(&'static [&'static str]),
    /// An object whose keys are data.
    Map,
}

/// The first field that does not fit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Mismatch {
    /// The path, as a report writes it (`accounts[].type`); `""` is the body.
    pub(crate) path: String,
    /// The JSON type the model expects; none when it cannot tell (a missing field, a
    /// type with its own decoder).
    pub(crate) expected: JsonType,
    pub(crate) got: JsonType,
    /// The model's field there is a string enum.
    pub(crate) is_enum: bool,
    /// It is inside a value of the map at `path`: the path stops at the map.
    pub(crate) in_map: bool,
    /// A field the model needs was not there; `path` names it.
    pub(crate) missing: bool,
    /// It is at or inside a field that describes a person; the path may not say so.
    pub(crate) hidden: bool,
}

/// What a probe found.
#[derive(Debug, Default)]
pub(crate) struct Findings {
    /// By [`schema_key`] of the place.
    pub(crate) schema: HashMap<String, Schema>,
    pub(crate) mismatch: Option<Mismatch>,
    /// The path of the first field that came twice: the model takes neither value.
    pub(crate) repeated: Option<String>,
    /// Paths and values of the enum values kept as `Unknown`, each once.
    pub(crate) unknown: Vec<(String, String)>,
    /// The paths in `unknown` whose value a report leaves out.
    pub(crate) unshown: HashSet<String>,
    /// The JSON types of the entries of `unknown` that did not come as a string, by
    /// path and value.
    pub(crate) unknown_types: HashMap<(String, String), JsonType>,
    /// Paths (ending in `?`) and value types of the keys the model did not read, each
    /// once.
    pub(crate) new_fields: Vec<(String, JsonType)>,
}

#[derive(Default)]
struct State {
    path: Vec<Seg>,
    /// Keys of the body itself that are no new fields.
    known: &'static [&'static str],
    /// Above zero while a made-up value is fed to the model: what it does then is not
    /// the body's.
    synthetic: u32,
    /// Above zero while the model reads a field that may be of any form: what does not
    /// fit there does not fail the body.
    lenient: u32,
    /// What does not fit a field read so is recorded as an unknown value there.
    misfits: bool,
    /// `string_enum!` is about to read the next leaf.
    next_is_enum: bool,
    /// The last value was read as a `RawValue`: a refusal of it is told here.
    last_is_raw: bool,
    /// The last leaf read was made up: an `Unknown` made of it is not the body's.
    made_up: bool,
    found: Findings,
    seen_unknown: HashSet<(String, String)>,
    seen_new: HashSet<(String, JsonType)>,
}

thread_local! {
    static PROBE: RefCell<Option<State>> = const { RefCell::new(None) };
    /// The fast path's watch: 0 off, 1 watching, 2 an `Unknown` was made, 3 a row of a
    /// list was left out.
    static WATCH: Cell<u8> = const { Cell::new(0) };
}

/// Runs `f` while the probe's state is set, or does nothing when no probe runs.
fn with<R>(f: impl FnOnce(&mut State) -> R) -> Option<R> {
    PROBE.with(|probe| probe.try_borrow_mut().ok()?.as_mut().map(f))
}

/// Whether a probe runs on this thread.
pub(crate) fn is_running() -> bool {
    with(|_| ()).is_some()
}

/// Called by `string_enum!` before it reads its value.
pub(crate) fn note_enum() {
    let _ = with(|state| state.next_is_enum = true);
}

/// Called by `string_enum!` when it made `Unknown(value)`; `shown` is false for an enum
/// whose values a report leaves out. An empty or blank string is not noted: the bank documents
/// empty fields.
pub(crate) fn note_unknown(value: &str, shown: bool) {
    if value.trim().is_empty() {
        // The mark of a made-up leaf goes, as with any other value.
        let _ = with(|state| state.made_up &= state.synthetic > 0);
        return;
    }
    note_unknown_as(value, shown, JsonType::STRING);
}

/// [`note_unknown`] for a value that came as `got`, with its JSON text for `value`.
pub(crate) fn note_unknown_as(value: &str, shown: bool, got: JsonType) {
    let probed = with(|state| {
        if state.synthetic > 0 || std::mem::take(&mut state.made_up) {
            return;
        }
        let path = value_path(&state.path);
        if !shown {
            state.found.unshown.insert(path.clone());
        }
        if state.seen_unknown.insert((path.clone(), value.to_owned())) {
            if got != JsonType::STRING {
                state
                    .found
                    .unknown_types
                    .insert((path.clone(), value.to_owned()), got);
            }
            state.found.unknown.push((path, value.to_owned()));
        }
    });
    if probed.is_none() {
        WATCH.with(|watch| {
            if watch.get() == 1 {
                watch.set(2);
            }
        });
    }
}

/// A row of a list was left out of what is read. It counts more than an `Unknown`.
pub(crate) fn note_lost_row() {
    WATCH.with(|watch| {
        if watch.get() != 0 {
            watch.set(3);
        }
    });
}

/// Whether this thread's decode is a probe's.
pub(crate) fn probing() -> bool {
    with(|_| ()).is_some()
}

/// Runs `read`, which reads a field that may be of any form: a probe then looks inside it
/// for unknown values and new fields, but does not take what does not fit for the reason
/// that the body does not decode.
pub(crate) fn leniently<R>(read: impl FnOnce() -> R) -> R {
    read_leniently(false, read)
}

/// [`leniently`], and what does not fit is recorded at its place as an unknown value of
/// which only the JSON type is told ([`note_misfit`]).
pub(crate) fn leniently_noted<R>(read: impl FnOnce() -> R) -> R {
    read_leniently(true, read)
}

fn read_leniently<R>(misfits: bool, read: impl FnOnce() -> R) -> R {
    let outer = with(|state| {
        state.lenient += 1;
        std::mem::replace(&mut state.misfits, misfits)
    });
    let out = read();
    let _ = with(|state| {
        state.lenient = state.lenient.saturating_sub(1);
        state.misfits = outer.unwrap_or_default();
        state.next_is_enum = false;
    });
    out
}

/// Watches a decode on the fast path for `Unknown` values: [`Watch::saw_unknown`] says
/// whether one was made since. Dropping it stops watching.
pub(crate) struct Watch(u8);

impl Watch {
    pub(crate) fn start() -> Self {
        Self(WATCH.with(|watch| watch.replace(1)))
    }

    pub(crate) fn saw_unknown(&self) -> bool {
        WATCH.with(|watch| watch.get() == 2)
    }

    pub(crate) fn saw_lost_row(&self) -> bool {
        WATCH.with(|watch| watch.get() == 3)
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        let before = self.0;
        WATCH.with(|watch| watch.set(before));
    }
}

/// Runs `f` as [`probe`] runs a model: its lenient decoders then ask for the plain type of
/// what is inside their fields.
#[cfg(any(test, feature = "__report-names"))]
pub(crate) fn while_probing<R>(f: impl FnOnce() -> R) -> R {
    let before = PROBE.with(|probe| probe.replace(Some(State::default())));
    let out = f();
    PROBE.with(|probe| probe.replace(before));
    out
}

/// Probes `T` against `root`. The decoded value is dropped: only the findings matter.
/// A key of the body itself that is in `known` is not a new field, though `T` does not
/// read it.
pub(crate) fn probe<T: DeserializeOwned>(root: &Node, known: &'static [&'static str]) -> Findings {
    // A probe inside a probe (a model whose `Deserialize` makes a report) is not run.
    let started = PROBE.with(|probe| match probe.try_borrow_mut() {
        Ok(mut slot) if slot.is_none() => {
            *slot = Some(State {
                known,
                ..State::default()
            });
            true
        }
        _ => false,
    });
    if !started {
        return Findings::default();
    }
    // Takes the state back even if the model panics.
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            PROBE.with(|probe| {
                if let Ok(mut slot) = probe.try_borrow_mut() {
                    *slot = None;
                }
            });
        }
    }
    let reset = Reset;
    let _ = T::deserialize(De { node: root });
    let state = PROBE.with(|probe| probe.try_borrow_mut().ok().and_then(|mut slot| slot.take()));
    drop(reset);
    state.map(|state| state.found).unwrap_or_default()
}

/// The path as a report writes it, and whether it stopped at a map: names joined by
/// `.`, `[]` after a name for an element, and the path cut before a map's value.
/// `Unknown` is `?`.
pub(crate) fn render(path: &[Seg]) -> (String, bool) {
    let mut out = String::new();
    for seg in path {
        match seg {
            Seg::Name(name) => {
                if !out.is_empty() {
                    out.push('.');
                }
                out.push_str(name);
            }
            Seg::Elem => out.push_str("[]"),
            Seg::MapValue(_) => return (out, true),
            Seg::Unknown => {
                if !out.is_empty() {
                    out.push('.');
                }
                out.push('?');
            }
        }
    }
    (out, false)
}

/// `path` up to the first hidden field, with the lists right after it: nothing about
/// what is inside one is told.
fn shown(path: &[Seg]) -> &[Seg] {
    let Some(at) = path
        .iter()
        .position(|seg| hidden(std::slice::from_ref(seg)))
    else {
        return path;
    };
    let lists = path
        .iter()
        .skip(at + 1)
        .take_while(|seg| **seg == Seg::Elem);
    path.get(..at + 1 + lists.count()).unwrap_or(path)
}

/// The mismatch at `path`. One inside a hidden field is told as the field itself: its
/// path, the type it has in the model and `string` for what came.
fn mismatch(path: &[Seg], expected: JsonType, got: JsonType, is_enum: bool) -> Mismatch {
    let Some(at) = path
        .iter()
        .position(|seg| hidden(std::slice::from_ref(seg)))
    else {
        let (path, in_map) = render(path);
        return Mismatch {
            path,
            expected,
            got,
            is_enum,
            in_map,
            missing: false,
            hidden: false,
        };
    };
    // What follows the field tells its type, when the failure is deeper.
    let (expected, is_enum) = match path.get(at + 1) {
        Some(Seg::Elem) => (JsonType::ARRAY, false),
        Some(_) => (JsonType::OBJECT, false),
        None => (expected, is_enum),
    };
    let (path, in_map) = render(path.get(..=at).unwrap_or(path));
    Mismatch {
        path,
        expected,
        got: JsonType::STRING,
        is_enum,
        in_map,
        missing: false,
        hidden: true,
    }
}

/// The path of an unknown value: as [`render`] writes it, but what is at or inside a
/// hidden field keeps that field's name inside a map too (`metadata.gender`), so that the
/// report knows to say nothing about its value.
fn value_path(path: &[Seg]) -> String {
    let path = shown(path);
    let (cut, _) = render(path);
    let map = path.iter().position(|seg| matches!(seg, Seg::MapValue(_)));
    let Some(map) = map.filter(|_| !describes_a_person(&cut)) else {
        return cut;
    };
    let rest = path.get(map..).unwrap_or_default();
    let own = rest.iter().enumerate().find_map(|(at, seg)| match seg {
        // With what follows it, such as `documentType[]`.
        Seg::Name(name) if describes_a_person(name) => {
            Some(render(rest.get(at..).unwrap_or_default()).0)
        }
        Seg::MapValue(name) => name.map(|name| {
            let lists = rest.iter().skip(at + 1).filter(|seg| **seg == Seg::Elem);
            format!("{name}{}", "[]".repeat(lists.count()))
        }),
        _ => None,
    });
    match own {
        Some(own) if cut.is_empty() => own,
        Some(own) => format!("{cut}.{own}"),
        None => cut,
    }
}

/// The key under which the schema of a place is kept: the path with a map's value as
/// `{}`, which no report path holds.
pub(crate) fn schema_key(path: &[Seg]) -> String {
    let mut out = String::new();
    for seg in path {
        match seg {
            Seg::Name(name) => {
                out.push('.');
                out.push_str(name);
            }
            Seg::Elem => out.push_str("[]"),
            Seg::MapValue(_) => out.push_str("{}"),
            Seg::Unknown => out.push_str(".?"),
        }
    }
    out
}

/// The probe's error: it carries nothing from the body or the model's message, only
/// whether the place that made it has been recorded.
#[derive(Debug)]
pub(crate) struct Error {
    recorded: bool,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("the body does not fit the model")
    }
}

impl std::error::Error for Error {}

impl de::Error for Error {
    fn custom<T: fmt::Display>(_message: T) -> Self {
        Self { recorded: false }
    }

    /// Not `recorded`: a report about it says what it always said, that the object
    /// could not be read.
    fn duplicate_field(field: &'static str) -> Self {
        repeated(field);
        Self { recorded: false }
    }

    fn missing_field(field: &'static str) -> Self {
        let recorded = with(|state| {
            let mut path = state.path.clone();
            path.push(Seg::Name(field));
            absent(state, &path);
        });
        Self {
            recorded: recorded.is_some(),
        }
    }
}

/// Records that the field at `path` did not come, unless something before it did not fit.
fn absent(state: &mut State, path: &[Seg]) {
    if state.synthetic > 0 || state.lenient > 0 || state.found.mismatch.is_some() {
        return;
    }
    // What is missing inside a hidden field is not named: the field could not be read.
    let missing = shown(path).len() == path.len();
    let mut missed = mismatch(path, JsonType::NONE, JsonType::NONE, false);
    missed.missing = missing;
    if missing {
        missed.got = JsonType::NONE;
    }
    state.found.mismatch = Some(missed);
}

/// The field being read, which the call can't do without, did not come in any form that
/// is one: it was blank, or the value that means none.
pub(crate) fn note_missing() {
    let _ = with(|state| {
        let path = state.path.clone();
        absent(state, &path);
    });
}

/// Records a field that came twice, unless something before it did not fit.
fn repeated(field: &'static str) {
    let _ = with(|state| {
        if state.synthetic > 0 || state.found.mismatch.is_some() || state.found.repeated.is_some() {
            return;
        }
        let mut path = state.path.clone();
        path.push(Seg::Name(field));
        state.found.repeated = Some(render(&path).0);
        // It fails the body, also in a field that may be of any form.
        if state.lenient > 0 {
            let object = JsonType::OBJECT;
            state.found.mismatch = Some(mismatch(&state.path, object, object, false));
        }
    });
}

/// A value of the JSON type `got` in a field the spec types as `expected`, which the
/// decoder's own type cannot tell.
pub(crate) fn note_mistyped(expected: JsonType, got: JsonType) {
    record(expected, got);
}

/// Records the first mismatch at the current place.
fn record(expected: JsonType, got: JsonType) {
    let misfit = with(|state| {
        let is_enum = std::mem::take(&mut state.next_is_enum);
        if state.synthetic > 0 || state.lenient > 0 || state.found.mismatch.is_some() {
            return state.lenient > 0 && state.misfits;
        }
        state.found.mismatch = Some(mismatch(&state.path, expected, got, is_enum));
        false
    });
    if misfit == Some(true) {
        // The value is the body's, whatever is made up for the model to go on with.
        let made_up = with(|state| std::mem::take(&mut state.made_up));
        note_misfit(got);
        let _ = with(|state| state.made_up = made_up.unwrap_or_default());
    }
}

/// A value of the JSON type `got` that a lenient decoder read as missing: noted as an
/// empty text of that type, so that neither its class nor its length is told.
pub(crate) fn note_misfit(got: JsonType) {
    note_unknown_as("", false, got);
}

/// An error that came out of the model at this place: recorded here unless a deeper
/// place already did.
#[allow(
    clippy::needless_pass_by_value,
    reason = "used as `map_err(|e| at_place(e, ..))`"
)]
fn at_place(error: Error, expected: JsonType, got: JsonType) -> Error {
    if !error.recorded {
        record(expected, got);
    }
    Error { recorded: true }
}

fn synthetic<R>(f: impl FnOnce() -> R) -> R {
    let _ = with(|state| state.synthetic += 1);
    let out = f();
    let _ = with(|state| state.synthetic = state.synthetic.saturating_sub(1));
    out
}

fn push(seg: Seg) {
    let _ = with(|state| state.path.push(seg));
}

fn pop() {
    let _ = with(|state| state.path.pop());
}

fn learn(schema: Schema) {
    let _ = with(|state| {
        let key = schema_key(&state.path);
        state.found.schema.entry(key).or_insert(schema);
    });
}

/// The hidden field `key` names, if it names one.
fn hidden_name(key: &str) -> Option<&'static str> {
    HIDDEN_VALUE_FIELDS
        .into_iter()
        .find(|name| name.eq_ignore_ascii_case(key))
}

/// Whether `path` is at or inside a field that describes a person.
fn hidden(path: &[Seg]) -> bool {
    path.iter().any(|seg| match seg {
        Seg::Name(name) => describes_a_person(name),
        Seg::MapValue(name) => name.is_some(),
        Seg::Elem | Seg::Unknown => false,
    })
}

fn new_field(key: &str, got: JsonType) {
    let _ = with(|state| {
        // The bank's refusal may come beside an answer anywhere, listed in its spec or
        // not.
        let known = matches!(key, "errCode" | "errText") || state.known.contains(&key);
        if state.synthetic > 0 || (state.path.is_empty() && known) {
            return;
        }
        // A `null` has no type to tell; another row of a list may bring a value.
        if got == JsonType::NULL {
            return;
        }
        // Nothing inside a hidden field is told of, and it shows as a string itself.
        if hidden(&state.path) {
            return;
        }
        let got = if describes_a_person(key) {
            JsonType::STRING
        } else {
            got
        };
        let mut path = state.path.clone();
        path.push(Seg::Unknown);
        let (path, in_map) = render(&path);
        // A key inside a map's value: the path cannot name where it is.
        if in_map {
            return;
        }
        if state.seen_new.insert((path.clone(), got)) {
            state.found.new_fields.push((path, got));
        }
    });
}

fn take_enum() {
    let _ = with(|state| state.next_is_enum = false);
}

struct De<'n> {
    node: &'n Node,
}

impl<'n> De<'n> {
    /// A leaf of type `want`: the body's value when its type fits, else a made-up one.
    fn leaf<'de, V: Visitor<'de>>(self, want: JsonType, visitor: V) -> Result<V::Value, Error> {
        let got = self.node.json_type();
        let fits = got == want || (want == JsonType::NUMBER && got == JsonType::INTEGER);
        let _ = with(|state| state.made_up = !fits);
        if !fits {
            record(want, got);
            return synthetic(|| match want {
                JsonType::INTEGER => visitor.visit_i64::<Error>(0),
                JsonType::NUMBER => visitor.visit_f64(0.0),
                JsonType::BOOLEAN => visitor.visit_bool(false),
                JsonType::NULL => visitor.visit_unit(),
                _ => visitor.visit_str(""),
            })
            .map_err(|_| Error { recorded: true });
        }
        let result = self.actual(visitor).map_err(|e| at_place(e, want, got));
        take_enum();
        result
    }

    /// The body's value as it is, as `serde_json`'s `deserialize_any` gives it.
    fn actual<'de, V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        match self.node {
            Node::Null => visitor.visit_unit(),
            Node::Bool(v) => visitor.visit_bool(*v),
            Node::Unsigned(v) => visitor.visit_u64(*v),
            Node::Signed(v) => visitor.visit_i64(*v),
            Node::Number(v) => visitor.visit_f64(*v),
            Node::Str(v) => visitor.visit_str(v),
            Node::Array(items) => visitor.visit_seq(Seq {
                items: items.iter(),
            }),
            Node::Object(entries) => visitor.visit_map(Map {
                entries: entries.iter(),
                fields: None,
                value: None,
            }),
        }
    }

    fn seq<'de, V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        take_enum();
        let got = self.node.json_type();
        match self.node {
            Node::Array(items) => visitor
                .visit_seq(Seq {
                    items: items.iter(),
                })
                .map_err(|e| at_place(e, JsonType::ARRAY, got)),
            _ => {
                record(JsonType::ARRAY, got);
                synthetic(|| visitor.visit_seq(Seq { items: [].iter() }))
                    .map_err(|_| Error { recorded: true })
            }
        }
    }

    fn object<'de, V: Visitor<'de>>(
        self,
        fields: Option<&'static [&'static str]>,
        visitor: V,
    ) -> Result<V::Value, Error> {
        take_enum();
        learn(fields.map_or(Schema::Map, Schema::Struct));
        let got = self.node.json_type();
        match self.node {
            Node::Object(entries) => visitor
                .visit_map(Map {
                    entries: entries.iter(),
                    fields: Some(fields),
                    value: None,
                })
                .map_err(|e| at_place(e, JsonType::OBJECT, got)),
            _ => {
                record(JsonType::OBJECT, got);
                synthetic(|| {
                    visitor.visit_map(Map {
                        entries: [].iter(),
                        fields: Some(fields),
                        value: None,
                    })
                })
                .map_err(|_| Error { recorded: true })
            }
        }
    }
}

macro_rules! leaves {
    ($($method:ident => $want:expr,)*) => {
        $(
            fn $method<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
                self.leaf($want, visitor)
            }
        )*
    };
}

impl<'de> Deserializer<'de> for De<'_> {
    type Error = Error;

    leaves! {
        deserialize_bool => JsonType::BOOLEAN,
        deserialize_i8 => JsonType::INTEGER,
        deserialize_i16 => JsonType::INTEGER,
        deserialize_i32 => JsonType::INTEGER,
        deserialize_i64 => JsonType::INTEGER,
        deserialize_i128 => JsonType::INTEGER,
        deserialize_u8 => JsonType::INTEGER,
        deserialize_u16 => JsonType::INTEGER,
        deserialize_u32 => JsonType::INTEGER,
        deserialize_u64 => JsonType::INTEGER,
        deserialize_u128 => JsonType::INTEGER,
        deserialize_f32 => JsonType::NUMBER,
        deserialize_f64 => JsonType::NUMBER,
        deserialize_char => JsonType::STRING,
        deserialize_str => JsonType::STRING,
        deserialize_string => JsonType::STRING,
        deserialize_identifier => JsonType::STRING,
        deserialize_unit => JsonType::NULL,
    }

    fn deserialize_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        // A type with its own decoder: it cannot tell what it expects.
        take_enum();
        let got = self.node.json_type();
        self.actual(visitor)
            .map_err(|e| at_place(e, JsonType::NONE, got))
    }

    fn deserialize_bytes<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        self.deserialize_any(visitor)
    }

    fn deserialize_byte_buf<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        self.deserialize_any(visitor)
    }

    fn deserialize_option<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        if matches!(self.node, Node::Null) {
            take_enum();
            visitor.visit_none()
        } else {
            visitor.visit_some(self)
        }
    }

    fn deserialize_unit_struct<V: Visitor<'de>>(
        self,
        _name: &'static str,
        visitor: V,
    ) -> Result<V::Value, Error> {
        self.leaf(JsonType::NULL, visitor)
    }

    fn deserialize_newtype_struct<V: Visitor<'de>>(
        self,
        name: &'static str,
        visitor: V,
    ) -> Result<V::Value, Error> {
        if name == RAW_VALUE {
            // The model reads the text itself, and does not tell what it expects.
            take_enum();
            let text = self.node.text();
            let read = visitor.visit_map(de::value::MapDeserializer::new(std::iter::once((
                RAW_VALUE, text,
            ))));
            let _ = with(|state| state.last_is_raw = true);
            return read;
        }
        visitor.visit_newtype_struct(self)
    }

    fn deserialize_seq<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        self.seq(visitor)
    }

    fn deserialize_tuple<V: Visitor<'de>>(
        self,
        _len: usize,
        visitor: V,
    ) -> Result<V::Value, Error> {
        self.seq(visitor)
    }

    fn deserialize_tuple_struct<V: Visitor<'de>>(
        self,
        _name: &'static str,
        _len: usize,
        visitor: V,
    ) -> Result<V::Value, Error> {
        self.seq(visitor)
    }

    fn deserialize_map<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        self.object(None, visitor)
    }

    fn deserialize_struct<V: Visitor<'de>>(
        self,
        _name: &'static str,
        fields: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, Error> {
        self.object(Some(fields), visitor)
    }

    fn deserialize_enum<V: Visitor<'de>>(
        self,
        _name: &'static str,
        _variants: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, Error> {
        take_enum();
        let got = self.node.json_type();
        match self.node {
            Node::Str(name) => visitor
                .visit_enum(Variant { name, value: None })
                .map_err(|e| at_place(e, JsonType::STRING, got)),
            Node::Object(entries) if entries.len() == 1 => {
                let Some((name, value)) = entries.first() else {
                    return Err(Error { recorded: false });
                };
                visitor
                    .visit_enum(Variant {
                        name,
                        value: Some(value),
                    })
                    .map_err(|e| at_place(e, JsonType::OBJECT, got))
            }
            _ => {
                record(JsonType::STRING, got);
                Err(Error { recorded: true })
            }
        }
    }

    fn deserialize_ignored_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        take_enum();
        visitor.visit_unit()
    }
}

struct Seq<'n> {
    items: std::slice::Iter<'n, Node>,
}

impl<'de> SeqAccess<'de> for Seq<'_> {
    type Error = Error;

    fn next_element_seed<T: DeserializeSeed<'de>>(
        &mut self,
        seed: T,
    ) -> Result<Option<T::Value>, Error> {
        let Some(node) = self.items.next() else {
            return Ok(None);
        };
        push(Seg::Elem);
        let out = seed.deserialize(De { node });
        pop();
        out.map(Some)
    }

    fn size_hint(&self) -> Option<usize> {
        Some(self.items.len())
    }
}

struct Map<'n> {
    entries: std::slice::Iter<'n, (String, Node)>,
    /// `Some(Some(fields))` for a struct, `Some(None)` for a map, `None` for an object
    /// a type with its own decoder reads.
    fields: Option<Option<&'static [&'static str]>>,
    value: Option<(&'n Node, Seg)>,
}

impl<'de> MapAccess<'de> for Map<'_> {
    type Error = Error;

    fn next_key_seed<K: DeserializeSeed<'de>>(
        &mut self,
        seed: K,
    ) -> Result<Option<K::Value>, Error> {
        let Some((key, node)) = self.entries.next() else {
            return Ok(None);
        };
        let seg = match self.fields {
            Some(Some(fields)) => match fields.iter().find(|name| **name == key) {
                Some(name) => Seg::Name(name),
                None => {
                    new_field(key, node.json_type());
                    Seg::Unknown
                }
            },
            Some(None) | None => Seg::MapValue(hidden_name(key)),
        };
        self.value = Some((node, seg));
        let key: StrDeserializer<'_, Error> = key.as_str().into_deserializer();
        seed.deserialize(key).map(Some)
    }

    fn next_value_seed<V: DeserializeSeed<'de>>(&mut self, seed: V) -> Result<V::Value, Error> {
        let Some((node, seg)) = self.value.take() else {
            return Err(Error { recorded: false });
        };
        push(seg);
        let _ = with(|state| state.last_is_raw = false);
        let mut out = seed.deserialize(De { node });
        if with(|state| std::mem::take(&mut state.last_is_raw)) == Some(true) {
            out = out.map_err(|e| at_place(e, JsonType::NONE, node.json_type()));
        }
        pop();
        // An enum read from a copy of the value took no leaf here: the next field is none.
        take_enum();
        out
    }

    fn size_hint(&self) -> Option<usize> {
        Some(self.entries.len())
    }
}

/// An enum variant: a string for a unit variant, a one-key object for the others.
struct Variant<'n> {
    name: &'n str,
    value: Option<&'n Node>,
}

impl<'de, 'n> EnumAccess<'de> for Variant<'n> {
    type Error = Error;
    type Variant = VariantValue<'n>;

    fn variant_seed<V: DeserializeSeed<'de>>(
        self,
        seed: V,
    ) -> Result<(V::Value, VariantValue<'n>), Error> {
        let name: StrDeserializer<'_, Error> = self.name.into_deserializer();
        let variant = seed.deserialize(name)?;
        Ok((variant, VariantValue(self.value)))
    }
}

struct VariantValue<'n>(Option<&'n Node>);

impl<'de> VariantAccess<'de> for VariantValue<'_> {
    type Error = Error;

    fn unit_variant(self) -> Result<(), Error> {
        match self.0 {
            None | Some(Node::Null) => Ok(()),
            Some(_) => Err(Error { recorded: false }),
        }
    }

    fn newtype_variant_seed<T: DeserializeSeed<'de>>(self, seed: T) -> Result<T::Value, Error> {
        match self.0 {
            Some(node) => seed.deserialize(De { node }),
            None => Err(Error { recorded: false }),
        }
    }

    fn tuple_variant<V: Visitor<'de>>(self, _len: usize, visitor: V) -> Result<V::Value, Error> {
        match self.0 {
            Some(node) => De { node }.seq(visitor),
            None => Err(Error { recorded: false }),
        }
    }

    fn struct_variant<V: Visitor<'de>>(
        self,
        fields: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, Error> {
        match self.0 {
            Some(node) => De { node }.object(Some(fields), visitor),
            None => Err(Error { recorded: false }),
        }
    }
}

#[cfg(test)]
#[allow(unreachable_pub, reason = "the test enum of `string_enum!` is public")]
mod tests {
    use std::collections::HashMap;

    use serde::Deserialize;

    use super::*;

    crate::string_enum! {
        /// An account type.
        pub enum AccountType {
            /// A black card.
            Black = "black",
        }
    }

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    #[allow(dead_code, reason = "only decoded")]
    struct Account {
        id: String,
        #[serde(rename = "type")]
        kind: AccountType,
        balance: i64,
        currency_code: u16,
        iban: String,
    }

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    #[allow(dead_code, reason = "only decoded")]
    struct ClientInfo {
        client_id: String,
        name: String,
        accounts: Vec<Account>,
        #[serde(default)]
        metadata: HashMap<String, i64>,
    }

    fn findings(body: &str) -> Findings {
        probe::<ClientInfo>(&Node::read(body.as_bytes()).unwrap(), &[])
    }

    #[test]
    fn it_learns_the_names_and_finds_unknown_values_and_new_keys() {
        let found = findings(
            r#"{"clientId":"x","name":"x","UA_PRIVATE":"x","accounts":[
                {"id":"x","type":"newCard","balance":1,"currencyCode":980,"iban":"x","PRIVATE":[1]},
                {"id":"x","type":"black","balance":1,"currencyCode":980,"iban":"x"}],
                "metadata":{"PRIVATE":1}}"#,
        );
        assert_eq!(found.mismatch, None);
        assert_eq!(
            found.unknown,
            [("accounts[].type".to_owned(), "newCard".to_owned())]
        );
        assert_eq!(
            found.new_fields,
            [
                ("?".to_owned(), JsonType::STRING),
                ("accounts[].?".to_owned(), JsonType::ARRAY)
            ]
        );
        assert_eq!(
            found.schema.get(""),
            Some(&Schema::Struct(&[
                "clientId", "name", "accounts", "metadata"
            ]))
        );
        assert_eq!(
            found.schema.get(".accounts[]"),
            Some(&Schema::Struct(&[
                "id",
                "type",
                "balance",
                "currencyCode",
                "iban"
            ]))
        );
        assert_eq!(found.schema.get(".metadata"), Some(&Schema::Map));
    }

    #[test]
    fn a_wrong_type_is_recorded_and_the_walk_goes_on() {
        let found = findings(
            r#"{"clientId":"x","name":5,"accounts":[{"id":"x","type":"x","balance":"PRIVATE",
                "currencyCode":980,"iban":"x"}],"metadata":{"PRIVATE":"x"}}"#,
        );
        let mismatch = found.mismatch.unwrap();
        assert_eq!(mismatch.path, "name");
        assert_eq!(mismatch.expected, JsonType::STRING);
        assert_eq!(mismatch.got, JsonType::INTEGER);
        // The rest was still walked.
        assert!(found.schema.contains_key(".accounts[]"));
        assert_eq!(
            found.unknown,
            [("accounts[].type".to_owned(), "x".to_owned())]
        );
    }

    #[test]
    fn an_enum_of_the_wrong_type_is_marked_and_a_map_value_stops_the_path() {
        let found = findings(
            r#"{"clientId":"x","name":"x","accounts":[{"id":"x","type":7,"balance":1,
                "currencyCode":980,"iban":"x"}]}"#,
        );
        let mismatch = found.mismatch.unwrap();
        assert_eq!(mismatch.path, "accounts[].type");
        assert!(mismatch.is_enum);
        assert!(
            found.unknown.is_empty(),
            "a made-up value is not the body's"
        );

        let found =
            findings(r#"{"clientId":"x","name":"x","accounts":[],"metadata":{"UA_PRIVATE":1.5}}"#);
        let mismatch = found.mismatch.unwrap();
        assert_eq!(
            (mismatch.path.as_str(), mismatch.in_map),
            ("metadata", true)
        );
        assert_eq!(mismatch.got, JsonType::NUMBER);
    }

    /// A report's path stops at a map; a field that describes a person keeps its name, or
    /// the report would tell its value's class and length under the map's name.
    #[test]
    fn a_field_that_describes_a_person_is_named_inside_a_map() {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        #[allow(dead_code, reason = "only decoded")]
        struct Person {
            gender: AccountType,
            document_type: Vec<AccountType>,
            #[serde(rename = "type")]
            kind: AccountType,
        }
        #[derive(Deserialize)]
        #[allow(dead_code, reason = "only decoded")]
        struct People {
            metadata: HashMap<String, Vec<Person>>,
        }
        let body = r#"{"metadata":{"PRIVATE":[{"gender":"a","documentType":["b"],"type":"c"}]}}"#;
        let found = probe::<People>(&Node::read(body.as_bytes()).unwrap(), &[]);
        let paths: Vec<&str> = found
            .unknown
            .iter()
            .map(|(path, _)| path.as_str())
            .collect();
        assert_eq!(
            paths,
            ["metadata.gender", "metadata.documentType[]", "metadata"]
        );
        assert!(describes_a_person(paths[0]));
        assert!(describes_a_person(paths[1]));
    }

    /// A `null` has no type to tell; in a list, a row with a value counts.
    #[test]
    fn a_new_key_that_is_null_is_not_counted() {
        #[derive(Deserialize)]
        #[allow(dead_code, reason = "only decoded")]
        struct Row {
            id: String,
        }
        #[derive(Deserialize)]
        #[allow(dead_code, reason = "only decoded")]
        struct Rows {
            list: Vec<Row>,
        }
        let new = |body: &str| probe::<Rows>(&Node::read(body.as_bytes()).unwrap(), &[]).new_fields;
        assert_eq!(new(r#"{"list":[{"id":"a","x":null}],"y":null}"#), []);
        assert_eq!(
            new(r#"{"list":[{"id":"a","x":null},{"id":"b","x":5},{"id":"c","x":null}]}"#),
            [("list[].?".to_owned(), JsonType::INTEGER)]
        );
    }

    #[test]
    fn a_missing_field_is_named() {
        let found = findings(r#"{"clientId":"x","accounts":[]}"#);
        let mismatch = found.mismatch.unwrap();
        assert_eq!(mismatch.path, "name");
        assert!(mismatch.missing);
        assert!(mismatch.expected.is_none());
    }

    #[test]
    fn the_watch_sees_unknown_values_on_the_fast_path() {
        {
            let watch = Watch::start();
            let _: AccountType = serde_json::from_str(r#""black""#).unwrap();
            assert!(!watch.saw_unknown());
            let _: AccountType = serde_json::from_str(r#""PRIVATE""#).unwrap();
            assert!(watch.saw_unknown());
        }
        {
            // An empty field is documented, and a blank one says no more.
            let watch = Watch::start();
            let empty: AccountType = serde_json::from_str(r#""""#).unwrap();
            assert_eq!(empty, AccountType::Unknown(String::new()));
            assert!(!watch.saw_unknown());
            let blank: AccountType = serde_json::from_str(r#"" ""#).unwrap();
            assert_eq!(blank, AccountType::Unknown(" ".to_owned()));
            assert!(!watch.saw_unknown());
        }
        // Not watched: nothing is kept.
        let _: AccountType = serde_json::from_str(r#""PRIVATE""#).unwrap();
        assert!(!Watch::start().saw_unknown());
    }

    /// A decimal amount is read from its text, as the installment models do.
    #[derive(Debug, Deserialize)]
    #[allow(dead_code, reason = "only read")]
    struct Paid {
        #[serde(deserialize_with = "raw_amount")]
        sum: String,
        #[serde(default)]
        state: Option<AccountType>,
        order_id: String,
    }

    fn raw_amount<'de, D: Deserializer<'de>>(deserializer: D) -> Result<String, D::Error> {
        let raw = Box::<serde_json::value::RawValue>::deserialize(deserializer)?;
        if raw.get().starts_with('"') {
            return Err(de::Error::custom("no number"));
        }
        Ok(raw.get().to_owned())
    }

    fn paid(json: &str) -> Findings {
        probe::<Vec<Paid>>(&Node::read(json.as_bytes()).unwrap(), &[])
    }

    #[test]
    fn the_look_goes_on_past_a_raw_value() {
        for sum in ["1.50", "7", "-3", "[1,{\"a\":null}]"] {
            let found = paid(&format!(
                r#"[{{"sum":{sum},"state":"red","order_id":"o","more":1}}]"#
            ));
            assert_eq!(found.mismatch, None, "{sum}");
            assert_eq!(found.unknown, [("[].state".to_owned(), "red".to_owned())]);
            assert_eq!(found.new_fields, [("[].?".to_owned(), JsonType::INTEGER)]);
        }
        let found = paid(r#"[{"sum":1.50,"order_id":5}]"#);
        let mismatch = found.mismatch.unwrap();
        assert_eq!(mismatch.path, "[].order_id");
        assert_eq!(mismatch.got, JsonType::INTEGER);
    }

    #[test]
    fn a_raw_value_the_model_refuses_is_told_by_its_field() {
        let mismatch = paid(r#"[{"sum":"x","order_id":"o"}]"#).mismatch.unwrap();
        assert_eq!(mismatch.path, "[].sum");
        assert_eq!(mismatch.expected, JsonType::NONE);
        assert_eq!(mismatch.got, JsonType::STRING);
    }
}
