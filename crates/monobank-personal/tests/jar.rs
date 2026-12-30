//! `JarClient` against mock servers. The endpoints have no spec: the bodies are answers
//! observed on 2026-12-16, with the names and URLs replaced.

#![allow(
    clippy::unwrap_used,
    reason = "helpers outside #[test] functions: clippy.toml allows unwrap only inside them"
)]

use http::StatusCode;
use monobank_personal::jar::{JarClient, JarStatus, LongJarId, ShortJarId};
use monobank_personal::{Currency, Error, Money, RateLimitContext, RateLimiter, RetryPolicy};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, Request, ResponseTemplate};

/// `GET /bank/jar/{longJarId}`.
const JAR: &str = r#"{"amount":50,"goal":10000000,"ownerIcon":"https://ava-img.monobank.com.ua/test.jpg","title":"Підтримка розробника","ownerName":"Тарас Ш.","currency":980,"description":"На гарний настрій.","jarId":"5BZHrPrJwr","blago":false,"closed":false}"#;

/// `POST send.monobank.ua/api/handler`, without the fields the SDK does not read but
/// for a few, to show they are ignored.
const PAGE: &str = r#"{"clientType":"jar","name":"Тепловізійний приціл","avatar":"https://jar-img.monobank.com.ua/test.jpg","currency":"980","description":"Усім привіт","jarGoal":11000000,"jarAmount":8300328,"extJarId":"2S9ehWkVCcYY4SdcXQw3HDHzpsCUq81d","ownerName":"Леся У.","jarStatus":"CLOSED","jarType":"jar","isTrusted":false,"caption":"","config":{"minAmount":1000,"maxAmount":2999900},"rate":{"usd":{"buy":45.25,"sale":45.6496}}}"#;

/// Two mock servers, one per host, and a client that talks to them.
async fn setup() -> (MockServer, MockServer, JarClient) {
    let api = MockServer::start().await;
    let send = MockServer::start().await;
    let client = JarClient::builder()
        .base_url(api.uri())
        .send_base_url(send.uri())
        .retry(RetryPolicy::none())
        .build()
        .unwrap();
    (api, send, client)
}

async fn only_request(server: &MockServer) -> Request {
    let mut requests = server.received_requests().await.unwrap();
    assert_eq!(requests.len(), 1);
    requests.pop().unwrap()
}

#[tokio::test]
async fn by_long_id_sends_get_and_decodes_the_answer() {
    let (api, send, client) = setup().await;
    Mock::given(method("GET"))
        .and(path("/bank/jar/2zQL6sqnKgTYi7e69271YYWKTXTfMK8g"))
        .respond_with(ResponseTemplate::new(200).set_body_string(JAR))
        .mount(&api)
        .await;

    let id = LongJarId::new("2zQL6sqnKgTYi7e69271YYWKTXTfMK8g");
    let jar = client.by_long_id(&id).await.unwrap();

    let request = only_request(&api).await;
    assert_eq!(request.method.as_str(), "GET");
    assert_eq!(request.url.query(), None);
    assert!(request.body.is_empty());
    assert!(request.headers.get("x-token").is_none());
    assert_eq!(request.headers.get("accept").unwrap(), "application/json");
    assert!(send.received_requests().await.unwrap().is_empty());

    assert_eq!(jar.jar_id, ShortJarId::new("5BZHrPrJwr"));
    assert_eq!(jar.title, "Підтримка розробника");
    assert_eq!(jar.description.as_deref(), Some("На гарний настрій."));
    assert_eq!(jar.owner_name, "Тарас Ш.");
    assert_eq!(jar.amount(), Some(Money::new(50, Currency::UAH)));
    assert_eq!(jar.goal(), Some(Money::new(10_000_000, Currency::UAH)));
    assert_eq!(jar.closed, Some(false));

    let debug = format!("{jar:?}");
    assert!(
        !debug.contains("Тарас") && !debug.contains("ava-img"),
        "{debug}"
    );
    // Since #323 the title is hidden too: it is the owner's own text.
    assert!(!debug.contains("Підтримка розробника"), "{debug}");
    assert!(debug.contains("5BZHrPrJwr"), "{debug}");
}

/// `build` makes a transport for each host: both must name the application.
#[tokio::test]
async fn the_application_name_goes_to_both_hosts() {
    let (api, send, _) = setup().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(200).set_body_string(JAR))
        .mount(&api)
        .await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200).set_body_string(PAGE))
        .mount(&send)
        .await;
    let client = JarClient::builder()
        .base_url(api.uri())
        .send_base_url(send.uri())
        .user_agent("myshop/2.1")
        .build()
        .unwrap();
    client.by_long_id(&LongJarId::new("long")).await.unwrap();
    client.by_short_id(&ShortJarId::new("short")).await.unwrap();

    let expected = format!("myshop/2.1 {}", monobank_core::USER_AGENT);
    for server in [&api, &send] {
        let request = only_request(server).await;
        assert_eq!(request.headers["user-agent"], expected.as_str());
    }
}

