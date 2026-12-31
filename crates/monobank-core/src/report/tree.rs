//! A body read into a tree of its own, so the probe can walk it as often as it needs and
//! tell an integer from a number, as Go does: a number with a fraction or an exponent is
//! a `number`, one without is an `integer`.
//!
//! An integer past the 64-bit range is read as a number by `serde_json` (without its
//! `arbitrary_precision` feature, which would change the whole tree's numbers); Go calls
//! it an integer. Such a value is far outside what the bank sends.

use std::fmt;

use serde::de::{self, Deserialize, Deserializer, MapAccess, SeqAccess, Visitor};

use super::vocab::JsonType;

/// One JSON value. Strings are kept because the model's own `Deserialize` reads them
/// (an enum, a date); the tree lives only while the report is made.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Node {
    Null,
    Bool(bool),
    Unsigned(u64),
    Signed(i64),
    Number(f64),
    Str(String),
    Array(Vec<Node>),
    Object(Vec<(String, Node)>),
}

#[cfg(test)]
thread_local! {
    static READS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// How many bodies this thread has read, for the tests to count.
#[cfg(test)]
pub(crate) fn reads() -> usize {
    READS.with(std::cell::Cell::get)
}

/// Whether `body` ends in the middle of a JSON value.
pub(crate) fn broke_off(body: &[u8]) -> bool {
    let body = body.trim_ascii();
    !body.is_empty() && serde_json::from_slice::<de::IgnoredAny>(body).is_err_and(|e| e.is_eof())
}

impl Node {
    /// Whether the body has an `errCode` of the bank: a text that is not blank, or a
    /// number.
    pub(crate) fn has_err_code(&self) -> bool {
        let Self::Object(entries) = self else {
            return false;
        };
        entries.iter().any(|(key, value)| {
            key == "errCode"
                && match value {
                    Self::Str(code) => !code.trim().is_empty(),
                    Self::Unsigned(_) | Self::Signed(_) | Self::Number(_) => true,
                    _ => false,
                }
        })
    }

    /// The tree of `body`, or `None` when it is not JSON. An empty body is `null`, as
    /// the transport decodes it.
    pub(crate) fn read(body: &[u8]) -> Option<Self> {
        #[cfg(test)]
        READS.with(|reads| reads.set(reads.get() + 1));
        let body = body.trim_ascii();
        if body.is_empty() {
            return Some(Self::Null);
        }
        crate::call::read_json(body).ok()
    }

    /// The value as JSON text, for a model that reads it as a `RawValue`. A number is
    /// written anew: `1.50` is `1.5`.
    pub(crate) fn text(&self) -> String {
        self.to_value().to_string()
    }

    fn to_value(&self) -> serde_json::Value {
        match self {
            Self::Null => serde_json::Value::Null,
            Self::Bool(v) => (*v).into(),
            Self::Unsigned(v) => (*v).into(),
            Self::Signed(v) => (*v).into(),
            Self::Number(v) => (*v).into(),
            Self::Str(v) => v.as_str().into(),
            Self::Array(items) => items.iter().map(Self::to_value).collect(),
            Self::Object(entries) => entries
                .iter()
                .map(|(key, value)| (key.clone(), value.to_value()))
                .collect(),
        }
    }

    pub(crate) fn json_type(&self) -> JsonType {
        match self {
            Self::Null => JsonType::NULL,
            Self::Bool(_) => JsonType::BOOLEAN,
            Self::Unsigned(_) | Self::Signed(_) => JsonType::INTEGER,
            Self::Number(_) => JsonType::NUMBER,
            Self::Str(_) => JsonType::STRING,
            Self::Array(_) => JsonType::ARRAY,
            Self::Object(_) => JsonType::OBJECT,
        }
    }
}

impl<'de> Deserialize<'de> for Node {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(NodeVisitor)
    }
}

struct NodeVisitor;

impl<'de> Visitor<'de> for NodeVisitor {
    type Value = Node;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("JSON")
    }

    fn visit_unit<E>(self) -> Result<Node, E> {
        Ok(Node::Null)
    }

    fn visit_bool<E>(self, v: bool) -> Result<Node, E> {
        Ok(Node::Bool(v))
    }

    fn visit_u64<E>(self, v: u64) -> Result<Node, E> {
        Ok(Node::Unsigned(v))
    }

    fn visit_i64<E>(self, v: i64) -> Result<Node, E> {
        Ok(Node::Signed(v))
    }

    fn visit_f64<E>(self, v: f64) -> Result<Node, E> {
        Ok(Node::Number(v))
    }

    fn visit_str<E>(self, v: &str) -> Result<Node, E> {
        Ok(Node::Str(v.to_owned()))
    }

    fn visit_string<E>(self, v: String) -> Result<Node, E> {
        Ok(Node::Str(v))
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Node, A::Error> {
        let mut items = Vec::new();
        while let Some(item) = seq.next_element()? {
            items.push(item);
        }
        Ok(Node::Array(items))
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Node, A::Error> {
        let mut entries = Vec::new();
        while let Some((key, value)) = map.next_entry::<String, Node>()? {
            entries.push((key, value));
        }
        Ok(Node::Object(entries))
    }

    fn visit_none<E: de::Error>(self) -> Result<Node, E> {
        Ok(Node::Null)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn integers_and_numbers_are_told_apart() {
        let node = Node::read(br#"[1, -1, 1.0, 1e2, "1", null, true, {"a": []}]"#).unwrap();
        let Node::Array(items) = node else { panic!() };
        let types: Vec<String> = items.iter().map(|n| n.json_type().name()).collect();
        assert_eq!(
            types,
            [
                "integer", "integer", "number", "number", "string", "null", "boolean", "object"
            ]
        );
        assert_eq!(Node::read(b"  "), Some(Node::Null));
        assert_eq!(Node::read(b"<html>"), None);
    }
}
