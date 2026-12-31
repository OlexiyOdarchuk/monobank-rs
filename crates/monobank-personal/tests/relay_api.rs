//! The relay's HTTP API through the public API: `Relay::serve`, the key methods, the
//! state file, and (with `axum` and `actix-web`) the ready routers.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "helpers and the shared tests run on each framework are outside #[test] \
              functions: clippy.toml allows these only inside them"
)]

use std::time::Duration;

use http::{HeaderMap, Method};
use monobank_personal::Secret;
use monobank_personal::webhook::Receiver;
use monobank_personal::webhook::relay::{
    Direction, Filter, KeyError, KeyId, KeyRequest, KeyUpdate, RelayApi,
};
use serde_json::{Value, json};

const ADMIN: &str = "synthetic-admin-secret-0123456789abcdef";
const INGRESS: &str = "https://relay.example/mono/hook";

fn build(api: RelayApi) -> Receiver {
    Receiver::builder()
        .relay_any_account()
        .relay_api(api)
        .build()
        .unwrap()
}

#[test]
fn the_api_needs_a_rule_of_whose_events_targets_get() {
    let built = Receiver::builder()
        .relay_api(RelayApi::new(INGRESS))
        .build();
    assert!(
        built.is_err(),
        "no bank source, relay_accounts or relay_any_account"
    );
    for builder in [
        Receiver::builder().relay_any_account(),
        Receiver::builder().relay_accounts(["acc-1"]),
    ] {
        assert!(builder.relay_api(RelayApi::new(INGRESS)).build().is_ok());
    }
}

fn headers(token: &str) -> HeaderMap {
    let mut headers = HeaderMap::new();
    if !token.is_empty() {
        headers.insert("x-token", token.parse().unwrap());
    }
    headers
}

async fn call(r: &Receiver, method: Method, path: &str, token: &str, body: &str) -> (u16, Value) {
    let response = r
        .relay()
        .serve(method, path, &headers(token), body.as_bytes(), None)
        .await;
    assert_eq!(response.headers()["x-mono-relay"], "1");
    let body = if response.body().is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(response.body()).unwrap()
    };
    (response.status().as_u16(), body)
}

#[tokio::test]
async fn keys_in_code_and_over_http_are_the_same_keys() {
    let r = build(RelayApi::new(INGRESS).admin_secret(Secret::new(ADMIN)));
    let issued = r
        .relay()
        .issue_key(KeyRequest::new("bot").scope(Filter::default().direction(Direction::Debit)))
        .await
        .unwrap();
    let key = issued.key.expose_secret().to_owned();
    assert!(!format!("{issued:?}").contains(&key));
    let (status, whoami) = call(&r, Method::GET, "/relay/v1/whoami", &key, "").await;
    assert_eq!(status, 200);
    assert_eq!(whoami["kind"], "key");
    assert_eq!(whoami["scope"], json!({"direction": "debit"}));

    let (status, issued_over_http) = call(
        &r,
        Method::POST,
        "/relay/v1/keys",
        ADMIN,
        r#"{"name":"second"}"#,
    )
    .await;
    assert_eq!(status, 200);
    let second = KeyId::parse(issued_over_http["id"].as_str().unwrap()).unwrap();
    let mut names: Vec<String> = r
        .relay()
        .keys()
        .unwrap()
        .into_iter()
        .map(|k| k.name)
        .collect();
    names.sort();
    assert_eq!(names, ["bot", "second"]);

    let info = r
        .relay()
        .update_key(&second, KeyUpdate::new().max_targets(3))
        .await
        .unwrap();
    assert_eq!(info.max_targets, 3);
    r.relay().revoke_key(&issued.info.id).await.unwrap();
    assert_eq!(
        call(&r, Method::GET, "/relay/v1/whoami", &key, "").await.0,
        403
    );
    let again = r.relay().revoke_key(&issued.info.id).await.unwrap_err();
    assert!(matches!(again, KeyError::NotFound));
    assert_eq!(again.code(), "NOT_FOUND");
}

