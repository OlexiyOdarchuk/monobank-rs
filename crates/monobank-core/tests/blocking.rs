//! The blocking front-end (issue #163) against a mock server: what it sends, how it
//! repeats, and that it decides as the async front-end does.

#![cfg(feature = "blocking")]

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use monobank_core::blocking;
use monobank_core::{
    ApiRequest, Authorizer, BlockingRateLimiter, Call, Error, IdempotencyKey, IntervalLimiter,
    Method, NoAuth, RateLimitContext, Result, RetryClass, RetryPolicy, Secret, SignableRequest,
    StatusCode, TokenAuth, Transport, USER_AGENT,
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

#[allow(clippy::unwrap_used)] // a test helper, outside a `#[test]` fn
fn blocking_on(server: &MockServer) -> blocking::Transport {
    blocking::Transport::builder("https://api.monobank.ua")
        .base_url(server.uri())
        .retry(fast_retries())
        .build()
        .unwrap()
}

#[allow(clippy::unwrap_used)] // a test helper, outside a `#[test]` fn
fn async_on(server: &MockServer) -> Transport {
    Transport::builder("https://api.monobank.ua")
        .base_url(server.uri())
        .retry(fast_retries())
        .build()
        .unwrap()
}

#[test]
fn debug_shows_only_the_origin() {
    let transport = blocking::Transport::builder("https://api.monobank.ua")
        .base_url("https://h.example:8443/s3cret/v1")
        .build()
        .unwrap();
    for debug in [format!("{transport:?}"), format!("{transport:#?}")] {
        assert!(debug.contains("https://h.example:8443"), "{debug}");
        assert!(!debug.contains("s3cret"), "{debug}");
        assert!(!debug.contains("v1"), "{debug}");
    }
}

/// Runs `f` on a thread of its own, as a blocking client runs outside the runtime the
/// mock server lives in.
async fn off_runtime<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
    match tokio::task::spawn_blocking(f).await {
        Ok(value) => value,
        Err(e) => std::panic::resume_unwind(e.into_panic()),
    }
}

async fn requests(server: &MockServer) -> usize {
    server.received_requests().await.map_or(0, |r| r.len())
}

#[derive(Debug, Clone, Deserialize, PartialEq)]
struct ClientInfo {
    name: String,
}

/// Counts its calls and sends the count, so each attempt is visibly signed anew.
#[derive(Default)]
struct CountingAuth(AtomicUsize);

