//! A handler that runs past its lease is told of in the log, once. The clock is paused.
//!
//! Its own test binary: the subscriber is installed for this thread only, and no other
//! test should share the callsite cache with it.

#![allow(
    clippy::unwrap_used,
    reason = "helpers outside #[test] functions: clippy.toml allows unwrap only inside them"
)]

use std::borrow::Cow;
use std::fmt;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use monobank_core::webhook::{DedupKey, MemoryDeduper, claim, handle_with};
use tracing::field::{Field, Visit};
use tracing::span::{Attributes, Id, Record};
use tracing::{Event, Level, Metadata, Subscriber};

const LEASE: Duration = Duration::from_secs(30);

/// The messages at `warn`.
#[derive(Clone, Default)]
struct Warnings(Arc<Mutex<Vec<String>>>);

impl Visit for Warnings {
    fn record_debug(&mut self, field: &Field, value: &dyn fmt::Debug) {
        if field.name() == "message" {
            self.0.lock().unwrap().push(format!("{value:?}"));
        }
    }
}

impl Subscriber for Warnings {
    fn enabled(&self, metadata: &Metadata<'_>) -> bool {
        *metadata.level() == Level::WARN
    }
    fn new_span(&self, _: &Attributes<'_>) -> Id {
        Id::from_u64(1)
    }
    fn record(&self, _: &Id, _: &Record<'_>) {}
    fn record_follows_from(&self, _: &Id, _: &Id) {}
    fn event(&self, event: &Event<'_>) {
        event.record(&mut self.clone());
    }
    fn enter(&self, _: &Id) {}
    fn exit(&self, _: &Id) {}
}

struct Payment;

impl DedupKey for Payment {
    fn dedup_key(&self) -> Option<Cow<'_, str>> {
        Some(Cow::Borrowed("payment"))
    }
}

#[tokio::test(start_paused = true)]
async fn a_handler_past_its_lease_is_warned_about_once() {
    let warnings = Warnings::default();
    let _guard = tracing::subscriber::set_default(warnings.clone());
    let said = |works: Duration| {
        let warnings = warnings.clone();
        async move {
            let work = |_| async move {
                tokio::time::sleep(works).await;
                Ok::<_, &str>(())
            };
            handle_with(&MemoryDeduper::new(), Payment, LEASE, work)
                .await
                .unwrap();
            let dedup = MemoryDeduper::new();
            let held = claim(&dedup, Payment, LEASE).await.unwrap();
            tokio::time::sleep(works).await;
            held.into_new().unwrap().confirm().await;
            std::mem::take(&mut *warnings.0.lock().unwrap())
        }
    };
    let second = Duration::from_secs(1);
    assert_eq!(said(LEASE - second).await, Vec::<String>::new());
    // Once for `handle_with`, once for the event confirmed by hand.
    let past = said(LEASE * 3).await;
    assert_eq!(past.len(), 2, "{past:?}");
    for line in past {
        assert!(line.contains("ran longer than its claim"), "{line}");
    }
}
