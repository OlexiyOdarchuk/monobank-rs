//! Every JSON field name a model's `Deserialize` asks for, found without a body: an
//! explorer deserializer offers each field the model names, a value of whatever type
//! the model asks, one element per array, every variant of an enum over several passes.
//! The API crates' tests run it over their models and check each name against the
//! vocabulary, so a name only Rust has (say `closed` of a jar) cannot make every report
//! on that body fail validation unnoticed.
//!
//! What the explorer cannot see, so a name there is not checked:
//! - `#[serde(flatten)]`: the struct is read as a map, so the flattened fields' names
//!   are not offered as fields;
//! - untagged and internally tagged enums: they buffer the input through
//!   `deserialize_any` and match on content, so only a variant that takes a plain
//!   candidate value is walked;
//! - `#[serde(alias)]` and aliases of nested enum variants: serde lists only the main
//!   name in `fields` and `variants`;
//! - variants of an enum reached only on a pass the walk does not get to: it stops after
//!   more than 16 passes in a row with nothing new (`quiet > 16`), or at 512 passes;
//! - a hand-written `Deserialize` that reads a map by its own keys (`deserialize_map`):
//!   its keys are data to the explorer, not names;
//! - a leaf no candidate value gets through: listed as a gap, and the rest of its parent
//!   is not walked.

use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::fmt;
use std::path::Path;

use serde::de::{self, DeserializeOwned, DeserializeSeed, IntoDeserializer, Visitor};

/// What `T` does not take of `body`, for the API crates' tests of the spec's examples:
/// `new field: <path>` for a key the model does not read (the path ends in `?`, as a
/// report writes it), `unknown value: <path>` for an enum value kept as `Unknown`
/// (`unknown value, not shown: <path>` when a report leaves the value out),
/// `does not fit: <path>` for the first field that does not decode, or `not JSON`.
/// Sorted; empty when the model reads the whole body. A call made while another probe
/// runs on the same thread (from inside a model's `Deserialize`) is not run and returns
/// empty. Internal to the SDK's crates.
#[doc(hidden)]
#[must_use]
pub fn __misread_by<T: DeserializeOwned>(body: &[u8]) -> Vec<String> {
    let Some(tree) = super::tree::Node::read(body) else {
        return vec!["not JSON".to_owned()];
    };
    let found = super::probe::probe::<T>(&tree, &[]);
    let fits = found.mismatch.map(|m| format!("does not fit: {}", m.path));
    let unknown = found.unknown.into_iter().map(|(path, _)| {
        let note = if found.unshown.contains(&path) {
            ", not shown"
        } else {
            ""
        };
        format!("unknown value{note}: {path}")
    });
    let new = found
        .new_fields
        .into_iter()
        .map(|(path, _)| format!("new field: {path}"));
    let mut misread: Vec<String> = fits.into_iter().chain(unknown).chain(new).collect();
    misread.sort();
    misread
}

/// The names `T` asks for that the vocabulary does not hold, sorted. Internal to the
/// SDK's crates, for their tests.
#[doc(hidden)]
#[must_use]
pub fn __names_outside_vocabulary<T: DeserializeOwned>() -> Vec<String> {
    let (names, gaps) = walk::<T>();
    let outside = names
        .into_iter()
        .filter(|name| !super::vocab::is_field(name))
        .map(str::to_owned);
    // A field no candidate value got through hides what follows it in its struct.
    let gaps = gaps
        .into_iter()
        .map(|(owner, field)| format!("(not walked past {owner}.{field})"));
    outside.chain(gaps).collect()
}

/// The names of the types at the top level of the `.rs` files under `src` (tests left
/// out) that derive `Deserialize`, so a crate's test can check each one is walked or
/// left out with a reason. A function-local type is indented, so it is not listed.
/// Internal to the SDK's crates, for their tests.
#[doc(hidden)]
#[must_use]
pub fn __deserialize_models_in(src: &Path) -> Vec<String> {
    let mut models: Vec<String> = sources(src)
        .iter()
        .flat_map(|t| derived_models(t))
        .collect();
    models.sort();
    models
}

/// The texts of the `.rs` files under `src`, without the tests.
fn sources(src: &Path) -> Vec<String> {
    let mut texts = Vec::new();
    let mut files = vec![src.to_path_buf()];
    while let Some(path) = files.pop() {
        if path.is_dir() {
            if let Ok(entries) = std::fs::read_dir(&path) {
                files.extend(entries.filter_map(|entry| entry.ok().map(|e| e.path())));
            }
            continue;
        }
        let is_source = path.extension().is_some_and(|e| e == "rs");
        let is_test = path
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.contains("test"));
        if !is_source || is_test {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        texts.push(without_tests(&text));
    }
    texts
}