#[tokio::test]
async fn without_the_api_there_are_no_keys_and_every_path_is_404() {
    let r = Receiver::new();
    assert!(matches!(r.relay().keys(), Err(KeyError::NoApi)));
    assert!(matches!(
        r.relay().issue_key(KeyRequest::new("x")).await,
        Err(KeyError::NoApi)
    ));
    assert_eq!(call(&r, Method::GET, "/relay/v1/info", "", "").await.0, 404);
}

#[tokio::test]
async fn after_shutdown_the_api_answers_503_but_bank_paths_stay_404() {
    let r = build(RelayApi::new(INGRESS).admin_secret(Secret::new(ADMIN)));
    r.relay().shutdown(Duration::from_secs(1)).await;
    let (status, body) = call(&r, Method::GET, "/relay/v1/whoami", ADMIN, "").await;
    assert_eq!(
        (status, body["errCode"].as_str()),
        (503, Some("SHUTTING_DOWN"))
    );
    assert_eq!(call(&r, Method::GET, "/bank/sync", "", "").await.0, 404);
}

#[test]
fn build_refuses_a_short_admin_secret_or_one_shaped_like_a_key() {
    for secret in ["x".repeat(31), format!("mrk_abcdefgh23_{}", "_".repeat(43))] {
        let built = Receiver::builder()
            .relay_any_account()
            .relay_api(RelayApi::new(INGRESS).admin_secret(Secret::new(secret)))
            .build();
        assert!(built.is_err());
    }
}

/// A directory removed when the test ends, also by a failed assertion.
struct TempDir(std::path::PathBuf);

impl TempDir {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(name);
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).ok();
    }
}

#[tokio::test]
async fn the_state_file_survives_a_restart() {
    let dir = TempDir::new(&format!(
        "monobank-relay-api-{}-{}",
        std::process::id(),
        monobank_personal::Timestamp::now().as_nanosecond()
    ));
    let path = dir.0.join("relay.json");
    let config = || RelayApi::new(INGRESS).state_file(&path);
    let r = build(config());
    let issued = r.relay().issue_key(KeyRequest::new("bot")).await.unwrap();
    let key = issued.key.expose_secret().to_owned();
    drop(r);
    let file = std::fs::read_to_string(&path).unwrap();
    assert!(!file.contains(&key));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }
    let r = build(config());
    let (status, whoami) = call(&r, Method::GET, "/relay/v1/whoami", &key, "").await;
    assert_eq!(status, 200);
    assert_eq!(whoami["id"], issued.info.id.as_str());
}

/// The framework a router test serves the API with: each runs on both (the list at
/// the end), so the axum router and the actix-web route answer the same.
#[cfg(any(feature = "axum", feature = "actix-web"))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Framework {
    #[cfg(feature = "axum")]
    Axum,
    #[cfg(feature = "actix-web")]
    Actix,
}

/// Asks the ready route of `framework` with the body `chunks` gives (`Err`: the stream
/// breaks there); returns the status, `[X-Mono-Relay, Cache-Control, Content-Type]` and
/// the body of the answer.
#[cfg(any(feature = "axum", feature = "actix-web"))]
async fn ask(
    framework: Framework,
    receiver: &Receiver,
    method: Method,
    path: &str,
    credential: &str,
    chunks: impl futures_util::Stream<Item = Result<bytes::Bytes, ()>> + Send + 'static,
) -> (u16, [String; 3], bytes::Bytes) {
    use futures_util::StreamExt as _;

    const HEADERS: [&str; 3] = ["x-mono-relay", "cache-control", "content-type"];
    match framework {
        #[cfg(feature = "axum")]
        Framework::Axum => {
            use tower::ServiceExt as _;
            let chunks = chunks
                .map(|chunk| chunk.map_err(|()| std::io::Error::other("the connection broke")));
            let mut request = http::Request::builder().method(method).uri(path);
            if !credential.is_empty() {
                request = request.header("x-token", credential);
            }
            let request = request.body(axum::body::Body::from_stream(chunks)).unwrap();
            let response = receiver.relay_api_router().oneshot(request).await.unwrap();
            let (parts, body) = response.into_parts();
            let body = axum::body::to_bytes(body, 1 << 16).await.unwrap();
            let headers = HEADERS.map(|name| {
                let value = parts.headers.get(name);
                value.map_or("", |v| v.to_str().unwrap()).to_owned()
            });
            (parts.status.as_u16(), headers, body)
        }
        #[cfg(feature = "actix-web")]
        Framework::Actix => {
            use actix_web::test::{TestRequest, call_service, init_service, read_body};
            let app = init_service(
                actix_web::App::new().default_service(receiver.relay_api_actix_service()),
            )
            .await;
            let chunks = chunks
                .map(|chunk| chunk.map_err(|()| actix_web::error::PayloadError::Incomplete(None)));
            let payload: actix_web::dev::Payload = actix_web::dev::Payload::Stream {
                payload: Box::pin(chunks),
            };
            let mut request = TestRequest::with_uri(path)
                .method(actix_web::http::Method::from_bytes(method.as_str().as_bytes()).unwrap());
            if !credential.is_empty() {
                request = request.insert_header(("x-token", credential));
            }
            let request = request.to_request().replace_payload(payload).0;
            let response = call_service(&app, request).await;
            let headers = HEADERS.map(|name| {
                let value = response.headers().get(name);
                value.map_or("", |v| v.to_str().unwrap()).to_owned()
            });
            (
                response.status().as_u16(),
                headers,
                read_body(response).await,
            )
        }
    }
}

