//! The report of undocumented fields in the answers of the jar endpoints: the
//! warn names the endpoint and nothing of the body, and nothing is sent (a debug build
//! with a changed base URL).
//!
//! Its own test binary: the process warns once about each behaviour, and the subscriber
//! is installed for this thread only.

#![cfg(feature = "autoreport")]
#![allow(
    clippy::unwrap_used,
    reason = "helpers outside #[test] functions: clippy.toml allows unwrap only inside them"
)]

use std::fmt::{self, Write as _};
use std::sync::{Arc, Mutex};

use monobank_personal::jar::{JarClient, LongJarId, ShortJarId};
use monobank_personal::{Error, RetryPolicy};
use tracing::field::{Field, Visit};
use tracing::span::{Attributes, Id, Record};
use tracing::{Event, Metadata, Subscriber};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

/// The fields and their types as `send.monobank.ua` answered for public jars on
/// 2026-12-17 (go-monobank-sdk, `jar/empty_response_test.go`), the values made up.
const REAL: &str = r#"{"clientType":"x","Ps":"x","name":"Збір","avatar":"https://example.com/a.png",
    "currency":"980","isReplenishable":true,"description":"опис","jarGoal":100000,
    "jarAmount":4242,"extJarId":"extABC123","ownerName":"Власник","jarStatus":"ACTIVE",
    "jarType":"x","isTrusted":true,"caption":"","config":{"minAmount":1},
    "googleApplePay":true,"rate":{"usd":{"buy":45.25}},"errCode":"","errText":""}"#;

#[derive(Clone, Default)]
struct Reports(Arc<Mutex<Vec<String>>>);

struct Line(String);

impl Visit for Line {
    fn record_debug(&mut self, field: &Field, value: &dyn fmt::Debug) {
        let _ = write!(self.0, " {}={value:?}", field.name());
    }
}

impl Subscriber for Reports {
    fn enabled(&self, _: &Metadata<'_>) -> bool {
        true
    }

    fn new_span(&self, _: &Attributes<'_>) -> Id {
        Id::from_u64(1)
    }

    fn record(&self, _: &Id, _: &Record<'_>) {}

    fn record_follows_from(&self, _: &Id, _: &Id) {}

    fn event(&self, event: &Event<'_>) {
        if event.metadata().target() == "monobank::report" {
            let mut line = Line(String::new());
            event.record(&mut line);
            self.0.lock().unwrap().push(line.0);
        }
    }

    fn enter(&self, _: &Id) {}

    fn exit(&self, _: &Id) {}
}

async fn read(body: &str) -> monobank_personal::Result<()> {
    let send = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/api/handler"))
        .respond_with(ResponseTemplate::new(200).set_body_string(body))
        .mount(&send)
        .await;
    let client = JarClient::builder()
        .send_base_url(send.uri())
        .retry(RetryPolicy::none())
        .build()
        .unwrap();
    client
        .by_short_id(&ShortJarId::new("short"))
        .await
        .map(drop)
}

#[tokio::test]
async fn an_unknown_field_of_a_jar_answer_is_reported_once() {
    let reports = Reports::default();
    let _guard = tracing::subscriber::set_default(reports.clone());
    let seen = || reports.0.lock().unwrap().clone();

    // An error that comes with a 200 is not compared with the jar model. First, so
    // that a look it used up would show below.
    let err = read(r#"{"errCode":"NOT_FOUND","errText":"jar not found","extra":1}"#)
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Api(_)), "{err:?}");
    assert!(seen().is_empty(), "{:?}", seen());

    // What the SDK knows of and does not read is not new. (`Ps` and the rest.)
    let extra = REAL.replacen('{', r#"{"somethingNew":1,"#, 1);
    for _ in 0..2 {
        read(&extra).await.unwrap();
    }
    let seen = seen();
    assert_eq!(seen.len(), 1, "{seen:?}");
    assert!(seen[0].contains("POST /api/handler"), "{seen:?}");
    for private in ["Збір", "Власник", "somethingNew", "extABC123"] {
        assert!(!seen[0].contains(private), "{private} in {seen:?}");
    }
}

#[tokio::test]
async fn an_unknown_field_of_a_jar_by_its_long_id_is_reported() {
    let reports = Reports::default();
    let _guard = tracing::subscriber::set_default(reports.clone());
    let api = MockServer::start().await;
    let id = "abcdefghijklmnopqrstuvwxyz012345";
    // `blago` is known of and not read; the other key is new.
    let body = r#"{"amount":50,"goal":1,"ownerIcon":"https://example.com/a.png",
        "title":"Збір","ownerName":"Власник","currency":980,"description":"опис",
        "jarId":"short","blago":false,"closed":false,"somethingNew":1}"#;
    Mock::given(method("GET"))
        .and(path(format!("/bank/jar/{id}")))
        .respond_with(ResponseTemplate::new(200).set_body_string(body))
        .mount(&api)
        .await;
    let client = JarClient::builder()
        .base_url(api.uri())
        .retry(RetryPolicy::none())
        .build()
        .unwrap();

    client.by_long_id(&LongJarId::new(id)).await.unwrap();

    let seen = reports.0.lock().unwrap().clone();
    assert_eq!(seen.len(), 1, "{seen:?}");
    assert!(seen[0].contains("GET /bank/jar/{longJarId}"), "{seen:?}");
    for private in ["Збір", "Власник", "somethingNew", id] {
        assert!(!seen[0].contains(private), "{private} in {seen:?}");
    }
}