/// `text` up to its inline test module; `mod tests;` (a file) does not end it.
fn without_tests(text: &str) -> String {
    // A checkout on Windows may have CRLF line ends.
    let text = text.replace("\r\n", "\n");
    let code = text.split("#[cfg(test)]\nmod tests {").next();
    code.unwrap_or("").to_owned()
}

/// A refusal whose shape no model rules out: next to the `errCode` stands a key no model
/// knows.
const REFUSAL: &str = r#"{"errCode":"X","message":"no"}"#;

/// What `call` makes of a success whose body is [`REFUSAL`]: `None` if it is the bank's
/// error, as it must be, or else what it was taken for. Internal to the SDK's crates, for
/// their tests ([`__every_call_refuses`](crate::__every_call_refuses)).
#[doc(hidden)]
#[must_use]
pub fn __takes_a_refusal_for<T>(call: crate::Result<crate::Call<T>>) -> Option<String> {
    let call = match call {
        Ok(call) => call,
        Err(error) => return Some(format!("no call: {error}")),
    };
    let expected = (200..300)
        .filter_map(|status| crate::StatusCode::from_u16(status).ok())
        .find(|status| call.request().expects(*status));
    let Some(status) = expected else {
        return Some("a call that expects no success".into());
    };
    let headers = crate::Headers::new();
    let answer = crate::Answer::new(status, &headers, REFUSAL.as_bytes());
    match call.finish(&answer, None) {
        Err(crate::Error::Api(error)) if error.code() == Some("X") => None,
        Err(error) => Some(format!("another error: {error}")),
        Ok(_) => Some("an answer".into()),
    }
}

/// The names of the pure calls under `src` (tests left out): the public functions of
/// `endpoints!` lists and those that return a [`Call`](crate::Call) without taking one, so
/// a crate's test can check that its table has them all. A pager's `next_call` is not
/// listed. Internal to the SDK's crates, for their tests.
#[doc(hidden)]
#[must_use]
pub fn __calls_in(src: &Path) -> Vec<String> {
    let mut calls: Vec<String> = sources(src).iter().flat_map(|t| public_calls(t)).collect();
    calls.sort();
    calls.dedup();
    calls
}

fn public_calls(text: &str) -> Vec<String> {
    let mut calls = Vec::new();
    // The indent of the `endpoints!` list the line is in.
    let mut list: Option<usize> = None;
    let mut start = 0;
    for line in text.split_inclusive('\n') {
        let at = start;
        start += line.len();
        let code = line.trim();
        let indent = line.len() - line.trim_start().len();
        if list.is_none() && !code.starts_with("//") && code.ends_with("endpoints! {") {
            list = Some(indent);
        } else if code == "}" && list == Some(indent) {
            list = None;
        }
        let Some(rest) = code.strip_prefix("pub fn ") else {
            continue;
        };
        let signature = text
            .get(at..)
            .and_then(|text| text.split('{').next())
            .unwrap_or("");
        let (arguments, answer) = signature.split_once("->").unwrap_or((signature, ""));
        let is_call = if arguments.contains("self") {
            list.is_some()
        } else {
            answer.contains("Call<") && !arguments.contains("Call<")
        };
        if is_call {
            calls.push(
                rest.chars()
                    .take_while(|c| c.is_alphanumeric() || *c == '_')
                    .collect(),
            );
        }
    }
    calls
}

/// Checks each pure call of a crate against a refusal sent with a success status
/// ([`__takes_a_refusal_for`](crate::report::__takes_a_refusal_for)) and against answers with
/// a repeated field ([`__repeats_missed`](crate::report::__repeats_missed)), and that the
/// table has every call the crate's source has. The first argument is the crate's `calls`
/// module. After `=>` stand the values the call needs in its answer, as a JSON object.
///
/// ```ignore
/// monobank_core::__every_call_refuses!(calls;
///     settings(),
///     client_info(&RequestId::new("r")),
///     order_state(&OrderId::new("o")) => r#"{"order_id":"o"}"#,
/// );
/// ```
#[doc(hidden)]
#[macro_export]
macro_rules! __every_call_refuses {
    ($calls:ident; $($name:ident($($arg:expr),* $(,)?) $(=> $own:literal)?),* $(,)?) => {{
        let table = [$((
            ::core::stringify!($name),
            $crate::report::__takes_a_refusal_for($calls::$name($($arg),*)),
        )),*];
        let repeats: ::std::vec::Vec<(&str, ::std::vec::Vec<::std::string::String>)> = [$((
            ::core::stringify!($name),
            $crate::report::__repeats_missed(
                || $calls::$name($($arg),*),
                [$($own,)? "{}"].first().copied().unwrap_or("{}"),
            ),
        )),*]
        .into_iter()
        .filter(|(_, missed)| !missed.is_empty())
        .collect();
        let src = ::std::path::Path::new(::core::env!("CARGO_MANIFEST_DIR")).join("src");
        let calls = $crate::report::__calls_in(&src);
        ::std::assert!(!calls.is_empty(), "no calls found in {}", src.display());
        let missing: ::std::vec::Vec<_> = calls
            .iter()
            .filter(|call| !table.iter().any(|(name, _)| name == call))
            .collect();
        ::std::assert!(missing.is_empty(), "add these calls to the table: {missing:#?}");
        let misread: ::std::vec::Vec<_> = table
            .iter()
            .filter_map(|(name, read)| read.as_ref().map(|read| (name, read)))
            .collect();
        ::std::assert!(
            misread.is_empty(),
            "a refusal was not taken for one (is `Call::with_code_in_data` right there?): {misread:#?}"
        );
        ::std::assert!(repeats.is_empty(), "repeated fields: {repeats:#?}");
    }};
}

