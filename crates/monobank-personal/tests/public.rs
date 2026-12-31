//! `PublicClient` against a mock server: what is sent, and the spec's examples decoded.

#![allow(
    clippy::unwrap_used,
    reason = "helpers outside #[test] functions: clippy.toml allows unwrap only inside them"
)]

use http::StatusCode;
use monobank_personal::{Currency, Error, PublicClient, RetryPolicy};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, Request, ResponseTemplate};

/// The example of `CurrencyInfo` in the spec (`v250818`), as one row.
const RATES_EXAMPLE: &str = r#"[{"currencyCodeA":840,"currencyCodeB":980,"date":1552392228,"rateSell":27,"rateBuy":27.2,"rateCross":27.1}]"#;

/// The example of `SyncInfo` in the spec (`v250818`).
const SYNC_EXAMPLE: &str = r#"{"serverKeyId":"2626ff34473bb66260b930af946fa9641a06bcd4","serverPubKey":"BNDZP+AGoRC+ER1plDSUCHOw2/aBNIocmD2gS/v34/b0iQ1HBo+oS3/f402e3OXA5uCxakSjuxGMP6X0XP9VIUk=","serverTimeMsec":1755509467397}"#;

fn client(server: &MockServer) -> PublicClient {
    PublicClient::builder()
        .base_url(server.uri())
        .retry(RetryPolicy::none())
        .build()
        .unwrap()
}

/// The one request the server got.
async fn only_request(server: &MockServer) -> Request {
    let mut requests = server.received_requests().await.unwrap();
    assert_eq!(requests.len(), 1);
    requests.pop().unwrap()
}

/// A public `GET`: no query, no body, no token, JSON accepted.
fn assert_public_get(request: &Request, wire_path: &str) {
    assert_eq!(request.method.as_str(), "GET");
    assert_eq!(request.url.path(), wire_path);
    assert_eq!(request.url.query(), None);
    assert!(request.body.is_empty());
    assert!(request.headers.get("x-token").is_none());
    assert_eq!(request.headers.get("accept").unwrap(), "application/json");
    assert!(
        request
            .headers
            .get("user-agent")
            .unwrap()
            .to_str()
            .unwrap()
            .starts_with("monobank-rs/")
    );
}

#[tokio::test]
async fn rates_sends_get_bank_currency_and_decodes_the_spec_example() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/bank/currency"))
        .respond_with(ResponseTemplate::new(200).set_body_string(RATES_EXAMPLE))
        .mount(&server)
        .await;

    let rates = client(&server).rates().await.unwrap();

    assert_public_get(&only_request(&server).await, "/bank/currency");
    assert_eq!(rates.len(), 1);
    let row = rates.pair(Currency::USD, Currency::UAH).unwrap();
    assert_eq!(row.date.unwrap().as_second(), 1_552_392_228);
    assert_eq!(row.rate_sell, Some(27.0));
    assert_eq!(row.rate_buy, Some(27.2));
    assert_eq!(row.rate_cross, Some(27.1));
}

#[tokio::test]
async fn server_key_sends_get_bank_sync_and_decodes_the_spec_example() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/bank/sync"))
        .respond_with(ResponseTemplate::new(200).set_body_string(SYNC_EXAMPLE))
        .mount(&server)
        .await;

    let key = client(&server).server_key().await.unwrap();

    assert_public_get(&only_request(&server).await, "/bank/sync");
    assert_eq!(
        key.key_id.as_str(),
        "2626ff34473bb66260b930af946fa9641a06bcd4"
    );
    assert_eq!(key.server_time.unwrap().as_millisecond(), 1_755_509_467_397);
    let point = key.public_key.to_sec1_bytes();
    assert_eq!(&point[..4], [0x04, 0xd0, 0xd9, 0x3f]);
}

#[tokio::test]
async fn an_invalid_bank_key_is_a_decode_error() {
    let server = MockServer::start().await;
    Mock::given(path("/bank/sync"))
        .respond_with(
            ResponseTemplate::new(200).set_body_string(
                r#"{"serverKeyId":"a","serverPubKey":"BAAAAA==","serverTimeMsec":1}"#,
            ),
        )
        .mount(&server)
        .await;
    let err = client(&server).server_key().await.unwrap_err();
    let Error::Decode(decode) = err else {
        panic!("{err:?}")
    };
    assert_eq!(decode.route(), "/bank/sync");
}

