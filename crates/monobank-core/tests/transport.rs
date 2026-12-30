//! HTTP behaviour of the transport against a mock server.

#![allow(
    clippy::unwrap_used,
    reason = "helpers outside #[test] functions: clippy.toml allows unwrap only inside them"
)]

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use http::StatusCode;
use http::header::HeaderValue;
use monobank_core::{
    ApiRequest, Authorizer, BoxFuture, Error, IdempotencyKey, NoAuth, RateLimitContext,
    RateLimiter, RetryClass, RetryPolicy, Secret, SignableRequest, TokenAuth, Transport,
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
        .base_url(server.uri())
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
    assert!(!err.api_error().unwrap().is_vpn_blocked());
    assert_eq!(requests(&server).await, 1);
}

#[tokio::test]
async fn vpn_block_is_distinct_from_an_edge_block_and_is_not_retried() {
    for (status, body, blocked) in [
        (400, r#"{"errorDescription":"VPN_BLOCKED"}"#, true),
        (
            400,
            r#"{"errCode":"VPN_BLOCKED","errText":"use another network"}"#,
            true,
        ),
        (400, r#"{"errText":"VPN_BLOCKED"}"#, true),
        (400, r#"{"errCode":"VPN_BLOCKED_TEMPORARILY"}"#, false),
        (400, r#"{"errorDescription":"not VPN_BLOCKED"}"#, false),
        (400, "{}", false),
        (403, r#"{"errCode":"VPN_BLOCKED"}"#, false),
    ] {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(status).set_body_string(body))
            .mount(&server)
            .await;
        let err = transport(&server)
            .execute::<ClientInfo>(ApiRequest::get("/x"), &NoAuth)
            .await
            .unwrap_err();
        let api = err.api_error().unwrap();
        assert_eq!(api.is_vpn_blocked(), blocked, "{body}");
        assert!(!api.is_edge_block());
        assert_eq!(requests(&server).await, 1);
    }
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
        .base_url(server.uri())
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
        .base_url(server.uri())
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
async fn limiter_is_asked_before_every_attempt() {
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
        .base_url(server.uri())
        .retry(fast_retries())
        .rate_limiter(Arc::clone(&limiter))
        .build()
        .unwrap();
    t.execute::<ClientInfo>(ApiRequest::get("/x").limiter_key("acc-1"), &NoAuth)
        .await
        .unwrap();
    assert_eq!(requests(&server).await, 3);
    assert_eq!(limiter.0.load(Ordering::SeqCst), 3);
    // The same method, route and key for every attempt of a call.
    assert_eq!(*limiter.1.lock().unwrap(), [r#"GET /x Some("acc-1")"#; 3]);
}

#[tokio::test]
async fn limiter_is_asked_once_for_a_call_that_is_not_repeated() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(503))
        .mount(&server)
        .await;
    let limiter = Arc::new(CountingLimiter::default());
    let t = Transport::builder("https://api.monobank.ua")
        .base_url(server.uri())
        .retry(fast_retries())
        .rate_limiter(Arc::clone(&limiter))
        .build()
        .unwrap();
    t.execute::<ClientInfo>(ApiRequest::post("/x"), &NoAuth)
        .await
        .unwrap_err();
    assert_eq!(requests(&server).await, 1);
    assert_eq!(limiter.0.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn a_repeat_keeps_the_interval_of_the_limiter() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(429))
        .mount(&server)
        .await;
    let interval = Duration::from_millis(200);
    let t = Transport::builder("https://api.monobank.ua")
        .base_url(server.uri())
        .retry(fast_retries())
        .rate_limiter(monobank_core::IntervalLimiter::new(interval))
        .build()
        .unwrap();
    let started = Instant::now();
    t.execute::<ClientInfo>(ApiRequest::get("/x"), &NoAuth)
        .await
        .unwrap_err();
    assert_eq!(requests(&server).await, 3);
    assert!(started.elapsed() >= interval * 2, "{:?}", started.elapsed());
}

/// Lets the first request through; then its store is down.
#[derive(Default)]
struct FailsOnRepeat(AtomicUsize);

impl RateLimiter for FailsOnRepeat {
    fn acquire<'a>(
        &'a self,
        call: RateLimitContext<'a>,
    ) -> BoxFuture<'a, monobank_core::Result<()>> {
        if self.0.fetch_add(1, Ordering::SeqCst) == 0 {
            Box::pin(async { Ok(()) })
        } else {
            FailingLimiter.acquire(call)
        }
    }
}

#[tokio::test]
async fn a_limiter_that_fails_on_a_repeat_gives_the_banks_answer() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(503))
        .mount(&server)
        .await;
    let t = Transport::builder("https://api.monobank.ua")
        .base_url(server.uri())
        .retry(fast_retries())
        .rate_limiter(FailsOnRepeat::default())
        .build()
        .unwrap();
    let err = t
        .execute::<ClientInfo>(ApiRequest::get("/x"), &NoAuth)
        .await
        .unwrap_err();
    // Not `RateLimiter`, which says that nothing was sent.
    let Error::Api(e) = err else {
        panic!("{err:?}")
    };
    assert_eq!(e.status().as_u16(), 503);
    assert_eq!(requests(&server).await, 1);
}

/// Writes to one log when the limiter is asked and when a request is signed.
#[derive(Clone, Default)]
struct OneLog(Arc<std::sync::Mutex<Vec<&'static str>>>);

impl OneLog {
    fn write(&self, what: &'static str) {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(what);
    }
}

impl Authorizer for OneLog {
    fn authorize(&self, _: &mut SignableRequest<'_>) -> monobank_core::Result<()> {
        self.write("sign");
        Ok(())
    }
}

impl RateLimiter for OneLog {
    fn acquire<'a>(&'a self, _: RateLimitContext<'a>) -> BoxFuture<'a, monobank_core::Result<()>> {
        let log = self.clone();
        Box::pin(async move {
            // Written when the wait is over.
            tokio::time::sleep(Duration::from_millis(1)).await;
            log.write("limit");
            Ok(())
        })
    }
}

/// However long the limiter waits, the signature is made after it: it covers the time.
#[tokio::test]
async fn every_attempt_is_signed_after_the_limiter() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(503))
        .mount(&server)
        .await;
    let log = OneLog::default();
    let t = Transport::builder("https://api.monobank.ua")
        .base_url(server.uri())
        .retry(fast_retries().max_attempts(2))
        .rate_limiter(log.clone())
        .build()
        .unwrap();
    t.execute::<ClientInfo>(ApiRequest::get("/x"), &log)
        .await
        .unwrap_err();
    assert_eq!(*log.0.lock().unwrap(), ["limit", "sign", "limit", "sign"]);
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
        .base_url(server.uri())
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

#[tokio::test]
async fn delete_answered_502_is_attempted_once_by_default() {
    // The bank may have applied the delete and a proxy answered for it; a repeat would
    // get 404 ("already deleted") and turn a success into an error.
    let server = MockServer::start().await;
    Mock::given(method("DELETE"))
        .respond_with(ResponseTemplate::new(502))
        .mount(&server)
        .await;
    let err = transport(&server)
        .execute::<ClientInfo>(
            ApiRequest::delete("/contacts/{id}").param("id", "1"),
            &NoAuth,
        )
        .await
        .unwrap_err();
    assert_eq!(err.api_error().unwrap().status(), StatusCode::BAD_GATEWAY);
    assert_eq!(requests(&server).await, 1);
}

#[tokio::test]
async fn delete_that_a_crate_marks_safe_is_retried() {
    let server = MockServer::start().await;
    Mock::given(method("DELETE"))
        .respond_with(ResponseTemplate::new(502))
        .up_to_n_times(1)
        .mount(&server)
        .await;
    Mock::given(method("DELETE"))
        .respond_with(ResponseTemplate::new(200).set_body_string(r#"{"name":"gone"}"#))
        .mount(&server)
        .await;
    let request = ApiRequest::delete("/contacts/{id}")
        .param("id", "1")
        .retry(RetryClass::Safe);
    let response = transport(&server)
        .execute::<ClientInfo>(request, &NoAuth)
        .await
        .unwrap();
    assert_eq!(response.body.name, "gone");
    assert_eq!(requests(&server).await, 2);
}

/// `n` bytes of text that is not JSON, starting with a marker that must never show up
/// in an error.
fn page(n: usize) -> Vec<u8> {
    let mut body = b"PRIVATE-MARKER ".to_vec();
    body.resize(n, b'x');
    body
}

fn assert_too_large(err: &Error, status: StatusCode, limit: usize) {
    assert!(matches!(err, Error::ResponseTooLarge(_)), "{err:?}");
    let Error::ResponseTooLarge(e) = err else {
        unreachable!()
    };
    assert_eq!((e.status(), e.limit()), (status.into(), limit));
    assert_eq!(e.route(), "/x");
    let shown = format!("{err} {err:?}");
    assert!(!shown.contains("PRIVATE-MARKER"), "{shown}");
}

#[tokio::test]
async fn success_body_over_the_default_limit_fails_and_is_not_retried() {
    const DEFAULT: usize = 8 * 1024 * 1024;
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(page(DEFAULT + 1)))
        .mount(&server)
        .await;
    let t = transport(&server);
    let err = t
        .execute::<serde::de::IgnoredAny>(ApiRequest::get("/x"), &NoAuth)
        .await
        .unwrap_err();
    assert_too_large(&err, StatusCode::OK, DEFAULT);
    let err = t
        .execute_bytes(ApiRequest::get("/x"), &NoAuth)
        .await
        .unwrap_err();
    assert_too_large(&err, StatusCode::OK, DEFAULT);
    // A repeat would meet the same answer: two calls, two requests.
    assert_eq!(requests(&server).await, 2);
}

#[tokio::test]
async fn max_body_lets_a_larger_body_through() {
    let server = MockServer::start().await;
    let big = page(9 * 1024 * 1024);
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(big.clone()))
        .mount(&server)
        .await;
    let t = transport(&server);
    let request = ApiRequest::get("/x");
    assert!(matches!(
        t.execute_bytes(request.clone(), &NoAuth).await,
        Err(Error::ResponseTooLarge(_))
    ));
    let response = t
        .execute_bytes(request.max_body(16 * 1024 * 1024), &NoAuth)
        .await
        .unwrap();
    assert_eq!(response.body.len(), big.len());
}

#[tokio::test]
async fn body_at_the_limit_passes_and_one_byte_more_does_not() {
    let server = MockServer::start().await;
    Mock::given(path("/at"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(page(1024)))
        .mount(&server)
        .await;
    Mock::given(path("/over"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(page(1025)))
        .mount(&server)
        .await;
    let t = transport(&server);
    let ok = t
        .execute_bytes(ApiRequest::get("/at").max_body(1024), &NoAuth)
        .await
        .unwrap();
    assert_eq!(ok.body.len(), 1024);
    let err = t
        .execute_bytes(ApiRequest::get("/over").max_body(1024), &NoAuth)
        .await
        .unwrap_err();
    let Error::ResponseTooLarge(e) = &err else {
        panic!("{err:?}");
    };
    assert_eq!(e.route(), "/over");
    // The limit can also be lowered.
    assert!(matches!(
        t.execute_bytes(ApiRequest::get("/at").max_body(10), &NoAuth)
            .await,
        Err(Error::ResponseTooLarge(_))
    ));
}

#[tokio::test]
async fn error_body_over_64_kib_is_classified_by_its_status() {
    let server = MockServer::start().await;
    Mock::given(path("/bad"))
        .respond_with(ResponseTemplate::new(400).set_body_bytes(page(300 * 1024)))
        .mount(&server)
        .await;
    Mock::given(path("/busy"))
        .respond_with(ResponseTemplate::new(503).set_body_bytes(page(300 * 1024)))
        .mount(&server)
        .await;
    // A short JSON object followed by blanks past the limit: the cut at 64 KiB is still
    // valid JSON, but a body that large is not read for a message.
    let mut padded = br#"{"errorDescription":"too late"}"#.to_vec();
    padded.resize(100 * 1024, b' ');
    Mock::given(path("/padded"))
        .respond_with(ResponseTemplate::new(400).set_body_raw(padded, "application/json"))
        .mount(&server)
        .await;
    let t = transport(&server);

    let err = t
        .execute::<ClientInfo>(ApiRequest::get("/bad"), &NoAuth)
        .await
        .unwrap_err();
    let api = err.api_error().unwrap();
    assert_eq!(api.status(), StatusCode::BAD_REQUEST);
    assert!(api.body().starts_with("PRIVATE-MARKER"));
    assert!(api.body().len() <= 4 * 1024);
    let err = t
        .execute::<ClientInfo>(ApiRequest::get("/padded"), &NoAuth)
        .await
        .unwrap_err();
    let api = err.api_error().unwrap();
    assert_eq!(api.status(), StatusCode::BAD_REQUEST);
    assert!(api.description().is_none());
    assert!(api.body().starts_with(r#"{"errorDescription":"too late"}"#));
    // A raised limit is for answers that were asked for, not for error pages.
    let err = t
        .execute::<ClientInfo>(ApiRequest::get("/bad").max_body(1024 * 1024), &NoAuth)
        .await
        .unwrap_err();
    assert_eq!(err.api_error().unwrap().status(), StatusCode::BAD_REQUEST);

    // The status still decides whether it is repeated.
    let err = t
        .execute::<ClientInfo>(ApiRequest::get("/busy"), &NoAuth)
        .await
        .unwrap_err();
    assert_eq!(
        err.api_error().unwrap().status(),
        StatusCode::SERVICE_UNAVAILABLE
    );
    let seen = server.received_requests().await.unwrap();
    assert_eq!(seen.iter().filter(|r| r.url.path() == "/busy").count(), 3);
}

#[tokio::test]
async fn an_unexpected_2xx_is_an_error_with_the_small_limit() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(202).set_body_bytes(page(200 * 1024)))
        .mount(&server)
        .await;
    let err = transport(&server)
        .execute::<ClientInfo>(ApiRequest::get("/x"), &NoAuth)
        .await
        .unwrap_err();
    assert_eq!(err.api_error().unwrap().status(), StatusCode::ACCEPTED);
}

/// What a test server saw of one connection.
#[derive(Debug)]
struct Seen {
    /// Bytes of the body it wrote before it stopped.
    written: usize,
    /// A write failed: the client closed the connection (as opposed to the server giving
    /// up waiting, or running out of body to send).
    client_hung_up: bool,
}

/// A TCP server (not wiremock, which sends whole bodies) that answers each request with
/// the response `serve` writes, and reports on the connection through the channel.
fn raw_server(
    serve: impl Fn(&mut TcpStream) -> Seen + Send + Sync + 'static,
) -> (String, mpsc::Receiver<Seen>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let serve = Arc::new(serve);
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let (serve, tx) = (Arc::clone(&serve), tx.clone());
            std::thread::spawn(move || {
                // Wait for the whole request head, then answer.
                let mut head = Vec::new();
                let mut buf = [0u8; 1024];
                while !head.windows(4).any(|w| w == b"\r\n\r\n") {
                    match stream.read(&mut buf) {
                        Ok(0) | Err(_) => return,
                        Ok(n) => head.extend_from_slice(buf.get(..n).unwrap_or_default()),
                    }
                }
                stream
                    .set_write_timeout(Some(Duration::from_secs(10)))
                    .unwrap();
                let _ = tx.send(serve(&mut stream));
            });
        }
    });
    (url, rx)
}