fn derived_models(text: &str) -> Vec<String> {
    let mut models = Vec::new();
    let mut lines = text.lines();
    while let Some(line) = lines.next() {
        if !line.starts_with("#[derive(") {
            continue;
        }
        let mut derive = line.to_owned();
        while !derive.contains(")]") {
            let Some(next) = lines.next() else { break };
            derive.push_str(next);
        }
        if !derive.contains("Deserialize") {
            continue;
        }
        // Past the other attributes and doc comments, to the item.
        let mut depth = 0_i32;
        for line in lines.by_ref() {
            let trimmed = line.trim_start();
            if depth > 0 || trimmed.starts_with("#[") {
                depth += bracket_balance(trimmed);
                continue;
            }
            if trimmed.starts_with("//") || trimmed.is_empty() {
                continue;
            }
            let item = trimmed
                .trim_start_matches("pub(crate) ")
                .trim_start_matches("pub ");
            let name = item
                .strip_prefix("struct ")
                .or_else(|| item.strip_prefix("enum "))
                .map(|rest| {
                    rest.chars()
                        .take_while(|c| c.is_alphanumeric() || *c == '_')
                        .collect::<String>()
                });
            models.extend(name);
            break;
        }
    }
    models
}

fn bracket_balance(line: &str) -> i32 {
    line.chars().fold(0, |sum, c| match c {
        '[' => sum + 1,
        ']' => sum - 1,
        _ => sum,
    })
}

/// The deepest nesting walked: past it an option is `None` and an array or map empty,
/// so a recursive model ends there instead of failing.
const MAX_DEPTH: usize = 24;
const MAX_PASSES: usize = 512;

/// The values a leaf is offered, one more each time it refuses (a date refuses `"0"`,
/// an IBAN wants its country). A field that refuses all of them is left out, and its
/// struct then fails at its end, after its other fields were walked.
const STRINGS: &[&str] = &[
    "0",
    "2024-01-02T03:04:05Z",
    "2024-01-02",
    "2024-01-02T03:04:05",
    "UA213223130000026007233566001",
    "a",
    "1.00",
    "",
    "+380501234567",
    "00000000-0000-0000-0000-000000000000",
    "1234567890",
    "2024-01",
    "980",
];

/// `serde_json`'s name for a `RawValue`: it is read from a map of one entry whose value is
/// the JSON text.
const RAW_VALUE: &str = "$serde_json::private::RawValue";
const RAW_TEXTS: &[&str] = &["\"0\"", "0", "42.00", "\"2024-01-02\""];
const INTEGERS: &[u64] = &[0, 1, 980, 1_700_000_000];

#[derive(Default)]
struct Walk {
    names: BTreeSet<&'static str>,
    /// Per field (struct name, JSON name): the candidate it is offered next.
    tries: HashMap<(&'static str, &'static str), usize>,
    /// Fields that refused every candidate: left out.
    skip: HashSet<(&'static str, &'static str)>,
    /// The innermost field whose value refused in this pass.
    failed_at: Option<(&'static str, &'static str)>,
    pass: usize,
}

thread_local! {
    static WALK: RefCell<Walk> = RefCell::default();
}

fn with<R>(f: impl FnOnce(&mut Walk) -> R) -> R {
    WALK.with(|walk| f(&mut walk.borrow_mut()))
}

#[cfg(test)]
fn names_of<T: DeserializeOwned>() -> BTreeSet<&'static str> {
    walk::<T>().0
}

