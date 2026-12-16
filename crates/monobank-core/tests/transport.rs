//! HTTP behaviour of the transport against a mock server.

#![allow(
    clippy::unwrap_used,
    reason = "helpers outside #[test] functions: clippy.toml allows unwrap only inside them"
)]

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use monobank_core::reqwest::StatusCode;
use monobank_core::reqwest::header::HeaderValue;
use monobank_core::{
    ApiRequest, Authorizer, BoxFuture, Error, IdempotencyKey, NoAuth, RateLimitContext,
    RateLimiter, RetryPolicy, Secret, SignableRequest, TokenAuth, Transport,
};
use serde::Deserialize;
use wiremock::matchers::{body_bytes, header, method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

/// Retries without the default half-second waits.
fn fast_retries() -> RetryPolicy {
    RetryPolicy::default()
        .base_delay(Duration::from_millis(1))
        .max_delay(Duration::from_secs(5))
}

fn transport(server: &MockServer) -> Transport {
    Transport::builder("https://api.monobank.ua")
        .base_url(&server.uri())
        .unwrap()
        .retry(fast_retries())
        .build()
        .unwrap()
}

fn token() -> TokenAuth {
    TokenAuth::new(Secret::from("test-token"))
}

/// Counts its calls and sends the count, so each attempt is visibly signed anew.
#[derive(Default)]
struct CountingAuth(AtomicUsize);

impl Authorizer for CountingAuth {
    fn authorize(&self, request: &mut SignableRequest<'_>) -> monobank_core::Result<()> {
        let n = self.0.fetch_add(1, Ordering::SeqCst) + 1;
        request
            .headers_mut()
            .insert("x-attempt", HeaderValue::from(n));
        Ok(())
    }
}

#[derive(Default)]
struct CountingLimiter(AtomicUsize, std::sync::Mutex<Vec<String>>);

impl RateLimiter for CountingLimiter {
    fn acquire<'a>(
        &'a self,
        call: RateLimitContext<'a>,
    ) -> BoxFuture<'a, monobank_core::Result<()>> {
        self.0.fetch_add(1, Ordering::SeqCst);
        self.1.lock().unwrap().push(format!(
            "{} {} {:?}",
            call.method(),
            call.route(),
            call.key()
        ));
        Box::pin(async { Ok(()) })
    }
}

async fn requests(server: &MockServer) -> usize {
    server.received_requests().await.unwrap().len()
}

#[derive(Debug, Deserialize, PartialEq)]
struct ClientInfo {
    name: String,
}

#[tokio::test]
async fn success_sends_the_expected_request() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/personal/statement/acc%2F1/100/200"))
        .and(query_param("x", "a b"))
        .and(header("x-token", "test-token"))
        .and(header("accept", "application/json"))
        .and(header("user-agent", monobank_core::USER_AGENT))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("x-extra", "yes")
                .set_body_string(r#"{"name":"Test","extra":1}"#),
        )
        .expect(1)
        .mount(&server)
        .await;

    let request = ApiRequest::get("/personal/statement/{account}/{from}/{to}")
        .param("account", "acc/1")
        .param("from", "100")
        .param("to", "200")
        .query("x", "a b");
    let response = transport(&server)
        .execute::<ClientInfo>(request, &token())
        .await
        .unwrap();
    assert_eq!(response.status, StatusCode::OK);
    assert_eq!(
        response.body,
        ClientInfo {
            name: "Test".into()
        }
    );
    assert_eq!(response.headers.get("x-extra").unwrap(), "yes");
    assert!(monobank_core::USER_AGENT.starts_with("monobank-rs/"));
}

