//! One UTF-8 byte order mark at the start of an answer is skipped, in a success and in an
//! error, in both clients and in `Call::finish`; an answer that is no JSON keeps its bytes.
//! Webhook bodies are signed byte for byte and are not touched: see the API crates.

#![cfg(all(feature = "blocking", feature = "tokio"))]
#![allow(
    clippy::unwrap_used,
    reason = "helpers outside #[test] functions: clippy.toml allows unwrap only inside them"
)]

use monobank_core::{
    Answer, ApiRequest, Call, Error, Headers, NoAuth, Result, RetryClass, RetryPolicy, StatusCode,
    Transport, blocking,
};
use serde_json::{Value, json};
use wiremock::matchers::any;
use wiremock::{Mock, MockServer, ResponseTemplate};

const BOM: &str = "\u{feff}";

/// The answer read by the async client, the blocking one and `Call::finish`.
async fn all<T: Send + 'static>(
    call: impl Fn() -> Call<T>,
    status: u16,
    body: &str,
) -> [Result<T>; 3] {
    let bank = MockServer::start().await;
    Mock::given(any())
        .respond_with(ResponseTemplate::new(status).set_body_bytes(body.as_bytes()))
        .mount(&bank)
        .await;
    let first = Transport::builder("https://api.monobank.ua")
        .base_url(bank.uri())
        .retry(RetryPolicy::none())
        .build()
        .unwrap()
        .execute_call(call(), &NoAuth)
        .await;
    let client = blocking::Transport::builder("https://api.monobank.ua")
        .base_url(bank.uri())
        .retry(RetryPolicy::none())
        .build()
        .unwrap();
    let again = call();
    let second = tokio::task::spawn_blocking(move || client.execute_call(again, &NoAuth))
        .await
        .unwrap();
    let headers = Headers::new();
    let answer = Answer::new(
        StatusCode::from_u16(status).unwrap(),
        &headers,
        body.as_bytes(),
    );
    [first, second, call().finish(&answer, None)]
}

fn read() -> Call<Value> {
    Call::json(ApiRequest::get("/x"))
}

#[tokio::test]
async fn one_mark_before_a_success_is_skipped() {
    for (body, expected) in [
        (format!("{BOM}{{\"a\":1}}"), json!({"a": 1})),
        (format!("{BOM} \n[1] "), json!([1])),
        // No body but the mark: as an empty one.
        (BOM.to_owned(), Value::Null),
        // Inside a text it is a character like any other.
        (format!("{BOM}\"{BOM}\""), json!(BOM)),
    ] {
        for answer in all(read, 200, &body).await {
            assert_eq!(answer.unwrap(), expected, "{body:?}");
        }
    }
}

#[tokio::test]
async fn a_second_mark_or_one_later_is_not_json() {
    for body in [format!("{BOM}{BOM}{{}}"), format!(" {BOM}{{}}")] {
        for answer in all(read, 200, &body).await {
            assert!(matches!(answer, Err(Error::Decode(_))), "{answer:?}");
        }
    }
}

#[tokio::test]
async fn an_error_after_a_mark_keeps_its_message() {
    let body = format!(r#"{BOM}{{"errCode":"FORBIDDEN","errText":"no access"}}"#);
    // 200: a refusal that some APIs send with a success, to a call that expects no data.
    for status in [403, 200] {
        for answer in all(|| Call::empty(ApiRequest::get("/x")), status, &body).await {
            let Err(Error::Api(error)) = answer else {
                panic!("{answer:?}")
            };
            assert_eq!(error.code(), Some("FORBIDDEN"));
            assert_eq!(error.description(), Some("no access"));
            assert!(!error.is_edge_block(), "{error:?}");
        }
    }
    // A mark alone is a blank body, not a page of the bank's edge.
    for answer in all(read, 403, BOM).await {
        let Err(Error::Api(error)) = answer else {
            panic!("{answer:?}")
        };
        assert!(!error.is_edge_block(), "{error:?}");
    }
}

#[tokio::test]
async fn a_file_keeps_its_bytes() {
    let body = format!("{BOM}name;amount");
    for answer in all(|| Call::bytes(ApiRequest::get("/x")), 200, &body).await {
        assert_eq!(answer.unwrap(), body.as_bytes());
    }
}

#[test]
fn a_repeated_404_after_a_mark_is_the_banks() {
    let headers = Headers::new();
    for body in [BOM.to_owned(), format!("{BOM}{{}}")] {
        let request = ApiRequest::delete("/x")
            .retry(RetryClass::Safe)
            .gone_if_repeated();
        let answer = Answer::new(StatusCode::NOT_FOUND, &headers, body.as_bytes());
        Call::empty(request).finish_repeated(&answer, None).unwrap();
    }
}