/// The names `T` asks for, and the fields that refused every candidate.
fn walk<T: DeserializeOwned>() -> (
    BTreeSet<&'static str>,
    BTreeSet<(&'static str, &'static str)>,
) {
    with(|walk| *walk = Walk::default());
    let candidates = STRINGS.len().max(INTEGERS.len());
    let mut quiet = 0;
    for pass in 0..MAX_PASSES {
        let before = with(|walk| {
            walk.pass = pass;
            walk.failed_at = None;
            walk.names.len()
        });
        let _ = T::deserialize(Explorer::default());
        let progress = with(|walk| {
            let Some(failed) = walk.failed_at.take() else {
                return walk.names.len() != before;
            };
            let tried = walk.tries.entry(failed).or_default();
            *tried += 1;
            if *tried >= candidates {
                walk.skip.insert(failed);
            }
            true
        });
        // Several quiet passes in a row: every enum has shown its variants.
        quiet = if progress { 0 } else { quiet + 1 };
        if quiet > 16 {
            break;
        }
    }
    with(|walk| {
        let walk = std::mem::take(walk);
        (walk.names, walk.skip.into_iter().collect())
    })
}

/// An answer made for a model, with every field it reads.
pub(crate) struct Sample {
    pub(crate) answer: super::tree::Node,
    /// The fields the model reads at each place of it.
    pub(crate) schema: HashMap<String, super::probe::Schema>,
    /// The fields for which no value was found (`Owner.field`).
    pub(crate) gaps: Vec<String>,
}

thread_local! {
    /// The JSON text of what the explorer has offered in this pass.
    static OFFERED: RefCell<String> = const { RefCell::new(String::new()) };
    /// The place it is at, and what the model reads at each place it has been to. Not from
    /// a report's probe: that one ends at a value a model refuses.
    static PLACES: RefCell<(String, HashMap<String, super::probe::Schema>)> =
        RefCell::default();
}

fn offer(json: &str) {
    OFFERED.with(|text| text.borrow_mut().push_str(json));
}

fn offer_text(value: &str) {
    offer(&serde_json::Value::from(value).to_string());
}

/// Runs `f` one `step` deeper.
fn inside<R>(step: core::fmt::Arguments<'_>, f: impl FnOnce() -> R) -> R {
    let outside = PLACES.with(|places| {
        let place = &mut places.borrow_mut().0;
        let len = place.len();
        place.push_str(&step.to_string());
        len
    });
    let out = f();
    PLACES.with(|places| places.borrow_mut().0.truncate(outside));
    out
}

fn learn(schema: super::probe::Schema) {
    PLACES.with(|places| {
        let (place, learned) = &mut *places.borrow_mut();
        learned.insert(place.clone(), schema);
    });
}

/// A comma, unless the list or the object has just begun.
fn offer_next() {
    OFFERED.with(|text| {
        let mut text = text.borrow_mut();
        if !text.ends_with(['[', '{']) {
            text.push(',');
        }
    });
}

/// An answer that `T` reads, made of the values the explorer offers it. The model is read as
/// a report's probe reads it, so that lenient decoders show what is inside their fields.
pub(crate) fn sample<T: DeserializeOwned>() -> Option<Sample> {
    with(|walk| *walk = Walk::default());
    let candidates = STRINGS.len().max(INTEGERS.len());
    let mut made = None;
    for pass in 0..MAX_PASSES {
        with(|walk| {
            walk.pass = pass;
            walk.failed_at = None;
        });
        OFFERED.with(|text| text.borrow_mut().clear());
        PLACES.take();
        let read = super::probe::while_probing(|| T::deserialize(Explorer::default())).is_ok();
        let refused = with(|walk| {
            let failed = walk.failed_at.take()?;
            let tried = walk.tries.entry(failed).or_default();
            *tried += 1;
            if *tried >= candidates {
                walk.skip.insert(failed);
            }
            Some(())
        });
        if refused.is_none() {
            made = read.then(|| OFFERED.with(|text| text.borrow().clone()));
            break;
        }
    }
    let skipped = with(std::mem::take).skip;
    let (_, schema) = PLACES.take();
    let Some(made) = made else {
        // A model that needs a value the explorer has not (a public key): every value is
        // for the test to give.
        let super::probe::Schema::Struct(fields) = schema.get("")? else {
            return None;
        };
        let nothing = |field: &&str| ((*field).to_owned(), super::tree::Node::Null);
        return Some(Sample {
            answer: super::tree::Node::Object(fields.iter().map(nothing).collect()),
            schema,
            gaps: Vec::new(),
        });
    };
    let answer = super::tree::Node::read(made.as_bytes())?;
    Some(Sample {
        answer,
        schema,
        gaps: skipped
            .into_iter()
            .map(|(owner, field)| format!("{owner}.{field}"))
            .collect(),
    })
}

