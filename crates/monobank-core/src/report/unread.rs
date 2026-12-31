//! Why a signed body is not what a receiver reads, said without a value from it: for the
//! `UnparsedEvent` of an API crate that has a model of the body.

use serde::de::DeserializeOwned;

use super::probe::{self, Findings};
use super::shape;
use super::tree::Node;
use super::vocab::JsonType;
use super::{KIND_UNPARSED, Report, Shape, Undocumented};

/// Where the body stops being a `T`: the field's path and what is wrong with it, such as
/// `amount: expected an integer, got a string`, `ccy: an integer out of range`,
/// `ccy: missing`, `status: repeated` or `the body is not JSON`. Names from the model and
/// JSON types only. Internal to the SDK's crates.
#[doc(hidden)]
#[must_use]
pub fn unread_reason<T: DeserializeOwned>(body: &[u8]) -> String {
    let Some(tree) = read(body) else {
        return "the body is not JSON".to_owned();
    };
    let Findings {
        mismatch, repeated, ..
    } = probe::probe::<T>(&tree, &[]);
    if let Some(path) = repeated {
        return format!("{path}: repeated");
    }
    let Some(found) = mismatch else {
        return "the body could not be decoded".to_owned();
    };
    let path = match found.path.as_str() {
        "" => "body",
        path => path,
    };
    if found.missing {
        format!("{path}: missing")
    } else if found.expected == JsonType::INTEGER && found.got == JsonType::INTEGER {
        format!("{path}: an integer out of range")
    } else if found.expected.is_none() || found.got.is_none() || found.expected == found.got {
        format!("{path}: a value of the right type that could not be read")
    } else {
        format!(
            "{path}: expected {}, got {}",
            found.expected.article(),
            found.got.article()
        )
    }
}

/// The report about a body that is not a `T`, for `reason`. Internal to the SDK's crates.
#[doc(hidden)]
#[must_use]
pub fn unread_report<T: DeserializeOwned>(
    location: &str,
    headline: &str,
    reason: &str,
    body: &[u8],
) -> Report {
    // Text that is no path (`the body is not JSON`) is left out of the title by
    // `Undocumented`; `body` is a path to it, and is no field.
    let subject = match reason.split_once(": ") {
        None | Some(("body", _)) => "",
        Some((path, _)) => path,
    };
    let Some(tree) = read(body) else {
        let shape = format!("(not JSON: {} bytes)", body.len());
        return Undocumented::new(
            KIND_UNPARSED,
            location,
            headline,
            subject,
            reason,
            Shape::Text(&shape),
        )
        .report();
    };
    let (shape, _) = shape::of_tree(&tree, &probe::probe::<T>(&tree, &[]).schema);
    let write = |limit: usize| {
        let mut depth = shape.depth() + 1;
        loop {
            let mut text = String::new();
            shape.write(&mut text, depth);
            if text.len() <= limit || depth == 0 {
                return text;
            }
            depth -= 1;
        }
    };
    Undocumented::new(
        KIND_UNPARSED,
        location,
        headline,
        subject,
        reason,
        Shape::Json(&write),
    )
    .report()
}