#[tokio::test]
async fn json_body_and_expected_statuses() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/api/merchant/invoice/create"))
        .and(header("content-type", "application/json"))
        .and(body_bytes(br#"{"amount":4200}"#.to_vec()))
        .respond_with(ResponseTemplate::new(201).set_body_string(r#"{"name":"x"}"#))
        .mount(&server)
        .await;
    let request = ApiRequest::post("/api/merchant/invoice/create")
        .json(&serde_json::json!({"amount": 4200}))
        .unwrap()
        .expect(&[StatusCode::CREATED]);
    let response = transport(&server)
        .execute::<ClientInfo>(request, &NoAuth)
        .await
        .unwrap();
    assert_eq!(response.status, StatusCode::CREATED);
}

#[tokio::test]
async fn empty_answers_and_bytes() {
    let server = MockServer::start().await;
    Mock::given(path("/empty"))
        .respond_with(ResponseTemplate::new(204))
        .mount(&server)
        .await;
    Mock::given(path("/pdf"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(b"%PDF-1.7 \x00\xff".to_vec()))
        .mount(&server)
        .await;
    let t = transport(&server);
    let empty = ApiRequest::get("/empty").expect(&[StatusCode::NO_CONTENT]);
    t.execute::<()>(empty.clone(), &NoAuth).await.unwrap();
    t.execute::<serde::de::IgnoredAny>(empty, &NoAuth)
        .await
        .unwrap();
    let pdf = t
        .execute_bytes(ApiRequest::get("/pdf"), &NoAuth)
        .await
        .unwrap();
    assert_eq!(&pdf.body[..], b"%PDF-1.7 \x00\xff");
}

#[tokio::test]
async fn every_error_format_is_read() {
    struct Case {
        status: u16,
        content_type: &'static str,
        trace_id: Option<&'static str>,
        body: &'static str,
        description: Option<&'static str>,
        code: Option<&'static str>,
    }
    let cases = [
        Case {
            status: 400,
            content_type: "application/json",
            trace_id: None,
            body: r#"{"errorDescription":"Unknown 'X-Token'"}"#,
            description: Some("Unknown 'X-Token'"),
            code: None,
        },
        Case {
            status: 400,
            content_type: "application/json",
            trace_id: None,
            body: r#"{"errorCode":"VALIDATION_ERROR","errorDescription":"must be a valid URL"}"#,
            description: Some("must be a valid URL"),
            code: Some("VALIDATION_ERROR"),
        },
        Case {
            status: 404,
            content_type: "application/json",
            trace_id: None,
            body: r#"{"errCode":"NOT_FOUND","errText":"invalid 'invoiceId'"}"#,
            description: Some("invalid 'invoiceId'"),
            code: Some("NOT_FOUND"),
        },
        Case {
            status: 401,
            content_type: "application/json",
            trace_id: Some("trace-1"),
            body: r#"{"message":"Підпис не валідний"}"#,
            description: Some("Підпис не валідний"),
            code: None,
        },
        Case {
            status: 400,
            content_type: "application/json",
            trace_id: None,
            body: r#"{"apiClientMessages":[{"category":"ERROR","code":"BAD_REQUEST","text":"Некоректний запит"}]}"#,
            description: Some("Некоректний запит"),
            code: Some("BAD_REQUEST"),
        },
        Case {
            status: 403,
            content_type: "text/html",
            trace_id: None,
            body: "<html><body>Forbidden</body></html>",
            description: None,
            code: None,
        },
    ];
    for case in cases {
        let server = MockServer::start().await;
        let mut response = ResponseTemplate::new(case.status)
            .set_body_raw(case.body.as_bytes().to_vec(), case.content_type);
        if let Some(id) = case.trace_id {
            response = response.insert_header("trace-id", id);
        }
        Mock::given(method("GET"))
            .respond_with(response)
            .mount(&server)
            .await;
        let err = transport(&server)
            .execute::<ClientInfo>(ApiRequest::get("/x").query("secret", "q"), &NoAuth)
            .await
            .unwrap_err();
        let api = err.api_error().unwrap();
        assert_eq!(api.status().as_u16(), case.status, "{}", case.body);
        assert_eq!(api.description(), case.description, "{}", case.body);
        assert_eq!(api.code(), case.code, "{}", case.body);
        assert_eq!(api.trace_id(), case.trace_id, "{}", case.body);
        assert_eq!(api.body(), case.body);
        assert_eq!(api.path(), "/x");
        assert_eq!(api.route(), "/x");
        assert_eq!(api.is_edge_block(), case.content_type == "text/html");
    }
}

#[tokio::test]
async fn rate_limited_request_waits_for_retry_after() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(429).insert_header("retry-after", "1"))
        .up_to_n_times(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(200).set_body_string(r#"{"name":"ok"}"#))
        .mount(&server)
        .await;
    let start = Instant::now();
    let response = transport(&server)
        .execute::<ClientInfo>(ApiRequest::get("/x"), &NoAuth)
        .await
        .unwrap();
    assert_eq!(response.body.name, "ok");
    assert!(
        start.elapsed() >= Duration::from_secs(1),
        "{:?}",
        start.elapsed()
    );
    assert_eq!(requests(&server).await, 2);
}

#[tokio::test]
async fn corp_api_retry_header_is_honoured() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(
            ResponseTemplate::new(429).insert_header("x-rate-limit-retry-after-seconds", "1"),
        )
        .up_to_n_times(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(200).set_body_string(r#"{"name":"ok"}"#))
        .mount(&server)
        .await;
    let start = Instant::now();
    transport(&server)
        .execute::<ClientInfo>(ApiRequest::get("/x"), &NoAuth)
        .await
        .unwrap();
    assert!(start.elapsed() >= Duration::from_secs(1));
    assert_eq!(requests(&server).await, 2);
}

#[tokio::test]
async fn too_long_retry_after_is_returned_not_waited() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(429).insert_header("retry-after", "120"))
        .mount(&server)
        .await;
    let start = Instant::now();
    let err = transport(&server)
        .execute::<ClientInfo>(ApiRequest::get("/x"), &NoAuth)
        .await
        .unwrap_err();
    let api = err.api_error().unwrap();
    assert!(api.is_rate_limited());
    assert_eq!(api.retry_after(), Some(Duration::from_secs(120)));
    assert!(start.elapsed() < Duration::from_secs(5));
    assert_eq!(requests(&server).await, 1);
}

#[tokio::test]
async fn safe_request_is_retried_up_to_the_limit_and_signed_each_time() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(503))
        .mount(&server)
        .await;
    let auth = CountingAuth::default();
    let err = transport(&server)
        .execute::<ClientInfo>(ApiRequest::get("/x"), &auth)
        .await
        .unwrap_err();
    assert_eq!(
        err.api_error().unwrap().status(),
        StatusCode::SERVICE_UNAVAILABLE
    );
    assert_eq!(auth.0.load(Ordering::SeqCst), 3);
    let seen: Vec<_> = server
        .received_requests()
        .await
        .unwrap()
        .iter()
        .map(|r| {
            r.headers
                .get("x-attempt")
                .unwrap()
                .to_str()
                .unwrap()
                .to_owned()
        })
        .collect();
    assert_eq!(seen, ["1", "2", "3"]);
}

#[tokio::test]
async fn post_without_idempotency_key_is_never_retried() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(502))
        .mount(&server)
        .await;
    let err = transport(&server)
        .execute::<ClientInfo>(ApiRequest::post("/x").json(&1).unwrap(), &NoAuth)
        .await
        .unwrap_err();
    assert_eq!(err.api_error().unwrap().status(), StatusCode::BAD_GATEWAY);
    assert_eq!(requests(&server).await, 1);
}

