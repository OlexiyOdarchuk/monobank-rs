//! What the test files of this crate share: the list of every `MONOBANK_*` variable, an
//! app with all of them unset, files in the target directory, and the error of a failed
//! start. Each test file is its own crate and includes this with `mod support;`, and uses
//! part of it.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "helpers outside #[test] functions: clippy.toml allows them only inside"
)]
#![allow(dead_code, reason = "each test file uses part of what is here")]

use std::fs;
use std::path::{Path, PathBuf};

use laravel::foundation::ApplicationBuilder;
use laravel::testing::prelude::*;
use monobank_laravel::MonobankServiceProvider;

/// Every `MONOBANK_*` variable the package reads. A test app sets each to `null` (which
/// reads as no value) before it sets its own, so a developer's environment does not change
/// the results.
pub(crate) const VARIABLES: [&str; 13] = [
    "MONOBANK_PERSONAL_TOKEN",
    "MONOBANK_ACQUIRING_TOKEN",
    "MONOBANK_ACQUIRING_TEST_TOKEN",
    "MONOBANK_BUSINESS_TOKEN",
    "MONOBANK_INSTALLMENT_STORE_ID",
    "MONOBANK_INSTALLMENT_SECRET",
    "MONOBANK_PERSONAL_WEBHOOK_PATH_SECRET",
    "MONOBANK_ACQUIRING_WEBHOOK_PATH_SECRET",
    "MONOBANK_CORPORATE_KEY_FILE",
    "MONOBANK_OPENBANKING_CERT_FILE",
    "MONOBANK_OPENBANKING_KEY_FILE",
    "MONOBANK_OPENBANKING_ENVIRONMENT",
    "MONOBANK_OPENBANKING_ROOT_CERT_FILE",
];

/// A test app with the provider. Every `MONOBANK_*` variable starts unset (`null` reads
/// as no value), so a developer's own environment does not change the results.
pub(crate) fn configure() -> ApplicationBuilder {
    Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_envs(VARIABLES.map(|name| (name, "null")))
        .with_providers(|providers| {
            providers.add(MonobankServiceProvider);
        })
}

/// The directory of a test's own files. It lives in the target directory, and is created
/// when it is asked for.
pub(crate) fn dir(test: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("monobank-laravel")
        .join(test);
    fs::create_dir_all(&dir).unwrap();
    dir
}

/// A file of `content` named `name` in a directory of the test's own, and its path.
pub(crate) fn write(test: &str, name: &str, content: &str) -> String {
    write_bytes(test, name, content.as_bytes())
}

/// The same for bytes that need not be text.
pub(crate) fn write_bytes(test: &str, name: &str, content: &[u8]) -> String {
    let path = dir(test).join(name);
    // A file a test made unreadable on an earlier run cannot be overwritten, but it can
    // be removed.
    let _ = fs::remove_file(&path);
    fs::write(&path, content).unwrap();
    path.to_str().unwrap().to_owned()
}

/// A path in the test's own directory where no file is.
pub(crate) fn missing(test: &str, name: &str) -> String {
    let path = write(test, name, "");
    fs::remove_file(&path).unwrap();
    path
}

/// What the start of the app says when it fails.
pub(crate) async fn boot_error(app: ApplicationBuilder) -> String {
    format!(
        "{:#}",
        app.create().boot().await.expect_err("booting should fail")
    )
}
