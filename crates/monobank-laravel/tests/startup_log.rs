//! The warning at startup for a test token in a production environment: it is logged,
//! the app still starts, and no token is in it.
//!
//! Its own test binary: the subscriber is installed for this thread only, and no other
//! test should share the callsite cache with it.

#![cfg(feature = "acquiring")]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "helpers outside #[test] functions: clippy.toml allows them only inside"
)]

use std::fmt::{self, Write as _};
use std::sync::{Arc, Mutex};

use laravel::foundation::ApplicationBuilder;
use laravel::testing::prelude::*;
use monobank_laravel::MonobankServiceProvider;
use tracing::field::{Field, Visit};
use tracing::span::{Attributes, Id, Record};
use tracing::{Event, Level, Metadata, Subscriber};

/// Keeps every event as a line of text: its level and its fields.
#[derive(Clone, Default)]
struct Capture {
    lines: Arc<Mutex<Vec<String>>>,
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

    fn new_span(&self, _: &Attributes<'_>) -> Id {
        Id::from_u64(1)
    }

    fn record(&self, _: &Id, _: &Record<'_>) {}

    fn record_follows_from(&self, _: &Id, _: &Id) {}

    fn event(&self, event: &Event<'_>) {
        let mut line = Line(format!("{}:", event.metadata().level()));
        event.record(&mut line);
        self.lines.lock().unwrap().push(line.0);
    }

    fn enter(&self, _: &Id) {}

    fn exit(&self, _: &Id) {}
}

impl Capture {
    fn warnings(&self) -> Vec<String> {
        let warn = format!("{}:", Level::WARN);
        self.lines
            .lock()
            .unwrap()
            .iter()
            .filter(|line| line.starts_with(&warn))
            .cloned()
            .collect()
    }
}

/// A test app with the test token and no other `MONOBANK_*` variable; `APP_ENV` is
/// whatever the test sets.
fn configure(app_env: &str) -> ApplicationBuilder {
    Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_envs(
            [
                "MONOBANK_PERSONAL_TOKEN",
                "MONOBANK_ACQUIRING_TOKEN",
                "MONOBANK_BUSINESS_TOKEN",
                "MONOBANK_INSTALLMENT_STORE_ID",
                "MONOBANK_INSTALLMENT_SECRET",
                "MONOBANK_PERSONAL_WEBHOOK_PATH_SECRET",
                "MONOBANK_ACQUIRING_WEBHOOK_PATH_SECRET",
            ]
            .map(|name| (name, "null")),
        )
        .with_envs([
            ("MONOBANK_ACQUIRING_TEST_TOKEN", "test-token-value"),
            ("APP_ENV", app_env),
        ])
        .with_providers(|providers| {
            providers.add(MonobankServiceProvider);
        })
}

#[laravel::test]
async fn a_test_token_in_production_warns_and_the_app_starts() {
    let capture = Capture::default();
    let _guard = tracing::subscriber::set_default(capture.clone());

    configure("production").create().boot().await.unwrap();

    let warnings = capture.warnings();
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert!(
        warnings[0].contains("MONOBANK_ACQUIRING_TEST_TOKEN"),
        "{warnings:?}"
    );
    assert!(!warnings[0].contains("test-token-value"), "{warnings:?}");
}

/// `APP_ENV` unset means production, as everywhere in Laravel for Rust.
#[laravel::test]
async fn an_unset_environment_counts_as_production() {
    let capture = Capture::default();
    let _guard = tracing::subscriber::set_default(capture.clone());

    configure("null").create().boot().await.unwrap();

    assert_eq!(capture.warnings().len(), 1, "{:?}", capture.warnings());
}

#[laravel::test]
async fn other_environments_do_not_warn() {
    let capture = Capture::default();
    let _guard = tracing::subscriber::set_default(capture.clone());

    for app_env in ["local", "testing", "staging"] {
        configure(app_env).create().boot().await.unwrap();
    }

    assert!(capture.warnings().is_empty(), "{:?}", capture.warnings());
}
