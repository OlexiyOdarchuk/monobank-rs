//! The corp-api token endpoint's core, `TokenEndpoint::issue_at`, on any headers and
//! body: no panic; a token is issued only for a body that presents the configured
//! pair, and always for one that presents it plainly.

#![no_main]

use arbitrary::Arbitrary;
use http::{HeaderMap, HeaderName, HeaderValue};
use libfuzzer_sys::fuzz_target;
use monobank_business::Secret;
use monobank_business::webhook::{TokenCredentials, TokenEndpoint};

const LOGIN: &str = "synthetic-login";
const TOKEN_SECRET: &str = "synthetic-token-secret-of-32-bytes-or-more";

#[derive(Arbitrary, Debug)]
struct Input<'a> {
    headers: Vec<(&'a str, &'a [u8])>,
    body: &'a [u8],
    /// Send the right pair instead of `body`.
    plain: bool,
    now: i32,
}

fuzz_target!(|input: Input<'_>| {
    let endpoint = TokenEndpoint::new(TokenCredentials::new(LOGIN, Secret::new(TOKEN_SECRET)))
        .expect("a valid pair");
    let mut headers = HeaderMap::new();
    for (name, value) in input.headers.into_iter().take(16) {
        if let (Ok(name), Ok(value)) = (
            HeaderName::from_bytes(name.as_bytes()),
            HeaderValue::from_bytes(value),
        ) {
            headers.append(name, value);
        }
    }
    let Ok(now) = jiff::Timestamp::from_second(i64::from(input.now)) else {
        return;
    };
    let plain =
        serde_json::json!({ "client_id": LOGIN, "client_secret": TOKEN_SECRET }).to_string();
    let body = if input.plain {
        plain.as_bytes()
    } else {
        input.body
    };
    match endpoint.issue_at(&headers, body, now) {
        Ok(issued) => {
            let _ = format!("{issued:?}");
            let value: serde_json::Value =
                serde_json::from_slice(body).expect("a body that was taken is JSON");
            assert_eq!(value["client_id"], LOGIN, "a token for another login");
            assert_eq!(
                value["client_secret"], TOKEN_SECRET,
                "a token for another secret"
            );
        }
        Err(error) => {
            assert!(!input.plain, "the right pair was refused: {error:?}");
            let _ = (error.status(), error.body(), error.to_string());
        }
    }
});
