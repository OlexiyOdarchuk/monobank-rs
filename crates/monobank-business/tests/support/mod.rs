//! Helpers shared by the mock-server tests.

#![allow(
    dead_code,
    reason = "each test file uses a different part of the helpers"
)]
#![allow(
    clippy::unwrap_used,
    reason = "helpers outside #[test] functions: clippy.toml allows unwrap only inside them"
)]

use monobank_business::{Client, ClientBuilder, RetryPolicy};
use serde_json::Value;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, Request, ResponseTemplate};

pub(crate) const TOKEN: &str = "test-business-token";

/// A mock server and a client of it that does not repeat requests.
pub(crate) async fn setup() -> (MockServer, Client) {
    setup_with(|builder| builder).await
}

/// As [`setup`], with more settings on the builder.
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

/// Answers `verb route` with `status` and no body.
pub(crate) async fn mount_empty(server: &MockServer, verb: &str, route: &str, status: u16) {
    Mock::given(method(verb))
        .and(path(route))
        .respond_with(ResponseTemplate::new(status))
        .mount(server)
        .await;
}

/// Every request the server got.
pub(crate) async fn requests(server: &MockServer) -> Vec<Request> {
    server.received_requests().await.unwrap()
}

/// The one request the server got; fails if it got another number.
pub(crate) async fn only_request(server: &MockServer) -> Request {
    let mut requests = requests(server).await;
    assert_eq!(requests.len(), 1, "requests: {}", requests.len());
    requests.pop().unwrap()
}

/// Checks what every call without a key sends: method, path, the token, JSON
/// accepted, and no `Idempotency-Key`.
pub(crate) fn assert_call(request: &Request, verb: &str, route: &str) {
    assert_common(request, verb, route);
    assert_eq!(idempotency_key(request), None, "{verb} {route}");
}

/// As [`assert_call`], for the three calls that send `Idempotency-Key: key`.
pub(crate) fn assert_keyed_call(request: &Request, verb: &str, route: &str, key: &str) {
    assert_common(request, verb, route);
    assert_eq!(
        idempotency_key(request).as_deref(),
        Some(key),
        "{verb} {route}"
    );
}

fn assert_common(request: &Request, verb: &str, route: &str) {
    assert_eq!(request.method.as_str(), verb);
    assert_eq!(request.url.path(), route);
    assert_eq!(request.headers.get("x-token").unwrap(), TOKEN);
    assert_eq!(request.headers.get("accept").unwrap(), "application/json");
}

/// The `Idempotency-Key` header, if any.
pub(crate) fn idempotency_key(request: &Request) -> Option<String> {
    request
        .headers
        .get("idempotency-key")
        .map(|v| v.to_str().unwrap().to_owned())
}

/// The query string as pairs, in order.
pub(crate) fn query(request: &Request) -> Vec<(String, String)> {
    request
        .url
        .query_pairs()
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect()
}

/// `pairs` as owned strings, to compare with [`query`].
pub(crate) fn pairs(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
    pairs
        .iter()
        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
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
    requests(server).await.is_empty()
}