impl Authorizer for CountingAuth {
    fn authorize(&self, request: &mut SignableRequest<'_>) -> Result<()> {
        let n = self.0.fetch_add(1, Ordering::SeqCst) + 1;
        request.headers_mut().insert("x-attempt", n);
        Ok(())
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn sends_what_the_call_says_and_reads_the_answer() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/personal/statement/acc%2F1"))
        .and(query_param("x", "a b"))
        .and(header("x-token", "test-token"))
        .and(header("accept", "application/json"))
        .and(header("user-agent", USER_AGENT))
        .and(header("content-type", "application/json"))
        .and(body_bytes(br#"{"n":1}"#.to_vec()))
        .respond_with(
            ResponseTemplate::new(200).set_body_bytes(br#"{"name":"Ivan","extra":1}"#.to_vec()),
        )
        .expect(1)
        .mount(&server)
        .await;
    let client = blocking_on(&server);
    let info = off_runtime(move || {
        let request = ApiRequest::post("/personal/statement/{account}")
            .param("account", "acc/1")
            .query("x", "a b")
            .json(&serde_json::json!({"n": 1}))?;
        client.execute_call(
            Call::<ClientInfo>::json(request),
            &TokenAuth::new(Secret::from("test-token")),
        )
    })
    .await
    .unwrap();
    assert_eq!(info.name, "Ivan");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_get_has_no_body_and_bytes_come_as_they_are() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/doc"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(b"%PDF-1".to_vec()))
        .mount(&server)
        .await;
    let client = blocking_on(&server);
    let body =
        off_runtime(move || client.execute_call(Call::bytes(ApiRequest::get("/doc")), &NoAuth))
            .await
            .unwrap();
    assert_eq!(body, b"%PDF-1");
    let sent = server.received_requests().await.unwrap();
    assert!(sent.iter().all(|r| r.body.is_empty()));
    assert!(sent.iter().all(|r| r.headers.get("content-type").is_none()));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_temporary_failure_is_repeated_and_signed_each_time() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(503))
        .up_to_n_times(2)
        .with_priority(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(br#"{"name":"x"}"#.to_vec()))
        .with_priority(2)
        .mount(&server)
        .await;
    let client = blocking_on(&server);
    let auth = Arc::new(CountingAuth::default());
    let signer = Arc::clone(&auth);
    let info = off_runtime(move || {
        client.execute_call(Call::<ClientInfo>::json(ApiRequest::get("/x")), &*signer)
    })
    .await
    .unwrap();
    assert_eq!(info.name, "x");
    let sent = server.received_requests().await.unwrap();
    let attempts: Vec<_> = sent
        .iter()
        .map(|r| {
            r.headers
                .get("x-attempt")
                .map(|v| v.to_str().unwrap_or("").to_owned())
        })
        .collect();
    assert_eq!(
        attempts,
        [Some("1".into()), Some("2".into()), Some("3".into())]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_post_is_repeated_only_with_an_idempotency_key() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(502))
        .mount(&server)
        .await;
    let client = blocking_on(&server);
    let plain = client.clone();
    let err = off_runtime(move || {
        plain.execute_call(
            Call::<serde_json::Value>::json(ApiRequest::post("/x")),
            &NoAuth,
        )
    })
    .await
    .unwrap_err();
    assert_eq!(
        err.api_error().map(monobank_core::ApiError::status),
        Some(StatusCode::BAD_GATEWAY)
    );
    assert_eq!(requests(&server).await, 1);

    let key = IdempotencyKey::new().unwrap();
    let sent_key = key.clone();
    off_runtime(move || {
        let request = ApiRequest::post("/x").idempotency_key(sent_key);
        client.execute_call(Call::<serde_json::Value>::json(request), &NoAuth)
    })
    .await
    .unwrap_err();
    let sent = server.received_requests().await.unwrap();
    // One plain attempt, then the policy's three, all with the same key.
    assert_eq!(sent.len(), 4);
    for request in sent.iter().skip(1) {
        assert_eq!(
            request
                .headers
                .get("idempotency-key")
                .map(http::HeaderValue::as_bytes),
            Some(key.as_str().as_bytes())
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_wait_longer_than_max_delay_is_returned_not_waited() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(429).insert_header("retry-after", "120"))
        .mount(&server)
        .await;
    let client = blocking_on(&server);
    let started = Instant::now();
    let err = off_runtime(move || {
        client.execute_call(
            Call::<serde_json::Value>::json(ApiRequest::get("/x")),
            &NoAuth,
        )
    })
    .await
    .unwrap_err();
    let api = err.api_error().unwrap();
    assert!(api.is_rate_limited());
    assert_eq!(api.retry_after(), Some(Duration::from_secs(120)));
    assert_eq!(requests(&server).await, 1);
    assert!(started.elapsed() < Duration::from_secs(5));
}

/// Scenarios through both front-ends against the same mock answers: the same number of
/// requests, the same outcome. The decisions are shared code (`front::judge`,
/// `RetryPolicy::next_delay`, `retry_after`); this checks the wiring of both.
#[tokio::test(flavor = "multi_thread")]
async fn both_front_ends_repeat_alike() {
    // (method, idempotency key, statuses the mock answers in order, then 200)
    let scenarios: &[(&str, bool, &[u16])] = &[
        ("GET", false, &[]),
        ("GET", false, &[503]),
        ("GET", false, &[500, 502]),
        ("GET", false, &[504, 504, 504, 504]),
        ("GET", false, &[400]),
        ("GET", false, &[429]),
        ("POST", false, &[503]),
        ("POST", true, &[503, 503]),
        ("DELETE", false, &[502]),
    ];
    for &(verb, keyed, statuses) in scenarios {
        let mut outcomes = Vec::new();
        for front in ["async", "blocking"] {
            let server = MockServer::start().await;
            for (i, status) in statuses.iter().enumerate() {
                Mock::given(method(verb))
                    .respond_with(ResponseTemplate::new(*status))
                    .up_to_n_times(1)
                    .with_priority(u8::try_from(i + 1).unwrap())
                    .mount(&server)
                    .await;
            }
            Mock::given(method(verb))
                .respond_with(ResponseTemplate::new(200).set_body_bytes(b"{}".to_vec()))
                .with_priority(100)
                .mount(&server)
                .await;
            let request = || {
                let request = ApiRequest::new(
                    Method::try_from(&http::Method::from_bytes(verb.as_bytes()).unwrap()).unwrap(),
                    "/x",
                );
                if keyed {
                    request.idempotency_key(IdempotencyKey::from_random_bytes([7; 16]))
                } else {
                    request
                }
            };
            let call = Call::<serde_json::Value>::json(request());
            let result = if front == "async" {
                async_on(&server).execute_call(call, &NoAuth).await
            } else {
                let client = blocking_on(&server);
                off_runtime(move || client.execute_call(call, &NoAuth)).await
            };
            let outcome = match result {
                Ok(_) => "ok".to_owned(),
                Err(e) => e
                    .api_error()
                    .map_or_else(|| e.to_string(), |a| a.status().to_string()),
            };
            outcomes.push((outcome, requests(&server).await));
        }
        assert_eq!(
            outcomes[0], outcomes[1],
            "{verb} keyed={keyed} {statuses:?}"
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn one_limiter_paces_an_async_and_a_blocking_client() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(b"{}".to_vec()))
        .mount(&server)
        .await;
    let interval = Duration::from_millis(300);
    let limiter = Arc::new(IntervalLimiter::new(interval));
    let async_client = Transport::builder("https://api.monobank.ua")
        .base_url(server.uri())
        .rate_limiter(Arc::clone(&limiter))
        .build()
        .unwrap();
    let blocking_client = blocking::Transport::builder("https://api.monobank.ua")
        .base_url(server.uri())
        .rate_limiter(Arc::clone(&limiter))
        .build()
        .unwrap();
    let started = Instant::now();
    async_client
        .execute_call(
            Call::<serde_json::Value>::json(ApiRequest::get("/x")),
            &NoAuth,
        )
        .await
        .unwrap();
    off_runtime(move || {
        blocking_client.execute_call(
            Call::<serde_json::Value>::json(ApiRequest::get("/x")),
            &NoAuth,
        )
    })
    .await
    .unwrap();
    // The blocking call took the slot after the async one's.
    assert!(started.elapsed() >= interval, "{:?}", started.elapsed());
    assert_eq!(requests(&server).await, 2);
}

/// Lets every request through, counts them and keeps their keys.
#[derive(Default)]
struct CountingLimiter(std::sync::Mutex<Vec<String>>);

impl BlockingRateLimiter for CountingLimiter {
    fn acquire_blocking(&self, call: RateLimitContext<'_>) -> Result<()> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(call.key().unwrap_or_default().to_owned());
        Ok(())
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_limiter_is_asked_before_every_attempt() {
    // A GET is repeated up to the policy's three attempts; a POST is sent once.
    for (verb, sent) in [(Method::GET, 3), (Method::POST, 1)] {
        let server = MockServer::start().await;
        Mock::given(path("/x"))
            .respond_with(ResponseTemplate::new(503))
            .mount(&server)
            .await;
        let limiter = Arc::new(CountingLimiter::default());
        let client = blocking::Transport::builder("https://api.monobank.ua")
            .base_url(server.uri())
            .retry(fast_retries())
            .rate_limiter(Arc::clone(&limiter))
            .build()
            .unwrap();
        off_runtime(move || {
            let request = ApiRequest::new(verb, "/x").limiter_key("acc");
            client.execute_call(Call::<serde_json::Value>::json(request), &NoAuth)
        })
        .await
        .unwrap_err();
        assert_eq!(requests(&server).await, sent, "{verb}");
        assert_eq!(*limiter.0.lock().unwrap(), vec!["acc"; sent], "{verb}");
    }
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
    fn authorize(&self, _: &mut SignableRequest<'_>) -> Result<()> {
        self.write("sign");
        Ok(())
    }
}

impl BlockingRateLimiter for OneLog {
    fn acquire_blocking(&self, _: RateLimitContext<'_>) -> Result<()> {
        self.write("limit");
        Ok(())
    }
}

/// However long the limiter waits, the signature is made after it: it covers the time.
#[tokio::test(flavor = "multi_thread")]
async fn every_attempt_is_signed_after_the_limiter() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(503))
        .mount(&server)
        .await;
    let log = OneLog::default();
    let client = blocking::Transport::builder("https://api.monobank.ua")
        .base_url(server.uri())
        .retry(fast_retries().max_attempts(2))
        .rate_limiter(log.clone())
        .build()
        .unwrap();
    let auth = log.clone();
    off_runtime(move || {
        let call = Call::<serde_json::Value>::json(ApiRequest::get("/x"));
        client.execute_call(call, &auth)
    })
    .await
    .unwrap_err();
    assert_eq!(*log.0.lock().unwrap(), ["limit", "sign", "limit", "sign"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_repeat_keeps_the_interval_of_the_limiter() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(429))
        .mount(&server)
        .await;
    let interval = Duration::from_millis(200);
    let client = blocking::Transport::builder("https://api.monobank.ua")
        .base_url(server.uri())
        .retry(fast_retries())
        .rate_limiter(IntervalLimiter::new(interval))
        .build()
        .unwrap();
    let elapsed = off_runtime(move || {
        let started = Instant::now();
        let call = Call::<serde_json::Value>::json(ApiRequest::get("/x"));
        assert!(client.execute_call(call, &NoAuth).is_err());
        started.elapsed()
    })
    .await;
    assert_eq!(requests(&server).await, 3);
    assert!(elapsed >= interval * 2, "{elapsed:?}");
}

/// Lets the first request through; then its store is down.
#[derive(Default)]
struct FailsOnRepeat(AtomicUsize);

impl BlockingRateLimiter for FailsOnRepeat {
    fn acquire_blocking(&self, _: RateLimitContext<'_>) -> Result<()> {
        if self.0.fetch_add(1, Ordering::SeqCst) == 0 {
            Ok(())
        } else {
            Err(Error::RateLimiter("store down".into()))
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_limiter_that_fails_on_a_repeat_gives_the_banks_answer() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(503))
        .mount(&server)
        .await;
    let client = blocking::Transport::builder("https://api.monobank.ua")
        .base_url(server.uri())
        .retry(fast_retries())
        .rate_limiter(FailsOnRepeat::default())
        .build()
        .unwrap();
    let err = off_runtime(move || {
        let call = Call::<serde_json::Value>::json(ApiRequest::get("/x"));
        client.execute_call(call, &NoAuth)
    })
    .await
    .unwrap_err();
    // Not `RateLimiter`, which says that nothing was sent.
    let Error::Api(e) = err else {
        panic!("{err:?}")
    };
    assert_eq!(e.status().as_u16(), 503);
    assert_eq!(requests(&server).await, 1);
}

/// Refuses every call, to show its error stops the call before anything is sent.
struct Refusing(AtomicUsize);

impl BlockingRateLimiter for Refusing {
    fn acquire_blocking(&self, call: RateLimitContext<'_>) -> Result<()> {
        self.0.fetch_add(1, Ordering::SeqCst);
        assert_eq!(call.key(), Some("acc"));
        Err(Error::RateLimiter("store down".into()))
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_limiter_error_stops_the_call_before_sending() {
    let server = MockServer::start().await;
    let limiter = Arc::new(Refusing(AtomicUsize::new(0)));
    let client = blocking::Transport::builder("https://api.monobank.ua")
        .base_url(server.uri())
        .rate_limiter(Arc::clone(&limiter))
        .build()
        .unwrap();
    let err = off_runtime(move || {
        let request = ApiRequest::get("/x").limiter_key("acc");
        client.execute_call(Call::<serde_json::Value>::json(request), &NoAuth)
    })
    .await
    .unwrap_err();
    assert!(matches!(err, Error::RateLimiter(_)), "{err:?}");
    assert_eq!(limiter.0.load(Ordering::SeqCst), 1);
    assert_eq!(requests(&server).await, 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn redirects_are_not_followed() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/x"))
        .respond_with(ResponseTemplate::new(302).insert_header("location", "/elsewhere"))
        .mount(&server)
        .await;
    let client = blocking_on(&server);
    let err = off_runtime(move || {
        client.execute_call(
            Call::<serde_json::Value>::json(ApiRequest::get("/x")),
            &NoAuth,
        )
    })
    .await
    .unwrap_err();
    assert_eq!(
        err.api_error().map(monobank_core::ApiError::status),
        Some(StatusCode::FOUND)
    );
    assert_eq!(requests(&server).await, 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_body_past_the_limit_is_not_read() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(vec![b'a'; 20]))
        .mount(&server)
        .await;
    let client = blocking_on(&server);
    let err = off_runtime(move || {
        client.execute_call(Call::bytes(ApiRequest::get("/x").max_body(10)), &NoAuth)
    })
    .await
    .unwrap_err();
    assert!(matches!(err, Error::ResponseTooLarge(_)), "{err:?}");
    assert_eq!(requests(&server).await, 1);
}

#[test]
fn a_refused_connection_is_a_connect_error_without_the_url() {
    // A port that refuses connections: the listener's, after it is gone, while a connection
    // it accepted is open. No `bind(0)` or `connect` is given the port meanwhile.
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let client = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
    let server = listener.accept().unwrap().0;
    drop(listener);
    let _held = (client, server);
    let client = blocking::Transport::builder("https://api.monobank.ua")
        .base_url(format!("http://127.0.0.1:{port}"))
        .retry(RetryPolicy::none())
        .build()
        .unwrap();
    let request = ApiRequest::get("/personal/statement/{a}")
        .param("a", "SECRET-ACC")
        .query("token", "SECRET");
    let err = client
        .execute_call(Call::<serde_json::Value>::json(request), &NoAuth)
        .unwrap_err();
    let Error::Transport(transport) = &err else {
        panic!("{err:?}");
    };
    assert!(transport.is_connect(), "{transport:?}");
    let all = format!("{err} {err:?} {:?}", std::error::Error::source(transport));
    for hidden in ["SECRET", "token", "/personal"] {
        assert!(!all.contains(hidden), "{hidden} in {all}");
    }
}

// Nothing listens on the port, so nothing was sent: a payment too says so, and is tried
// again, whether the bank's host or the proxy refused.
#[test]
fn a_refused_connection_is_a_connect_error_for_a_write_too() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let closed = format!("http://{}", listener.local_addr().unwrap());
    drop(listener);
    let direct = blocking::Transport::builder("https://api.monobank.ua").base_url(closed.clone());
    let proxied = blocking::Transport::builder("https://api.monobank.ua").proxy(closed);
    for builder in [direct, proxied] {
        let client = builder.retry(RetryPolicy::none()).build().unwrap();
        let err = client
            .execute_call(json_call(ApiRequest::post("/pay")), &NoAuth)
            .unwrap_err();
        let Error::Transport(transport) = &err else {
            panic!("{err:?}");
        };
        assert!(transport.is_connect(), "{transport:?}");
        assert!(transport.is_retryable(false), "{transport:?}");
        assert!(!format!("{err}").contains("may have been done"), "{err}");
    }
}

// RFC 6761, 6.4: names under `.invalid` do not resolve. Nothing was sent, so a POST too is
// tried again, and `is_connect` says so to the caller (`TransportError`'s docs).
#[tokio::test(flavor = "multi_thread")]
async fn a_name_that_does_not_resolve_is_a_connect_error() {
    for request in [ApiRequest::get("/x"), ApiRequest::post("/pay")] {
        let (async_client, blocking_client) = both_on(
            "https://no-such-host.invalid",
            fast_retries(),
            Duration::from_secs(20),
        );
        let in_async = async_client
            .execute_call(json_call(request.clone()), &NoAuth)
            .await;
        let call = json_call(request);
        let in_blocking = off_runtime(move || blocking_client.execute_call(call, &NoAuth)).await;
        for result in [in_async, in_blocking] {
            let err = result.unwrap_err();
            let Error::Transport(e) = &err else {
                panic!("{err:?}");
            };
            assert!(e.is_connect() && e.is_request(), "{e:?}");
            assert!(!e.is_timeout() && !e.is_body(), "{e:?}");
            assert!(std::error::Error::source(e).is_some(), "{e:?}");
        }
    }
}

// The limit of a success's body is 8 MiB, or what the builder says (the maintainer,
// 2026-12-30). A call with a larger limit of its own (documents) keeps it.
#[tokio::test(flavor = "multi_thread")]
async fn the_builder_sets_the_limit_of_an_answers_size() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(vec![b'x'; 101]))
        .mount(&server)
        .await;
    let get = || Call::bytes(ApiRequest::get("/x"));
    for (limit, passes) in [(100, false), (101, true)] {
        let base = "https://api.monobank.ua";
        let async_client = Transport::builder(base)
            .base_url(server.uri())
            .max_response_size(limit)
            .build()
            .unwrap();
        let blocking_client = blocking::Transport::builder(base)
            .base_url(server.uri())
            .max_response_size(limit)
            .build()
            .unwrap();
        let document = || Call::bytes(ApiRequest::get("/x").max_body(1000));
        assert_eq!(
            async_client
                .execute_call(document(), &NoAuth)
                .await
                .unwrap()
                .len(),
            101
        );
        let in_async = async_client.execute_call(get(), &NoAuth).await;
        let (in_blocking, its_own) = off_runtime(move || {
            (
                blocking_client.execute_call(get(), &NoAuth),
                blocking_client.execute_call(document(), &NoAuth),
            )
        })
        .await;
        assert_eq!(its_own.unwrap().len(), 101);
        for result in [in_async, in_blocking] {
            match result {
                Ok(body) => assert!(passes && body.len() == 101),
                Err(Error::ResponseTooLarge(e)) => assert!(!passes && e.limit() == limit),
                Err(e) => panic!("{e:?}"),
            }
        }
    }
}

#[test]
fn a_limit_of_no_bytes_is_refused() {
    let base = "https://api.monobank.ua";
    let in_async = Transport::builder(base)
        .max_response_size(0)
        .build()
        .map(|_| ());
    let in_blocking = blocking::Transport::builder(base)
        .max_response_size(0)
        .build()
        .map(|_| ());
    for result in [in_async, in_blocking] {
        assert!(
            matches!(result, Err(Error::InvalidRequest(_))),
            "{result:?}"
        );
    }
}

#[test]
fn a_base_url_without_two_slashes_is_refused_unquoted() {
    for url in [
        "http:/s3cret/x",
        "http:///s3cret/x",
        "http:s3cret/x",
        "https:/s3cret/v1",
        "https:///s3cret/v1",
        "https:s3cret/x",
        "https:\\s3cret\\x",
    ] {
        for allow in [false, true] {
            let builder = blocking::Transport::builder("https://api.monobank.ua")
                .base_url(url)
                .allow_insecure_base_url(allow);
            assert!(!format!("{builder:?}").contains("s3cret"), "{url}");
            let error = builder.build().unwrap_err();
            assert!(
                matches!(error, Error::InvalidRequest(_)),
                "{url}: {error:?}"
            );
            assert!(!format!("{error} {error:?}").contains("s3cret"), "{url}");
        }
    }
    // As a default base URL: what the built client prints.
    for url in ["http:/s3cret/x", "https:/s3cret/v1", "https:s3cret/x"] {
        let debug = format!("{:?}", blocking::Transport::new(url));
        assert!(!debug.contains("s3cret"), "{url}: {debug}");
    }
    for (url, shown) in [
        ("HTTPS://H.example/v1", "https://h.example"),
        ("https://h.example:8443/v1", "https://h.example:8443"),
        ("https://[2001:db8::1]/v1", "https://[2001:db8::1]"),
        ("http://127.0.0.1/v1", "http://127.0.0.1"),
    ] {
        let built = blocking::Transport::builder("https://api.monobank.ua")
            .base_url(url)
            .build()
            .unwrap();
        assert!(format!("{built:?}").contains(shown), "{url}: {built:?}");
    }
}

#[test]
fn the_builder_checks_what_it_is_given() {
    let insecure = blocking::Transport::builder("https://api.monobank.ua")
        .base_url("http://example.com")
        .build();
    assert!(
        matches!(insecure, Err(Error::InsecureUrl(_))),
        "{insecure:?}"
    );
    let allowed = blocking::Transport::builder("https://api.monobank.ua")
        .base_url("http://example.com")
        .allow_insecure_base_url(true)
        .build();
    assert!(allowed.is_ok());
    let proxy = blocking::Transport::builder("https://api.monobank.ua")
        .proxy("ftp://user:hunter2@proxy")
        .build();
    let message = format!("{:?}", proxy.unwrap_err());
    assert!(!message.contains("hunter2"), "{message}");
    // A default base URL that does not parse is reported by every call, not by `new`.
    let broken = blocking::Transport::new("not a url");
    let err = broken
        .execute_call(
            Call::<serde_json::Value>::json(ApiRequest::get("/x")),
            &NoAuth,
        )
        .unwrap_err();
    assert!(matches!(err, Error::InvalidRequest(_)), "{err:?}");
    let debug = format!(
        "{:?}",
        blocking::Transport::builder("https://api.monobank.ua").proxy("http://u:hunter2@p:1")
    );
    assert!(!debug.contains("hunter2"), "{debug}");
}

/// A blocking client's builder, as an API crate writes it.
pub struct BlockingClientBuilder {
    transport: blocking::TransportBuilder,
}

impl BlockingClientBuilder {
    monobank_core::transport_builder_methods!(blocking transport);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_blocking_builder_gets_the_transport_settings() {
    let builder = BlockingClientBuilder {
        transport: blocking::Transport::builder("https://api.monobank.ua"),
    }
    .base_url("http://127.0.0.1:9")
    .retry(RetryPolicy::none())
    .timeout(Duration::from_secs(1))
    .connect_timeout(Duration::from_secs(1))
    .rate_limiter(IntervalLimiter::new(Duration::from_secs(1)))
    .proxy("http://127.0.0.1:3128");
    let transport = builder.transport.build().unwrap();
    assert_eq!(
        transport.base_url().map(url::Url::as_str),
        Some("http://127.0.0.1:9/")
    );

    // The header a server sees: a method that drops the name would still build.
    let raw = raw_server("http", vec![ok_answer()]);
    let named = BlockingClientBuilder {
        transport: blocking::Transport::builder("https://api.monobank.ua"),
    }
    .base_url(&raw.url)
    .user_agent("myshop/2.1")
    .transport
    .build()
    .unwrap();
    let call = Call::<serde_json::Value>::json(ApiRequest::get("/bank/currency"));
    off_runtime(move || named.execute_call(call, &NoAuth))
        .await
        .unwrap();
    let head = raw.heads.lock().unwrap()[0].clone();
    let expected = format!("user-agent: myshop/2.1 {USER_AGENT}");
    assert!(head.lines().any(|line| line == expected), "{head}");
}

// Answers wiremock cannot give (a stalled or broken body, a raw chunked body, a closed
// connection, a non-TLS server behind an `https` URL) come from a raw socket.

/// What a raw server does with one connection, after reading the request's head.
/// The clients' timeout where a server stalls, which it does for three times as long:
/// enough for a loaded machine not to reach it by itself.
const TIMEOUT: Duration = Duration::from_secs(1);

#[derive(Clone, Debug)]
enum Script {
    /// Closes the connection without an answer.
    Close,
    /// Writes these bytes, then closes.
    Write(Vec<u8>),
    /// Writes these bytes, then resets the connection, for a request with a body: it is
    /// left unread.
    Reset(Vec<u8>),
    /// Writes these bytes, then holds the connection open this long.
    Stall(Vec<u8>, Duration),
}

struct Raw {
    url: String,
    connections: Arc<AtomicUsize>,
    /// The head of each request, lower case.
    heads: Arc<std::sync::Mutex<Vec<String>>>,
}

impl Raw {
    fn connections(&self) -> usize {
        self.connections.load(Ordering::SeqCst)
    }
}

/// Serves connection `n` with `scripts[n]`, or the last script past the end.
#[allow(clippy::unwrap_used)] // a test helper, outside a `#[test]` fn
fn raw_server(scheme: &str, scripts: Vec<Script>) -> Raw {
    use std::io::{Read as _, Write as _};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!(
        "{scheme}://127.0.0.1:{}",
        listener.local_addr().unwrap().port()
    );
    let connections = Arc::new(AtomicUsize::new(0));
    let heads = Arc::new(std::sync::Mutex::new(Vec::new()));
    let (count, seen) = (Arc::clone(&connections), Arc::clone(&heads));
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { return };
            let n = count.fetch_add(1, Ordering::SeqCst);
            let script = scripts
                .get(n)
                .or_else(|| scripts.last())
                .cloned()
                .unwrap_or(Script::Close);
            stream
                .set_read_timeout(Some(Duration::from_millis(500)))
                .unwrap();
            let mut head = Vec::new();
            let mut byte = [0u8; 1];
            while !head.ends_with(b"\r\n\r\n") {
                match stream.read(&mut byte) {
                    Ok(1) => head.push(byte[0]),
                    _ => break,
                }
            }
            seen.lock()
                .unwrap()
                .push(String::from_utf8_lossy(&head).to_ascii_lowercase());
            match script {
                Script::Close => {}
                Script::Write(bytes) => {
                    let _ = stream.write_all(&bytes);
                }
                Script::Reset(bytes) => {
                    let _ = stream.write_all(&bytes);
                    // A reset drops what the client has not read yet.
                    std::thread::sleep(Duration::from_millis(200));
                }
                Script::Stall(bytes, hold) => {
                    let _ = stream.write_all(&bytes);
                    let _ = stream.flush();
                    // Not on this thread: the client may connect again meanwhile.
                    std::thread::spawn(move || {
                        std::thread::sleep(hold);
                        drop(stream);
                    });
                }
            }
        }
    });
    Raw {
        url,
        connections,
        heads,
    }
}

fn ok_answer() -> Script {
    Script::Write(b"HTTP/1.1 200 OK\r\ncontent-length: 2\r\nconnection: close\r\n\r\n{}".to_vec())
}

#[allow(clippy::unwrap_used)] // a test helper, outside a `#[test]` fn
fn both_on(url: &str, retry: RetryPolicy, timeout: Duration) -> (Transport, blocking::Transport) {
    let async_client = Transport::builder("https://api.monobank.ua")
        .base_url(url)
        .retry(retry)
        .timeout(timeout)
        .build()
        .unwrap();
    let blocking_client = blocking::Transport::builder("https://api.monobank.ua")
        .base_url(url)
        .retry(retry)
        .timeout(timeout)
        .build()
        .unwrap();
    (async_client, blocking_client)
}

/// Runs `call()` through both transports on servers made by `server()`, and returns
/// each result with the number of connections it took.
async fn on_both<T: Send + 'static>(
    server: impl Fn() -> Raw,
    retry: RetryPolicy,
    timeout: Duration,
    call: impl Fn() -> Call<T> + Send + Sync + Clone + 'static,
) -> [(Result<T>, usize); 2] {
    let raw = server();
    let (async_client, _) = both_on(&raw.url, retry, timeout);
    let async_result = async_client.execute_call(call(), &NoAuth).await;
    let async_side = (async_result, raw.connections());
    let raw = server();
    let (_, blocking_client) = both_on(&raw.url, retry, timeout);
    let blocking_result = off_runtime(move || blocking_client.execute_call(call(), &NoAuth)).await;
    [async_side, (blocking_result, raw.connections())]
}

#[tokio::test(flavor = "multi_thread")]
async fn a_timeout_while_the_body_is_read_is_a_timeout() {
    let partial = b"HTTP/1.1 200 OK\r\ncontent-length: 100\r\n\r\n{\"a\":".to_vec();
    let results = on_both(
        || raw_server("http", vec![Script::Stall(partial.clone(), TIMEOUT * 3)]),
        RetryPolicy::none(),
        TIMEOUT,
        || Call::<serde_json::Value>::json(ApiRequest::get("/x")),
    )
    .await;
    for (result, connections) in results {
        let err = result.unwrap_err();
        let Error::Transport(transport) = &err else {
            panic!("{err:?}");
        };
        assert!(
            transport.is_timeout() && transport.is_body(),
            "{transport:?}"
        );
        assert_eq!(connections, 1);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_body_cut_short_is_a_body_error() {
    let cut = b"HTTP/1.1 200 OK\r\ncontent-length: 100\r\n\r\n{\"a\":".to_vec();
    let results = on_both(
        || raw_server("http", vec![Script::Write(cut.clone())]),
        RetryPolicy::none(),
        Duration::from_secs(5),
        || Call::<serde_json::Value>::json(ApiRequest::get("/x")),
    )
    .await;
    for (result, connections) in results {
        let err = result.unwrap_err();
        let Error::Transport(transport) = &err else {
            panic!("{err:?}");
        };
        assert!(
            transport.is_body() && !transport.is_timeout(),
            "{transport:?}"
        );
        assert_eq!(connections, 1);
    }
}

// The maintainer's decision of 2026-12-30 (issue #453): a read whose answer broke off is
// repeated by the usual rule; never a write, whatever its key or class.
#[tokio::test(flavor = "multi_thread")]
async fn a_read_whose_answer_broke_off_is_repeated_and_a_write_is_not() {
    let read: fn() -> ApiRequest = || ApiRequest::get("/x");
    let writes: [fn() -> ApiRequest; 5] = [
        || ApiRequest::post("/pay"),
        || ApiRequest::post("/x").retry(RetryClass::Safe),
        || ApiRequest::post("/pay").idempotency_key(IdempotencyKey::from_random_bytes([1; 16])),
        || ApiRequest::delete("/x").retry(RetryClass::Safe),
        // A GET that does something besides reading.
        || ApiRequest::get("/cancel").retry(RetryClass::Never),
    ];
    for stall in [false, true] {
        let broken = broken_answer("200 OK", "{\"a", stall);
        let scripts = vec![broken.clone(), broken.clone(), ok_answer()];
        for (result, connections) in on_broken(scripts, move || json_call(read())).await {
            assert_eq!(result.unwrap(), serde_json::json!({}));
            assert_eq!(connections, 3);
        }
        // The attempts are limited as ever, and the last failure is returned.
        for (result, connections) in
            on_broken(vec![broken.clone()], move || json_call(read())).await
        {
            assert!(matches!(result.unwrap_err(), Error::Transport(e) if e.is_body()));
            assert_eq!(connections, 3);
        }
        for write in writes {
            let scripts = vec![broken.clone(), ok_answer()];
            for (result, connections) in on_broken(scripts, move || json_call(write())).await {
                assert!(matches!(result.unwrap_err(), Error::Transport(e) if e.is_body()));
                assert_eq!(connections, 1, "{:?}", write());
            }
        }
    }
}

/// An answer whose head announces more body than comes: `body`, then the connection
/// closes, or (with `stall`) nothing more until the client's timeout.
fn broken_answer(head: &str, body: &str, stall: bool) -> Script {
    let bytes = format!("HTTP/1.1 {head}\r\ncontent-length: 1000\r\n\r\n{body}").into_bytes();
    if stall {
        Script::Stall(bytes, TIMEOUT * 3)
    } else {
        Script::Write(bytes)
    }
}

/// `call` through both clients on a server that gives `scripts`, with [`TIMEOUT`].
async fn on_broken<T: Send + 'static>(
    scripts: Vec<Script>,
    call: impl Fn() -> Call<T> + Send + Sync + Clone + 'static,
) -> [(Result<T>, usize); 2] {
    on_both(
        || raw_server("http", scripts.clone()),
        fast_retries(),
        TIMEOUT,
        call,
    )
    .await
}

fn json_call(request: ApiRequest) -> Call<serde_json::Value> {
    Call::json(request)
}

// Issue #453, item 1: the status is known, so it is what the caller learns.
#[tokio::test(flavor = "multi_thread")]
async fn an_error_answer_whose_body_breaks_off_keeps_its_status() {
    for stall in [false, true] {
        for (head, body) in [
            ("400 Bad Request", "{\"errorDescr"),
            ("401 Unauthorized", ""),
            // A POST is not repeated after a 5xx either; the status says so.
            ("503 Service Unavailable", "<html>"),
        ] {
            let script = broken_answer(head, body, stall);
            for (result, connections) in
                on_broken(vec![script], || json_call(ApiRequest::post("/pay"))).await
            {
                let err = result.unwrap_err();
                let api = err.api_error().unwrap_or_else(|| panic!("{head}: {err:?}"));
                assert_eq!(api.status().as_u16().to_string(), head[..3]);
                assert_eq!(api.body(), body, "what was read");
                assert_eq!(api.description(), None);
                assert_eq!(connections, 1, "{head}");
            }
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_message_that_came_whole_is_read_although_the_body_broke_off_after_it() {
    let script = broken_answer("400 Bad Request", r#"{"errorDescription":"no"}"#, false);
    for (result, _) in on_broken(vec![script], || json_call(ApiRequest::post("/pay"))).await {
        let err = result.unwrap_err();
        assert_eq!(err.api_error().unwrap().description(), Some("no"));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_temporary_status_with_a_broken_body_is_repeated_by_the_usual_rule() {
    for stall in [false, true] {
        let scripts = vec![
            broken_answer("500 Internal Server Error", "{\"a", stall),
            ok_answer(),
        ];
        for (result, connections) in on_broken(scripts, || json_call(ApiRequest::get("/x"))).await {
            assert_eq!(result.unwrap(), serde_json::json!({}));
            assert_eq!(connections, 2);
        }
    }
    // The headers came whole: a wait longer than `max_delay` is returned, not waited.
    let script = broken_answer("429 Too Many Requests\r\nretry-after: 60", "", false);
    for (result, connections) in on_broken(vec![script], || json_call(ApiRequest::get("/x"))).await
    {
        let err = result.unwrap_err();
        let api = err.api_error().unwrap();
        assert_eq!(api.retry_after(), Some(Duration::from_secs(60)));
        assert_eq!(connections, 1);
    }
}

// `is_edge_block` is "a body neither blank nor JSON"; of a body that broke off nobody
// knows what it was, unless it starts as a page.
#[tokio::test(flavor = "multi_thread")]
async fn a_403_whose_json_broke_off_is_not_an_edge_block() {
    for (body, edge) in [("{\"errorDescr", false), ("<html><bo", true)] {
        let script = broken_answer("403 Forbidden", body, false);
        for (result, _) in on_broken(vec![script], || json_call(ApiRequest::get("/x"))).await {
            let err = result.unwrap_err();
            assert_eq!(err.api_error().unwrap().is_edge_block(), edge, "{body}");
        }
    }
}

// The rule agreed with go-monobank-sdk (2026-12-30): what is lost could have been an
// `errCode`, so a write that reads no answer is not known to be done, unless one complete
// JSON value without an `errCode` came.
#[tokio::test(flavor = "multi_thread")]
async fn a_write_without_an_answer_to_read_is_unknown_when_the_body_breaks_off() {
    for stall in [false, true] {
        for body in ["{}", r#"{"status":"ok"}"#, r#"{"errCode":""}"#] {
            let script = broken_answer("200 OK", body, stall);
            for (result, connections) in
                on_broken(vec![script], || Call::empty(ApiRequest::post("/x"))).await
            {
                assert!(result.is_ok(), "{body}: {result:?}");
                assert_eq!(connections, 1);
            }
        }
        for body in ["", r#"{"errCode":"X","errText":"no""#, r#"{"status":"ok""#] {
            let script = broken_answer("200 OK", body, stall);
            for (result, connections) in on_broken(vec![script], || {
                Call::empty(ApiRequest::post("/x")).map(|()| "done")
            })
            .await
            {
                let Err(Error::Transport(e)) = result else {
                    panic!("{body}: {result:?}");
                };
                assert!(e.is_body() && !e.is_timeout(), "{body}: {e:?}");
                assert!(e.to_string().contains("may have been done"), "{body}: {e}");
                assert_eq!(connections, 1);
            }
        }
    }
    // Chunked, and the last chunk never comes.
    let unfinished = "HTTP/1.1 200 OK\r\ntransfer-encoding: chunked\r\n\r\n";
    let script = Script::Write(unfinished.as_bytes().to_vec());
    for (result, _) in on_broken(vec![script], || Call::empty(ApiRequest::post("/x"))).await {
        assert!(
            matches!(&result, Err(Error::Transport(e)) if e.is_body()),
            "{result:?}"
        );
    }
    // A refusal is one whatever the call reads.
    let script = broken_answer("400 Bad Request", "", false);
    for (result, _) in on_broken(vec![script], || Call::empty(ApiRequest::post("/x"))).await {
        assert_eq!(result.unwrap_err().api_error().unwrap().status(), 400);
    }
}

// A whole body is judged as one that broke off after it, by both clients.
#[tokio::test(flavor = "multi_thread")]
async fn a_whole_refusal_in_a_success_is_an_api_error_without_an_answer_to_read() {
    for (body, code) in [
        (r#"{"errCode":"X","errText":"no"}"#, Some("X")),
        (r#"{"errCode":null}"#, None),
    ] {
        let whole = format!(
            "HTTP/1.1 200 OK\r\ncontent-length: {}\r\n\r\n{body}",
            body.len()
        );
        let call = || Call::empty(ApiRequest::post("/x"));
        for (result, connections) in on_broken(vec![Script::Write(whole.into_bytes())], call).await
        {
            let told = result.as_ref().err().and_then(Error::api_error);
            assert_eq!(told.and_then(|e| e.code()), code, "{body}: {result:?}");
            assert_eq!(result.is_err(), code.is_some(), "{body}: {result:?}");
            assert_eq!(connections, 1);
        }
    }
}

// The rule of `Call` for a refusal is the same for a whole body and for one that broke off
// after it, for a read and for a write, and a read is not asked again.
#[tokio::test(flavor = "multi_thread")]
async fn a_refusal_in_a_success_is_one_whatever_the_model() {
    #[derive(Debug, serde::Deserialize)]
    struct Loose {
        id: Option<String>,
        #[serde(default)]
        list: Vec<Paid>,
    }
    let alone = r#"{"errCode":"X","errText":"no","id":null,"list":[]}"#;
    let with_data = r#"{"errCode":"59","errText":"no","id":"i"}"#;
    let unreadable = r#"{"errCode":"X","id":7}"#;
    let unknown = r#"{"errCode":"X","message":"no"}"#;
    let coded = r#"{"errCode":"X","errText":"no","id":"i"}"#;
    for request in [ApiRequest::get("/x"), ApiRequest::post("/x")] {
        for lost in [0, 100] {
            let script =
                |body: &str| vec![raw_answer("200 OK", body.as_bytes(), body.len() + lost)];
            let strict = {
                let request = request.clone();
                move || {
                    Call::<Paid>::json(request.clone())
                        .with_code_in_data()
                        .map(|paid| Some(paid.id))
                }
            };
            let loose = {
                let request = request.clone();
                move || {
                    Call::<Loose>::json(request.clone())
                        .with_code_in_data()
                        .map(|loose| loose.id)
                }
            };
            // Without the opt-out data beside the code changes nothing.
            let plain = {
                let request = request.clone();
                move || Call::<Loose>::json(request.clone()).map(|loose| loose.id)
            };
            let rows = {
                let request = request.clone();
                move || {
                    Call::<Loose>::json(request.clone())
                        .map(|loose| loose.list.into_iter().next().map(|paid| paid.id))
                }
            };
            let mut refused = Vec::from(on_broken(script(alone), strict.clone()).await);
            for body in [alone, unknown, coded] {
                refused.extend(on_broken(script(body), plain.clone()).await);
            }
            refused.extend(on_broken(script(alone), loose.clone()).await);
            refused.extend(on_broken(script(alone), rows).await);
            // A read asks again for the rest of an answer that is not known to be a refusal.
            if lost == 0 || request.method().as_str() == "POST" {
                refused.extend(on_broken(script(unreadable), strict.clone()).await);
                for (result, _) in on_broken(script(with_data), strict).await {
                    assert_eq!(result.unwrap().as_deref(), Some("i"));
                }
                for (result, _) in on_broken(script(with_data), loose).await {
                    assert_eq!(result.unwrap().as_deref(), Some("i"));
                }
            }
            for (result, connections) in refused {
                let error = result.unwrap_err();
                let api = error
                    .api_error()
                    .unwrap_or_else(|| panic!("{lost}: {error:?}"));
                assert_eq!((api.status().as_u16(), api.code()), (200, Some("X")));
                assert_eq!(connections, 1);
            }
        }
    }
}

// Only a closed connection ends a body that has no length. A reset one (a proxy or the
// server died) does not, and neither client may take what came for the whole.
#[tokio::test(flavor = "multi_thread")]
async fn a_reset_connection_is_not_the_end_of_a_body() {
    // The server leaves this unread, so closing resets the connection.
    let write = || {
        ApiRequest::post("/x")
            .json(&serde_json::json!({"a": 1}))
            .unwrap()
    };
    let no_length = "HTTP/1.1 200 OK\r\nconnection: close\r\n\r\n";
    let with_length = "HTTP/1.1 200 OK\r\ncontent-length: 100\r\n\r\n";
    let chunked = "HTTP/1.1 200 OK\r\ntransfer-encoding: chunked\r\n\r\n";
    let cut = r#"{"errCode":"X","errT"#;
    for answer in [
        no_length.to_owned(),
        format!("{no_length}{cut}"),
        format!("{with_length}{cut}"),
        format!("{chunked}14\r\n{cut}\r\n"),
        format!("{chunked}ff\r\n{cut}"),
    ] {
        let script = || vec![Script::Reset(answer.clone().into_bytes())];
        let empty = move || Call::empty(write());
        let json = move || json_call(write()).map(|_| ());
        let mut results = Vec::from(on_broken(script(), empty).await);
        results.extend(on_broken(script(), json).await);
        for (result, connections) in results {
            let Err(Error::Transport(e)) = result else {
                panic!("{answer:?}: {result:?}");
            };
            assert!(e.is_body() && !e.is_timeout(), "{answer:?}: {e:?}");
            assert!(e.to_string().contains("may have been done"), "{e}");
            assert_eq!(connections, 1);
        }
    }
    // Closed as it should be: the end.
    for (body, whole) in [
        ("", true),
        (r#"{"status":"ok"}"#, true),
        (r#"{"cut"#, false),
    ] {
        let script = vec![Script::Write(format!("{no_length}{body}").into_bytes())];
        for (result, _) in on_broken(script, || Call::empty(ApiRequest::post("/x"))).await {
            match result {
                Ok(()) => assert!(whole, "{body}"),
                // Not an answer of the bank's, though its end was seen.
                Err(Error::Decode(_)) => assert!(!whole, "{body}"),
                Err(e) => panic!("{body}: {e:?}"),
            }
        }
    }
    // One JSON value came whole before the reset: as with any other break.
    let done = format!("{no_length}{{\"id\":\"i\"}}");
    let read = move || Call::<Paid>::json(write());
    for (result, _) in on_broken(vec![Script::Reset(done.into_bytes())], read).await {
        assert_eq!(result.unwrap(), Paid { id: "i".into() });
    }
}

/// An `HTTP/1.1` answer whose `content-length` is `length`, then the end of the connection.
fn raw_answer(head: &str, body: &[u8], length: usize) -> Script {
    let head = format!("HTTP/1.1 {head}\r\nconnection: close\r\ncontent-length: {length}\r\n\r\n");
    Script::Write([head.as_bytes(), body].concat())
}

// The bank cuts a long text in the middle of a character: a broken character must not hide
// what the answer says, whole or broken off after it.
#[tokio::test(flavor = "multi_thread")]
async fn a_broken_character_does_not_hide_a_refusal() {
    let refusals: [&[u8]; 3] = [
        b"{\"errCode\":\"BAD\",\"errText\":\"\xd0\"}",
        b"{\"errCode\":\"BAD\",\"errText\":\"no\xf0\x9f\x98\"}",
        br#"{"errCode":"BAD","errText":"no \ud83d"}"#,
    ];
    let success = br#"{"status":"done \ud83d"}"#;
    for lost in [0, 100] {
        for body in refusals {
            let script = || vec![raw_answer("200 OK", body, body.len() + lost)];
            let empty = || Call::empty(ApiRequest::post("/refund"));
            let mut results = Vec::from(on_broken(script(), empty).await);
            // A model that reads it: `Paid` needs its own field.
            let read = || Call::<Paid>::json(ApiRequest::post("/refund")).map(|_| ());
            if lost > 0 {
                results.extend(on_broken(script(), read).await);
            }
            for (result, connections) in results {
                let error = result.unwrap_err();
                let api = error.api_error().unwrap_or_else(|| panic!("{error:?}"));
                assert_eq!((api.status().as_u16(), api.code()), (200, Some("BAD")));
                assert!(api.description().unwrap().contains('\u{fffd}'), "{api:?}");
                assert_eq!(connections, 1);
            }
        }
        // And no refusal is made of a success.
        let script = vec![raw_answer("200 OK", success, success.len() + lost)];
        for (result, _) in on_broken(script, || Call::empty(ApiRequest::post("/refund"))).await {
            assert!(result.is_ok(), "{lost}: {result:?}");
        }
        let script = vec![raw_answer("200 OK", success, success.len() + lost)];
        for (result, _) in on_broken(script, || json_call(ApiRequest::post("/refund"))).await {
            assert_eq!(result.unwrap()["status"], "done \u{fffd}");
        }
    }
}

// The same for the bank's 404 to a repeated delete.
#[tokio::test(flavor = "multi_thread")]
async fn a_broken_character_does_not_hide_the_banks_404() {
    for body in [
        &b"{\"errText\":\"\xd0\"}"[..],
        br#"{"errText":"no \ud83d"}"#,
    ] {
        let gone = raw_answer("404 Not Found", body, body.len());
        let call = || {
            let request = ApiRequest::delete("/x").retry(RetryClass::Safe);
            Call::empty(request.changes_state(None).gone_if_repeated())
        };
        for (result, connections) in on_broken(vec![Script::Close, gone], call).await {
            assert!(result.is_ok(), "{result:?}");
            assert!(connections > 1);
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_write_whose_answer_is_really_empty_is_a_success() {
    for answer in [
        "HTTP/1.1 200 OK\r\ncontent-length: 0\r\n\r\n",
        "HTTP/1.1 200 OK\r\ntransfer-encoding: chunked\r\n\r\n0\r\n\r\n",
        "HTTP/1.1 204 No Content\r\n\r\n",
    ] {
        let script = Script::Write(answer.as_bytes().to_vec());
        let call = || {
            let expected = [StatusCode::OK, StatusCode::NO_CONTENT];
            Call::empty(ApiRequest::post("/x").expect(&expected))
        };
        for (result, connections) in on_broken(vec![script], call).await {
            assert!(result.is_ok(), "{answer}: {result:?}");
            assert_eq!(connections, 1);
        }
    }
}

// The bank's refusal in a success status, complete although the transfer broke off: known,
// also to a model that every object fits.
#[tokio::test(flavor = "multi_thread")]
async fn a_complete_error_body_before_the_break_is_an_api_error() {
    #[derive(Debug, serde::Deserialize)]
    struct Loose {
        #[serde(rename = "errCode")]
        code: Option<String>,
    }
    for body in [r#"{"errCode":"X","errText":"no"}"#, r#"{"errCode":"X"}"#] {
        let script = broken_answer("200 OK", body, false);
        let strict = || Call::<Paid>::json(ApiRequest::post("/pay")).map(|_| ());
        let loose = || Call::<Loose>::json(ApiRequest::post("/pay")).map(|_| ());
        let results = [
            on_broken(vec![script.clone()], strict).await,
            on_broken(vec![script], loose).await,
        ];
        for (result, connections) in results.into_iter().flatten() {
            let err = result.unwrap_err();
            let api = err.api_error().unwrap_or_else(|| panic!("{body}: {err:?}"));
            assert_eq!((api.status().as_u16(), api.code()), (200, Some("X")));
            assert_eq!(connections, 1);
        }
    }
    // No answer is expected here, so any `errCode` is a refusal.
    let script = broken_answer("200 OK", r#"{"errCode":"X","id":"1"}"#, false);
    for (result, _) in on_broken(vec![script], || Call::empty(ApiRequest::post("/x"))).await {
        let err = result.unwrap_err();
        assert_eq!(err.api_error().and_then(|e| e.code()), Some("X"), "{err:?}");
    }
    // A model's own `errCode` (why an invoice failed) or an empty one is no error body.
    for (body, code) in [
        (r#"{"errCode":"59","invoiceId":"i"}"#, "59"),
        (r#"{"errCode":"","errText":""}"#, ""),
    ] {
        let script = broken_answer("200 OK", body, false);
        let call = || Call::<Loose>::json(ApiRequest::post("/pay")).with_code_in_data();
        for (result, _) in on_broken(vec![script], call).await {
            assert_eq!(result.unwrap().code.as_deref(), Some(code), "{body}");
        }
    }
}

// A write that the bank answered with a success, whose body then breaks off or does not
// come in time: `if err.is_timeout() { retry }` around the SDK must not send it again.
#[tokio::test(flavor = "multi_thread")]
async fn a_write_the_bank_answered_is_not_a_timeout_when_its_body_is_lost() {
    let writes: [fn() -> ApiRequest; 4] = [
        || ApiRequest::post("/pay").expect(&[StatusCode::OK, StatusCode::CREATED]),
        || ApiRequest::delete("/x").expect(&[StatusCode::OK, StatusCode::CREATED]),
        // With a key the SDK's own repeat is safe; one from outside may make a new key.
        || {
            ApiRequest::post("/pay")
                .expect(&[StatusCode::OK, StatusCode::CREATED])
                .idempotency_key(IdempotencyKey::from_random_bytes([1; 16]))
        },
        // A GET that does something besides reading.
        || {
            ApiRequest::get("/cancel")
                .expect(&[StatusCode::OK, StatusCode::CREATED])
                .retry(RetryClass::Never)
        },
    ];
    for stall in [false, true] {
        for write in writes {
            let script = broken_answer("201 Created", "{\"invoiceId\":", stall);
            for (result, connections) in on_broken(vec![script], move || json_call(write())).await {
                let err = result.unwrap_err();
                let Error::Transport(e) = &err else {
                    panic!("{err:?}");
                };
                assert!(e.is_body() && !e.is_timeout(), "{e:?}");
                assert!(!e.is_connect() && !e.is_request(), "{e:?}");
                let text = err.to_string();
                assert!(text.contains("HTTP 201"), "{text}");
                assert!(text.contains("may have been done"), "{text}");
                assert_eq!(connections, 1);
            }
        }
    }
}

#[derive(Debug, PartialEq, serde::Deserialize)]
struct Paid {
    id: String,
}

// The rule of issue #453: what came of a write's answer is enough if it is one complete
// JSON value the model reads; only the end of the transfer is missing. Else the error says
// that the operation may have been done.
#[tokio::test(flavor = "multi_thread")]
async fn a_write_whose_answer_came_whole_before_the_break_is_a_success() {
    let write = || Call::<Paid>::json(ApiRequest::post("/pay"));
    for stall in [false, true] {
        for body in [r#"{"id":"p1"}"#, "{\"id\":\"p1\"}\r\n"] {
            let script = broken_answer("200 OK", body, stall);
            for (result, connections) in on_broken(vec![script], write).await {
                assert_eq!(result.unwrap(), Paid { id: "p1".into() });
                assert_eq!(connections, 1);
            }
        }
        // Not complete, not what the model reads, or more than one value.
        for body in [r#"{"id":"p1""#, r#"{"error":"x"}"#, r#"{"id":"p1"}{"#, ""] {
            let script = broken_answer("200 OK", body, stall);
            for (result, _) in on_broken(vec![script], write).await {
                let Err(Error::Transport(e)) = result else {
                    panic!("{body}: {result:?}");
                };
                assert!(e.is_body() && !e.is_timeout(), "{body}: {e:?}");
                assert!(e.to_string().contains("may have been done"), "{body}: {e}");
            }
        }
    }
}

// A refusal sent with a 200, read whole before the break, is what the caller learns.
#[tokio::test(flavor = "multi_thread")]
async fn a_refusal_in_a_complete_answer_is_told_although_the_end_is_lost() {
    let script = broken_answer("200 OK", r#"{"message":"no"}"#, false);
    let call = || {
        Call::new(ApiRequest::post("/pay"), |_| {
            Err::<(), _>(Error::MissingData("refused"))
        })
    };
    for (result, _) in on_broken(vec![script], call).await {
        assert!(
            matches!(result, Err(Error::MissingData("refused"))),
            "{result:?}"
        );
    }
}

/// The requests that may change something, with the words their errors end with: any class
/// but `Safe`, a marked `Safe` one, and one with words of its own.
#[allow(clippy::unwrap_used)] // a test helper, outside a `#[test]` fn
fn writes() -> Vec<(ApiRequest, &'static str)> {
    let keyed = ApiRequest::post("/x").idempotency_key("abc".parse().unwrap());
    vec![
        (ApiRequest::post("/x"), "may have been done"),
        (ApiRequest::delete("/x"), "may have been done"),
        (
            ApiRequest::delete("/x")
                .retry(RetryClass::Safe)
                .changes_state(None),
            "may have been done",
        ),
        (keyed, "same idempotency key"),
        (
            ApiRequest::post("/x").changes_state("read the order"),
            "read the order",
        ),
    ]
}

// The bank got the request and no answer came: it may have done the work.
#[tokio::test(flavor = "multi_thread")]
async fn a_write_without_any_answer_says_that_it_may_have_been_done() {
    let silent = Script::Stall(Vec::new(), TIMEOUT * 3);
    for (script, timed_out) in [(Script::Close, false), (silent, true)] {
        for (request, words) in writes() {
            let call = move || json_call(request.clone());
            for (result, _) in on_broken(vec![script.clone()], call).await {
                let Err(Error::Transport(e)) = result else {
                    panic!("{result:?}");
                };
                assert!(e.to_string().contains(words), "{e}");
                // Unlike a success whose body is late: whether it arrived is not known.
                assert_eq!(e.is_timeout(), timed_out, "{e:?}");
                assert!(!e.is_connect() && !e.is_body(), "{e:?}");
            }
        }
        for read in [
            ApiRequest::get("/x"),
            ApiRequest::post("/x").retry(RetryClass::Safe),
        ] {
            let call = move || json_call(read.clone());
            for (result, _) in on_broken(vec![script.clone()], call).await {
                let text = result.unwrap_err().to_string();
                assert!(!text.contains("may have been done"), "{text}");
            }
        }
    }
}

/// A server that takes one connection, reads the request, closes without an answer and
/// listens no more.
#[allow(clippy::unwrap_used)] // a test helper, outside a `#[test]` fn
fn answers_nobody_once() -> String {
    use std::io::Read as _;
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        drop(listener);
        let _ = stream.read(&mut [0; 1024]);
    });
    url
}

// A refused connection says nothing was sent, but an earlier attempt of the call may have
// arrived, so the call's outcome is still unknown.
#[tokio::test(flavor = "multi_thread")]
async fn a_refused_repeat_does_not_hide_that_an_earlier_attempt_was_sent() {
    let request = || {
        ApiRequest::delete("/x")
            .retry(RetryClass::Safe)
            .changes_state(None)
    };
    let timeout = Duration::from_secs(20);
    let (async_client, _) = both_on(&answers_nobody_once(), fast_retries(), timeout);
    let in_async = async_client
        .execute_call(json_call(request()), &NoAuth)
        .await;
    let (_, blocking_client) = both_on(&answers_nobody_once(), fast_retries(), timeout);
    let in_blocking =
        off_runtime(move || blocking_client.execute_call(json_call(request()), &NoAuth)).await;
    for result in [in_async, in_blocking] {
        let Err(Error::Transport(e)) = result else {
            panic!("{result:?}");
        };
        // `is_connect` promises that nothing was sent.
        assert!(!e.is_connect() && e.is_request(), "{e:?}");
        assert!(e.to_string().contains("may have been done"), "{e}");
    }
}

/// A whole answer with `head` as its status, on a connection of its own.
fn whole_answer(head: &str) -> Script {
    raw_answer(head, b"{}", 2)
}

// A 429 is a refusal, the bank did not carry the request out: no note, repeated or not.
#[tokio::test(flavor = "multi_thread")]
async fn a_429_leaves_no_doubt_about_a_write() {
    for (request, words) in writes() {
        let scripts = vec![whole_answer("429 Too Many Requests")];
        let call = move || json_call(request.clone());
        for (result, _) in on_broken(scripts, call).await {
            let error = result.unwrap_err();
            assert_eq!(error.api_error().unwrap().status(), 429);
            assert!(!error.to_string().contains(words), "{error}");
        }
    }
}

// The last answer refuses the last attempt only: what an earlier one did is still unknown.
#[tokio::test(flavor = "multi_thread")]
async fn a_refusal_does_not_hide_that_an_earlier_attempt_may_have_arrived() {
    let safe = || ApiRequest::delete("/x").retry(RetryClass::Safe);
    let keyed = ApiRequest::post("/x").idempotency_key("abc".parse().unwrap());
    let earlier = [
        Script::Close,
        Script::Stall(Vec::new(), TIMEOUT * 3),
        whole_answer("503 Service Unavailable"),
    ];
    for (request, words) in [
        (keyed, "same idempotency key"),
        (safe().changes_state(None), "may have been done"),
        (safe().changes_state("read the order"), "read the order"),
        (safe().gone_if_repeated(), "may have been carried out"),
    ] {
        for first in &earlier {
            for last in ["429 Too Many Requests", "400 Bad Request"] {
                let scripts = vec![first.clone(), whole_answer(last)];
                let request = request.clone();
                let call = move || json_call(request.clone());
                for (result, connections) in on_broken(scripts, call).await {
                    assert!(connections > 1, "{first:?}, {last}");
                    let error = result.unwrap_err();
                    let status = error.api_error().unwrap().status().as_u16();
                    assert_eq!(status.to_string(), last[..3]);
                    assert!(error.to_string().contains(words), "{first:?}: {error}");
                }
            }
        }
    }
    // A read has no such doubt.
    let scripts = vec![Script::Close, whole_answer("429 Too Many Requests")];
    for (result, _) in on_broken(scripts, || json_call(ApiRequest::get("/x"))).await {
        let text = result.unwrap_err().to_string();
        assert!(!text.contains("may have been"), "{text}");
    }
}

// Nothing was sent by any attempt: no note, whatever the request.
#[tokio::test(flavor = "multi_thread")]
async fn a_refused_connection_leaves_no_doubt_about_a_write() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    drop(listener);
    for (request, words) in writes() {
        let timeout = Duration::from_secs(20);
        let (async_client, blocking_client) = both_on(&url, RetryPolicy::none(), timeout);
        let in_async = async_client
            .execute_call(json_call(request.clone()), &NoAuth)
            .await;
        let in_blocking =
            off_runtime(move || blocking_client.execute_call(json_call(request), &NoAuth)).await;
        for result in [in_async, in_blocking] {
            let Err(Error::Transport(e)) = result else {
                panic!("{result:?}");
            };
            assert!(e.is_connect(), "{e:?}");
            assert!(!e.to_string().contains(words), "{e}");
        }
    }
}

// `12` can be the start of `123`: a value without an end of its own is not complete.
#[tokio::test(flavor = "multi_thread")]
async fn a_cut_number_is_not_a_complete_answer() {
    for body in ["12", "null", "true"] {
        let script = broken_answer("200 OK", body, false);
        let call = || json_call(ApiRequest::post("/pay"));
        for (result, _) in on_broken(vec![script], call).await {
            assert!(
                matches!(result, Err(Error::Transport(_))),
                "{body}: {result:?}"
            );
        }
    }
}

// A read asks again instead, even when what came looks complete.
#[tokio::test(flavor = "multi_thread")]
async fn a_read_whose_answer_broke_off_after_a_complete_value_is_repeated() {
    let scripts = vec![
        broken_answer("200 OK", r#"{"id":"old"}"#, false),
        Script::Write(b"HTTP/1.1 200 OK\r\ncontent-length: 12\r\n\r\n{\"id\":\"new\"}".to_vec()),
    ];
    let read = || Call::<Paid>::json(ApiRequest::get("/x"));
    for (result, connections) in on_broken(scripts, read).await {
        assert_eq!(result.unwrap(), Paid { id: "new".into() });
        assert_eq!(connections, 2);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn an_answer_over_the_limit_says_that_a_write_may_have_been_done() {
    // With the length announced, and without one.
    let answers = [
        "HTTP/1.1 200 OK\r\ncontent-length: 20\r\n\r\n[1,2,3,4,5,6,7,8,90]",
        "HTTP/1.1 200 OK\r\nconnection: close\r\n\r\n[1,2,3,4,5,6,7,8,90]",
    ];
    for answer in answers {
        for (method, write) in [(Method::POST, true), (Method::GET, false)] {
            let script = Script::Write(answer.as_bytes().to_vec());
            let call = move || json_call(ApiRequest::new(method, "/x").max_body(10));
            for (result, connections) in on_broken(vec![script], call).await {
                let err = result.unwrap_err();
                assert!(matches!(err, Error::ResponseTooLarge(_)), "{err:?}");
                let text = err.to_string();
                assert_eq!(text.contains("may have been done"), write, "{text}");
                assert_eq!(connections, 1);
            }
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_read_whose_body_does_not_come_in_time_is_a_timeout() {
    let reads: [fn() -> ApiRequest; 2] = [
        || ApiRequest::get("/x"),
        || ApiRequest::post("/search").retry(RetryClass::Safe),
    ];
    for read in reads {
        let script = broken_answer("200 OK", "{", true);
        for (result, _) in on_broken(vec![script], move || json_call(read())).await {
            let err = result.unwrap_err();
            let Error::Transport(e) = &err else {
                panic!("{err:?}");
            };
            assert!(e.is_body() && e.is_timeout(), "{e:?}");
            let text = err.to_string();
            assert!(text.contains("HTTP 200"), "{text}");
            assert!(!text.contains("may have been done"), "{text}");
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_connection_closed_before_the_answer_is_repeated_for_a_get() {
    let results = on_both(
        || raw_server("http", vec![Script::Close, ok_answer()]),
        fast_retries(),
        Duration::from_secs(5),
        || Call::<serde_json::Value>::json(ApiRequest::get("/x")),
    )
    .await;
    for (result, connections) in results {
        assert_eq!(result.unwrap(), serde_json::json!({}));
        assert_eq!(connections, 2);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_chunked_body_past_the_limit_is_too_large() {
    let chunked = b"HTTP/1.1 200 OK\r\ntransfer-encoding: chunked\r\nconnection: close\r\n\r\n14\r\naaaaaaaaaaaaaaaaaaaa\r\n0\r\n\r\n".to_vec();
    let results = on_both(
        || raw_server("http", vec![Script::Write(chunked.clone())]),
        fast_retries(),
        Duration::from_secs(5),
        || Call::bytes(ApiRequest::get("/x").max_body(10)),
    )
    .await;
    for (result, connections) in results {
        let err = result.unwrap_err();
        assert!(matches!(err, Error::ResponseTooLarge(_)), "{err:?}");
        assert_eq!(connections, 1);
    }
}

/// What a request without a body says about its length (corporate's
/// `POST /personal/auth/request` has none). A `POST`, `PUT` or `PATCH` defines a
/// meaning for content, so it states `Content-Length: 0` (RFC 9110 §8.6 "SHOULD", and
/// Go's net/http, so go-monobank-sdk sends the same bytes); `GET` and `DELETE` state no
/// length. Both clients alike (#314); neither sends a chunked body.
#[tokio::test(flavor = "multi_thread")]
async fn a_request_without_a_body_states_its_length_as_go_does() {
    let cases = [
        (Method::POST, Some("content-length: 0")),
        (Method::PUT, Some("content-length: 0")),
        (Method::PATCH, Some("content-length: 0")),
        (Method::GET, None),
        (Method::DELETE, None),
    ];
    for (verb, expected) in cases {
        for front in ["async", "blocking"] {
            let raw = raw_server("http", vec![ok_answer()]);
            let (async_client, blocking_client) =
                both_on(&raw.url, RetryPolicy::none(), Duration::from_secs(5));
            let call = move || {
                Call::<serde_json::Value>::json(ApiRequest::new(verb, "/personal/auth/request"))
            };
            if front == "async" {
                async_client.execute_call(call(), &NoAuth).await.unwrap();
            } else {
                off_runtime(move || blocking_client.execute_call(call(), &NoAuth))
                    .await
                    .unwrap();
            }
            let head = raw.heads.lock().unwrap()[0].clone();
            let length: Vec<String> = head
                .lines()
                .filter(|line| {
                    line.starts_with("content-length") || line.starts_with("transfer-encoding")
                })
                .map(str::to_owned)
                .collect();
            let expected: Vec<&str> = expected.into_iter().collect();
            assert_eq!(length, expected, "{verb:?} from the {front} client");
        }
    }
}

/// A server that speaks plain HTTP behind an `https` URL: the TLS handshake fails.
/// Nothing of the request was sent, so with either backend it is a failed connect, and even a
/// POST is repeated.
#[cfg(any(feature = "rustls", feature = "native-tls"))]
#[test]
fn a_failed_tls_handshake_is_a_failed_connect() {
    let raw = raw_server("https", vec![ok_answer()]);
    let client = blocking::Transport::builder("https://api.monobank.ua")
        .base_url(&raw.url)
        .retry(fast_retries())
        .build()
        .unwrap();
    let err = client
        .execute_call(
            Call::<serde_json::Value>::json(ApiRequest::post("/x")),
            &NoAuth,
        )
        .unwrap_err();
    let Error::Transport(transport) = &err else {
        panic!("{err:?}");
    };
    assert!(transport.is_connect(), "{transport:?}");
    assert!(!err.may_have_been_done());
    assert!(raw.connections() > 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_retry_after_within_max_delay_is_waited_in_seconds_and_as_a_date() {
    for form in ["seconds", "date"] {
        for front in ["async", "blocking"] {
            let server = MockServer::start().await;
            let value = if form == "seconds" {
                "1".to_owned()
            } else {
                let at = jiff::Timestamp::now() + jiff::SignedDuration::from_secs(2);
                jiff::fmt::rfc2822::DateTimePrinter::new()
                    .timestamp_to_rfc9110_string(&at)
                    .unwrap()
            };
            Mock::given(method("GET"))
                .respond_with(
                    ResponseTemplate::new(429).insert_header("retry-after", value.as_str()),
                )
                .up_to_n_times(1)
                .with_priority(1)
                .mount(&server)
                .await;
            Mock::given(method("GET"))
                .respond_with(ResponseTemplate::new(200).set_body_bytes(b"{}".to_vec()))
                .with_priority(2)
                .mount(&server)
                .await;
            let call = || Call::<serde_json::Value>::json(ApiRequest::get("/x"));
            let started = Instant::now();
            if front == "async" {
                async_on(&server)
                    .execute_call(call(), &NoAuth)
                    .await
                    .unwrap();
            } else {
                let client = blocking_on(&server);
                off_runtime(move || client.execute_call(call(), &NoAuth))
                    .await
                    .unwrap();
            }
            // A date has whole seconds, so "in 2 s" may be a little over 1 s away.
            assert!(
                started.elapsed() >= Duration::from_millis(900),
                "{form} {front}: {:?}",
                started.elapsed()
            );
            assert_eq!(requests(&server).await, 2, "{form} {front}");
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_post_marked_safe_is_repeated() {
    for front in ["async", "blocking"] {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(503))
            .up_to_n_times(1)
            .with_priority(1)
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(b"{}".to_vec()))
            .with_priority(2)
            .mount(&server)
            .await;
        let call =
            || Call::<serde_json::Value>::json(ApiRequest::post("/x").retry(RetryClass::Safe));
        if front == "async" {
            async_on(&server)
                .execute_call(call(), &NoAuth)
                .await
                .unwrap();
        } else {
            let client = blocking_on(&server);
            off_runtime(move || client.execute_call(call(), &NoAuth))
                .await
                .unwrap();
        }
        assert_eq!(requests(&server).await, 2, "{front}");
    }
}

/// A 5xx with a body over 64 KiB: the error keeps the status and none of the body, in
/// both clients.
#[tokio::test(flavor = "multi_thread")]
async fn a_server_error_with_a_huge_body_keeps_the_status_only() {
    let mut body = br#"{"errorDescription":"early","pad":""#.to_vec();
    body.resize(70 * 1024, b' ');
    body.extend_from_slice(br#""}"#);
    let mut outcomes = Vec::new();
    for front in ["async", "blocking"] {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(500).set_body_bytes(body.clone()))
            .mount(&server)
            .await;
        let call = || Call::<serde_json::Value>::json(ApiRequest::post("/x"));
        let err = if front == "async" {
            async_on(&server)
                .execute_call(call(), &NoAuth)
                .await
                .unwrap_err()
        } else {
            let client = blocking_on(&server);
            off_runtime(move || client.execute_call(call(), &NoAuth))
                .await
                .unwrap_err()
        };
        let api = err.api_error().unwrap();
        assert_eq!(api.status(), StatusCode::INTERNAL_SERVER_ERROR, "{front}");
        assert_eq!(api.description(), None, "{front}");
        outcomes.push((err.to_string(), requests(&server).await));
    }
    assert_eq!(outcomes[0], outcomes[1]);
}

/// Set in the environment of the children that `run_child_with_proxy` starts.
const PROXY_CHILD: &str = "MONOBANK_TEST_PROXY_CHILD";

/// Runs the ignored test `child` of this binary in a process of its own, with the
/// variables `set` and the other proxy ones removed, and checks it passed.
/// The variables belong to the process, and setting them in this one needs `unsafe`.
#[allow(clippy::unwrap_used)] // a test helper, outside a `#[test]` fn
fn run_child_with_proxy(child: &str, set: &[(&str, &str)]) {
    let mut command = std::process::Command::new(std::env::current_exe().unwrap());
    command
        .args(["--exact", child, "--ignored", "--nocapture"])
        .env(PROXY_CHILD, "1");
    for unset in [
        "ALL_PROXY",
        "all_proxy",
        "HTTP_PROXY",
        "http_proxy",
        "HTTPS_PROXY",
        "https_proxy",
        "NO_PROXY",
        "no_proxy",
        "REQUEST_METHOD",
    ] {
        command.env_remove(unset);
    }
    let output = command.envs(set.iter().copied()).output().unwrap();
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success(),
        "{text}{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(text.contains("1 passed"), "{text}");
}

/// Says what the child should find, for [`socks_child`].
const EXPECTED: &str = "MONOBANK_TEST_EXPECTED";

// The maintainer's decision of 2026-12-30 (issue #453): the blocking client cannot use a
// SOCKS proxy, and someone who set one does not expect a direct connection.
#[test]
fn a_socks_proxy_in_the_environment_fails_the_build() {
    for (name, value) in [
        ("ALL_PROXY", "socks5://user:s3cret@127.0.0.1:1080"),
        ("HTTPS_PROXY", "socks5h://127.0.0.1:1080"),
        ("https_proxy", "socks4://127.0.0.1:1080"),
    ] {
        run_child_with_proxy("socks_child", &[(name, value), (EXPECTED, "refused")]);
    }
    for (name, value) in [
        ("NO_PROXY", "monobank.ua"),
        // Read before `ALL_PROXY`.
        ("HTTPS_PROXY", "http://127.0.0.1:9"),
        // In a CGI script no variable is read.
        ("REQUEST_METHOD", "GET"),
    ] {
        let socks = ("ALL_PROXY", "socks5://127.0.0.1:1080");
        run_child_with_proxy("socks_child", &[socks, (name, value), (EXPECTED, "built")]);
    }
    // The proxy for `http`; the bank is `https`.
    let socks = ("HTTP_PROXY", "socks5://127.0.0.1:1080");
    run_child_with_proxy("socks_child", &[socks, (EXPECTED, "built")]);
}

#[test]
#[ignore = "run by the tests that set proxy variables"]
fn socks_child() {
    let Ok(expected) = std::env::var(EXPECTED) else {
        return;
    };
    let builder = || blocking::Transport::builder("https://api.monobank.ua");
    let built = builder().build();
    // `Client::new` cannot fail: there the first call says it, and sends nothing.
    let first_call = blocking::Transport::new("https://api.monobank.ua");
    if expected != "built" {
        let what = if expected == "refused" {
            "SOCKS"
        } else {
            "UTF-8"
        };
        let call = json_call(ApiRequest::get("/bank/currency"));
        let on_call = first_call.execute_call(call, &NoAuth).map(|_| ());
        for refused in [built.map(|_| ()), on_call] {
            let Err(Error::InvalidRequest(e)) = refused else {
                panic!("{refused:?}");
            };
            // What is wrong and the ways out, never the URL.
            for part in [what, "NO_PROXY", "proxy("] {
                assert!(e.message().contains(part), "{part}: {e}");
            }
            assert!(!format!("{e:?}").contains("s3cret"), "{e}");
        }
        assert!(first_call.base_url().is_some());
    } else {
        built.unwrap();
    }
    // A proxy on the builder wins.
    builder().proxy("http://127.0.0.1:9").build().unwrap();
    // No proxy of the environment for this machine.
    for local in [
        "http://127.0.0.1:9",
        "http://localhost:9",
        "https://[::1]:9",
    ] {
        builder().base_url(local).build().unwrap();
    }
}

// ureq refuses a login that is not UTF-8 once decoded; the async client sends it as it is.
#[test]
fn an_unusable_proxy_in_the_environment_fails_the_build() {
    for name in ["ALL_PROXY", "https_proxy"] {
        let proxy = (name, "http://user:s3cret%FF@127.0.0.1:9");
        run_child_with_proxy("socks_child", &[proxy, (EXPECTED, "unusable")]);
    }
}

// Issue #453: as go-monobank-sdk, whose net/http does so.
#[test]
fn a_base_url_on_this_machine_is_called_past_the_environments_proxies() {
    let proxy = raw_server("http", vec![ok_answer()]);
    for name in ["HTTP_PROXY", "http_proxy", "ALL_PROXY", "all_proxy"] {
        run_child_with_proxy("direct_child", &[(name, &proxy.url)]);
    }
    assert_eq!(proxy.connections(), 0);
}

/// Requests of both clients to a local server, which must go there directly.
#[test]
#[ignore = "run by the tests that set proxy variables"]
fn direct_child() {
    if std::env::var_os(PROXY_CHILD).is_none() {
        return;
    }
    let raw = raw_server("http", vec![ok_answer()]);
    let by_name = raw.url.replace("127.0.0.1", "localhost");
    let runtime = tokio::runtime::Runtime::new().unwrap();
    for url in [&raw.url, &by_name] {
        let (async_client, blocking_client) =
            both_on(url, RetryPolicy::none(), Duration::from_secs(5));
        let call = || json_call(ApiRequest::get("/x"));
        let answer = runtime.block_on(async_client.execute_call(call(), &NoAuth));
        assert_eq!(answer.unwrap(), serde_json::json!({}));
        let answer = blocking_client.execute_call(call(), &NoAuth);
        assert_eq!(answer.unwrap(), serde_json::json!({}));
    }
    assert_eq!(raw.connections(), 4);
    // The user's own proxy stays: the request goes there, not to the server.
    let proxy = raw_server("http", vec![ok_answer()]);
    let base = "https://api.monobank.ua";
    let async_client = Transport::builder(base)
        .base_url(&raw.url)
        .proxy(&proxy.url)
        .build()
        .unwrap();
    runtime
        .block_on(async_client.execute_call(json_call(ApiRequest::get("/x")), &NoAuth))
        .unwrap();
    assert_eq!((proxy.connections(), raw.connections()), (1, 4));
}

// An API that answers an error with an expected status (200) can send a `Retry-After`
// date in it; the parse step of `Call::new_at` reads it only if the front-end passes
// the time.
#[tokio::test(flavor = "multi_thread")]
async fn a_retry_after_date_in_an_expected_answer_is_read() {
    let date = (jiff::Timestamp::now() + jiff::SignedDuration::from_secs(120))
        .strftime("%a, %d %b %Y %H:%M:%S GMT")
        .to_string();
    let answer = format!(
        "HTTP/1.1 200 OK\r\nretry-after: {date}\r\ncontent-length: 17\r\nconnection: close\r\n\r\n{{\"errCode\":\"TMR\"}}"
    );
    let raw = raw_server("http", vec![Script::Write(answer.into_bytes())]);
    let (async_client, blocking_client) =
        both_on(&raw.url, RetryPolicy::none(), Duration::from_secs(5));
    let call = || {
        Call::<()>::new_at(ApiRequest::get("/x"), |answer, now| {
            Err(Error::Api(monobank_core::ApiError::from_answer(
                Method::GET,
                "/x",
                "/x",
                answer,
                now,
            )))
        })
    };
    let asynchronous = async_client.execute_call(call(), &NoAuth).await;
    let blocking = off_runtime(move || blocking_client.execute_call(call(), &NoAuth)).await;
    for result in [asynchronous, blocking] {
        let Err(Error::Api(error)) = result else {
            panic!("{result:?}");
        };
        let wait = error.retry_after().unwrap();
        assert!(
            wait > Duration::from_secs(100) && wait <= Duration::from_secs(120),
            "{wait:?}"
        );
    }
}

/// The application's part of the `User-Agent` (#361), from both clients: before the
/// SDK's own, the default unchanged, and a broken value refused by `build` with nothing
/// sent and without quoting it.
#[tokio::test(flavor = "multi_thread")]
async fn an_application_names_itself_in_the_user_agent() {
    let sent_by = |head: &str| -> Vec<String> {
        head.lines()
            .filter(|line| line.starts_with("user-agent"))
            .map(str::to_owned)
            .collect()
    };
    for app in [None, Some("myshop/2.1")] {
        let expected = match app {
            None => format!("user-agent: {USER_AGENT}"),
            Some(app) => format!("user-agent: {app} {USER_AGENT}"),
        };
        for front in ["async", "blocking"] {
            let raw = raw_server("http", vec![ok_answer()]);
            let call = || Call::<serde_json::Value>::json(ApiRequest::get("/bank/currency"));
            if front == "async" {
                let mut builder = Transport::builder("https://api.monobank.ua").base_url(&raw.url);
                if let Some(app) = app {
                    builder = builder.user_agent(app);
                }
                builder
                    .build()
                    .unwrap()
                    .execute_call(call(), &NoAuth)
                    .await
                    .unwrap();
            } else {
                let mut builder =
                    blocking::Transport::builder("https://api.monobank.ua").base_url(&raw.url);
                if let Some(app) = app {
                    builder = builder.user_agent(app);
                }
                let client = builder.build().unwrap();
                off_runtime(move || client.execute_call(call(), &NoAuth))
                    .await
                    .unwrap();
            }
            let head = raw.heads.lock().unwrap()[0].clone();
            assert_eq!(
                sent_by(&head),
                [expected.as_str()],
                "{app:?} from the {front} client"
            );
        }
    }

    for app in [
        "",
        "  ",
        "shop\r\nx-leak: secret-value",
        "shop\u{7f}secret-value",
        "shop\u{85}secret-value",
        "shop\u{2028}secret-value",
        "магазин secret-value",
        "shop\tsecret-value",
    ] {
        let raw = raw_server("http", vec![ok_answer()]);
        let errors = [
            Transport::builder("https://api.monobank.ua")
                .base_url(&raw.url)
                .user_agent(app)
                .build()
                .unwrap_err(),
            blocking::Transport::builder("https://api.monobank.ua")
                .base_url(&raw.url)
                .user_agent(app)
                .build()
                .unwrap_err(),
        ];
        for error in errors {
            assert!(
                matches!(error, Error::InvalidRequest(_)),
                "{app:?}: {error:?}"
            );
            assert!(
                !format!("{error} {error:?}").contains("secret-value"),
                "{error:?}"
            );
        }
        assert_eq!(raw.connections(), 0, "{app:?}: something was sent");
    }

    // A `User-Agent` a single request sets wins over the builder's.
    for front in ["async", "blocking"] {
        let raw = raw_server("http", vec![ok_answer()]);
        let call = || {
            Call::<serde_json::Value>::json(
                ApiRequest::get("/bank/currency").header("user-agent", "own-agent/1"),
            )
        };
        if front == "async" {
            Transport::builder("https://api.monobank.ua")
                .base_url(&raw.url)
                .user_agent("myshop/2.1")
                .build()
                .unwrap()
                .execute_call(call(), &NoAuth)
                .await
                .unwrap();
        } else {
            let client = blocking::Transport::builder("https://api.monobank.ua")
                .base_url(&raw.url)
                .user_agent("myshop/2.1")
                .build()
                .unwrap();
            off_runtime(move || client.execute_call(call(), &NoAuth))
                .await
                .unwrap();
        }
        let head = raw.heads.lock().unwrap()[0].clone();
        assert_eq!(sent_by(&head), ["user-agent: own-agent/1"], "{front}");
    }
}
