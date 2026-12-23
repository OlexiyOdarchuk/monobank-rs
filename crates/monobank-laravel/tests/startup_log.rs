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

mod support;

use laravel::foundation::ApplicationBuilder;
use laravel::testing::prelude::*;
use monobank_laravel::MonobankServiceProvider;
use support::{Capture, VARIABLES};

/// A test app with the test token and no other `MONOBANK_*` variable; `APP_ENV` is
/// whatever the test sets.
fn configure(app_env: &str) -> ApplicationBuilder {
    Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_envs(VARIABLES.map(|name| (name, "null")))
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