#[tokio::test]
async fn too_many_requests_is_an_api_error() {
    let server = MockServer::start().await;
    Mock::given(path("/bank/currency"))
        .respond_with(
            ResponseTemplate::new(429)
                .set_body_string(r#"{"errorDescription":"Too many requests"}"#),
        )
        .mount(&server)
        .await;
    let err = client(&server).rates().await.unwrap_err();
    let api = err.api_error().unwrap();
    assert!(api.is_rate_limited());
    assert_eq!(api.status(), StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(api.description(), Some("Too many requests"));
}

/// The 429 body of the corporate spec v261113 (`structs.DefaultError`) for the same
/// endpoint; its values are the schema's examples.
#[tokio::test]
async fn an_err_code_429_body_is_read_into_code_and_description() {
    let server = MockServer::start().await;
    Mock::given(path("/bank/currency"))
        .respond_with(
            ResponseTemplate::new(429)
                .set_body_string(r#"{"errCode":"DEFAULT_ERROR","errText":"Щось пішло не так"}"#),
        )
        .mount(&server)
        .await;
    let err = client(&server).rates().await.unwrap_err();
    let api = err.api_error().unwrap();
    assert!(api.is_rate_limited());
    assert_eq!(api.code(), Some("DEFAULT_ERROR"));
    assert_eq!(api.description(), Some("Щось пішло не так"));
}

/// The `SyncInfo` example of the corporate spec v261113 is invalid: its `serverPubKey`
/// is 65 bytes starting with `0x04`, but they are not a point of secp256k1, so the
/// SDK refuses it.
#[tokio::test]
async fn the_invalid_key_of_the_corporate_spec_example_is_a_decode_error() {
    let server = MockServer::start().await;
    Mock::given(path("/bank/sync"))
        .respond_with(ResponseTemplate::new(200).set_body_string(
            r#"{
                "serverKeyId": "6b1f0a8c0d9d3f0f3d4c4d3a9d1f1c0e2a3b4c5d",
                "serverPubKey": "BA0UGyIpMDc+RUxTWmFob3Z9hIuSmaCnrrW8w8rR2N/m7fT7AgkQFx4lLDM6QUhPVl1ka3J5gIeOlZyjqrG4v8Y=",
                "serverTimeMsec": 1554466347000
            }"#,
        ))
        .mount(&server)
        .await;
    let err = client(&server).server_key().await.unwrap_err();
    assert!(matches!(err, Error::Decode(_)), "{err:?}");
}

#[tokio::test]
async fn rates_are_retried_after_a_server_error() {
    let server = MockServer::start().await;
    Mock::given(path("/bank/currency"))
        .respond_with(ResponseTemplate::new(502))
        .up_to_n_times(1)
        .mount(&server)
        .await;
    Mock::given(path("/bank/currency"))
        .respond_with(ResponseTemplate::new(200).set_body_string(RATES_EXAMPLE))
        .mount(&server)
        .await;
    let client = PublicClient::builder()
        .base_url(server.uri())
        .retry(RetryPolicy::default().base_delay(std::time::Duration::from_millis(1)))
        .build()
        .unwrap();
    assert_eq!(client.rates().await.unwrap().len(), 1);
    assert_eq!(server.received_requests().await.unwrap().len(), 2);
}

#[test]
fn plain_http_to_another_host_is_refused() {
    let err = PublicClient::builder()
        .base_url("http://example.com")
        .build()
        .unwrap_err();
    assert!(matches!(err, Error::InsecureUrl(_)), "{err:?}");
    assert!(
        PublicClient::builder()
            .base_url("http://example.com")
            .allow_insecure_base_url(true)
            .build()
            .is_ok()
    );
}

#[test]
fn clients_can_be_shared() {
    fn check<T: Clone + Send + Sync + 'static>() {}
    check::<PublicClient>();
    check::<monobank_personal::jar::JarClient>();
    fn check_builder<T: Send + Sync + 'static>() {}
    check_builder::<monobank_personal::PublicClientBuilder>();
    check_builder::<monobank_personal::jar::JarClientBuilder>();
    // Making a client needs no runtime and does no I/O.
    let _ = PublicClient::new();
    let _ = PublicClient::default();
}

#[test]
fn futures_are_send() {
    fn check<T: Send>(_: &T) {}
    let client = PublicClient::new();
    check(&client.rates());
    check(&client.server_key());
    let jars = monobank_personal::jar::JarClient::new();
    let long = monobank_personal::jar::LongJarId::new("x");
    let short = monobank_personal::jar::ShortJarId::new("x");
    check(&jars.by_long_id(&long));
    check(&jars.by_short_id(&short));
}

#[test]
fn builder_debug_hides_credentials_and_queries() {
    let debug = format!(
        "{:?}",
        PublicClient::builder().base_url("https://user:secret@h.com/?token=abc")
    );
    assert!(debug.contains("https://h.com"), "{debug}");
    assert!(!debug.contains("secret") && !debug.contains("token") && !debug.contains("user"));
}
