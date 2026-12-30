//! The relay's parsers of what a client sends: `Filter::from_json`, the bodies of
//! `POST`/`PATCH /relay/v1/keys` and of the target requests, the query of
//! `GET /relay/v1/events/next` and its cursor.
//!
//! - No panic.
//! - The text of a refusal holds no character that the bank-error text escapes
//!   (`monobank_core::is_hidden_char`: controls, line separators, invisible and direction
//!   marks), so a field name from the request cannot break or rewrite the line it is
//!   logged or shown on (#288, #368).
//! - The pull query's errors come in a fixed order, whatever the order of the pairs: a
//!   pair that cannot be decoded, then `after`, then `wait`.
//! - A cursor writes back exactly the text it was read from.

#![no_main]

use libfuzzer_sys::fuzz_target;
use monobank_personal::__fuzz::{relay_bodies, relay_cursor, relay_pull_query};
use monobank_personal::webhook::relay::Filter;

fn plain(text: &str) {
    assert!(
        !text.contains(monobank_core::is_hidden_char),
        "a refusal breaks the line: {text:?}"
    );
}

#[derive(Debug, PartialEq, Eq)]
enum Outcome {
    Taken(Option<String>, u64),
    Undecodable,
    BadAfter,
    BadWait,
}

fn pull(query: &str) -> Outcome {
    match relay_pull_query(Some(query)) {
        Ok((after, wait)) => {
            assert!(wait <= 25, "wait {wait}");
            if let Some(cursor) = &after {
                assert_eq!(
                    relay_cursor(cursor).as_ref(),
                    Some(cursor),
                    "the cursor changed"
                );
            }
            Outcome::Taken(after, wait)
        }
        Err(text) => {
            plain(&text);
            if text.contains("malformed escape") {
                Outcome::Undecodable
            } else if text.contains("\"after\"") {
                Outcome::BadAfter
            } else if text.contains("\"wait\"") {
                Outcome::BadWait
            } else {
                panic!("a refusal of no known kind: {text:?}")
            }
        }
    }
}

fn check_pull(query: &str) {
    let outcome = pull(query);
    let reversed: Vec<&str> = query.split('&').rev().collect();
    assert_eq!(
        pull(&reversed.join("&")),
        outcome,
        "the order of the pairs counted"
    );
    if outcome != Outcome::Undecodable {
        assert_eq!(
            pull(&format!("{query}&%zz")),
            Outcome::Undecodable,
            "decoding is first"
        );
    }
    match outcome {
        Outcome::Taken(..) => {
            assert_eq!(pull(&format!("{query}&wait=26")), Outcome::BadWait);
            assert_eq!(pull(&format!("{query}&wait=26&after=x")), Outcome::BadAfter);
        }
        Outcome::BadWait => {
            assert_eq!(
                pull(&format!("{query}&after=x")),
                Outcome::BadAfter,
                "after is before wait"
            );
        }
        Outcome::BadAfter => {
            assert_eq!(
                pull(&format!("{query}&wait=26")),
                Outcome::BadAfter,
                "after is before wait"
            );
        }
        Outcome::Undecodable => {}
    }
}

fuzz_target!(|body: &[u8]| {
    match Filter::from_json(body) {
        Ok(filter) => {
            let _ = format!("{filter:?}");
        }
        Err(error) => plain(&error.to_string()),
    }
    for refused in relay_bodies(body).into_iter().flatten() {
        plain(&refused);
    }
    if let Ok(text) = std::str::from_utf8(body) {
        if let Some(cursor) = relay_cursor(text) {
            assert_eq!(cursor, text, "a cursor is read from one spelling only");
        }
        check_pull(text);
    }
    assert_eq!(relay_pull_query(None), Ok((None, 0)));
});