/// Writes chunks of `chunk` bytes until the client hangs up or `budget` bytes are out.
fn stream_forever(stream: &mut TcpStream, chunk: usize, budget: usize) -> Seen {
    let data = vec![b'x'; chunk];
    let mut written = 0;
    while written < budget {
        if stream.write_all(&data).is_err() {
            return Seen {
                written,
                client_hung_up: true,
            };
        }
        written += chunk;
    }
    Seen {
        written,
        client_hung_up: false,
    }
}

const STREAM_BUDGET: usize = 256 * 1024 * 1024;

fn client_for(url: &str) -> Transport {
    Transport::builder("https://api.monobank.ua")
        .base_url(url)
        .retry(fast_retries())
        .build()
        .unwrap()
}

/// The server's report on its one connection. Waits on a blocking thread: the client's
/// connection task needs the test's runtime to close the socket, and a test thread that
/// blocks would hold it back.
async fn report(seen: mpsc::Receiver<Seen>) -> Seen {
    tokio::task::spawn_blocking(move || seen.recv_timeout(Duration::from_secs(20)))
        .await
        .unwrap()
        .unwrap()
}

/// The client stopped reading long before the budget and closed the connection.
fn assert_dropped_early(seen: &Seen, read_cap: usize) {
    assert!(seen.client_hung_up, "{seen:?}");
    // The cap plus what the sockets buffer in flight, far from the whole body.
    assert!(seen.written < read_cap + 48 * 1024 * 1024, "{seen:?}");
}

