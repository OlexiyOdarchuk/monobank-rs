//! The table of repeated fields: every call is given an answer with each field its model
//! reads, at each depth, then the same answer with one of them twice. The answer is made
//! from the model itself ([`sample`](super::names::sample)), so a field added later is in
//! the table without a word here, but for what is inside a field whose reader takes any form
//! (`serde_json::Value`, `AnyJson`) and does not show the plain type when
//! [`is_probing`](crate::__private::is_probing): such a reader needs a test of its own.
//! Internal to the SDK's crates, for their tests.

use std::collections::HashMap;

use super::probe::Schema;
use super::tree::Node;
use crate::{Answer, Call, Error, Headers, Result, StatusCode};

/// The fields that refuse a success, in the order in which their codes are taken.
const REFUSING: [&str; 3] = ["errorCode", "errCode", "errorDescription"];

/// A key no model reads.
const UNREAD: &str = "zzUnread";

/// What a call must make of an answer.
#[derive(Clone, Debug, PartialEq)]
enum Expected {
    Read,
    /// A decode error that names the field.
    Repeated(String),
    /// The bank's refusal, its code or its description being `X`.
    Refused,
    /// The same, where the last value of this field is no text and no number: told by the
    /// field, and what came before it is not taken.
    RefusedByField(&'static str),
}

/// What `call` gets wrong of answers with a repeated field; empty if nothing. `own` is a
/// JSON object with the values the call needs in its answer (the id it asks about), put
/// over the made ones.
#[doc(hidden)]
#[must_use]
pub fn __repeats_missed<T>(call: impl Fn() -> Result<Call<T>>, own: &str) -> Vec<String> {
    let first = match call() {
        Ok(call) => call,
        Err(error) => return vec![format!("no call: {error}")],
    };
    let expected = (200..300)
        .filter_map(|status| StatusCode::from_u16(status).ok())
        .find(|status| first.request().expects(*status));
    let Some(status) = expected else {
        return vec!["a call that expects no success".into()];
    };
    let code_is_data = first.data_beside_code();
    let is_model = first.model.is_some();
    let sample = first.model.and_then(|model| (model.sample)());
    let Some(own) = Node::read(own.as_bytes()) else {
        return vec!["its own values are not JSON".into()];
    };
    let mut wrong = Vec::new();
    let (mut answer, schema) = match sample {
        Some(sample) => {
            wrong.extend(
                sample
                    .gaps
                    .iter()
                    .map(|gap| format!("no value was found for {gap}")),
            );
            (sample.answer, sample.schema)
        }
        None if is_model => return vec!["no answer could be made for its model".into()],
        None => (Node::Object(Vec::new()), HashMap::new()),
    };
    put_over(&mut answer, own);

    let mut cases = vec![(answer.clone(), Expected::Read)];
    doubled(&answer, "", &schema, &mut cases);
    if let Node::Object(fields) = &answer {
        refusing(fields, code_is_data, &mut cases);
    }
    only_code(&mut cases);
    let headers = Headers::new();
    for (answer, expected) in cases {
        let mut body = String::new();
        write(&answer, &mut body);
        let read = match call() {
            Ok(call) => call.finish(&Answer::new(status, &headers, body.as_bytes()), None),
            Err(error) => Err(error),
        };
        // A document is no JSON object: only what refuses it says anything.
        if !is_model && expected == Expected::Read {
            continue;
        }
        let got = match &read {
            Ok(_) => "it was read".to_owned(),
            Err(Error::Decode(e)) => format!("{e}: {}", e.serde_error()),
            Err(error) => error.to_string(),
        };
        let right = match (&expected, &read) {
            (Expected::Read, Ok(_)) => true,
            (Expected::Repeated(field), Err(Error::Decode(error))) => {
                let named = format!("`{field}`");
                error.to_string().contains(&named) && format!("{error:?}").contains(field)
            }
            (Expected::Repeated(field), Err(Error::Row(row))) => {
                row.kind() == crate::RowErrorKind::RepeatedField
                    && row
                        .field()
                        .is_some_and(|path| path.ends_with(field.as_str()))
            }
            (Expected::Refused, Err(Error::Api(error))) => {
                error.code() == Some("X") || error.description() == Some("X")
            }
            (Expected::RefusedByField(field), Err(Error::Api(error))) => {
                let told = format!("{field} is neither a text nor a number");
                error.to_string().contains(&told)
                    && error.code() != Some("X")
                    && error.description() != Some("X")
            }
            _ => false,
        };
        if !right {
            wrong.push(format!("{expected:?}: {got}: {body}"));
        }
    }
    wrong
}

/// Puts the values of `own` over those of `node`, object by object.
fn put_over(node: &mut Node, own: Node) {
    match (node, own) {
        (Node::Object(fields), Node::Object(own)) => {
            for (key, value) in own {
                match fields.iter_mut().find(|(name, _)| *name == key) {
                    Some((_, field)) => put_over(field, value),
                    None => fields.push((key, value)),
                }
            }
        }
        // The one element of a made list.
        (Node::Array(items), own @ Node::Object(_)) if items.len() == 1 => {
            if let Some(item) = items.first_mut() {
                put_over(item, own);
            }
        }
        (node, own) => *node = own,
    }
}

/// Adds `node` with each field that `schema` has read at a place twice, and with a field
/// that nobody reads twice.
fn doubled(
    node: &Node,
    place: &str,
    schema: &HashMap<String, Schema>,
    cases: &mut Vec<(Node, Expected)>,
) {
    let inside = |child: &Node, place: String, cases: &mut Vec<(Node, Expected)>| {
        let mut own = Vec::new();
        doubled(child, &place, schema, &mut own);
        cases.extend(own);
    };
    match node {
        Node::Array(items) => {
            for (at, item) in items.iter().enumerate() {
                let from = cases.len();
                inside(item, format!("{place}[]"), cases);
                for (case, _) in cases.iter_mut().skip(from) {
                    let mut items = items.clone();
                    if let Some(item) = items.get_mut(at) {
                        *item = core::mem::replace(case, Node::Null);
                    }
                    *case = Node::Array(items);
                }
            }
        }
        Node::Object(fields) => {
            let read = schema.get(place);
            for (at, (key, value)) in fields.iter().enumerate() {
                let from = cases.len();
                let place = match read {
                    Some(Schema::Map) => format!("{place}{{}}"),
                    _ => format!("{place}.{key}"),
                };
                inside(value, place, cases);
                for (case, _) in cases.iter_mut().skip(from) {
                    let mut fields = fields.clone();
                    if let Some((_, value)) = fields.get_mut(at) {
                        *value = core::mem::replace(case, Node::Null);
                    }
                    *case = Node::Object(fields);
                }
                let expected = match read {
                    Some(Schema::Struct(names)) if names.contains(&key.as_str()) => {
                        Expected::Repeated(key.clone())
                    }
                    _ => Expected::Read,
                };
                for second in [value.clone(), Node::Null] {
                    let mut fields = fields.clone();
                    fields.push((key.clone(), second));
                    cases.push((Node::Object(fields), expected.clone()));
                }
            }
            // An error code that is not at the top is a field as any other.
            for key in [UNREAD, "errCode", "errorCode", "errorDescription"] {
                let is_read = matches!(read, Some(Schema::Struct(names)) if names.contains(&key));
                if is_read || (place.is_empty() && key != UNREAD) {
                    continue;
                }
                let mut fields = fields.clone();
                for value in ["X", "Y"] {
                    fields.push((key.to_owned(), Node::Str(value.to_owned())));
                }
                cases.push((Node::Object(fields), Expected::Read));
            }
        }
        _ => {}
    }
}

/// Adds the answer `fields` with each field that refuses a success twice.
fn refusing(fields: &[(String, Node)], code_is_data: bool, cases: &mut Vec<(Node, Expected)>) {
    let text = |value: &str| Node::Str(value.to_owned());
    for name in REFUSING {
        let refused = if code_is_data && name == "errCode" {
            Expected::Repeated(name.to_owned())
        } else {
            Expected::Refused
        };
        let odd = if refused == Expected::Refused {
            Expected::RefusedByField(name)
        } else {
            refused.clone()
        };
        let blank = Expected::Repeated(name.to_owned());
        for (values, expected) in [
            ([text("X"), text("X")], &refused),
            ([text("Y"), text("X")], &refused),
            ([text(""), text("X")], &refused),
            ([text("X"), text("")], &refused),
            ([Node::Null, text("X")], &refused),
            ([text("X"), Node::Null], &refused),
            ([text("X"), Node::Bool(true)], &odd),
            ([text(""), text(" ")], &blank),
            ([Node::Null, Node::Null], &blank),
            ([Node::Null, text("")], &blank),
        ] {
            let mut fields: Vec<_> = fields
                .iter()
                .filter(|(key, _)| key != name)
                .cloned()
                .collect();
            fields.extend(values.into_iter().map(|value| (name.to_owned(), value)));
            cases.push((Node::Object(fields), expected.clone()));
        }
    }
}

/// Adds answers with nothing but an `errCode` that came twice: a refusal of every call, as
/// a single one is.
fn only_code(cases: &mut Vec<(Node, Expected)>) {
    let text = |value: &str| Node::Str(value.to_owned());
    for values in [
        [text("Y"), text("X")],
        [text("X"), text("")],
        [Node::Null, text("X")],
    ] {
        let twice = values.map(|value| ("errCode".to_owned(), value));
        for beside in [None, Some(("status".to_owned(), text(" ")))] {
            let fields = twice.iter().cloned().chain(beside).collect();
            cases.push((Node::Object(fields), Expected::Refused));
        }
    }
}

fn write(node: &Node, out: &mut String) {
    let text = |value: &str| serde_json::Value::from(value).to_string();
    match node {
        Node::Null => out.push_str("null"),
        Node::Bool(v) => out.push_str(&v.to_string()),
        Node::Unsigned(v) => out.push_str(&v.to_string()),
        Node::Signed(v) => out.push_str(&v.to_string()),
        Node::Number(v) => out.push_str(&serde_json::Value::from(*v).to_string()),
        Node::Str(v) => out.push_str(&text(v)),
        Node::Array(items) => {
            out.push('[');
            for (at, item) in items.iter().enumerate() {
                if at > 0 {
                    out.push(',');
                }
                write(item, out);
            }
            out.push(']');
        }
        Node::Object(fields) => {
            out.push('{');
            for (at, (key, value)) in fields.iter().enumerate() {
                if at > 0 {
                    out.push(',');
                }
                out.push_str(&text(key));
                out.push(':');
                write(value, out);
            }
            out.push('}');
        }
    }
}
