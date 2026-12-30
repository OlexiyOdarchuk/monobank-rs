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

use monobank_installment::{Client, Error, OrderId, Phone, RetryPolicy};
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

/// `Client::order_state`, whose call decodes the model itself, and
/// `Client::validate_client`, whose call maps the model to a `bool`: the check of the
/// model is kept through the `map`.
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
    for (route, field) in [
        ("/api/order/state", "order_id"),
        ("/api/v2/client/validate", "found"),
    ] {
        let body = format!(r#"{{"{field}":{{"id":"{PRIVATE}"}}}}"#);
        Mock::given(method("POST"))
            .and(path(route))
            .respond_with(ResponseTemplate::new(200).set_body_raw(body, "application/json"))
            .mount(&server)
            .await;
    }

    for _ in 0..2 {
        let state = client
            .order_state(&OrderId::new("fa4a8249-336e-4e6d-9b85-79bc8be62377"))
            .await;
        assert!(matches!(state, Err(Error::Decode(_))), "{state:?}");
        let valid = client.validate_client(&Phone::new("+380501234561")).await;
        assert!(matches!(valid, Err(Error::Decode(_))), "{valid:?}");
    }

    let lines = warnings.0.lock().unwrap().clone();
    let reports: Vec<&String> = lines
        .iter()
        .filter(|line| line.starts_with("monobank::report"))
        .collect();
    assert_eq!(reports.len(), 2, "{lines:#?}");
    for (report, route) in reports
        .iter()
        .zip(["/api/order/state", "/api/v2/client/validate"])
    {
        assert!(report.contains("kind=\"unparsed\""), "{report}");
        assert!(
            report.contains(&format!("where=\"POST {route}\"")),
            "{report}"
        );
    }
    for line in &lines {
        assert!(!line.contains(PRIVATE), "{line}");
    }
}