#[tokio::test]
async fn by_long_id_encodes_the_id_as_one_segment() {
    let (api, _send, client) = setup().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(200).set_body_string(JAR))
        .mount(&api)
        .await;
    client.by_long_id(&LongJarId::new("a/b?c")).await.unwrap();
    assert_eq!(only_request(&api).await.url.path(), "/bank/jar/a%2Fb%3Fc");

    let err = client.by_long_id(&LongJarId::new("")).await.unwrap_err();
    assert!(matches!(err, Error::InvalidRequest(_)), "{err:?}");
    assert_eq!(api.received_requests().await.unwrap().len(), 1);
}

#[tokio::test]
async fn an_unknown_long_id_is_an_api_error() {
    let (api, _send, client) = setup().await;
    Mock::given(path("/bank/jar/unknown"))
        .respond_with(
            ResponseTemplate::new(400)
                .set_body_string(r#"{"errCode":"DEFAULT_ERROR","errText":"invalid alias"}"#),
        )
        .mount(&api)
        .await;
    let err = client
        .by_long_id(&LongJarId::new("unknown"))
        .await
        .unwrap_err();
    let api_error = err.api_error().unwrap();
    assert_eq!(api_error.status(), StatusCode::BAD_REQUEST);
    assert_eq!(api_error.code(), Some("DEFAULT_ERROR"));
    assert_eq!(api_error.description(), Some("invalid alias"));
    assert_eq!(api_error.route(), "/bank/jar/{longJarId}");
}

#[tokio::test]
async fn by_short_id_sends_post_with_the_page_body_and_decodes_the_answer() {
    let (api, send, client) = setup().await;
    Mock::given(method("POST"))
        .and(path("/api/handler"))
        .respond_with(ResponseTemplate::new(200).set_body_string(PAGE))
        .mount(&send)
        .await;

    let page = client
        .by_short_id(&ShortJarId::new("3zs3UByNna"))
        .await
        .unwrap();

    let request = only_request(&send).await;
    assert_eq!(request.method.as_str(), "POST");
    assert_eq!(request.url.query(), None);
    assert_eq!(
        request.headers.get("content-type").unwrap(),
        "application/json"
    );
    assert!(request.headers.get("x-token").is_none());
    let body: serde_json::Value = serde_json::from_slice(&request.body).unwrap();
    assert_eq!(
        body,
        serde_json::json!({"c": "hello", "clientId": "3zs3UByNna", "Pc": "random"})
    );
    assert!(api.received_requests().await.unwrap().is_empty());

    assert_eq!(page.name, "Тепловізійний приціл");
    assert_eq!(
        page.long_jar_id,
        Some(LongJarId::new("2S9ehWkVCcYY4SdcXQw3HDHzpsCUq81d"))
    );
    assert_eq!(page.jar_status, Some(JarStatus::Closed));
    assert_eq!(page.currency, Some(Currency::UAH));
    assert_eq!(page.amount(), Some(Money::new(8_300_328, Currency::UAH)));
    assert_eq!(page.goal(), Some(Money::new(11_000_000, Currency::UAH)));
    assert_eq!(page.owner_name.as_deref(), Some("Леся У."));
    assert!(!page.is_trusted);
    assert!(!format!("{page:?}").contains("Леся"));

    // It writes back what it read.
    let again: monobank_personal::jar::JarPage =
        serde_json::from_str(&serde_json::to_string(&page).unwrap()).unwrap();
    assert_eq!(again, page);
}

#[tokio::test]
async fn an_error_with_status_200_is_an_api_error() {
    let (_api, send, client) = setup().await;
    Mock::given(path("/api/handler"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_string(r#"{"errCode":"NOT_FOUND","errText":"jar not found"}"#),
        )
        .mount(&send)
        .await;
    let err = client
        .by_short_id(&ShortJarId::new("nope"))
        .await
        .unwrap_err();
    let api_error = err.api_error().unwrap();
    assert_eq!(api_error.status(), StatusCode::OK);
    assert_eq!(api_error.code(), Some("NOT_FOUND"));
    assert_eq!(api_error.description(), Some("jar not found"));
    assert_eq!(api_error.route(), "/api/handler");
    assert_eq!(api_error.method().as_str(), "POST");
}

#[tokio::test]
async fn by_short_id_errors() {
    let (_api, send, client) = setup().await;
    Mock::given(path("/api/handler"))
        .respond_with(
            ResponseTemplate::new(429)
                .set_body_string(r#"{"errCode":"TMR","errText":"Too many requests"}"#),
        )
        .mount(&send)
        .await;
    let err = client.by_short_id(&ShortJarId::new("a")).await.unwrap_err();
    assert!(err.api_error().unwrap().is_rate_limited());

    // Nothing is sent for an empty id.
    let err = client.by_short_id(&ShortJarId::new("")).await.unwrap_err();
    assert!(matches!(err, Error::InvalidRequest(_)), "{err:?}");
    assert_eq!(send.received_requests().await.unwrap().len(), 1);
}

#[tokio::test]
async fn an_answer_of_another_shape_is_a_decode_error() {
    let (_api, send, client) = setup().await;
    Mock::given(path("/api/handler"))
        .respond_with(ResponseTemplate::new(200).set_body_string(r#""many""#))
        .mount(&send)
        .await;
    let err = client.by_short_id(&ShortJarId::new("a")).await.unwrap_err();
    let Error::Decode(decode) = err else {
        panic!("{err:?}")
    };
    assert_eq!(decode.route(), "/api/handler");
    assert_eq!(decode.method().as_str(), "POST");
}

#[tokio::test]
async fn by_short_id_is_retried_although_a_post() {
    let send = MockServer::start().await;
    Mock::given(path("/api/handler"))
        .respond_with(ResponseTemplate::new(503))
        .up_to_n_times(1)
        .mount(&send)
        .await;
    Mock::given(path("/api/handler"))
        .respond_with(ResponseTemplate::new(200).set_body_string(PAGE))
        .mount(&send)
        .await;
    let client = JarClient::builder()
        .send_base_url(send.uri())
        .retry(RetryPolicy::default().base_delay(std::time::Duration::from_millis(1)))
        .build()
        .unwrap();
    client.by_short_id(&ShortJarId::new("a")).await.unwrap();
    assert_eq!(send.received_requests().await.unwrap().len(), 2);
}

#[test]
fn builder_checks_both_urls() {
    let err = JarClient::builder()
        .send_base_url("http://example.com")
        .build()
        .unwrap_err();
    assert!(matches!(err, Error::InsecureUrl(_)), "{err:?}");
    let err = JarClient::builder()
        .send_base_url("not a url")
        .build()
        .unwrap_err();
    assert!(matches!(err, Error::InvalidRequest(_)), "{err:?}");
    let err = JarClient::builder()
        .base_url("http://example.com")
        .build()
        .unwrap_err();
    assert!(matches!(err, Error::InsecureUrl(_)), "{err:?}");
    assert!(
        JarClient::builder()
            .base_url("http://example.com")
            .send_base_url("http://example.org")
            .allow_insecure_base_url(true)
            .build()
            .is_ok()
    );
}

#[tokio::test]
async fn a_tmr_with_status_200_is_rate_limited() {
    let (_api, send, client) = setup().await;
    Mock::given(path("/api/handler"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_string(r#"{"errCode":"TMR","errText":"Too many requests"}"#),
        )
        .mount(&send)
        .await;
    let err = client.by_short_id(&ShortJarId::new("a")).await.unwrap_err();
    assert!(err.api_error().unwrap().is_rate_limited());
}

/// Records the route and key of every call it is asked about.
#[derive(Default)]
struct RecordingLimiter(std::sync::Mutex<Vec<(String, Option<String>)>>);

impl RateLimiter for RecordingLimiter {
    fn acquire<'a>(
        &'a self,
        call: RateLimitContext<'a>,
    ) -> monobank_personal::BoxFuture<'a, monobank_personal::Result<()>> {
        self.0
            .lock()
            .unwrap()
            .push((call.route().to_owned(), call.key().map(str::to_owned)));
        Box::pin(async { Ok(()) })
    }
}

#[tokio::test]
async fn the_limiter_key_is_the_jar_id() {
    let api = MockServer::start().await;
    let send = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(200).set_body_string(JAR))
        .mount(&api)
        .await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200).set_body_string(PAGE))
        .mount(&send)
        .await;
    let limiter = std::sync::Arc::new(RecordingLimiter::default());
    let client = JarClient::builder()
        .base_url(api.uri())
        .send_base_url(send.uri())
        .rate_limiter(std::sync::Arc::clone(&limiter))
        .build()
        .unwrap();
    client.by_long_id(&LongJarId::new("long1")).await.unwrap();
    client
        .by_short_id(&ShortJarId::new("short1"))
        .await
        .unwrap();
    let calls = limiter.0.lock().unwrap().clone();
    assert_eq!(
        calls,
        [
            ("/bank/jar/{longJarId}".to_owned(), Some("long1".to_owned())),
            ("/api/handler".to_owned(), Some("short1".to_owned())),
        ]
    );
}

#[test]
fn builder_debug_hides_credentials_and_queries() {
    let builder = JarClient::builder()
        .base_url("https://user:secret@a.example/?token=qval1")
        .send_base_url("https://user2:secret2@b.example:8443/x?token=qval2");
    let debug = format!("{builder:?}");
    assert!(debug.contains("https://a.example") && debug.contains("https://b.example:8443"));
    for hidden in ["user", "secret", "token", "qval1", "qval2"] {
        assert!(!debug.contains(hidden), "{hidden} in {debug}");
    }
}

#[tokio::test]
async fn a_blank_long_id_is_refused_before_sending() {
    let (api, _send, client) = setup().await;
    let err = client
        .by_long_id(&LongJarId::new(" \u{a0}"))
        .await
        .unwrap_err();
    assert!(matches!(err, Error::InvalidRequest(_)), "{err:?}");
    assert!(api.received_requests().await.unwrap().is_empty());
}
