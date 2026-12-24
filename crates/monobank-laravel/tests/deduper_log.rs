//! What `CacheDeduper` logs when its cache store fails: one warning per failed call, with
//! the operation, the store's name and the class of the error, never the error's text,
//! which may name a host or hold a password (#228). The provider's receivers have no
//! `on_rejected` hook, and the routes keep the error's source out of the Laravel log
//! (#226), so this line is all an operator sees of a failing store.
//!
//! Its own test binary: the log is caught by a process-wide subscriber, which no other
//! test may share. One test for the same reason.

#![cfg(any(feature = "personal", feature = "acquiring", feature = "installment"))]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "helpers outside #[test] functions: clippy.toml allows them only inside"
)]

mod support;

use std::error::Error as _;
use std::time::Duration;

use laravel::cache::Store;
use laravel::config::cache::StoreConfig;
use monobank::webhook::{ClaimToken, DEFAULT_LEASE, Deduper as _};
use monobank_laravel::CacheDeduper;
use support::{Capture, configure};

/// What must not reach the log: it stands for a host and a password in a store's error.
const SOURCE: &str = "cache.internal:6379 password=hunter2 refused";
/// The store's name in the app's cache config, which the line names.
const STORE: &str = "shared-cache";
/// A store of the same app whose locks work, see [`Down`].
const LOCKS_ONLY: &str = "locks-only";

/// A store whose every call fails, as one whose server is down. With `locks`, its locks
/// still work and only reading and writing fail, so `claim` gets past the lock and fails
/// on reading the done key.
struct Down {
    locks: bool,
}

fn down() -> laravel::Error {
    laravel::Error::from(std::io::Error::new(
        std::io::ErrorKind::ConnectionRefused,
        SOURCE,
    ))
}

impl Store for Down {
    async fn get(&self, _: &str) -> laravel::Result<Option<String>> {
        Err(down())
    }

    async fn put(&self, _: &str, _: String, _: Duration) -> laravel::Result<()> {
        Err(down())
    }

    async fn add(&self, _: &str, _: String, _: Duration) -> laravel::Result<bool> {
        Err(down())
    }

    async fn increment(&self, _: &str, _: i64) -> laravel::Result<Option<i64>> {
        Err(down())
    }

    async fn forget(&self, _: &str) -> laravel::Result<bool> {
        Err(down())
    }

    async fn flush(&self) -> laravel::Result<()> {
        Err(down())
    }

    async fn acquire_lock(&self, _: &str, _: &str, _: Duration) -> laravel::Result<bool> {
        if self.locks { Ok(true) } else { Err(down()) }
    }

    async fn release_lock(&self, _: &str, _: &str) -> laravel::Result<bool> {
        if self.locks { Ok(true) } else { Err(down()) }
    }
}

/// The error's whole chain as text, as an `on_rejected` hook would print it.
fn chain(error: &monobank::Error) -> String {
    let mut text = error.to_string();
    let mut source = error.source();
    while let Some(error) = source {
        text.push_str(": ");
        text.push_str(&error.to_string());
        source = error.source();
    }
    text
}

#[laravel::test]
async fn a_failing_store_logs_the_operation_and_the_store_never_the_error() {
    let capture = Capture::default();
    tracing::subscriber::set_global_default(capture.clone()).unwrap();

    let app = configure()
        .with_config(|config, _| {
            config.cache.add_store(STORE, StoreConfig::custom("down"));
            config
                .cache
                .add_store(LOCKS_ONLY, StoreConfig::custom("locks-only"));
        })
        .with_services(|app| {
            app.cache()
                .extend("down", |_, _| async { Ok(Down { locks: false }) });
            app.cache()
                .extend("locks-only", |_, _| async { Ok(Down { locks: true }) });
        })
        .create();
    app.boot().await.unwrap();
    app.scope(async || {
        let deduper = CacheDeduper::new(laravel::cache::manager().store(STORE).unwrap());
        let locks_only = CacheDeduper::new(laravel::cache::manager().store(LOCKS_ONLY).unwrap());
        let token = ClaimToken::new("owner");
        // The claim that takes the lock and then cannot read the done key releases the
        // lock and fails once: one warning, not one per step.
        for (operation, store) in [
            ("claim", STORE),
            ("confirm", STORE),
            ("release", STORE),
            ("claim", LOCKS_ONLY),
        ] {
            let case = format!("{operation} on {store}");
            capture.lines.lock().unwrap().clear();
            let result = match (operation, store) {
                ("claim", STORE) => deduper.claim("tx", DEFAULT_LEASE).await.map(drop),
                ("claim", _) => locks_only.claim("tx", DEFAULT_LEASE).await.map(drop),
                ("confirm", _) => deduper.confirm("tx").await,
                _ => deduper.release("tx", &token).await,
            };
            let error = result.expect_err(&case);
            assert!(
                matches!(error, monobank::Error::Deduper(_)),
                "{case}: {error:?}"
            );
            // The error itself keeps its source, for an `on_rejected` hook of the app's own.
            assert!(chain(&error).contains(SOURCE), "{case}: {error:?}");

            let lines = capture.lines.lock().unwrap().clone();
            let warnings = capture.warnings();
            assert_eq!(warnings.len(), 1, "{case}: {lines:?}");
            let line = &warnings[0];
            assert!(
                line.contains(&format!("operation=\"{operation}\"")),
                "{line}"
            );
            assert!(line.contains(&format!("store=\"{store}\"")), "{line}");
            assert!(line.contains("ConnectionRefused"), "{line}");
            assert!(
                !lines.iter().any(|line| line.contains(SOURCE)),
                "{case}: {lines:?}"
            );
        }
    })
    .await;
}
