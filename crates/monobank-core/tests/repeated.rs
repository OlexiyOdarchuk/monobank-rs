//! `Call::finish_repeated` says of an answer to a repeat what both clients say.

#![cfg(all(feature = "blocking", feature = "tokio"))]
#![allow(
    clippy::unwrap_used,
    reason = "helpers outside #[test] functions: clippy.toml allows unwrap only inside them"
)]

use std::time::Duration;

use monobank_core::{
    Answer, ApiRequest, Call, Headers, IdempotencyKey, NoAuth, Result, RetryClass, RetryPolicy,
    StatusCode, Transport, blocking,
};
use wiremock::matchers::any;
use wiremock::{Mock, MockServer, ResponseTemplate};

const NOTE: &str = "read the list before you try again";

fn requests() -> [(&'static str, ApiRequest); 4] {
    let key = || IdempotencyKey::from_random_bytes([7; 16]);
    [
        (
            "one object",
            ApiRequest::delete("/x")
                .retry(RetryClass::Safe)
                .changes_state(None)
                .gone_if_repeated(),
        ),
        (
            "a list",
            ApiRequest::delete("/x")
                .retry(RetryClass::Safe)
                .changes_state(None)
                .unknown_if_repeated(NOTE),
        ),
        ("a key", ApiRequest::post("/x").idempotency_key(key())),
        ("a read", ApiRequest::get("/x")),
    ]
}

/// What a caller sees: the text and whether the action may have been done.
fn seen(result: Result<()>) -> std::result::Result<(), (String, bool)> {
    result.map_err(|error| (error.to_string(), error.may_have_been_done()))
}

fn finish_repeated(request: ApiRequest, status: u16, body: &str) -> Result<()> {
    let headers = Headers::new();
    let status = StatusCode::from_u16(status).unwrap();
    Call::empty(request).finish_repeated(&Answer::new(status, &headers, body.as_bytes()), None)
}

#[tokio::test]
async fn an_answer_to_a_repeat_reads_as_in_the_clients() {
    let answers = [
        (404, ""),
        (404, " \r\n"),
        (404, r#"{"errorDescription":"not found"}"#),
        (404, r#"{"errorDescription":"#),
        (404, "\u{feff}{\"errorDescription\":\"not found\"}"),
        (404, "\u{feff}"),
        (404, "null"),
        (404, "<html>gateway</html>"),
        (400, r#"{"errorDescription":"bad"}"#),
        (403, ""),
        (408, ""),
        (429, ""),
        (302, ""),
        (500, ""),
        (200, ""),
        (200, r#"{"errorDescription":"no"}"#),
        (200, "<html>"),
    ];
    let policy = RetryPolicy::default()
        .max_attempts(2)
        .base_delay(Duration::from_millis(1));
    for (name, request) in requests() {
        for (status, body) in answers {
            // The first attempt may have done the work, the second gets the answer.
            let bank = MockServer::start().await;
            answers_then(&bank, status, body).await;
            let client = Transport::builder("https://api.monobank.ua")
                .base_url(bank.uri())
                .retry(policy)
                .build()
                .unwrap();
            let on_async = client
                .execute_call(Call::empty(request.clone()), &NoAuth)
                .await;
            assert_eq!(bank.received_requests().await.unwrap().len(), 2);
            answers_then(&bank, status, body).await;
            let client = blocking::Transport::builder("https://api.monobank.ua")
                .base_url(bank.uri())
                .retry(policy)
                .build()
                .unwrap();
            let again = request.clone();
            let on_blocking = tokio::task::spawn_blocking(move || {
                client.execute_call(Call::empty(again), &NoAuth)
            })
            .await
            .unwrap();
            let pure = seen(finish_repeated(request.clone(), status, body));
            let case = format!("{name}: {status} {body}");
            assert_eq!(pure, seen(on_async), "async, {case}");
            assert_eq!(pure, seen(on_blocking), "blocking, {case}");
        }
    }
}

/// A 503, then `status` with `body`.
async fn answers_then(bank: &MockServer, status: u16, body: &str) {
    bank.reset().await;
    Mock::given(any())
        .respond_with(ResponseTemplate::new(503))
        .up_to_n_times(1)
        .mount(bank)
        .await;
    Mock::given(any())
        .respond_with(ResponseTemplate::new(status).set_body_string(body))
        .mount(bank)
        .await;
}

/// The rule itself (ARCHITECTURE.md, "Failure behaviour"), not only that the three agree.
#[test]
fn a_404_after_a_repeat_means_that_the_object_is_gone() {
    let [(_, one), (_, list), (_, keyed), _] = requests();
    for body in ["", "{}", "\u{feff}{\"errText\":\"not found\"}"] {
        finish_repeated(one.clone(), 404, body).unwrap();
        let error = finish_repeated(list.clone(), 404, body).unwrap_err();
        assert!(error.to_string().ends_with(NOTE), "{error}");
        assert!(error.may_have_been_done());
        // The first answer says it as it is.
        let headers = Headers::new();
        let answer = Answer::new(StatusCode::NOT_FOUND, &headers, body.as_bytes());
        let error = Call::empty(one.clone()).finish(&answer, None).unwrap_err();
        assert!(!error.may_have_been_done(), "{error}");
    }
    for (request, status, body) in [(one, 404, "<html>"), (keyed, 400, "")] {
        let error = finish_repeated(request, status, body).unwrap_err();
        assert!(error.may_have_been_done(), "{error}");
    }
}