#[tokio::test]
async fn endless_success_body_is_cut_off_and_the_connection_dropped() {
    // No Content-Length: only reading the body can find out how long it is.
    let (url, seen) = raw_server(|stream| {
        stream
            .write_all(b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n")
            .unwrap();
        stream_forever(stream, 16 * 1024, STREAM_BUDGET)
    });
    let started = Instant::now();
    let err = client_for(&url)
        .execute_bytes(ApiRequest::get("/x").max_body(1024 * 1024), &NoAuth)
        .await
        .unwrap_err();
    assert_too_large(&err, StatusCode::OK, 1024 * 1024);
    assert_dropped_early(&report(seen).await, 1024 * 1024);
    assert!(started.elapsed() < Duration::from_secs(10));
}

#[tokio::test]
async fn endless_chunked_body_is_cut_off_and_the_connection_dropped() {
    let (url, seen) = raw_server(|stream| {
        stream
            .write_all(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n")
            .unwrap();
        let mut chunk = b"4000\r\n".to_vec();
        chunk.extend(std::iter::repeat_n(b'x', 0x4000));
        chunk.extend_from_slice(b"\r\n");
        let mut written = 0;
        while written < STREAM_BUDGET {
            if stream.write_all(&chunk).is_err() {
                return Seen {
                    written,
                    client_hung_up: true,
                };
            }
            written += 0x4000;
        }
        Seen {
            written,
            client_hung_up: false,
        }
    });
    let err = client_for(&url)
        .execute::<serde::de::IgnoredAny>(ApiRequest::get("/x").max_body(1024 * 1024), &NoAuth)
        .await
        .unwrap_err();
    assert_too_large(&err, StatusCode::OK, 1024 * 1024);
    assert_dropped_early(&report(seen).await, 1024 * 1024);
}

#[tokio::test]
async fn a_huge_announced_length_fails_before_the_body_is_read() {
    let (url, seen) = raw_server(|stream| {
        stream
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 4294967296\r\n\r\n")
            .unwrap();
        // No body at all. A client that waits for one hangs until its own 60 s timeout;
        // one that goes by the announced length answers at once and hangs up.
        stream
            .set_read_timeout(Some(Duration::from_secs(15)))
            .unwrap();
        let mut buf = [0u8; 16];
        let client_hung_up = match stream.read(&mut buf) {
            Ok(n) => n == 0,
            Err(e) => !matches!(
                e.kind(),
                std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
            ),
        };
        Seen {
            written: 0,
            client_hung_up,
        }
    });
    let started = Instant::now();
    let err = client_for(&url)
        .execute_bytes(ApiRequest::get("/x"), &NoAuth)
        .await
        .unwrap_err();
    assert_too_large(&err, StatusCode::OK, 8 * 1024 * 1024);
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "{:?}",
        started.elapsed()
    );
    assert!(report(seen).await.client_hung_up);
}

#[tokio::test]
async fn a_huge_announced_length_with_a_body_streaming_is_not_read_either() {
    let (url, seen) = raw_server(|stream| {
        stream
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 4294967296\r\n\r\n")
            .unwrap();
        stream_forever(stream, 16 * 1024, STREAM_BUDGET)
    });
    let err = client_for(&url)
        .execute_bytes(ApiRequest::get("/x"), &NoAuth)
        .await
        .unwrap_err();
    assert_too_large(&err, StatusCode::OK, 8 * 1024 * 1024);
    // The server stops writing because the client hung up, not because it ran dry.
    assert_dropped_early(&report(seen).await, 0);
}

#[tokio::test]
async fn endless_error_body_is_cut_at_64_kib_and_the_status_decides() {
    let (url, seen) = raw_server(|stream| {
        stream
            .write_all(
                b"HTTP/1.1 400 Bad Request\r\nContent-Type: text/plain\r\nConnection: close\r\n\r\n",
            )
            .unwrap();
        stream_forever(stream, 16 * 1024, STREAM_BUDGET)
    });
    // `max_body` is for the answer that was asked for, not for this one.
    let err = client_for(&url)
        .execute::<ClientInfo>(ApiRequest::get("/x").max_body(1024 * 1024 * 1024), &NoAuth)
        .await
        .unwrap_err();
    let api = err.api_error().unwrap();
    assert_eq!(api.status(), StatusCode::BAD_REQUEST);
    assert_eq!(api.body().len(), 4 * 1024);
    assert_dropped_early(&report(seen).await, 64 * 1024);
}

#[tokio::test]
async fn body_split_in_many_chunks_is_counted_across_them() {
    // 1024 bytes in 16 chunks of 64: exactly at the limit, then one more byte.
    for (extra, ok) in [(0usize, true), (1, false)] {
        let (url, _seen) = raw_server(move |stream| {
            stream
                .write_all(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n")
                .unwrap();
            let mut written = 0;
            for _ in 0..16 {
                stream.write_all(b"40\r\n").unwrap();
                stream.write_all(&[b'x'; 64]).unwrap();
                stream.write_all(b"\r\n").unwrap();
                written += 64;
                stream.flush().unwrap();
                std::thread::sleep(Duration::from_millis(2));
            }
            if extra > 0 {
                stream.write_all(b"1\r\ny\r\n").unwrap();
                written += 1;
            }
            // A client that has not hung up yet may still close first: the result is
            // what is asserted, not the end of this connection.
            let _ = stream.write_all(b"0\r\n\r\n");
            Seen {
                written,
                client_hung_up: false,
            }
        });
        let result = client_for(&url)
            .execute_bytes(ApiRequest::get("/x").max_body(1024), &NoAuth)
            .await;
        match (ok, result) {
            (true, Ok(response)) => assert_eq!(response.body.len(), 1024),
            (false, Err(Error::ResponseTooLarge(e))) => assert_eq!(e.limit(), 1024),
            (_, other) => panic!("extra {extra}: {other:?}"),
        }
    }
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

#[tokio::test]
async fn builder_macro_forwards_settings() {
    use builder_macro::ClientBuilder;
    let t = ClientBuilder::new()
        .base_url("http://example.com/prefix")
        .allow_insecure_base_url(true)
        .retry(RetryPolicy::none())
        .rate_limiter(monobank_core::IntervalLimiter::new(Duration::from_secs(1)))
        .configure_reqwest_0_13(|http| http.pool_max_idle_per_host(1))
        .build()
        .unwrap();
    assert_eq!(t.base_url().unwrap().as_str(), "http://example.com/prefix");
    assert!(matches!(
        ClientBuilder::new().base_url("http://example.com").build(),
        Err(Error::InsecureUrl(_))
    ));
    let own = ClientBuilder::new()
        .timeout(Duration::from_secs(5))
        .connect_timeout(Duration::from_secs(1))
        .proxy("http://127.0.0.1:3128")
        .build();
    assert!(own.is_ok(), "{own:?}");

    // The header a server sees: a method that drops the name would still build.
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(200).set_body_string(r#"{"name":"ok"}"#))
        .mount(&server)
        .await;
    let named = ClientBuilder::new()
        .base_url(server.uri())
        .user_agent("myshop/2.1")
        .build()
        .unwrap();
    named
        .execute::<ClientInfo>(ApiRequest::get("/x"), &NoAuth)
        .await
        .unwrap();
    assert_eq!(user_agents(&server).await, [named_user_agent()]);
}

/// The `User-Agent` of a client whose application is `myshop/2.1`.
fn named_user_agent() -> String {
    format!("myshop/2.1 {}", monobank_core::USER_AGENT)
}

/// The `User-Agent` of each request `server` got, in order.
async fn user_agents(server: &MockServer) -> Vec<String> {
    let requests = server.received_requests().await.unwrap();
    requests
        .iter()
        .map(|r| {
            r.headers
                .get("user-agent")
                .unwrap()
                .to_str()
                .unwrap()
                .to_owned()
        })
        .collect()
}

#[test]
fn an_adjusted_client_is_built_by_build() {
    use builder_macro::ClientBuilder;
    // A header value with a line break makes reqwest refuse to build the client.
    let err = ClientBuilder::new()
        .configure_reqwest_0_13(|http| http.user_agent("broken\nagent"))
        .build()
        .unwrap_err();
    assert!(matches!(err, Error::Transport(_)), "{err:?}");
}

#[tokio::test]
async fn an_adjusted_client_does_not_follow_redirects() {
    // The first server sends every request on to the second, which must see none.
    let elsewhere = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(200).set_body_string(r#"{"name":"elsewhere"}"#))
        .mount(&elsewhere)
        .await;
    let server = MockServer::start().await;
    Mock::given(path("/x"))
        .respond_with(
            ResponseTemplate::new(307).insert_header("location", format!("{}/x", elsewhere.uri())),
        )
        .mount(&server)
        .await;
    let t = builder_macro::ClientBuilder::new()
        .base_url(server.uri())
        .retry(RetryPolicy::none())
        // Even a client that asks for redirects does not get them.
        .configure_reqwest_0_13(|http| http.redirect(reqwest::redirect::Policy::limited(5)))
        .build()
        .unwrap();
    let err = t
        .execute::<ClientInfo>(ApiRequest::get("/x"), &token())
        .await
        .unwrap_err();
    assert_eq!(
        err.api_error().unwrap().status(),
        StatusCode::TEMPORARY_REDIRECT
    );
    assert_eq!(requests(&server).await, 1);
    assert_eq!(requests(&elsewhere).await, 0);
}

/// A client whose own reqwest retry rule resends everything, twice, without a budget.
#[allow(
    clippy::redundant_closure_for_method_calls,
    reason = "reqwest's `ReqRep` cannot be named outside its docs, so no method path"
)]
fn always_retrying(url: &str) -> Transport {
    builder_macro::ClientBuilder::new()
        .base_url(url)
        .retry(RetryPolicy::none())
        .configure_reqwest_0_13(|http| {
            http.retry(
                reqwest::retry::for_host("127.0.0.1")
                    .no_budget()
                    .max_retries_per_request(2)
                    .classify_fn(|attempt| attempt.retryable()),
            )
        })
        .build()
        .unwrap()
}

#[tokio::test]
async fn a_stream_the_http2_server_refused_is_sent_again() {
    // The forced retry rule recognises h2's error by type: if reqwest moved to another h2
    // major, the downcast would stop matching and this test would fail.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let streams = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&streams);
    tokio::spawn(async move {
        let (tcp, _) = listener.accept().await.unwrap();
        let mut connection = h2::server::handshake(tcp).await.unwrap();
        while let Some(Ok((_request, mut respond))) = connection.accept().await {
            if counter.fetch_add(1, Ordering::SeqCst) == 0 {
                // RFC 9113, 8.7: refused before any processing, safe to send again.
                respond.send_reset(h2::Reason::REFUSED_STREAM);
                continue;
            }
            let answer = http::Response::builder()
                .header("content-type", "application/json")
                .body(())
                .unwrap();
            let mut body = respond.send_response(answer, false).unwrap();
            body.send_data(bytes::Bytes::from_static(br#"{"name":"x"}"#), true)
                .unwrap();
        }
    });
    let transport = builder_macro::ClientBuilder::new()
        .base_url(&url)
        .retry(RetryPolicy::none())
        .configure_reqwest_0_13(reqwest::ClientBuilder::http2_prior_knowledge)
        .build()
        .unwrap();
    let response = transport
        .execute::<ClientInfo>(ApiRequest::post("/x").json(&1).unwrap(), &token())
        .await
        .unwrap();
    assert_eq!(response.body.name, "x");
    assert_eq!(streams.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn reqwest_retries_set_by_the_user_do_not_resend_a_post() {
    // A 500: the bank may have done the work.
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(500))
        .mount(&server)
        .await;
    let err = always_retrying(&server.uri())
        .execute::<ClientInfo>(ApiRequest::post("/x"), &token())
        .await
        .unwrap_err();
    assert_eq!(err.api_error().unwrap().status(), 500);
    assert_eq!(requests(&server).await, 1);

    // The connection closed before an answer: the request may have been processed.
    let connections = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&connections);
    let (url, _seen) = raw_server(move |_| {
        counter.fetch_add(1, Ordering::SeqCst);
        Seen {
            written: 0,
            client_hung_up: false,
        }
    });
    for (expected, client) in [
        (1, always_retrying(&url)),
        (
            2,
            Transport::builder("https://api.monobank.ua")
                .base_url(url)
                .retry(fast_retries())
                .build()
                .unwrap(),
        ),
    ] {
        let err = client
            .execute::<ClientInfo>(ApiRequest::post("/x"), &token())
            .await
            .unwrap_err();
        assert!(matches!(err, Error::Transport(_)), "{err:?}");
        assert_eq!(connections.load(Ordering::SeqCst), expected);
    }
}

#[test]
fn a_bad_proxy_is_refused_without_quoting_it() {
    use builder_macro::ClientBuilder;
    for bad in [
        "socks5://user:SECRET@127.0.0.1:1080",
        "not a url SECRET",
        "ftp://SECRET@proxy",
    ] {
        match ClientBuilder::new().proxy(bad).build() {
            Err(Error::InvalidRequest(e)) => {
                assert!(e.message().contains("proxy"), "{e}");
                assert!(!format!("{e} {e:?}").contains("SECRET"), "{e:?}");
            }
            other => panic!("{bad}: {other:?}"),
        }
    }
    let builder =
        Transport::builder("https://api.monobank.ua").proxy("http://user:SECRET@127.0.0.1:3128");
    let debug = format!("{builder:?}");
    assert!(
        !debug.contains("SECRET") && !debug.contains("3128"),
        "{debug}"
    );
}

#[tokio::test]
async fn requests_go_through_the_proxy() {
    // The base URL's port is closed; only the proxy answers. A plain-http request goes
    // to an http proxy whole (absolute URL), so the mock server sees its path.
    let proxy = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/x"))
        .respond_with(ResponseTemplate::new(200).set_body_string(r#"{"name":"proxied"}"#))
        .mount(&proxy)
        .await;
    let closed = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let t = Transport::builder("https://api.monobank.ua")
        .base_url(format!("http://127.0.0.1:{closed}"))
        .proxy(proxy.uri())
        .retry(RetryPolicy::none())
        .build()
        .unwrap();
    let info = t
        .execute::<ClientInfo>(ApiRequest::get("/x"), &NoAuth)
        .await
        .unwrap();
    assert_eq!(info.body.name, "proxied");
    assert_eq!(requests(&proxy).await, 1);
}

#[tokio::test]
async fn a_slow_answer_is_a_timeout() {
    // Accepts the connection (the OS does), never answers.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let t = Transport::builder("https://api.monobank.ua")
        .base_url(url)
        .timeout(Duration::from_millis(200))
        .retry(RetryPolicy::none())
        .build()
        .unwrap();
    let err = t
        .execute::<ClientInfo>(ApiRequest::get("/x"), &NoAuth)
        .await
        .unwrap_err();
    let Error::Transport(e) = &err else {
        panic!("{err:?}")
    };
    assert!(e.is_timeout() && !e.is_connect() && !e.is_body(), "{e:?}");
    assert!(err.to_string().contains("timed out"), "{err}");
    drop(listener);
}

#[tokio::test]
async fn a_body_cut_short_is_a_body_error_and_is_not_repeated() {
    let connections = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&connections);
    let (url, seen) = raw_server(move |stream| {
        counter.fetch_add(1, Ordering::SeqCst);
        let _ = stream.write_all(
            b"HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: 100\r\n\r\n{\"na",
        );
        Seen {
            written: 4,
            client_hung_up: false,
        }
    });
    // A GET with the default number of attempts: safe to repeat, but the answer had
    // begun, so the host has the request.
    let err = client_for(&url)
        .execute::<ClientInfo>(ApiRequest::get("/x"), &NoAuth)
        .await
        .unwrap_err();
    let Error::Transport(e) = &err else {
        panic!("{err:?}")
    };
    assert!(e.is_body() && !e.is_connect(), "{e:?}");
    let _ = report(seen).await;
    assert_eq!(connections.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn a_copy_without_the_rate_limiter_skips_only_the_limiter() {
    let server = MockServer::start().await;
    // The copy's call is repeated once: its repeat asks no limiter either.
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(503))
        .up_to_n_times(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(200).set_body_string(r#"{"name":"ok"}"#))
        .mount(&server)
        .await;
    let limiter = Arc::new(CountingLimiter::default());
    let t = Transport::builder("https://api.monobank.ua")
        .base_url(server.uri())
        .retry(fast_retries())
        .rate_limiter(Arc::clone(&limiter))
        .user_agent("myshop/2.1")
        .build()
        .unwrap();
    let free = t.without_rate_limiter();
    assert_eq!(free.base_url(), t.base_url());
    free.execute::<ClientInfo>(ApiRequest::get("/x"), &NoAuth)
        .await
        .unwrap();
    assert_eq!(
        limiter.0.load(Ordering::SeqCst),
        0,
        "the copy waits for no limiter"
    );
    t.execute::<ClientInfo>(ApiRequest::get("/x"), &NoAuth)
        .await
        .unwrap();
    assert_eq!(
        limiter.0.load(Ordering::SeqCst),
        1,
        "the original still does"
    );
    // Both name the application, the copy too.
    assert_eq!(
        user_agents(&server).await,
        [named_user_agent(), named_user_agent(), named_user_agent()]
    );
    assert!(format!("{free:?}").contains("rate_limiter: false"));
}
