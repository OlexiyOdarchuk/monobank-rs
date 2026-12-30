//! Helpers shared by the mock-server tests. The mock server speaks plain HTTP, so the
//! async client has no certificate: `configure_reqwest_0_13` (feature `reqwest-0_13`,
//! which its tests need: run them with `--all-features`) lets it be built without one;
//! tests/identity.rs checks the certificate over real TLS.

#![allow(
    dead_code,
    reason = "each test file uses a different part of the helpers"
)]
#![allow(
    clippy::unwrap_used,
    reason = "helpers outside #[test] functions: clippy.toml allows unwrap only inside them"
)]

#[cfg(feature = "reqwest-0_13")]
use monobank_openbanking::{Client, ClientBuilder, Environment, RetryPolicy};
use serde_json::Value;
use wiremock::{Mock, MockServer, Request, ResponseTemplate};

/// A mock server and a client of it that does not repeat requests.
#[cfg(feature = "reqwest-0_13")]
pub(crate) async fn setup() -> (MockServer, Client) {
    setup_with(|builder| builder.retry(RetryPolicy::none())).await
}

/// As [`setup`], with other settings on the builder (the default retries unless
/// `configure` changes them).
#[cfg(feature = "reqwest-0_13")]
pub(crate) async fn setup_with(
    configure: impl FnOnce(ClientBuilder) -> ClientBuilder,
) -> (MockServer, Client) {
    let server = MockServer::start().await;
    // No certificate: the adjustment of the HTTP client stands in for one.
    let builder = Client::builder(Environment::Stage)
        .configure_reqwest_0_13(|http| http)
        .base_url(server.uri());
    (server, configure(builder).build().unwrap())
}

/// Answers `method route` with `status`, a JSON `body` (none if empty) and `headers`.
pub(crate) async fn mount(
    server: &MockServer,
    method: &str,
    route: &str,
    status: u16,
    body: &str,
    headers: &[(&str, &str)],
) {
    let mut response = ResponseTemplate::new(status);
    if !body.is_empty() {
        response = response.set_body_raw(body.as_bytes().to_vec(), "application/json");
    }
    for (name, value) in headers {
        response = response.insert_header(*name, *value);
    }
    Mock::given(wiremock::matchers::method(method))
        .and(wiremock::matchers::path(route))
        .respond_with(response)
        .mount(server)
        .await;
}

/// The one request the server got; fails if it got another number.
pub(crate) async fn only_request(server: &MockServer) -> Request {
    let mut requests = server.received_requests().await.unwrap();
    assert_eq!(requests.len(), 1, "requests: {}", requests.len());
    requests.pop().unwrap()
}

/// Every request the server got.
pub(crate) async fn requests(server: &MockServer) -> Vec<Request> {
    server.received_requests().await.unwrap()
}

/// Whether the server got no request at all.
pub(crate) async fn nothing_sent(server: &MockServer) -> bool {
    server.received_requests().await.unwrap().is_empty()
}

/// A header as text.
pub(crate) fn header<'a>(request: &'a Request, name: &str) -> Option<&'a str> {
    request.headers.get(name).map(|v| v.to_str().unwrap())
}

/// Checks what every call sends: the method, the path, the query, an `X-Request-ID`
/// that is a UUID, JSON accepted. Returns the body as JSON (`Null` if there is none).
pub(crate) fn assert_call(
    request: &Request,
    method: &str,
    path: &str,
    query: Option<&str>,
) -> Value {
    assert_eq!(request.method.as_str(), method);
    assert_eq!(request.url.path(), path);
    assert_eq!(request.url.query(), query);
    let id = header(request, "x-request-id").unwrap();
    assert!(is_uuid(id), "{id}");
    assert_eq!(header(request, "accept"), Some("application/json"));
    if request.body.is_empty() {
        assert_eq!(header(request, "content-type"), None);
        Value::Null
    } else {
        assert_eq!(header(request, "content-type"), Some("application/json"));
        serde_json::from_slice(&request.body).unwrap()
    }
}

/// `8-4-4-4-12` hexadecimal digits.
pub(crate) fn is_uuid(text: &str) -> bool {
    text.len() == 36
        && text.bytes().enumerate().all(|(i, b)| match i {
            8 | 13 | 18 | 23 => b == b'-',
            _ => b.is_ascii_hexdigit(),
        })
}

/// The headers of the customer, the TPP and the consent that only some calls send.
const OPTIONAL_HEADERS: [&str; 8] = [
    "psu-id",
    "psu-id-type",
    "psu-corporate-id",
    "psu-corporate-id-type",
    "psu-ip-address",
    "tpp-redirect-uri",
    "tpp-sca-approach-preference",
    "consent-id",
];

/// Of the headers only some calls send, `request` carries exactly `expected`
/// (lowercase names): the others are absent.
pub(crate) fn assert_only_headers(request: &Request, expected: &[&str]) {
    for name in expected {
        assert!(
            OPTIONAL_HEADERS.contains(name),
            "not an optional header: {name}"
        );
    }
    let present: Vec<&str> = OPTIONAL_HEADERS
        .into_iter()
        .filter(|name| request.headers.contains_key(*name))
        .collect();
    let mut expected = expected.to_vec();
    expected.sort_unstable_by_key(|name| OPTIONAL_HEADERS.iter().position(|n| n == name));
    assert_eq!(present, expected);
}

/// None of the headers only some calls send.
pub(crate) fn assert_no_psu(request: &Request) {
    assert_only_headers(request, &[]);
}
