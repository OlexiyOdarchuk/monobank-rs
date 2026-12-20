//! No token, body, query string or id reaches `tracing`.
//!
//! Its own test binary: the subscriber is installed for this thread only, and no
//! other test should share the callsite cache with it.

#![allow(
    clippy::unwrap_used,
    reason = "helpers outside #[test] functions: clippy.toml allows unwrap only inside them"
)]

use std::fmt::{self, Write as _};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use monobank_core::{ApiRequest, RetryPolicy, Secret, TokenAuth, Transport};
use tracing::field::{Field, Visit};
use tracing::span::{Attributes, Id, Record};
use tracing::{Event, Metadata, Subscriber};
use wiremock::matchers::{method, path};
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
        let mut line = Line(format!("event {}:", event.metadata().target()));
        event.record(&mut line);
        self.lines.lock().unwrap().push(line.0);
    }

    fn enter(&self, _: &Id) {}

    fn exit(&self, _: &Id) {}
}

const SECRETS: [&str; 5] = [
    "TOKEN-SECRET",
    "QUERY-SECRET",
    "PATH-SECRET",
    "REQUEST-BODY-SECRET",
    "RESPONSE-BODY-SECRET",
];

#[tokio::test]
async fn nothing_private_in_logs() {
    check_rejection_logs(|_| panic!("hook failed"));
    let capture = Capture::default();
    let _guard = tracing::subscriber::set_default(capture.clone());

    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/ok/PATH-SECRET"))
        .respond_with(ResponseTemplate::new(200).set_body_string(r#"{"a":"RESPONSE-BODY-SECRET"}"#))
        .mount(&server)
        .await;
    Mock::given(path("/retry/PATH-SECRET"))
        .respond_with(
            ResponseTemplate::new(503)
                .set_body_string(r#"{"errorDescription":"RESPONSE-BODY-SECRET"}"#),
        )
        .mount(&server)
        .await;
    Mock::given(path("/bad/PATH-SECRET"))
        .respond_with(
            ResponseTemplate::new(400).set_body_string(r#"{"errText":"RESPONSE-BODY-SECRET"}"#),
        )
        .mount(&server)
        .await;

    let transport = Transport::builder("https://api.monobank.ua")
        .base_url(server.uri())
        .retry(RetryPolicy::default().base_delay(Duration::from_millis(1)))
        .build()
        .unwrap();
    let auth = TokenAuth::new(Secret::from("TOKEN-SECRET"));
    let body = serde_json::json!({ "note": "REQUEST-BODY-SECRET" });

    let ok = ApiRequest::post("/ok/{id}")
        .param("id", "PATH-SECRET")
        .query("q", "QUERY-SECRET")
        .json(&body)
        .unwrap();
    transport
        .execute::<serde_json::Value>(ok, &auth)
        .await
        .unwrap();
    let retried = ApiRequest::get("/retry/{id}")
        .param("id", "PATH-SECRET")
        .query("q", "QUERY-SECRET");
    transport
        .execute::<serde_json::Value>(retried, &auth)
        .await
        .unwrap_err();
    let bad = ApiRequest::get("/bad/{id}")
        .param("id", "PATH-SECRET")
        .query("q", "QUERY-SECRET");
    transport
        .execute::<serde_json::Value>(bad, &auth)
        .await
        .unwrap_err();
    // A transport error: nothing listens on the port any more.
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let closed = Transport::builder("https://api.monobank.ua")
        .base_url(format!("http://127.0.0.1:{port}"))
        .retry(RetryPolicy::default().base_delay(Duration::from_millis(1)))
        .build()
        .unwrap();
    let unreachable = ApiRequest::get("/down/{id}")
        .param("id", "PATH-SECRET")
        .query("q", "QUERY-SECRET");
    closed
        .execute::<serde_json::Value>(unreachable, &auth)
        .await
        .unwrap_err();

    let lines = capture.lines.lock().unwrap().clone();
    let all = lines.join("\n");
    // The span is there, with what it should have.
    assert!(
        all.contains("span monobank.request: method=POST path=\"/ok/{id}\""),
        "{all}"
    );
    assert!(all.contains("status=503"), "{all}");
    assert!(all.contains("attempt=3"), "{all}");
    assert!(all.contains("retrying"), "{all}");
    for secret in SECRETS {
        assert!(
            !all.contains(secret),
            "{secret} leaked into the logs:\n{all}"
        );
    }
}

fn check_rejection_logs(hook: impl Fn(&monobank_core::webhook::WebhookError) + Send + Sync) {
    use monobank_core::webhook::{RejectionSource, WebhookError};

    for (source, target) in [
        (
            RejectionSource::Personal,
            "monobank_personal::webhook::receiver::with_axum",
        ),
        (
            RejectionSource::Acquiring,
            "monobank_acquiring::webhook::receiver",
        ),
        (
            RejectionSource::Installment,
            "monobank_installment::webhook",
        ),
    ] {
        let capture = Capture::default();
        let _guard = tracing::subscriber::set_default(capture.clone());
        source.rejected(&WebhookError::ShuttingDown, Some(&hook));
        let lines = capture.lines.lock().unwrap();
        assert_eq!(lines.len(), 2);
        for line in lines.iter() {
            assert!(line.starts_with(&format!("event {target}:")), "{line}");
            assert!(line.contains("variant=\"ShuttingDown\""), "{line}");
            assert!(line.contains("status=503"), "{line}");
            assert!(!line.contains("hook failed"), "{line}");
        }
    }
}