/// Sends the relay API a body made of `chunks` (`None`: the stream breaks there) that
/// never ends, checks that the answer is the relay's own refusal of a body that did not
/// arrive whole, and returns what `on_rejected` saw.
#[cfg(any(feature = "axum", feature = "actix-web"))]
async fn refused_relay_body(
    framework: Framework,
    chunks: Vec<Option<&'static [u8]>>,
) -> Vec<&'static str> {
    use futures_util::StreamExt as _;
    use std::sync::{Arc, Mutex};

    let rejected = Arc::new(Mutex::new(Vec::new()));
    let hook = Arc::clone(&rejected);
    let receiver = Receiver::builder()
        .relay_any_account()
        .relay_api(RelayApi::new(INGRESS).admin_secret(Secret::new(ADMIN)))
        .body_timeout(Duration::from_secs(2))
        .on_rejected(move |error| hook.lock().unwrap().push(error.log_name()))
        .build()
        .unwrap();
    let stream = futures_util::stream::iter(chunks)
        .map(|chunk| chunk.map(bytes::Bytes::from_static).ok_or(()))
        .chain(futures_util::stream::pending());
    let path = "/relay/v1/targets";
    let (status, headers, body) =
        ask(framework, &receiver, Method::POST, path, ADMIN, stream).await;
    assert_eq!(status, 408);
    assert_eq!(headers, ["1", "no-store", "application/json"]);
    assert_eq!(
        serde_json::from_slice::<Value>(&body).unwrap(),
        serde_json::json!({
            "errCode": "BAD_REQUEST",
            "errText": "the body did not arrive whole",
        })
    );
    rejected.lock().unwrap().clone()
}

/// [`ask`] with `body`, and how many times the body was asked for.
#[cfg(any(feature = "axum", feature = "actix-web"))]
async fn ask_counting(
    framework: Framework,
    receiver: &Receiver,
    (method, path): (Method, &str),
    credential: &str,
    body: &str,
) -> (u16, Value, usize) {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    let polled = Arc::new(AtomicUsize::new(0));
    let count = Arc::clone(&polled);
    let mut chunk = Some(bytes::Bytes::from(body.to_owned()));
    let stream = futures_util::stream::poll_fn(move |_| {
        count.fetch_add(1, Ordering::SeqCst);
        std::task::Poll::Ready(chunk.take().map(Ok))
    });
    let (status, _, answer) = ask(framework, receiver, method, path, credential, stream).await;
    let answer = serde_json::from_slice(&answer).unwrap_or(Value::Null);
    (status, answer, polled.load(Ordering::SeqCst))
}

