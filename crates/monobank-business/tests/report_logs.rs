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

mod support;

use std::fmt::{self, Write as _};
use std::sync::{Arc, Mutex};

use monobank_business::Error;
use tracing::field::{Field, Visit};
use tracing::span::{Attributes, Id, Record};
use tracing::{Event, Level, Metadata, Subscriber};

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

/// `Client::accounts` on a JSON answer of another shape.
#[tokio::test]
async fn an_answer_of_another_shape_is_reported_once() {
    let warnings = Warnings::default();
    let _guard = tracing::subscriber::set_default(warnings.clone());
    let (server, client) = support::setup().await;
    let body = format!(r#"{{"accounts":[{{"iban":"{PRIVATE}"}}]}}"#);
    support::mount(&server, "GET", "/ext/v1/accounts", 200, &body).await;

    for _ in 0..2 {
        let answer = client.accounts().await;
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
        reports[0].contains("where=\"GET /ext/v1/accounts\""),
        "{reports:?}"
    );
    for line in &lines {
        assert!(!line.contains(PRIVATE), "{line}");
    }
}

/// The account stays, and the report names the field and the JSON type it came as.
#[tokio::test]
async fn a_currency_that_is_no_code_is_reported() {
    let warnings = Warnings::default();
    let _guard = tracing::subscriber::set_default(warnings.clone());
    let (server, client) = support::setup().await;
    let route = format!("/ext/v1/accounts/{PRIVATE}");
    let body = format!(r#"{{"iban":"{PRIVATE}","currency":0,"balance":1.5}}"#);
    support::mount(&server, "GET", &route, 200, &body).await;

    let account = client.account(&PRIVATE.into()).await.unwrap();
    assert_eq!(account.currency, None);

    let lines = warnings.0.lock().unwrap().clone();
    let reports: Vec<&String> = lines
        .iter()
        .filter(|line| line.starts_with("monobank::report"))
        .collect();
    assert_eq!(reports.len(), 1, "{lines:#?}");
    assert!(reports[0].contains("kind=\"unknown-value\""), "{reports:?}");
    assert!(reports[0].contains("currency"), "{reports:?}");
    assert!(
        reports[0].contains("%22got%22%3A%20%7B%22type%22%3A%22integer%22"),
        "{reports:?}"
    );
    assert!(!reports[0].contains(PRIVATE), "{reports:?}");
}