#[derive(Debug)]
enum Error {
    /// A leaf refused the value it was offered: the next pass offers another.
    Refused,
    /// A struct ended without a field, or the walk went too deep: nothing to retry.
    Stop,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("explorer")
    }
}

impl std::error::Error for Error {}

impl de::Error for Error {
    fn custom<M: fmt::Display>(_: M) -> Self {
        Self::Refused
    }

    fn missing_field(_: &'static str) -> Self {
        Self::Stop
    }
}

#[derive(Clone, Copy, Default)]
struct Explorer {
    depth: usize,
    /// Which candidate a leaf is offered: the field's count of refusals so far.
    attempt: usize,
}

impl Explorer {
    fn deeper(self) -> Self {
        Self {
            depth: self.depth + 1,
            attempt: self.attempt,
        }
    }

    fn string(self) -> &'static str {
        STRINGS.get(self.attempt).copied().unwrap_or("0")
    }

    fn integer(self) -> u64 {
        INTEGERS.get(self.attempt).copied().unwrap_or(0)
    }
}

impl<'de> de::Deserializer<'de> for Explorer {
    type Error = Error;

    fn deserialize_bool<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        let value = self.attempt % 2 == 1;
        offer(if value { "true" } else { "false" });
        visitor.visit_bool(value)
    }

    fn deserialize_i64<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        offer(&self.integer().to_string());
        visitor.visit_i64(i64::try_from(self.integer()).unwrap_or(0))
    }

    fn deserialize_u64<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        offer(&self.integer().to_string());
        visitor.visit_u64(self.integer())
    }

    fn deserialize_f64<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        offer(&self.integer().to_string());
        visitor.visit_u64(self.integer())
    }

    fn deserialize_str<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        offer_text(self.string());
        visitor.visit_str(self.string())
    }

    fn deserialize_bytes<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        offer_text(self.string());
        visitor.visit_bytes(self.string().as_bytes())
    }

    fn deserialize_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        // A model that takes any JSON (an untagged enum, a raw value): another JSON type,
        // then the other strings, each time it refuses.
        match self.attempt {
            1 => {
                offer("0");
                visitor.visit_u64(0)
            }
            2 => {
                offer("false");
                visitor.visit_bool(false)
            }
            3 => {
                offer("null");
                visitor.visit_unit()
            }
            _ => self.deserialize_str(visitor),
        }
    }

    serde::forward_to_deserialize_any! { char }

    fn deserialize_i8<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        self.deserialize_i64(visitor)
    }

    fn deserialize_i16<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        self.deserialize_i64(visitor)
    }

    fn deserialize_i32<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        self.deserialize_i64(visitor)
    }

    fn deserialize_i128<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        self.deserialize_i64(visitor)
    }

    fn deserialize_u8<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        self.deserialize_u64(visitor)
    }

    fn deserialize_u16<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        self.deserialize_u64(visitor)
    }

    fn deserialize_u32<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        self.deserialize_u64(visitor)
    }

    fn deserialize_u128<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        self.deserialize_u64(visitor)
    }

    fn deserialize_f32<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        self.deserialize_f64(visitor)
    }

    fn deserialize_string<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        self.deserialize_str(visitor)
    }

    fn deserialize_identifier<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        self.deserialize_str(visitor)
    }

    fn deserialize_byte_buf<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        self.deserialize_bytes(visitor)
    }

    fn deserialize_ignored_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        offer("null");
        visitor.visit_unit()
    }

    fn deserialize_option<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        if self.depth >= MAX_DEPTH {
            offer("null");
            visitor.visit_none()
        } else {
            visitor.visit_some(self)
        }
    }

    fn deserialize_unit<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        offer("null");
        visitor.visit_unit()
    }

    fn deserialize_unit_struct<V: Visitor<'de>>(
        self,
        _: &'static str,
        visitor: V,
    ) -> Result<V::Value, Error> {
        self.deserialize_unit(visitor)
    }

    fn deserialize_newtype_struct<V: Visitor<'de>>(
        self,
        name: &'static str,
        visitor: V,
    ) -> Result<V::Value, Error> {
        if name == RAW_VALUE {
            let text = RAW_TEXTS.get(self.attempt).copied().unwrap_or("0");
            offer(text);
            return visitor.visit_map(de::value::MapDeserializer::new(std::iter::once((
                RAW_VALUE, text,
            ))));
        }
        visitor.visit_newtype_struct(self)
    }

    fn deserialize_seq<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        offer("[");
        let read = visitor.visit_seq(Items {
            left: usize::from(self.depth < MAX_DEPTH),
            item: self.deeper(),
        });
        offer("]");
        read
    }

    fn deserialize_tuple<V: Visitor<'de>>(self, len: usize, visitor: V) -> Result<V::Value, Error> {
        offer("[");
        let read = visitor.visit_seq(Items {
            left: len,
            item: self.deeper(),
        });
        offer("]");
        read
    }

    fn deserialize_tuple_struct<V: Visitor<'de>>(
        self,
        _: &'static str,
        len: usize,
        visitor: V,
    ) -> Result<V::Value, Error> {
        self.deserialize_tuple(len, visitor)
    }

    fn deserialize_map<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        // A map's keys are data: one entry, its value walked.
        learn(super::probe::Schema::Map);
        offer("{");
        let read = visitor.visit_map(Fields {
            owner: "",
            fields: &[],
            at: usize::from(self.depth >= MAX_DEPTH),
            map_entry: true,
            value: self.deeper(),
        });
        offer("}");
        read
    }

    fn deserialize_struct<V: Visitor<'de>>(
        self,
        name: &'static str,
        fields: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, Error> {
        if self.depth >= MAX_DEPTH {
            return Err(Error::Stop);
        }
        with(|walk| walk.names.extend(fields.iter().copied()));
        learn(super::probe::Schema::Struct(fields));
        offer("{");
        let read = visitor.visit_map(Fields {
            owner: name,
            fields,
            at: 0,
            map_entry: false,
            value: self.deeper(),
        });
        offer("}");
        read
    }

    fn deserialize_enum<V: Visitor<'de>>(
        self,
        _: &'static str,
        variants: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, Error> {
        // A different variant each pass, so each is walked.
        let pass = with(|walk| walk.pass);
        let variant = variants
            .get(pass % variants.len().max(1))
            .copied()
            .ok_or(Error::Stop)?;
        // The models have only enums of plain names.
        offer_text(variant);
        visitor.visit_enum(Variant {
            name: variant,
            value: self.deeper(),
        })
    }
}

