//! Helpers shared by the mock-server tests.

#![allow(
    dead_code,
    reason = "each test file uses a different part of the helpers"
)]
#![allow(
    clippy::unwrap_used,
    reason = "helpers outside #[test] functions: clippy.toml allows unwrap only inside them"
)]

#[cfg(feature = "tokio")]
use monobank_acquiring::{Client, ClientBuilder, RetryPolicy};
use serde_json::Value;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, Request, ResponseTemplate};

pub(crate) const TOKEN: &str = "test-acquiring-token";

/// A mock server and a client of it that does not repeat requests.
#[cfg(feature = "tokio")]
pub(crate) async fn setup() -> (MockServer, Client) {
    setup_with(|builder| builder).await
}

/// As [`setup`], with more settings on the builder.
#[cfg(feature = "tokio")]
pub(crate) async fn setup_with(
    configure: impl FnOnce(ClientBuilder) -> ClientBuilder,
) -> (MockServer, Client) {
    let server = MockServer::start().await;
    let builder = Client::builder(TOKEN)
        .base_url(server.uri())
        .retry(RetryPolicy::none());
    let client = configure(builder).build().unwrap();
    (server, client)
}

/// Answers `verb route` with `status` and `body`.
pub(crate) async fn mount(server: &MockServer, verb: &str, route: &str, status: u16, body: &str) {
    Mock::given(method(verb))
        .and(path(route))
        .respond_with(
            ResponseTemplate::new(status)
                .set_body_raw(body.as_bytes().to_vec(), "application/json"),
        )
        .mount(server)
        .await;
}

/// The one request the server got; fails if it got another number.
pub(crate) async fn only_request(server: &MockServer) -> Request {
    let mut requests = server.received_requests().await.unwrap();
    assert_eq!(requests.len(), 1, "requests: {}", requests.len());
    requests.pop().unwrap()
}

/// Checks what every call sends: method, path, the token, JSON accepted.
pub(crate) fn assert_call(request: &Request, verb: &str, route: &str) {
    assert_eq!(request.method.as_str(), verb);
    assert_eq!(request.url.path(), route);
    assert_eq!(request.headers.get("x-token").unwrap(), TOKEN);
    assert_eq!(request.headers.get("accept").unwrap(), "application/json");
}

/// The query string as pairs, in order.
pub(crate) fn query(request: &Request) -> Vec<(String, String)> {
    request
        .url
        .query_pairs()
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect()
}

/// The JSON body.
pub(crate) fn body(request: &Request) -> Value {
    assert_eq!(
        request.headers.get("content-type").unwrap(),
        "application/json"
    );
    serde_json::from_slice(&request.body).unwrap()
}

/// Whether the server got no request at all.
pub(crate) async fn nothing_sent(server: &MockServer) -> bool {
    server.received_requests().await.unwrap().is_empty()
}

/// The model reads every field of `body` (a spec example): no key it skips, no enum
/// value kept as `Unknown`, nothing that does not fit. The report machinery's probe
/// decides, as it would for a live answer.
pub(crate) fn assert_reads_all<T: serde::de::DeserializeOwned>(body: &str) {
    let misread = monobank_core::report::__misread_by::<T>(body.as_bytes());
    assert!(misread.is_empty(), "{misread:?} in {body}");
}

/// [`assert_reads_all`] for each element of the array at `key` of `body`: the answer's
/// wrapper (`{"list": [...]}`) is the SDK's own and not public.
pub(crate) fn assert_reads_all_in<T: serde::de::DeserializeOwned>(body: &str, key: &str) {
    let value: Value = serde_json::from_str(body).unwrap();
    let items = value.get(key).and_then(Value::as_array).unwrap();
    assert!(!items.is_empty(), "no {key} in {body}");
    for item in items {
        assert_reads_all::<T>(&item.to_string());
    }
}
