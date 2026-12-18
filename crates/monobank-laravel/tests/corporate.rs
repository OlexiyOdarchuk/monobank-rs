//! The corporate client from `MONOBANK_CORPORATE_KEY_FILE`: injectable, and a start that
//! fails naming the variable when the file is missing or not a key. No test calls the
//! bank.

#![cfg(feature = "corporate")]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "helpers outside #[test] functions: clippy.toml allows them only inside"
)]

mod support;

use support::{boot_error, configure, missing, write};

/// The key of the corporate crate's own docs, and the id the bank computes for it.
const KEY: &str = "-----BEGIN EC PRIVATE KEY-----
MHQCAQEEILRmTjxr+CQlx738nebsA2oF19zDYdah2DUQ/LusIkfvoAcGBSuBBAAK
oUQDQgAESD9xl/SigVh/Lmyca4mubQcHcIses7UW6q+J5kfkfBBtFHJIcCWWZWAe
rpC1/deaqGYMVZ/LnMOaKO12rpD8og==
-----END EC PRIVATE KEY-----
";
const KEY_ID: &str = "27be533dc9936c940c86dd8dcac89aaf67d9b92f";
/// A line of the key's body, to look for in what must not show it.
const KEY_BODY: &str = "MHQCAQEEILRmTjxr";

#[laravel::test]
async fn the_key_file_gives_the_corporate_client() {
    let path = write("corporate_ok", "corporate.pem", KEY);
    let app = configure()
        .with_env("MONOBANK_CORPORATE_KEY_FILE", &path)
        .create();
    app.boot().await.unwrap();
    let client = app.resolve::<monobank::corporate::Client>().await;
    // The id is computed from the key: there is no variable for it.
    assert_eq!(client.key().key_id().as_str(), KEY_ID);
    let shown = format!("{:?}", *client);
    assert!(!shown.contains(KEY_BODY), "{shown}");
}

#[laravel::test]
async fn without_the_variable_there_is_no_client() {
    let app = configure().create();
    app.boot().await.unwrap();
    app.scope(async || {
        assert!(
            laravel::resolve::<monobank::corporate::Client>()
                .await
                .is_err()
        );
    })
    .await;
}

#[laravel::test]
async fn a_missing_file_stops_the_start_and_names_the_variable() {
    let path = missing("corporate_missing", "corporate.pem");
    let error = boot_error(configure().with_env("MONOBANK_CORPORATE_KEY_FILE", &path)).await;
    assert!(error.contains("MONOBANK_CORPORATE_KEY_FILE"), "{error}");
    assert!(error.contains("cannot read"), "{error}");
    assert!(error.contains(&path), "{error}");
}

#[laravel::test]
async fn a_file_that_is_not_a_key_stops_the_start_without_quoting_it() {
    let secret = "FILE-CONTENT-THAT-MUST-NOT-SHOW";
    for (name, content) in [
        ("garbage.pem", secret),
        (
            "public.pem",
            "-----BEGIN PUBLIC KEY-----\nFILE-CONTENT-THAT-MUST-NOT-SHOW\n-----END PUBLIC KEY-----\n",
        ),
        (
            "broken.pem",
            "-----BEGIN EC PRIVATE KEY-----\nFILE-CONTENT-THAT-MUST-NOT-SHOW\n-----END EC PRIVATE KEY-----\n",
        ),
    ] {
        let path = write("corporate_garbage", name, content);
        let error = boot_error(configure().with_env("MONOBANK_CORPORATE_KEY_FILE", &path)).await;
        assert!(error.contains("MONOBANK_CORPORATE_KEY_FILE"), "{error}");
        assert!(error.contains("does not hold a usable key"), "{error}");
        assert!(!error.contains(secret), "{error}");
    }
}

#[laravel::test]
async fn a_blank_path_stops_the_start() {
    let error = boot_error(configure().with_env("MONOBANK_CORPORATE_KEY_FILE", "  ")).await;
    assert!(
        error.contains("MONOBANK_CORPORATE_KEY_FILE is set but blank"),
        "{error}"
    );
}

/// A client the app registers itself replaces ours, and its file is not read.
#[laravel::test]
async fn the_apps_own_client_replaces_it() {
    let path = missing("corporate_replaced", "corporate.pem");
    let app = configure()
        .with_env("MONOBANK_CORPORATE_KEY_FILE", &path)
        .with_services(|app| {
            app.singleton(|_| async {
                Ok(monobank::corporate::Client::new(
                    monobank::corporate::CorporateKey::from_pem(KEY).unwrap(),
                ))
            });
        })
        .create();
    app.boot().await.unwrap();
    let client = app.resolve::<monobank::corporate::Client>().await;
    assert_eq!(client.key().key_id().as_str(), KEY_ID);
}
