//! No token, key, key name or body of the relay's HTTP API reaches `tracing`, and a
//! missing client address is reported once.
//!
//! Its own test binary: the subscriber is global (key changes and the owner's read run on
//! other threads), so no other test may share it.

#![allow(
    clippy::unwrap_used,
    reason = "helpers outside #[test] functions: clippy.toml allows unwrap only inside them"
)]

use std::fmt::{self, Write as _};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use http::{HeaderMap, Method};
use monobank_personal::webhook::Receiver;
use monobank_personal::webhook::relay::{KeyRequest, RelayApi, Source};
use monobank_personal::{Client, ClientId, RetryPolicy, Secret};
use tracing::field::{Field, Visit};
use tracing::span::{Attributes, Id, Record};
use tracing::{Event, Metadata, Subscriber};
use wiremock::matchers::{header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

/// Writes every span, field update and event as a line of text.
#[derive(Clone, Default)]
struct Capture {
    lines: Arc<Mutex<Vec<String>>>,
    next_id: Arc<AtomicU64>,
}

struct Line(String);

impl Visit for Line {
    fn record_debug(&mut self, field: &Field, value: &dyn fmt::Debug) {
        let _ = write!(self.0, " {}={:?}", field.name(), value);
    }
}

impl Subscriber for Capture {
    fn enabled(&self, _: &Metadata<'_>) -> bool {
        true
    }

    fn new_span(&self, attrs: &Attributes<'_>) -> Id {
        let mut line = Line(format!("span {}:", attrs.metadata().name()));
        attrs.record(&mut line);
        self.lines.lock().unwrap().push(line.0);
        Id::from_u64(self.next_id.fetch_add(1, Ordering::SeqCst) + 1)
    }

    fn record(&self, _: &Id, values: &Record<'_>) {
        let mut line = Line("record:".to_owned());
        values.record(&mut line);
        self.lines.lock().unwrap().push(line.0);
    }

    fn record_follows_from(&self, _: &Id, _: &Id) {}

    fn event(&self, event: &Event<'_>) {
        let mut line = Line(format!("event {}:", event.metadata().level()));
        event.record(&mut line);
        self.lines.lock().unwrap().push(line.0);
    }

    fn enter(&self, _: &Id) {}

    fn exit(&self, _: &Id) {}
}

const ADMIN: &str = "ADMIN-SECRET-0123456789abcdef-0123456789";
const ACCOUNT: &str = "ACCOUNT-TOKEN-SECRET";
const BLOCKED: &str = "BLOCKED-TOKEN-SECRET";
const REFUSED: &str = "REFUSED-TOKEN-SECRET";
const KEY_NAME: &str = "KEY-NAME-SECRET";
const BODY_VALUE: &str = "BODY-VALUE-SECRET";
const OWNER: &str = "OWNER-TOKEN-SECRET";
const OWNER_DOWN: &str = "OWNER-DOWN-TOKEN-SECRET";
const NO_ADDRESS: &str = "without the client's address";

fn headers(token: &str) -> HeaderMap {
    let mut headers = HeaderMap::new();
    headers.insert("x-token", token.parse().unwrap());
    headers
}

async fn call(r: &Receiver, method: Method, path: &str, token: &str, body: &str) -> u16 {
    let peer = Some("203.0.113.7".parse().unwrap());
    let answer = r
        .relay()
        .serve(method, path, &headers(token), body.as_bytes(), peer)
        .await;
    answer.status().as_u16()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn nothing_private_in_logs_and_a_missing_address_is_said_once() {
    let capture = Capture::default();
    tracing::subscriber::set_global_default(capture.clone()).unwrap();

    let bank = MockServer::start().await;
    let answer = |token: &str, response: ResponseTemplate| {
        Mock::given(method("GET"))
            .and(path("/personal/client-info"))
            .and(header("x-token", token))
            .respond_with(response)
    };
    answer(
        ACCOUNT,
        ResponseTemplate::new(200).set_body_string(r#"{"clientId":"c1","name":"N"}"#),
    )
    .mount(&bank)
    .await;
    answer(
        BLOCKED,
        ResponseTemplate::new(403).set_body_raw("<html>403 Forbidden</html>", "text/html"),
    )
    .mount(&bank)
    .await;
    answer(REFUSED, ResponseTemplate::new(401))
        .mount(&bank)
        .await;
    let check = Client::builder("CHECK-CLIENT-TOKEN-SECRET")
        .base_url(bank.uri())
        .retry(RetryPolicy::none())
        .build()
        .unwrap();
    let r = Receiver::builder()
        .relay_any_account()
        .relay_api(
            RelayApi::new("https://relay.example/hook/INGRESS-PATH-SECRET")
                .admin_secret(Secret::new(ADMIN))
                .account_token_check(check)
                .account_client_id(ClientId::from("c1")),
        )
        .build()
        .unwrap();

    let issued = r
        .relay()
        .issue_key(KeyRequest::new(KEY_NAME))
        .await
        .unwrap();
    let key = issued.key.expose_secret().to_owned();
    assert_eq!(
        call(&r, Method::GET, "/relay/v1/whoami", &key, "").await,
        200
    );
    let wrong = format!("{}A", &key[..57]);
    let wrong = if wrong == key {
        format!("{}B", &key[..57])
    } else {
        wrong
    };
    assert_eq!(
        call(&r, Method::GET, "/relay/v1/whoami", &wrong, "").await,
        403
    );
    assert_eq!(
        call(&r, Method::GET, "/relay/v1/whoami", ACCOUNT, "").await,
        200
    );
    let body = format!(r#"{{"name":"{BODY_VALUE}","{BODY_VALUE}":1}}"#);
    assert_eq!(
        call(&r, Method::POST, "/relay/v1/keys", ADMIN, &body).await,
        400
    );
    let path = format!("/relay/v1/keys/{}?q=QUERY-SECRET", issued.info.id);
    assert_eq!(call(&r, Method::DELETE, &path, ACCOUNT, "").await, 204);
    // One bank call per 5 s for new tokens: wait for the next turn each time.
    tokio::time::sleep(Duration::from_millis(5100)).await;
    assert_eq!(
        call(&r, Method::GET, "/relay/v1/whoami", BLOCKED, "").await,
        503
    );
    tokio::time::sleep(Duration::from_millis(5100)).await;
    assert_eq!(
        call(&r, Method::GET, "/relay/v1/whoami", REFUSED, "").await,
        403
    );
    assert_eq!(
        call(&r, Method::GET, "/relay/v1/whoami", &key, "").await,
        403
    );

    // With a bank source the account's clientId is the owner's, read on a task of its
    // own: once read, once failing (and logged).
    answer(
        OWNER,
        ResponseTemplate::new(200).set_body_string(r#"{"clientId":"c1","name":"N"}"#),
    )
    .mount(&bank)
    .await;
    answer(OWNER_DOWN, ResponseTemplate::new(500))
        .mount(&bank)
        .await;
    for (owner, want) in [(OWNER, 200), (OWNER_DOWN, 503)] {
        let client = |token: &str| {
            Client::builder(token)
                .base_url(bank.uri())
                .retry(RetryPolicy::none())
                .build()
                .unwrap()
        };
        let with_owner = Receiver::builder()
            .source(Source::Bank(client(owner)))
            .relay_api(
                RelayApi::new("https://relay.example/hook/INGRESS-PATH-SECRET")
                    .account_token_check(client("CHECK-CLIENT-TOKEN-SECRET")),
            )
            .build()
            .unwrap();
        assert_eq!(
            call(&with_owner, Method::GET, "/relay/v1/whoami", ACCOUNT, "").await,
            want,
            "{owner}"
        );
    }

    let lines = capture.lines.lock().unwrap().clone();
    assert!(
        lines
            .iter()
            .any(|l| l.contains("owner's clientId could not be read")),
        "the failed owner read is logged: {lines:#?}"
    );
    assert!(
        lines.iter().any(|l| l.contains("could not check")),
        "the blocked check is logged: {lines:#?}"
    );
    for line in &lines {
        for secret in [
            ADMIN,
            ACCOUNT,
            BLOCKED,
            REFUSED,
            OWNER,
            OWNER_DOWN,
            KEY_NAME,
            BODY_VALUE,
            "INGRESS-PATH-SECRET",
            "CHECK-CLIENT-TOKEN-SECRET",
            "QUERY-SECRET",
            &key,
            &key[15..],
            &wrong[15..],
        ] {
            assert!(!line.contains(secret), "{secret} in {line}");
        }
    }
    assert!(
        !lines.iter().any(|l| l.contains(NO_ADDRESS)),
        "every request so far had its address"
    );

    // Requests without the client's address: said once, at `warn`.
    for _ in 0..3 {
        let answer = r
            .relay()
            .serve(Method::GET, "/relay/v1/whoami", &headers(ADMIN), b"", None)
            .await;
        assert_eq!(answer.status(), 200);
    }
    let lines = capture.lines.lock().unwrap().clone();
    let said: Vec<_> = lines.iter().filter(|l| l.contains(NO_ADDRESS)).collect();
    assert_eq!(said.len(), 1, "{said:#?}");
    assert!(said[0].starts_with("event WARN"), "{}", said[0]);
}