#[tokio::test]
async fn post_with_idempotency_key_is_retried_with_the_same_key() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(502))
        .up_to_n_times(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200).set_body_string(r#"{"name":"paid"}"#))
        .mount(&server)
        .await;
    let key = IdempotencyKey::new().unwrap();
    let request = ApiRequest::post("/x")
        .json(&1)
        .unwrap()
        .idempotency_key(key.clone());
    let response = transport(&server)
        .execute::<ClientInfo>(request, &NoAuth)
        .await
        .unwrap();
    assert_eq!(response.body.name, "paid");
    let received = server.received_requests().await.unwrap();
    assert_eq!(received.len(), 2);
    for r in &received {
        assert_eq!(r.headers.get("idempotency-key").unwrap(), key.as_str());
        assert_eq!(r.body, b"1");
    }
}

#[tokio::test]
async fn edge_block_is_not_retried() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(403).set_body_raw("<html>blocked</html>", "text/html"))
        .mount(&server)
        .await;
    let err = transport(&server)
        .execute::<ClientInfo>(ApiRequest::get("/x"), &NoAuth)
        .await
        .unwrap_err();
    assert!(err.api_error().unwrap().is_edge_block());
    assert_eq!(requests(&server).await, 1);
}

#[tokio::test]
async fn client_errors_are_not_retried() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(400).set_body_string(r#"{"errorDescription":"no"}"#))
        .mount(&server)
        .await;
    let err = transport(&server)
        .execute::<ClientInfo>(ApiRequest::get("/x"), &NoAuth)
        .await
        .unwrap_err();
    assert_eq!(err.api_error().unwrap().status(), StatusCode::BAD_REQUEST);
    assert_eq!(requests(&server).await, 1);
}