struct Items {
    left: usize,
    item: Explorer,
}

impl<'de> de::SeqAccess<'de> for Items {
    type Error = Error;

    fn next_element_seed<S: DeserializeSeed<'de>>(
        &mut self,
        seed: S,
    ) -> Result<Option<S::Value>, Error> {
        if self.left == 0 {
            return Ok(None);
        }
        self.left -= 1;
        offer_next();
        inside(format_args!("[]"), || seed.deserialize(self.item).map(Some))
    }
}

struct Fields {
    owner: &'static str,
    fields: &'static [&'static str],
    at: usize,
    map_entry: bool,
    value: Explorer,
}

impl<'de> de::MapAccess<'de> for Fields {
    type Error = Error;

    fn next_key_seed<K: DeserializeSeed<'de>>(
        &mut self,
        seed: K,
    ) -> Result<Option<K::Value>, Error> {
        if self.map_entry {
            if self.at > 0 {
                return Ok(None);
            }
            self.at = 1;
            let key = seed.deserialize(Explorer::default()).map(Some);
            offer(":");
            return key;
        }
        loop {
            let Some(field) = self.fields.get(self.at).copied() else {
                return Ok(None);
            };
            self.at += 1;
            let skipped = with(|walk| walk.skip.contains(&(self.owner, field)));
            if !skipped {
                offer_next();
                offer_text(field);
                offer(":");
                return seed.deserialize(field.into_deserializer()).map(Some);
            }
        }
    }

    fn next_value_seed<S: DeserializeSeed<'de>>(&mut self, seed: S) -> Result<S::Value, Error> {
        if self.map_entry {
            return inside(format_args!("{{}}"), || seed.deserialize(self.value));
        }
        let at = self
            .at
            .checked_sub(1)
            .and_then(|at| self.fields.get(at))
            .map(|field| (self.owner, *field));
        let attempt = at.map_or(0, |at| {
            with(|walk| walk.tries.get(&at).copied().unwrap_or(0))
        });
        let field = at.map_or("", |(_, field)| field);
        let value = inside(format_args!(".{field}"), || {
            seed.deserialize(Explorer {
                attempt,
                ..self.value
            })
        });
        if let (Err(Error::Refused), Some(at)) = (&value, at) {
            // The innermost refusal is set first; the ones it causes outside keep it.
            with(|walk| {
                walk.failed_at.get_or_insert(at);
            });
        }
        value
    }
}

struct Variant {
    name: &'static str,
    value: Explorer,
}

impl<'de> de::EnumAccess<'de> for Variant {
    type Error = Error;
    type Variant = Explorer;

