//! The parts of a webhook receiver that need no I/O: what parsing an event returns.
//! [`webhook`](crate::webhook) re-exports them; with `tokio` off they are all it holds.

use alloc::borrow::Cow;
use alloc::collections::BTreeSet;
use alloc::vec::Vec;
use core::fmt;

use serde::Deserializer as _;
use serde::de::Visitor;

use crate::any_json::repeated_field;

/// The key that tells deliveries of one webhook from those of another.
///
/// The webhook events of the API crates implement it (personal: `account|id` of the
/// transaction; acquiring: `invoiceId`, `modifiedDate` and the state); it is what
/// their receivers [`claim`] in the [`Deduper`], and then confirm or release
/// ([`Pending`]).
///
// Without `tokio` those are not in this build: the links go to the docs built with every
// feature, so the text reads the same.
#[cfg_attr(feature = "tokio", doc = "[`claim`]: crate::webhook::claim")]
#[cfg_attr(feature = "tokio", doc = "[`Deduper`]: crate::webhook::Deduper")]
#[cfg_attr(feature = "tokio", doc = "[`Pending`]: crate::webhook::Pending")]
#[cfg_attr(not(feature = "tokio"), doc = docs_rs_link!("`claim`", "webhook/fn.claim.html"))]
#[cfg_attr(not(feature = "tokio"), doc = docs_rs_link!("`Deduper`", "webhook/trait.Deduper.html"))]
#[cfg_attr(not(feature = "tokio"), doc = docs_rs_link!("`Pending`", "webhook/struct.Pending.html"))]
pub trait DedupKey {
    /// The key, or `None` if the event carries no id: such an event is always new and
    /// is never recorded. Return `None` when the id is empty, never a key built from
    /// empty parts such as `"acc|"`: a store would record it once and take every later
    /// event without an id for a duplicate. (An empty key is treated as `None`.)
    fn dedup_key(&self) -> Option<Cow<'_, str>>;

    /// The payment, order or invoice this event is a state of, if the API sends one
    /// webhook per state: the SDK's receivers handle the states of one object one after
    /// the other, so a handler that reads what it stored and writes the newer state is
    /// not run twice at once for it. `None` (the default) for an event that is no state
    /// of anything, such as a transaction: it waits only for its own repeats.
    ///
    /// This holds inside one process, and it orders nothing: the bank may send the
    /// states in any order. Compare the time or the status with what you stored.
    fn serial_key(&self) -> Option<Cow<'_, str>> {
        None
    }
}

/// A signed webhook body the SDK cannot read: not JSON, or JSON of another shape.
///
/// `Display` and `Debug` say what kind of mismatch it was and where, or that a key came
/// twice, never a value from the body: `serde_json`'s own message quotes the offending value, which may be
/// a name or an IBAN. That message is behind [`serde_error`](Self::serde_error) only,
/// and not in the error chain.
pub struct InvalidBody(Reason);

enum Reason {
    Json(serde_json::Error),
    Other(&'static str),
}

impl InvalidBody {
    /// A body `serde_json` could not decode.
    #[must_use]
    pub fn json(error: serde_json::Error) -> Self {
        Self(Reason::Json(error))
    }

    /// A body that decoded but cannot be used, with a fixed reason (no values from the
    /// body), such as `"invoiceId is empty"`.
    #[must_use]
    pub fn new(reason: &'static str) -> Self {
        Self(Reason::Other(reason))
    }

    /// The error of `serde_json`, which names the field. For debugging only: its
    /// message may quote a value from the body (personal data).
    #[must_use]
    pub fn serde_error(&self) -> Option<&serde_json::Error> {
        match &self.0 {
            Reason::Json(e) => Some(e),
            Reason::Other(_) => None,
        }
    }
}

impl fmt::Display for InvalidBody {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        use serde_json::error::Category;
        match &self.0 {
            Reason::Json(e) if repeated_field(e).is_some() => {
                write!(f, "the webhook body is not valid: {REPEATED_KEY}")
            }
            Reason::Json(e) => {
                let what = match e.classify() {
                    Category::Data => "has another shape than expected",
                    Category::Syntax => "is not valid JSON",
                    Category::Eof => "ends too early",
                    Category::Io => "could not be read",
                };
                write!(
                    f,
                    "the webhook body {what}, at line {}, column {}",
                    e.line(),
                    e.column()
                )
            }
            Reason::Other(reason) => write!(f, "the webhook body is not valid: {reason}"),
        }
    }
}

impl fmt::Debug for InvalidBody {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.0 {
            Reason::Json(e) => f
                .debug_struct("InvalidBody")
                .field("category", &e.classify())
                .field("line", &e.line())
                .field("column", &e.column())
                .finish(),
            Reason::Other(reason) => f
                .debug_struct("InvalidBody")
                .field("reason", reason)
                .finish(),
        }
    }
}

