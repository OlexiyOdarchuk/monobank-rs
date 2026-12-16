//! Helpers shared by the mock-server tests.

#![allow(
    dead_code,
    reason = "each test file uses a different part of the helpers"
)]
#![allow(
    clippy::unwrap_used,
    reason = "helpers outside #[test] functions: clippy.toml allows unwrap only inside them"
)]

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use hmac::{Hmac, KeyInit as _, Mac as _};
use monobank_installment::{Client, ClientBuilder, RetryPolicy};
use serde_json::Value;
use sha2::Sha256;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, Request, ResponseTemplate};

/// The sandbox store of the docs.
pub(crate) const STORE_ID: &str = "test_store_with_confirm";
pub(crate) const SECRET: &str = "secret_98765432--123-123";

/// A mock server and a client of it that does not repeat requests.
pub(crate) async fn setup() -> (MockServer, Client) {
    setup_with(|builder| builder).await
}

/// As [`setup`], with more settings on the builder.
pub(crate) async fn setup_with(
    configure: impl FnOnce(ClientBuilder) -> ClientBuilder,
) -> (MockServer, Client) {
    let server = MockServer::start().await;
    let builder = Client::builder(STORE_ID, SECRET)
        .base_url(server.uri())
        .retry(RetryPolicy::none());
    let client = configure(builder).build().unwrap();
    (server, client)
}

/// Answers `POST route` with `status` and a JSON `body`.
pub(crate) async fn mount(server: &MockServer, route: &str, status: u16, body: &str) {
    Mock::given(method("POST"))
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

/// `base64(HMAC-SHA256(secret, body))`, computed here and not by the SDK.
pub(crate) fn hmac_of(body: &[u8]) -> String {
    let mut mac = Hmac::<Sha256>::new_from_slice(SECRET.as_bytes()).unwrap();
    mac.update(body);
    STANDARD.encode(mac.finalize().into_bytes())
}

/// Checks what every call sends: `POST`, the path, no query, the store and the
/// signature of the exact body received, JSON in and out. Returns the body.
pub(crate) fn assert_call(request: &Request, route: &str) -> Value {
    assert_eq!(request.method.as_str(), "POST");
    assert_eq!(request.url.path(), route);
    assert_eq!(request.url.query(), None);
    assert_eq!(request.headers.get("store-id").unwrap(), STORE_ID);
    assert_eq!(
        request.headers.get("signature").unwrap(),
        hmac_of(&request.body).as_str()
    );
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