/// The order of the design ("Serving"): the route, the method, the credential and what it
/// may do, and only then the body. What is refused before leaves nothing behind.
#[cfg(any(feature = "axum", feature = "actix-web"))]
async fn the_credential_and_the_route_are_checked_before_the_body(framework: Framework) {
    let dir = TempDir::new(&format!(
        "monobank-relay-order-{framework:?}-{}-{}",
        std::process::id(),
        monobank_personal::Timestamp::now().as_nanosecond()
    ));
    let file = dir.0.join("relay.json");
    let config = || RelayApi::new(INGRESS).admin_secret(Secret::new(ADMIN));
    let r = build(config().state_file(&file));
    let request = || KeyRequest::new("bot").max_targets(2);
    let issued = r.relay().issue_key(request()).await.unwrap();
    let key = issued.key.expose_secret().to_owned();
    let foreign = build(config()).relay().issue_key(request()).await.unwrap();
    let foreign = foreign.key.expose_secret().to_owned();
    let one_key = format!("/relay/v1/keys/{}", issued.info.id);
    let one_target = "/relay/v1/targets/aaaaaaaaaaaaaaaa";
    let hook = r#"{"webHookUrl":"https://127.0.0.1/"}"#;
    let with_body = [
        (Method::POST, "/personal/webhook", hook, false),
        (
            Method::POST,
            "/relay/v1/targets",
            r#"{"url":"https://127.0.0.1/"}"#,
            true,
        ),
        (Method::PATCH, one_target, r#"{"paused":true}"#, false),
        (Method::POST, "/relay/v1/keys", r#"{"name":"x"}"#, true),
        (
            Method::PATCH,
            one_key.as_str(),
            r#"{"maxTargets":1,"name":"x"}"#,
            true,
        ),
    ];
    let mut refused = Vec::new();
    for (method, path, body, manages) in with_body.clone() {
        for (credential, status) in [
            ("", 401),
            ("wrong", 403),
            (foreign.as_str(), 403),
            // The id of a key of this relay with another secret.
            (&format!("{}{}", &key[..15], "A".repeat(43)), 403),
        ] {
            refused.push((method.clone(), path, credential.to_owned(), body, status));
        }
        // Another method, or no such route: whatever the credential.
        refused.push((Method::PUT, path, ADMIN.to_owned(), body, 405));
        if manages {
            refused.push((method, path, key.clone(), body, 403));
        }
    }
    for (path, status) in [
        ("/relay/v1/nothing", 404),
        ("/relay/v1/targets/a/b", 404),
        ("/bank/sync", 404),
        ("/", 404),
        ("/relay/v1/keys/%zz", 400),
    ] {
        refused.push((Method::POST, path, ADMIN.to_owned(), "{}", status));
    }
    // A pull reads no body, whoever asks.
    let next = "/relay/v1/events/next";
    for (credential, status) in [("", 401), ("wrong", 403), (&foreign, 403), (ADMIN, 403)] {
        refused.push((Method::GET, next, credential.to_owned(), "{}", status));
    }

    let state = |r: &Receiver| {
        let keys = r.relay().keys().unwrap().into_iter();
        let keys: Vec<_> = keys
            .map(|key| (key.id, key.name, key.max_targets))
            .collect();
        (keys, r.relay().targets().len())
    };
    for (method, path, credential, body, status) in refused {
        // These requests have no client address, so on one relay they would share one
        // counter of failed credentials: each gets a relay of its own, with the same key,
        // from a copy of the state file, which only one relay at a time may use.
        let copy = dir.0.join("copy.json");
        std::fs::copy(&file, &copy).unwrap();
        let r = build(config().state_file(&copy));
        let before = state(&r);
        let (got, _, polled) =
            ask_counting(framework, &r, (method.clone(), path), &credential, body).await;
        assert_eq!(got, status, "{method} {path} {credential:.8}");
        assert_eq!(
            polled, 0,
            "{method} {path} {credential:.8}: the body was read"
        );
        let after = state(&r);
        assert_eq!(after, before, "{method} {path}");
    }

    // An accepted credential's body is read, up to the limit.
    for (method, path, body, manages) in with_body {
        let credential = if manages { ADMIN } else { &key };
        let route = (method.clone(), path);
        let (status, answer, polled) =
            ask_counting(framework, &r, route.clone(), credential, body).await;
        assert!(polled > 0, "{method} {path}");
        assert!(
            matches!(status, 200 | 404 | 422),
            "{method} {path}: {status} {answer}"
        );
        let big = format!(r#"{{"name":"{}"}}"#, "a".repeat(70_000));
        let (status, answer, _) = ask_counting(framework, &r, route, credential, &big).await;
        assert_eq!(status, 400, "{method} {path}");
        assert_eq!(answer["errText"], "the body is larger than 65536 bytes");
    }

    // Past the limit of failed credentials too.
    for n in 0..12 {
        let route = (Method::POST, "/relay/v1/keys");
        let (status, _, polled) = ask_counting(framework, &r, route, "wrong", "{}").await;
        assert_eq!((status, polled), (if n < 10 { 403 } else { 429 }, 0));
    }
}

#[cfg(any(feature = "axum", feature = "actix-web"))]
async fn relay_body_timeout_is_reported(framework: Framework) {
    tokio::time::pause();
    let start = tokio::time::Instant::now();
    let rejected = refused_relay_body(framework, vec![Some(b"{")]).await;
    assert_eq!(rejected, ["IncompleteBody"]);
    assert!(start.elapsed() >= Duration::from_secs(2));
}

/// A stream that breaks is refused at once, never processed as the part that came.
#[cfg(any(feature = "axum", feature = "actix-web"))]
async fn a_broken_relay_body_is_refused_and_reported(framework: Framework) {
    tokio::time::pause();
    let start = tokio::time::Instant::now();
    let rejected = refused_relay_body(framework, vec![Some(b"{}"), None]).await;
    assert_eq!(rejected, ["IncompleteBody"]);
    assert!(start.elapsed() < Duration::from_secs(2));
}

/// Serves the receiver's relay API on a local port with `framework`; returns the
/// address.
#[cfg(any(feature = "axum", feature = "actix-web"))]
async fn serve_api(framework: Framework, r: Receiver) -> std::net::SocketAddr {
    match framework {
        #[cfg(feature = "axum")]
        Framework::Axum => {
            let app = r.relay_api_router();
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            tokio::spawn(async move {
                axum::serve(
                    listener,
                    app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
                )
                .await
                .unwrap();
            });
            addr
        }
        #[cfg(feature = "actix-web")]
        Framework::Actix => {
            let (sent, addr) = tokio::sync::oneshot::channel();
            std::thread::spawn(move || {
                actix_web::rt::System::new().block_on(async move {
                    let server = actix_web::HttpServer::new(move || {
                        actix_web::App::new().default_service(r.relay_api_actix_service())
                    })
                    .workers(1)
                    .disable_signals()
                    .bind(("127.0.0.1", 0))
                    .unwrap();
                    sent.send(server.addrs()[0]).unwrap();
                    server.run().await.unwrap();
                });
            });
            addr.await.unwrap()
        }
    }
}

#[cfg(any(feature = "axum", feature = "actix-web"))]
async fn the_router_serves_the_api_with_the_client_address(framework: Framework) {
    let r = build(RelayApi::new(INGRESS).admin_secret(Secret::new(ADMIN)));
    let addr = serve_api(framework, r).await;
    let http = reqwest::Client::new();
    let info = http
        .get(format!("http://{addr}/relay/v1/info?x=1"))
        .send()
        .await
        .unwrap();
    assert_eq!(info.status(), 200);
    assert_eq!(info.headers()["x-mono-relay"], "1");
    assert_eq!(
        info.json::<Value>().await.unwrap(),
        json!({"protocol": "relay/1", "features": ["pull"]})
    );

    let big = format!(r#"{{"name":"{}"}}"#, "a".repeat(70_000));
    let answer = http
        .post(format!("http://{addr}/relay/v1/keys"))
        .header("x-token", ADMIN)
        .body(big)
        .send()
        .await
        .unwrap();
    assert_eq!(answer.status(), 400, "the API's own answer to a large body");
    assert_eq!(
        answer.json::<Value>().await.unwrap()["errCode"],
        "BAD_REQUEST"
    );

    // Failed credentials are counted by the address the router passes.
    for _ in 0..10 {
        let answer = http
            .get(format!("http://{addr}/relay/v1/whoami"))
            .header("x-token", "wrong")
            .send()
            .await
            .unwrap();
        assert_eq!(answer.status(), 403);
    }
    let limited = http
        .get(format!("http://{addr}/relay/v1/whoami"))
        .header("x-token", ADMIN)
        .send()
        .await
        .unwrap();
    assert_eq!(limited.status(), 429);
}

/// What reaches the relay of an `X-Token` with a space or tab around it depends on the
/// HTTP version: hyper's HTTP/1.1 parser drops it, as RFC 9110 says (optional whitespace
/// is not part of a field value), and HTTP/2 passes the value on as sent. A value that
/// cannot be a monobank token is refused without asking the bank (maintainer,
/// 2026-12-23), so over HTTP/2 such a value gets 403. The rule is shared with
/// go-monobank-sdk, which behaves the same. actix-web's HTTP/1.1 parser drops it too;
/// the SDK builds actix-web without HTTP/2, so only axum is asked over HTTP/2.
#[cfg(any(feature = "axum", feature = "actix-web"))]
async fn a_space_around_the_token_over_http_1_and_http_2(framework: Framework) {
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    let bank = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/personal/client-info"))
        .respond_with(ResponseTemplate::new(200).set_body_string(r#"{"clientId":"c1","name":"N"}"#))
        .mount(&bank)
        .await;
    let check = monobank_personal::Client::builder("check-client-token")
        .base_url(bank.uri())
        .retry(monobank_personal::RetryPolicy::none())
        .build()
        .unwrap();
    let r = build(
        RelayApi::new(INGRESS)
            .account_token_check(check)
            .account_client_id(monobank_personal::ClientId::from("c1")),
    );
    let addr = serve_api(framework, r).await;
    let sent_to_bank = || async {
        bank.received_requests()
            .await
            .unwrap()
            .iter()
            .map(|r| r.headers["x-token"].to_str().unwrap().to_owned())
            .collect::<Vec<_>>()
    };
    let whoami = |http: reqwest::Client, value: &'static str| async move {
        http.get(format!("http://{addr}/relay/v1/whoami"))
            .header("x-token", value)
            .send()
            .await
            .unwrap()
    };

    let h1 = reqwest::Client::builder().http1_only().build().unwrap();
    let answer = whoami(h1, " t1\t").await;
    assert_eq!(answer.version(), reqwest::Version::HTTP_11);
    assert_eq!(answer.status(), 200);
    assert_eq!(sent_to_bank().await, ["t1"]);

    #[cfg(feature = "actix-web")]
    if framework == Framework::Actix {
        return;
    }
    let h2 = reqwest::Client::builder()
        .http2_prior_knowledge()
        .build()
        .unwrap();
    for value in [" t2", "t2 ", "\tt2"] {
        let answer = whoami(h2.clone(), value).await;
        assert_eq!(answer.version(), reqwest::Version::HTTP_2);
        assert_eq!(answer.status(), 403, "{value:?}");
    }
    assert_eq!(sent_to_bank().await, ["t1"]);
}

/// Targets from code are listed over HTTP with owner `"static"`, and the account and
/// the admin may pause, filter and delete them until the next start; a key sees and
/// changes none (owner's decision, 2026-12-24; go-monobank-sdk `TestStaticTargetsOverHTTP`).
#[tokio::test]
async fn static_targets_over_http() {
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    let bank = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/personal/client-info"))
        .respond_with(ResponseTemplate::new(200).set_body_string(r#"{"clientId":"c1","name":"N"}"#))
        .mount(&bank)
        .await;
    let check = monobank_personal::Client::builder("check-client-token")
        .base_url(bank.uri())
        .retry(monobank_personal::RetryPolicy::none())
        .build()
        .unwrap();
    let build_it = || {
        Receiver::builder()
            .relay_any_account()
            .relay_to("http://localhost/a", Filter::default())
            .relay_to("http://localhost/a", Filter::default())
            .relay_api(
                RelayApi::new(INGRESS)
                    .admin_secret(Secret::new(ADMIN))
                    .account_token_check(check.clone())
                    .account_client_id(monobank_personal::ClientId::from("c1")),
            )
            .build()
            .unwrap()
    };
    let r = build_it();
    let (status, list) = call(&r, Method::GET, "/relay/v1/targets", ADMIN, "").await;
    assert_eq!(status, 200);
    let targets = list["targets"].as_array().unwrap().clone();
    assert_eq!(targets.len(), 2);
    assert_ne!(targets[0]["id"], targets[1]["id"]);
    assert!(targets.iter().all(|t| t["owner"] == "static"));
    let (status, as_account) =
        call(&r, Method::GET, "/relay/v1/targets", "account-token", "").await;
    assert_eq!(
        (status, &as_account),
        (200, &list),
        "the account sees them too"
    );

    let key = r
        .relay()
        .issue_key(KeyRequest::new("bot").max_targets(1))
        .await
        .unwrap();
    let key = key.key.expose_secret().to_owned();
    let (status, mine) = call(&r, Method::GET, "/relay/v1/targets", &key, "").await;
    assert_eq!((status, mine), (200, json!({"targets": []})));
    let first = format!("/relay/v1/targets/{}", targets[0]["id"].as_str().unwrap());
    let second = format!("/relay/v1/targets/{}", targets[1]["id"].as_str().unwrap());
    for (method, body) in [(Method::PATCH, r#"{"paused":true}"#), (Method::DELETE, "")] {
        let (status, _) = call(&r, method.clone(), &first, &key, body).await;
        assert_eq!(status, 404, "{method}: not a target of the key");
    }

    let (status, paused) = call(
        &r,
        Method::PATCH,
        &first,
        "account-token",
        r#"{"paused":true}"#,
    )
    .await;
    assert_eq!((status, &paused["paused"]), (200, &json!(true)));
    let filter = r#"{"filter":{"direction":"credit"}}"#;
    let (status, _) = call(&r, Method::PATCH, &second, ADMIN, filter).await;
    assert_eq!(status, 200);
    assert_eq!(call(&r, Method::DELETE, &second, ADMIN, "").await.0, 204);
    let (_, list) = call(&r, Method::GET, "/relay/v1/targets", ADMIN, "").await;
    assert_eq!(list["targets"].as_array().unwrap().len(), 1);
    assert_eq!(
        call(&r, Method::DELETE, &first, "account-token", "")
            .await
            .0,
        204
    );
    assert!(r.relay().targets().is_empty());

    let again = build_it();
    let ids: Vec<Value> = again
        .relay()
        .targets()
        .iter()
        .map(|t| json!(t.id.as_str()))
        .collect();
    assert_eq!(
        ids,
        [targets[0]["id"].clone(), targets[1]["id"].clone()],
        "back after a restart, with their ids"
    );
}

/// Runs each router test above once with every framework that is on.
macro_rules! on_each_framework {
    ($($name:ident),* $(,)?) => {
        #[cfg(feature = "axum")]
        mod on_axum {
            $(
                #[tokio::test]
                async fn $name() {
                    super::$name(super::Framework::Axum).await;
                }
            )*
        }
        #[cfg(feature = "actix-web")]
        mod on_actix {
            $(
                #[tokio::test]
                async fn $name() {
                    super::$name(super::Framework::Actix).await;
                }
            )*
        }
    };
}

on_each_framework!(
    relay_body_timeout_is_reported,
    a_broken_relay_body_is_refused_and_reported,
    the_credential_and_the_route_are_checked_before_the_body,
    the_router_serves_the_api_with_the_client_address,
    a_space_around_the_token_over_http_1_and_http_2,
);

#[test]
fn max_pull_bytes_is_at_least_the_body_limit() {
    let build = |bytes: usize| {
        Receiver::builder()
            .relay_any_account()
            .max_body_bytes(4096)
            .relay_api(RelayApi::new(INGRESS).max_pull_bytes(bytes))
            .build()
    };
    assert!(
        build(4095).is_err(),
        "a cap below one body of the largest size"
    );
    assert!(build(4096).is_ok());
}