impl core::error::Error for InvalidBody {}

/// Whether an object of `body`, at any depth, has a key twice, compared after unescaping.
/// JSON does not say which of the two values counts, so no event is made of such a body.
///
/// Looks at the bytes of the strings only, so a number no type holds, any depth, and bytes
/// that are not UTF-8 are no hindrance. `body` must be JSON: for anything else the answer
/// means nothing. Internal to the SDK's crates.
#[doc(hidden)]
#[must_use]
pub fn has_repeated_key(body: &[u8]) -> bool {
    // The keys of each object that is open, `None` for an array.
    let mut open: Vec<Option<BTreeSet<Cow<'_, [u8]>>>> = Vec::new();
    // Whether a string would be a key: after `{`, and after `,` in an object.
    let mut key_next = false;
    let mut at = 0;
    while let Some(&byte) = body.get(at) {
        at += 1;
        match byte {
            b'{' => open.push(Some(BTreeSet::new())),
            b'[' => open.push(None),
            b'}' | b']' => drop(open.pop()),
            b'"' => {
                let start = at - 1;
                let mut escaped = false;
                while let Some(&byte) = body.get(at) {
                    at += 1;
                    match byte {
                        b'\\' => {
                            escaped = true;
                            at += 1;
                        }
                        b'"' => break,
                        _ => {}
                    }
                }
                if key_next && let Some(Some(keys)) = open.last_mut() {
                    let quoted = body.get(start..at).unwrap_or_default();
                    if !keys.insert(key(quoted, escaped)) {
                        return true;
                    }
                }
            }
            _ => {}
        }
        if !byte.is_ascii_whitespace() {
            key_next = byte == b'{' || (byte == b',' && matches!(open.last(), Some(Some(_))));
        }
    }
    false
}

/// `body` as it is, unless an object of it has a key twice (see [`has_repeated_key`]).
///
/// # Errors
/// [`InvalidBody`], which names no key: it may be data. Internal to the SDK's crates.
#[doc(hidden)]
pub fn refuse_repeated_keys(body: &[u8]) -> Result<(), InvalidBody> {
    if has_repeated_key(body) {
        return Err(InvalidBody::new(REPEATED_KEY));
    }
    Ok(())
}

/// What a reason says of a body with a repeated key that no model names. Internal to the
/// SDK's crates.
#[doc(hidden)]
pub const REPEATED_KEY: &str = "the body has a key twice";

/// The bytes of a key from its JSON string.
fn key(quoted: &[u8], escaped: bool) -> Cow<'_, [u8]> {
    struct Bytes;
    impl Visitor<'_> for Bytes {
        type Value = Vec<u8>;

        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("a string")
        }

        fn visit_bytes<E: serde::de::Error>(self, bytes: &[u8]) -> Result<Vec<u8>, E> {
            Ok(bytes.to_vec())
        }

        fn visit_str<E: serde::de::Error>(self, text: &str) -> Result<Vec<u8>, E> {
            Ok(text.as_bytes().to_vec())
        }
    }
    if escaped {
        // As bytes: a lone surrogate is no Unicode, and is a key all the same.
        let bytes = serde_json::Deserializer::from_slice(quoted).deserialize_bytes(Bytes);
        if let Ok(bytes) = bytes {
            return Cow::Owned(bytes);
        }
    }
    let inner = quoted.strip_prefix(b"\"").unwrap_or(quoted);
    Cow::Borrowed(inner.strip_suffix(b"\"").unwrap_or(inner))
}

#[cfg(test)]
mod tests {
    use alloc::format;
    use alloc::string::String;

    use proptest::prelude::*;

    use super::*;