#[tokio::test]
async fn redirects_are_not_followed() {
    let server = MockServer::start().await;
    Mock::given(path("/x"))
        .respond_with(ResponseTemplate::new(302).insert_header("location", "/y"))
        .mount(&server)
        .await;
    Mock::given(path("/y"))
        .respond_with(ResponseTemplate::new(200).set_body_string(r#"{"name":"moved"}"#))
        .mount(&server)
        .await;
    let err = transport(&server)
        .execute::<ClientInfo>(ApiRequest::get("/x"), &token())
        .await
        .unwrap_err();
    assert_eq!(err.api_error().unwrap().status(), StatusCode::FOUND);
    assert_eq!(requests(&server).await, 1);
}

#[tokio::test]
async fn configured_default_client_keeps_redirects_off() {
    let server = MockServer::start().await;
    Mock::given(path("/x"))
        .respond_with(ResponseTemplate::new(302).insert_header("location", "/y"))
        .mount(&server)
        .await;
    Mock::given(path("/y"))
        .respond_with(ResponseTemplate::new(200).set_body_string(r#"{"name":"moved"}"#))
        .mount(&server)
        .await;
    let t = Transport::builder("https://api.monobank.ua")
        .base_url(&server.uri())
        .unwrap()
        .configure_default_client(|b| b.user_agent("ignored"))
        // Even an adjustment that asks for redirects does not get them.
        .configure_default_client(|b| b.redirect(reqwest::redirect::Policy::limited(5)))
        .build()
        .unwrap();
    let err = t
        .execute::<ClientInfo>(ApiRequest::get("/x"), &token())
        .await
        .unwrap_err();
    assert_eq!(err.api_error().unwrap().status(), StatusCode::FOUND);
    assert_eq!(requests(&server).await, 1);
}

#[tokio::test]
async fn failed_client_build_surfaces_on_the_call_and_is_retried() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(200).set_body_string(r#"{"name":"ok"}"#))
        .mount(&server)
        .await;
    let builds = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&builds);
    let t = Transport::builder("https://api.monobank.ua")
        .base_url(&server.uri())
        .unwrap()
        // The first build fails (a header value with a line break), later ones work.
        .configure_default_client(move |b| {
            if counter.fetch_add(1, Ordering::SeqCst) == 0 {
                b.user_agent("broken\nagent")
            } else {
                b
            }
        })
        .build()
        .unwrap();
    // Making the transport built nothing.
    assert_eq!(builds.load(Ordering::SeqCst), 0);
    let clone = t.clone();

    let err = t
        .execute::<ClientInfo>(ApiRequest::get("/x"), &NoAuth)
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Transport(_)), "{err:?}");
    assert_eq!(requests(&server).await, 0);

    clone
        .execute::<ClientInfo>(ApiRequest::get("/x"), &NoAuth)
        .await
        .unwrap();
    t.execute::<ClientInfo>(ApiRequest::get("/x"), &NoAuth)
        .await
        .unwrap();
    // Built once more after the failure, then shared by the clones.
    assert_eq!(builds.load(Ordering::SeqCst), 2);
    assert_eq!(requests(&server).await, 2);
}

#[test]
fn construction_needs_no_runtime_and_does_no_io() {
    // A plain test: no tokio runtime exists here.
    let t = Transport::new("https://api.monobank.ua");
    assert!(t.base_url().is_some());
    let built = Transport::builder("https://api.monobank.ua")
        .configure_default_client(|_| panic!("the client must not be built yet"))
        .build()
        .unwrap();
    let _ = built;
}

#[tokio::test]
async fn invalid_default_base_url_is_reported_by_the_call() {
    let t = Transport::new("not a url");
    assert!(t.base_url().is_none());
    let err = t
        .execute::<ClientInfo>(ApiRequest::get("/x"), &NoAuth)
        .await
        .unwrap_err();
    assert!(matches!(err, Error::InvalidRequest(_)), "{err:?}");
    assert!(matches!(
        Transport::builder("not a url").build(),
        Err(Error::InvalidRequest(_))
    ));
}

#[tokio::test]
async fn decode_error_keeps_the_body() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(200).set_body_string(r#"{"surname":"X"}"#))
        .mount(&server)
        .await;
    let err = transport(&server)
        .execute::<ClientInfo>(ApiRequest::get("/x"), &NoAuth)
        .await
        .unwrap_err();
    match err {
        Error::Decode(e) => {
            assert_eq!(e.body(), r#"{"surname":"X"}"#);
            assert_eq!(e.route(), "/x");
            assert_eq!(e.status(), StatusCode::OK);
        }
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn limiter_is_asked_once_per_call() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(503))
        .up_to_n_times(2)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(200).set_body_string(r#"{"name":"ok"}"#))
        .mount(&server)
        .await;
    let limiter = Arc::new(CountingLimiter::default());
    let t = Transport::builder("https://api.monobank.ua")
        .base_url(&server.uri())
        .unwrap()
        .retry(fast_retries())
        .rate_limiter(Arc::clone(&limiter))
        .build()
        .unwrap();
    t.execute::<ClientInfo>(ApiRequest::get("/x").limiter_key("acc-1"), &NoAuth)
        .await
        .unwrap();
    assert_eq!(requests(&server).await, 3);
    assert_eq!(limiter.0.load(Ordering::SeqCst), 1);
    assert_eq!(*limiter.1.lock().unwrap(), [r#"GET /x Some("acc-1")"#]);
}

/// Its store is down.
struct FailingLimiter;

impl RateLimiter for FailingLimiter {
    fn acquire<'a>(&'a self, _: RateLimitContext<'a>) -> BoxFuture<'a, monobank_core::Result<()>> {
        Box::pin(async {
            Err(Error::RateLimiter(Box::new(std::io::Error::other(
                "store down",
            ))))
        })
    }
}

#[tokio::test]
async fn failing_limiter_stops_the_call() {
    let server = MockServer::start().await;
    let t = Transport::builder("https://api.monobank.ua")
        .base_url(&server.uri())
        .unwrap()
        .rate_limiter(FailingLimiter)
        .build()
        .unwrap();
    let err = t
        .execute::<ClientInfo>(ApiRequest::get("/x"), &NoAuth)
        .await
        .unwrap_err();
    assert!(matches!(err, Error::RateLimiter(_)), "{err:?}");
    assert_eq!(
        std::error::Error::source(&err).unwrap().to_string(),
        "store down"
    );
    assert_eq!(requests(&server).await, 0);
}

#[tokio::test]
async fn transport_errors_are_retried_only_when_safe() {
    // A port nothing listens on: bind, note the port, close.
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let t = Transport::builder("https://api.monobank.ua")
        .base_url(&format!("http://127.0.0.1:{port}"))
        .unwrap()
        .retry(fast_retries())
        .build()
        .unwrap();

    let auth = CountingAuth::default();
    let err = t
        .execute::<ClientInfo>(ApiRequest::get("/x").query("q", "secret"), &auth)
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Transport(_)), "{err:?}");
    assert_eq!(auth.0.load(Ordering::SeqCst), 3);
    // The URL (with its query) is not part of the error.
    assert!(!err.to_string().contains("secret"));
    assert!(!format!("{err:?}").contains("secret"));

    let auth = CountingAuth::default();
    let err = t
        .execute::<ClientInfo>(ApiRequest::post("/x"), &auth)
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Transport(_)));
    assert_eq!(auth.0.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn invalid_requests_are_not_sent() {
    let server = MockServer::start().await;
    let err = transport(&server)
        .execute::<ClientInfo>(ApiRequest::get("/x/{id}").param("id", ""), &NoAuth)
        .await
        .unwrap_err();
    assert!(matches!(err, Error::InvalidRequest(_)));
    let err = transport(&server)
        .execute::<ClientInfo>(ApiRequest::get("/x"), &TokenAuth::new(Secret::from("")))
        .await
        .unwrap_err();
    assert!(matches!(err, Error::InvalidRequest(_)));
    assert_eq!(requests(&server).await, 0);
}

#[tokio::test]
async fn insecure_url_refused_and_loopback_allowed() {
    let refused = Transport::builder("https://api.monobank.ua")
        .base_url("http://api.monobank.ua")
        .unwrap()
        .build();
    assert!(matches!(refused, Err(Error::InsecureUrl(_))));

    // The mock server is plain http on 127.0.0.1.
    let server = MockServer::start().await;
    assert!(server.uri().starts_with("http://127.0.0.1"));
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(200).set_body_string(r#"{"name":"local"}"#))
        .mount(&server)
        .await;
    let response = transport(&server)
        .execute::<ClientInfo>(ApiRequest::get("/x"), &NoAuth)
        .await
        .unwrap();
    assert_eq!(response.body.name, "local");
}

/// A crate's `Client::builder` made of the shared pieces.
mod builder_macro {
    use monobank_core::{Result, Transport, TransportBuilder};

    pub(crate) struct ClientBuilder {
        transport: TransportBuilder,
    }

    impl ClientBuilder {
        monobank_core::transport_builder_methods!(transport);

        pub(crate) fn new() -> Self {
            Self {
                transport: Transport::builder("https://api.monobank.ua"),
            }
        }

        pub(crate) fn build(self) -> Result<Transport> {
            self.transport.build()
        }
    }
}

#[test]
fn builder_macro_forwards_settings() {
    use builder_macro::ClientBuilder;
    let t = ClientBuilder::new()
        .base_url("http://example.com/prefix")
        .unwrap()
        .allow_insecure_base_url(true)
        .retry(RetryPolicy::none())
        .rate_limiter(monobank_core::IntervalLimiter::new(Duration::from_secs(1)))
        .http_client(reqwest::Client::new())
        .build()
        .unwrap();
    assert_eq!(t.base_url().unwrap().as_str(), "http://example.com/prefix");
    assert!(matches!(
        ClientBuilder::new()
            .base_url("http://example.com")
            .unwrap()
            .build(),
        Err(Error::InsecureUrl(_))
    ));
}
