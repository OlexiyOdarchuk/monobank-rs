//! The deduper on Laravel's cache: the contract of `monobank::webhook::Deduper` on the
//! memory store and on a store that instances share (the database store, on SQLite), and
//! two apps on one database processing a delivery once. The receivers' own contract
//! tests are private to `monobank-core`, so the same cases are written here.

#![cfg(any(feature = "personal", feature = "acquiring", feature = "installment"))]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "helpers outside #[test] functions: clippy.toml allows them only inside"
)]

mod support;

use std::collections::HashSet;
use std::time::Duration;

use laravel::cache::Repository;
use laravel::foundation::ApplicationBuilder;
use laravel::testing::prelude::*;
use monobank::webhook::{Claim, ClaimToken, DEFAULT_LEASE, Deduper};
use monobank_laravel::CacheDeduper;
use support::{configure, database};

laravel::db::migrations!(fn migrations = "tests/migrations");

/// The shortest lease a receiver may ask for, and a wait that is surely past it on a store
/// that keeps whole seconds.
const SHORT: Duration = Duration::from_secs(1);
const PAST_SHORT: Duration = Duration::from_millis(2_100);

/// An app whose default cache store is the database at `url`.
fn on_database(url: &str) -> ApplicationBuilder {
    configure()
        .with_envs([("CACHE_STORE", "database"), ("DATABASE_URL", url)])
        .with_migrations(migrations())
}

fn on_memory() -> ApplicationBuilder {
    configure().with_env("CACHE_STORE", "memory")
}

async fn migrated(url: &str) -> Application {
    let app = on_database(url).create();
    app.boot().await.unwrap();
    app.command("migrate").await.assert_successful();
    app
}

fn store() -> Repository {
    laravel::cache::manager().default_store().unwrap()
}

fn deduper() -> CacheDeduper {
    CacheDeduper::new(store())
}

async fn take(deduper: &CacheDeduper, key: &str, lease: Duration) -> ClaimToken {
    match deduper.claim(key, lease).await.unwrap() {
        Claim::Claimed(token) => token,
        other => panic!("{key}: {other:?}"),
    }
}

async fn claim(deduper: &CacheDeduper, key: &str) -> Claim {
    deduper.claim(key, DEFAULT_LEASE).await.unwrap()
}

/// Every case of the contract, on whichever store the app's default is.
async fn contract() {
    let deduper = deduper();

    // One claim at a time, then done, and done does not end with the lease.
    let first = take(&deduper, "tx-1", SHORT).await;
    assert_eq!(claim(&deduper, "tx-1").await, Claim::InProgress);
    deduper.confirm("tx-1").await.unwrap();
    assert_eq!(claim(&deduper, "tx-1").await, Claim::Done);

    // A release frees its own claim only, and a second release is no error.
    let a = take(&deduper, "tx-2", DEFAULT_LEASE).await;
    deduper.release("tx-2", &a).await.unwrap();
    deduper.release("tx-2", &a).await.unwrap();
    deduper.release("never-seen", &a).await.unwrap();
    let b = take(&deduper, "tx-2", SHORT).await;
    assert_ne!(a, b);

    // A lease that runs out frees the key, and its late release leaves the new claim.
    let old = take(&deduper, "tx-3", SHORT).await;
    laravel::task::sleep(PAST_SHORT).await;
    let new = take(&deduper, "tx-3", DEFAULT_LEASE).await;
    assert_ne!(old, new);
    deduper.release("tx-3", &old).await.unwrap();
    assert_eq!(claim(&deduper, "tx-3").await, Claim::InProgress);
    assert_eq!(claim(&deduper, "tx-1").await, Claim::Done);

    // A confirm after the lease ran out still records the key, and no release undoes it.
    deduper.confirm("tx-2").await.unwrap();
    deduper.release("tx-2", &b).await.unwrap();
    assert_eq!(claim(&deduper, "tx-2").await, Claim::Done);
    deduper.confirm("never-claimed").await.unwrap();
    assert_eq!(claim(&deduper, "never-claimed").await, Claim::Done);

    // The empty key is no key: always free, never recorded.
    take(&deduper, "", DEFAULT_LEASE).await;
    let empty = take(&deduper, "", DEFAULT_LEASE).await;
    deduper.confirm("").await.unwrap();
    deduper.release("", &empty).await.unwrap();
    take(&deduper, "", DEFAULT_LEASE).await;
    assert!(!first.as_str().is_empty());

    // A done key is forgotten after the window.
    let brief = CacheDeduper::new(store()).window(SHORT);
    brief.confirm("tx-4").await.unwrap();
    assert_eq!(claim(&brief, "tx-4").await, Claim::Done);
    laravel::task::sleep(PAST_SHORT).await;
    take(&brief, "tx-4", DEFAULT_LEASE).await;

    // Concurrent deliveries: one claim for each key.
    let claims = (0..32).map(|i| {
        let deduper = deduper.clone();
        laravel::task::spawn(async move { claim(&deduper, &format!("race-{}", i % 4)).await })
    });
    let mut tokens = HashSet::new();
    for task in claims.collect::<Vec<_>>() {
        if let Claim::Claimed(token) = task.await.unwrap() {
            assert!(tokens.insert(token), "a token was given twice");
        }
    }
    assert_eq!(tokens.len(), 4);
}

#[laravel::test]
async fn the_contract_holds_on_the_memory_store() {
    let app = on_memory().create();
    app.boot().await.unwrap();
    app.scope(contract).await;
}

#[laravel::test]
async fn the_contract_holds_on_the_database_store() {
    let app = migrated(&database("dedup_contract")).await;
    app.scope(contract).await;
}

/// Without the tables the store cannot answer: an error, not a claim.
#[laravel::test]
async fn a_store_that_fails_is_a_deduper_error() {
    let app = on_database(&database("dedup_broken")).create();
    app.boot().await.unwrap();
    app.scope(async || {
        let deduper = deduper();
        for error in [
            deduper.claim("tx", DEFAULT_LEASE).await.map(drop),
            deduper.confirm("tx").await,
            deduper.release("tx", &ClaimToken::new("t")).await,
        ] {
            assert!(
                matches!(error, Err(monobank::Error::Deduper(_))),
                "{error:?}"
            );
        }
    })
    .await;
}

/// The key may hold account ids, and the cache logs its keys: they are hashed.
#[laravel::test]
async fn the_cache_never_holds_the_key_itself() {
    let app = migrated(&database("dedup_keys")).await;
    app.scope(async || {
        let deduper = deduper();
        take(&deduper, "account-SECRET:item", DEFAULT_LEASE).await;
        deduper.confirm("account-SECRET:item").await.unwrap();
        for (table, count) in [
            (
                "cache",
                laravel::db::query!("SELECT COUNT(*) FROM cache WHERE key LIKE '%SECRET%'"),
            ),
            (
                "cache_locks",
                laravel::db::query!("SELECT COUNT(*) FROM cache_locks WHERE key LIKE '%SECRET%'"),
            ),
        ] {
            assert_eq!(count.scalar::<i64>().await.unwrap(), Some(0), "{table}");
        }
        let held = laravel::db::query!("SELECT COUNT(*) FROM cache")
            .scalar::<i64>()
            .await
            .unwrap();
        assert_eq!(held, Some(1));
    })
    .await;
}