    /// The same reason whether the model reads the key or not.
    #[test]
    fn a_key_twice_has_one_reason() {
        #[derive(Debug, serde::Deserialize)]
        struct Model {
            #[serde(rename = "id")]
            _id: String,
        }
        let read = serde_json::from_str::<Model>(r#"{"id":"SECRET","id":"SECRET"}"#);
        let error = InvalidBody::json(read.unwrap_err());
        let expected = "the webhook body is not valid: the body has a key twice";
        assert_eq!(error.to_string(), expected);
        assert_eq!(InvalidBody::new(REPEATED_KEY).to_string(), expected);
    }

    #[test]
    fn a_repeated_key_is_found_at_any_depth_and_in_any_writing() {
        for (body, repeated) in [
            (r#"{"a":1,"a":1}"#, true),
            (r#"{"a":{"a":{"a":1}},"b":["a","a"],"c":"a"}"#, false),
            (r#"[{"a":1},{"a":1}]"#, false),
            (r#"{"x":[1,{"b":[],"b":[]}]}"#, true),
            (r#"{"a":[1,2],"a":3}"#, true),
            (r#"{"a":{"b":1},"b":2}"#, false),
            ("{ \"a\"\n:\t1 ,\r\n\"a\" : 2 }", true),
            (r#"{"a":1,"\u0061":2}"#, true),
            (r#"{"\ud800":1,"\uD800":2}"#, true),
            (r#"{"\ud800":1,"\ud801":2}"#, false),
            (r#"{"a\"":1,"a":2}"#, false),
            (r#"{"a\\":1,"b":"{\"b\":1,\"b\":2}"}"#, false),
            (r#"{"":1,"":2}"#, true),
            // The string ends at the quote that is not escaped.
            (r#"{"x":"\"","a":1,"a":2}"#, true),
            (r#"{"x":"\\","a":1,"a":2}"#, true),
            (r#"{"x":"\\\"","a":1,"b":2}"#, false),
            (r#"{"a":1e400,"A":-0}"#, false),
            (r#"{"a":1e400,"a":-0}"#, true),
            ("7", false),
            (r#""a""#, false),
            ("{}", false),
            ("", false),
        ] {
            assert_eq!(has_repeated_key(body.as_bytes()), repeated, "{body}");
            assert_eq!(refuse_repeated_keys(body.as_bytes()).is_err(), repeated);
        }
        assert!(has_repeated_key(b"{\"\xff\":1,\"\xff\":2}"));
        assert!(!has_repeated_key(b"{\"\xff\":1,\"\xfe\":2}"));
        let deep = |inner: &str| {
            format!(
                "{}{inner}{}",
                r#"{"a":["#.repeat(100_000),
                "]}".repeat(100_000)
            )
        };
        assert!(!has_repeated_key(deep(r#"{"b":1,"c":1}"#).as_bytes()));
        assert!(has_repeated_key(deep(r#"{"b":1,"b":1}"#).as_bytes()));
    }

    /// A body cut anywhere is no JSON: no panic.
    #[test]
    fn a_body_that_is_no_json_does_no_harm() {
        let body = br#"{"a\u0061":[{"b":"\\"},"\""],"c":1}]}"#;
        for end in 0..=body.len() {
            let _ = has_repeated_key(body.get(..end).unwrap());
        }
    }

    /// JSON written here, and whether an object in it has a key twice.
    fn json() -> impl Strategy<Value = (String, bool)> {
        let leaf = prop_oneof![
            Just("1e999".to_owned()),
            Just("null".to_owned()),
            Just(r#""{\"a\":1,\"a\":[""#.to_owned()),
            // An odd number of escaped quotes: a reader that ends the string at one of them
            // takes what follows for the inside of a string.
            Just(r#""\"""#.to_owned()),
            Just(r#""\\""#.to_owned()),
            Just(r#""\\\"""#.to_owned()),
        ]
        .prop_map(|text| (text, false));
        leaf.prop_recursive(4, 24, 4, |inner| {
            // The key, and whether its first letter is written with an escape.
            let member = (0_u8..6, any::<bool>(), inner.clone());
            prop_oneof![
                prop::collection::vec(inner, 0..4).prop_map(|items| {
                    let repeated = items.iter().any(|(_, repeated)| *repeated);
                    let items: Vec<_> = items.into_iter().map(|(text, _)| text).collect();
                    (format!("[{}]", items.join(" , ")), repeated)
                }),
                prop::collection::vec(member, 0..4).prop_map(|members| {
                    let mut names: Vec<_> = members.iter().map(|(name, ..)| *name).collect();
                    names.sort_unstable();
                    names.dedup();
                    let repeated =
                        names.len() < members.len() || members.iter().any(|(_, _, (_, r))| *r);
                    let members: Vec<_> = members
                        .into_iter()
                        .map(|(name, escaped, (value, _))| {
                            let letter = char::from(b'a' + name);
                            if escaped {
                                format!("\"\\u{:04x}\" : {value}", u32::from(letter))
                            } else {
                                format!("\"{letter}\":{value}")
                            }
                        })
                        .collect();
                    (format!("{{{}}}", members.join(",")), repeated)
                }),
            ]
        })
    }

    proptest! {
        #[test]
        fn it_is_found_exactly_where_it_was_written((body, repeated) in json()) {
            serde_json::from_str::<serde::de::IgnoredAny>(&body).unwrap();
            prop_assert_eq!(has_repeated_key(body.as_bytes()), repeated, "{}", body);
        }
    }
}