/// An empty body is no JSON here: `Node::read` takes it for `null`, as the transport
/// does with an empty answer.
fn read(body: &[u8]) -> Option<Node> {
    if body.trim_ascii().is_empty() {
        return None;
    }
    Node::read(body)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(serde::Deserialize)]
    #[serde(rename_all = "camelCase")]
    #[allow(dead_code, reason = "only read by the probe")]
    struct Model {
        id: String,
        amount: i64,
        paid_with: Option<Card>,
        #[serde(default)]
        refunds: Vec<Card>,
    }

    #[derive(serde::Deserialize)]
    #[allow(dead_code, reason = "only read by the probe")]
    struct Card {
        ccy: u16,
    }

    #[test]
    fn the_reason_names_the_field_and_the_types_and_no_value() {
        for (body, expected) in [
            (r#"{"id":"SECRET"}"#, "amount: missing"),
            (
                r#"{"id":"SECRET","amount":"SECRET"}"#,
                "amount: expected an integer, got a string",
            ),
            (
                r#"{"id":null,"amount":1}"#,
                "id: expected a string, got null",
            ),
            (r#"{"id":"a","amount":1,"amount":2}"#, "amount: repeated"),
            (
                r#"{"id":"a","amount":1,"paidWith":{"ccy":980,"ccy":840}}"#,
                "paidWith.ccy: repeated",
            ),
            (
                r#"{"id":"a","amount":1,"refunds":[{"ccy":980},{}]}"#,
                "refunds[].ccy: missing",
            ),
            (
                r#"{"id":"a","amount":1,"paidWith":{"ccy":700000}}"#,
                "paidWith.ccy: an integer out of range",
            ),
            ("[]", "body: expected an object, got an array"),
            ("null", "body: expected an object, got null"),
            ("SECRET", "the body is not JSON"),
            ("", "the body is not JSON"),
        ] {
            assert_eq!(unread_reason::<Model>(body.as_bytes()), expected, "{body}");
        }
    }

    #[test]
    fn the_report_holds_names_of_the_model_and_types_only() {
        let body = br#"{"id":"SECRET","amount":"SECRET","SECRET":{"SECRET":1}}"#;
        let reason = unread_reason::<Model>(body);
        let report = unread_report::<Model>("webhook:test", "monobank sent", &reason, body);
        assert!(!report.message().contains("SECRET"), "{report}");
        for part in ["amount", "webhook%3Atest", "%22%3F%22"] {
            assert!(report.issue_url().contains(part), "{part} in {report}");
        }
        // Not JSON: its length only.
        let report = unread_report::<Model>("webhook:test", "x", "the body is not JSON", b"SECRET");
        assert!(report.issue_url().contains("6%20bytes") || report.issue_url().contains("6+bytes"));
        assert!(!report.message().contains("SECRET"));
    }

    #[test]
    fn a_long_body_still_gives_a_link() {
        let refund = r#"{"ccy":"x"}"#;
        let body = format!(
            r#"{{"id":1,"amount":1,"refunds":[{}]}}"#,
            vec![refund; 5000].join(",")
        );
        let reason = unread_reason::<Model>(body.as_bytes());
        let report = unread_report::<Model>("w", "h", &reason, body.as_bytes());
        assert!(report.issue_url().len() <= super::super::MAX_ISSUE_URL);
    }
}

#[cfg(test)]
mod place_tests {
    use serde::{Deserialize, Deserializer};

    use super::*;
    use crate::__private::{is_probing, leniently, note_missing};

    fn soft<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<i64>, D::Error> {
        if is_probing() {
            return Ok(leniently(|| Option::<i64>::deserialize(deserializer))
                .ok()
                .flatten());
        }
        Option::<serde_json::Value>::deserialize(deserializer).map(|v| v.and_then(|v| v.as_i64()))
    }

    #[derive(Deserialize)]
    struct Soft {
        #[serde(default, rename = "soft", deserialize_with = "soft")]
        _soft: Option<i64>,
        #[serde(rename = "hard")]
        _hard: i64,
    }

    /// What does not fit a field that may be of any form is not why the body failed.
    #[test]
    fn a_field_that_cannot_fail_the_body_is_not_blamed() {
        for (body, reason) in [
            (r#"{"soft":"x"}"#, "hard: missing"),
            (
                r#"{"soft":"x","hard":"y"}"#,
                "hard: expected an integer, got a string",
            ),
        ] {
            assert_eq!(unread_reason::<Soft>(body.as_bytes()), reason, "{body}");
        }
    }

    fn filled<'de, D: Deserializer<'de>>(deserializer: D) -> Result<String, D::Error> {
        let text = String::deserialize(deserializer)?;
        if text.trim().is_empty() {
            note_missing();
            return Err(serde::de::Error::custom("blank"));
        }
        Ok(text)
    }

    #[derive(Deserialize)]
    struct Item(
        #[serde(deserialize_with = "filled")]
        #[allow(dead_code, reason = "only decoded")]
        String,
    );

    #[derive(Deserialize)]
    struct Inner {
        #[serde(rename = "type", deserialize_with = "filled")]
        _kind: String,
    }

    #[derive(Deserialize)]
    struct Person {
        #[serde(default, rename = "gender")]
        _gender: Option<Inner>,
        #[serde(default, rename = "documentType")]
        _documents: Vec<Item>,
    }

    /// Of a hidden field nothing is told but its name.
    #[test]
    fn a_hidden_field_is_told_as_itself() {
        for (body, reason) in [
            (
                r#"{"gender":{"type":5}}"#,
                "gender: expected an object, got a string",
            ),
            (
                r#"{"gender":{"type":" "}}"#,
                "gender: a value of the right type that could not be read",
            ),
            (r#"{"documentType":[" "]}"#, "documentType: missing"),
        ] {
            let got = unread_reason::<Person>(body.as_bytes());
            if body.contains(r#""type":" ""#) {
                assert!(got.starts_with("gender: "), "{got}");
                assert!(!got.contains("type:") && !got.contains("missing"), "{got}");
            } else {
                assert_eq!(got, reason, "{body}");
            }
        }
    }
}