    fn variant_seed<S: DeserializeSeed<'de>>(self, seed: S) -> Result<(S::Value, Explorer), Error> {
        let name: de::value::StrDeserializer<'_, Error> = self.name.into_deserializer();
        Ok((seed.deserialize(name)?, self.value))
    }
}

impl<'de> de::VariantAccess<'de> for Explorer {
    type Error = Error;

    fn unit_variant(self) -> Result<(), Error> {
        Ok(())
    }

    fn newtype_variant_seed<S: DeserializeSeed<'de>>(self, seed: S) -> Result<S::Value, Error> {
        seed.deserialize(self)
    }

    fn tuple_variant<V: Visitor<'de>>(self, len: usize, visitor: V) -> Result<V::Value, Error> {
        de::Deserializer::deserialize_tuple(self, len, visitor)
    }

    fn struct_variant<V: Visitor<'de>>(
        self,
        fields: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, Error> {
        de::Deserializer::deserialize_struct(self, "", fields, visitor)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use serde::Deserialize;

    use super::*;

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    #[allow(dead_code, reason = "only decoded")]
    struct Row {
        row_id: String,
        kind: Kind,
        rows: Vec<Leaf>,
    }

    /// What a lenient field does not take is noted at its own place, once; the plain lenient
    /// reader inside it stays silent, and the rest is read on.
    #[test]
    fn a_misfit_of_a_lenient_field_is_an_unknown_value_at_its_place() {
        use crate::__private::{leniently, leniently_noted};

        fn noted<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
        where
            D: serde::Deserializer<'de>,
            T: Deserialize<'de>,
        {
            Ok(leniently_noted(|| T::deserialize(deserializer)).ok())
        }
        fn silent<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<(), D::Error> {
            let _ = leniently(|| String::deserialize(deserializer));
            Ok(())
        }
        #[derive(Deserialize)]
        #[allow(dead_code, reason = "only decoded")]
        struct Inner {
            #[serde(deserialize_with = "silent")]
            quiet: (),
            leaf: bool,
        }
        #[derive(Deserialize)]
        #[allow(dead_code, reason = "only decoded")]
        struct Outer {
            #[serde(deserialize_with = "noted")]
            inner: Option<Inner>,
            #[serde(deserialize_with = "noted")]
            text: Option<String>,
            #[serde(deserialize_with = "silent")]
            last: (),
        }
        let misread = |body: &str| __misread_by::<Outer>(body.as_bytes());
        assert_eq!(
            misread(r#"{"inner":{"quiet":5,"leaf":"x"},"text":[1],"last":5}"#),
            [
                "unknown value, not shown: inner.leaf",
                "unknown value, not shown: text"
            ]
        );
        assert_eq!(
            misread(r#"{"inner":7,"text":"t","last":"l"}"#),
            ["unknown value, not shown: inner"]
        );
        assert!(misread(r#"{"inner":{"quiet":"q","leaf":true},"text":"t","last":"l"}"#).is_empty());
    }

    /// `__misread_by` lists what a body has that the model does not read, the enum
    /// values it keeps as `Unknown`, and the first field that does not fit.
    #[test]
    fn misread_lists_what_the_model_does_not_take() {
        let whole = br#"{"rowId":"r","kind":"one","rows":[{"leaf":true}]}"#;
        assert!(__misread_by::<Row>(whole).is_empty());
        assert_eq!(
            __misread_by::<Row>(
                br#"{"rowId":"r","kind":"one","rows":[{"leaf":true,"extra":1}],"more":"x"}"#
            ),
            ["new field: ?", "new field: rows[].?"]
        );
        assert_eq!(
            __misread_by::<Row>(br#"{"rowId":"r","kind":"two","rows":[]}"#),
            ["unknown value: kind"]
        );
        assert_eq!(
            __misread_by::<Row>(br#"{"rowId":5,"kind":"one","rows":[]}"#),
            ["does not fit: rowId"]
        );
        assert_eq!(__misread_by::<Row>(b"not json"), ["not JSON"]);
    }

    crate::string_enum! {
        /// A kind.
        pub enum Kind {
            /// One.
            One = "one",
        }
    }

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    #[allow(dead_code, reason = "only walked")]
    struct Item {
        item_id: String,
        kind: Kind,
        #[serde(rename = "amountMinor")]
        amount: i64,
        refused: Refuses,
        after_refused: Option<Inner>,
    }

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    #[allow(dead_code, reason = "only walked")]
    struct Inner {
        deep_name: Vec<u8>,
        by_key: HashMap<String, Leaf>,
    }

    #[derive(Deserialize)]
    #[allow(dead_code, reason = "only walked")]
    struct Leaf {
        leaf: bool,
    }

    /// A value type that takes only a date, as a `jiff` date refuses `"0"`.
    struct Refuses;

    impl<'de> Deserialize<'de> for Refuses {
        fn deserialize<D: de::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
            let text = String::deserialize(deserializer)?;
            if text == "2024-01-02" {
                Ok(Self)
            } else {
                Err(de::Error::custom("not a date"))
            }
        }
    }

    #[derive(Deserialize)]
    #[allow(dead_code, reason = "only walked")]
    enum Event {
        Created { created_at: u64 },
        Changed(Leaf),
        Gone,
    }

    #[derive(Deserialize)]
    #[allow(dead_code, reason = "only walked")]
    struct Page {
        items: Vec<Item>,
        event: Event,
        next: Option<Box<Page>>,
    }

    #[test]
    fn every_name_is_found_past_picky_leaves_maps_recursion_and_enum_variants() {
        let names: Vec<&str> = names_of::<Page>().into_iter().collect();
        assert_eq!(
            names,
            [
                "afterRefused",
                "amountMinor",
                "byKey",
                "created_at",
                "deepName",
                "event",
                "itemId",
                "items",
                "kind",
                "leaf",
                "next",
                "refused",
            ]
        );
    }

    #[test]
    fn names_outside_the_vocabulary_are_listed() {
        #[derive(Deserialize)]
        #[allow(dead_code, reason = "only walked")]
        struct Odd {
            amount: i64,
            #[serde(rename = "notAFieldOfAnyModelXyz")]
            odd: bool,
        }
        assert_eq!(
            __names_outside_vocabulary::<Odd>(),
            ["notAFieldOfAnyModelXyz"]
        );
    }

    #[test]
    fn the_pure_calls_are_found_and_other_functions_left_out() {
        let text = "/// pub fn in_a_comment() -> Call<()> {}
mod inner {
    monobank_core::endpoints! {
        pub mod calls;
        impl Client via send;

        #[doc(alias = \"/x\")]
        pub fn listed(&self) -> Info {
            ApiRequest::get(X)
        }

        pub fn on_lines(
            &self,
            id: &Id,
        ) -> () {
            Call::empty(x)
        }
    }
}
impl Client {
    pub fn a_method(&self) -> Info {}
    pub fn next_call(&mut self) -> Option<Result<Call<Info>>> {}
}
pub fn on_its_own(
    id: &Id,
) -> Result<Call<Vec<Info>>> {
}
pub fn wraps<T>(call: Call<T>) -> Call<Wrapped<T>> {}
pub(crate) fn private() -> Call<()> {}
pub fn other() -> Headers {}
";
        assert_eq!(public_calls(text), ["listed", "on_lines", "on_its_own"]);
    }

    #[test]
    fn top_level_derived_models_are_found_and_local_ones_left_out() {
        let text = "#[derive(Debug, Deserialize)]\n\
            #[serde(\n    rename_all = \"camelCase\"\n)]\n\
            /// A page.\n\
            pub struct Page {\n}\n\
            #[derive(\n    Debug,\n    Clone,\n    serde::Deserialize,\n)]\n\
            #[non_exhaustive]\n\
            pub(crate) enum Kind {\n}\n\
            #[derive(Serialize)]\nstruct Request {}\n\
            #[derive(Deserialize)]\nstruct Wrapper<T> { data: T }\n\
            fn f() {\n    #[derive(Deserialize)]\n    struct Local {}\n}\n";
        assert_eq!(derived_models(text), ["Page", "Kind", "Wrapper"]);
    }

    #[test]
    fn a_test_module_is_left_out_with_either_line_end() {
        for end in ["\n", "\r\n"] {
            let text = [
                "#[cfg(test)]",
                "mod tests;",
                "#[derive(Deserialize)]",
                "struct Page {}",
                "#[cfg(test)]",
                "mod tests {",
            ]
            .join(end)
                + end
                + "#[derive(Deserialize)]"
                + end
                + "struct OnlyInTests {}";
            assert_eq!(derived_models(&without_tests(&text)), ["Page"], "{end:?}");
        }
    }

    #[test]
    fn a_leaf_no_candidate_gets_through_is_listed() {
        struct Never;

        impl<'de> Deserialize<'de> for Never {
            fn deserialize<D: de::Deserializer<'de>>(_: D) -> Result<Self, D::Error> {
                Err(de::Error::custom("never"))
            }
        }

        #[derive(Deserialize)]
        #[allow(dead_code, reason = "only walked")]
        struct Odd {
            amount: Never,
            balance: Option<bool>,
        }
        assert_eq!(
            __names_outside_vocabulary::<Odd>(),
            ["(not walked past Odd.amount)"]
        );
    }
}
