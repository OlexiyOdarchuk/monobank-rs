//! An answer the model cannot read is still reported through the `calls` layer: the
//! async client keeps the check of the model behind each `Call`. The report is one
//! `warn` that names the endpoint and nothing of the body.
//!
//! Its own test binary: the process warns once about each behaviour, and the subscriber
//! is installed for this thread only.

#![cfg(feature = "tokio")]
#![allow(
    clippy::unwrap_used,
    reason = "helpers outside #[test] functions: clippy.toml allows unwrap only inside them"
)]

use std::fmt::{self, Write as _};
use std::sync::{Arc, Mutex};

use monobank_installment::{Client, Error, OrderId, RetryPolicy};
use tracing::field::{Field, Visit};
use tracing::span::{Attributes, Id, Record};
use tracing::{Event, Level, Metadata, Subscriber};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

/// Keeps every `warn` as a line of text: its target and its fields.
#[derive(Clone, Default)]
struct Warnings(Arc<Mutex<Vec<String>>>);

struct Line(String);

impl Visit for Line {
    fn record_debug(&mut self, field: &Field, value: &dyn fmt::Debug) {
        let _ = write!(self.0, " {}={value:?}", field.name());
    }
}

impl Subscriber for Warnings {
    fn enabled(&self, _: &Metadata<'_>) -> bool {
        true
    }

    fn new_span(&self, _: &Attributes<'_>) -> Id {
        Id::from_u64(1)
    }

    fn record(&self, _: &Id, _: &Record<'_>) {}

    fn record_follows_from(&self, _: &Id, _: &Id) {}

    fn event(&self, event: &Event<'_>) {
        if *event.metadata().level() == Level::WARN {
            let mut line = Line(event.metadata().target().to_owned());
            event.record(&mut line);
            self.0.lock().unwrap().push(line.0);
        }
    }

    fn enter(&self, _: &Id) {}

    fn exit(&self, _: &Id) {}
}

const PRIVATE: &str = "UA213223130000026007233566001";

/// `Client::order_state` on a JSON answer of another shape.
#[tokio::test]
async fn an_answer_of_another_shape_is_reported_once() {
    let warnings = Warnings::default();
    let _guard = tracing::subscriber::set_default(warnings.clone());
    let server = MockServer::start().await;
    let client = Client::builder("store", "secret")
        .base_url(server.uri())
        .retry(RetryPolicy::none())
        .build()
        .unwrap();
    let body = format!(r#"{{"order_id":{{"id":"{PRIVATE}"}}}}"#);
    Mock::given(method("POST"))
        .and(path("/api/order/state"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(body, "application/json"))
        .mount(&server)
        .await;

    for _ in 0..2 {
        let answer = client
            .order_state(&OrderId::new("fa4a8249-336e-4e6d-9b85-79bc8be62377"))
            .await;
        assert!(matches!(answer, Err(Error::Decode(_))), "{answer:?}");
    }

    let lines = warnings.0.lock().unwrap().clone();
    let reports: Vec<&String> = lines
        .iter()
        .filter(|line| line.starts_with("monobank::report"))
        .collect();
    assert_eq!(reports.len(), 1, "{lines:#?}");
    assert!(reports[0].contains("kind=\"unparsed\""), "{reports:?}");
    assert!(
        reports[0].contains("where=\"POST /api/order/state\""),
        "{reports:?}"
    );
    for line in &lines {
        assert!(!line.contains(PRIVATE), "{line}");
    }
}
