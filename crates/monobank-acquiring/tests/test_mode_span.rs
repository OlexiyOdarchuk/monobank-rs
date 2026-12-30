//! The span of a call carries the mode and nothing private, the transport's own span runs
//! inside it, and a refused call opens no span: it sends nothing.
//!
//! Its own test binary: the subscriber is installed for this thread only, and no other
//! test should share the callsite cache with it.

#![cfg(feature = "tokio")]
#![allow(
    clippy::unwrap_used,
    reason = "helpers outside #[test] functions: clippy.toml allows unwrap only inside them"
)]

mod support;

use std::collections::HashMap;
use std::fmt::{self, Write as _};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use monobank_acquiring::{InvoiceId, Mode};
use support::{TOKEN, mount, setup_with};
use tracing::field::{Field, Visit};
use tracing::span::{Attributes, Id, Record};
use tracing::{Event, Metadata, Subscriber};

/// Writes every span, field update and event as a line of text. A span made inside
/// another one says so: `span child in parent:`.
#[derive(Clone, Default)]
struct Capture {
    lines: Arc<Mutex<Vec<String>>>,
    next_id: Arc<AtomicU64>,
    /// The name of each span by id, and the spans entered now, innermost last.
    names: Arc<Mutex<HashMap<u64, String>>>,
    entered: Arc<Mutex<Vec<u64>>>,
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
        let name = attrs.metadata().name();
        let names = self.names.lock().unwrap();
        let parent = match attrs.parent() {
            Some(id) => Some(id.into_u64()),
            None if attrs.is_contextual() => self.entered.lock().unwrap().last().copied(),
            None => None,
        };
        let mut line = Line(match parent.and_then(|id| names.get(&id)) {
            Some(parent) => format!("span {name} in {parent}:"),
            None => format!("span {name}:"),
        });
        drop(names);
        attrs.record(&mut line);
        self.lines.lock().unwrap().push(line.0);
        let id = self.next_id.fetch_add(1, Ordering::SeqCst) + 1;
        self.names.lock().unwrap().insert(id, name.to_owned());
        Id::from_u64(id)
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

    fn enter(&self, id: &Id) {
        self.entered.lock().unwrap().push(id.into_u64());
    }

    fn exit(&self, _: &Id) {
        self.entered.lock().unwrap().pop();
    }
}

const STATUS: &str = r#"{"invoiceId": "i", "status": "created", "amount": 100, "ccy": 980,
 "createdDate": "2023-01-01T00:00:00Z", "modifiedDate": "2023-01-01T00:00:00Z"}"#;

#[tokio::test]
async fn the_span_of_a_call_carries_the_mode() {
    let capture = Capture::default();
    let _guard = tracing::subscriber::set_default(capture.clone());
    let id = InvoiceId::new("i");

    for (mode, shown) in [(Mode::Test, "test"), (Mode::Production, "production")] {
        let (server, client) = setup_with(|builder| builder.mode(mode)).await;
        mount(&server, "GET", "/api/merchant/invoice/status", 200, STATUS).await;
        capture.lines.lock().unwrap().clear();
        client.invoice_status(&id).await.unwrap();
        let lines = capture.lines.lock().unwrap().join("\n");
        assert!(
            lines.contains(&format!("span monobank.acquiring: mode={shown}")),
            "{lines}"
        );
        // The transport's own span is still there, a child of this one.
        assert!(
            lines.contains("span monobank.request in monobank.acquiring:"),
            "{lines}"
        );
        assert!(!lines.contains(TOKEN), "{lines}");
    }

    // A refused call sends nothing, so it has no span.
    let (_server, client) = setup_with(|builder| builder.mode(Mode::Test)).await;
    capture.lines.lock().unwrap().clear();
    client.receipt(&id).await.unwrap_err();
    assert_eq!(capture.lines.lock().unwrap().len(), 0);
}
