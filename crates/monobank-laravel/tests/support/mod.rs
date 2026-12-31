//! What the test files of this crate share: the list of every `MONOBANK_*` variable, an
//! app with all of them unset, files in the target directory, the error of a failed
//! start, the keys and certificate the tests read, and a subscriber that keeps the log. Each test file is its own crate and includes this with `mod support;`, and uses
//! part of it.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "helpers outside #[test] functions: clippy.toml allows them only inside"
)]
#![allow(dead_code, reason = "each test file uses part of what is here")]

use std::fmt::{self, Write as _};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use laravel::foundation::ApplicationBuilder;
use laravel::testing::prelude::*;
use monobank_laravel::MonobankServiceProvider;
use tracing::field::{Field, Visit};
use tracing::span::{Attributes, Id, Record};
use tracing::{Event, Level, Metadata, Subscriber};

/// Every `MONOBANK_*` variable the package reads. A test app sets each to `null` (which
/// reads as no value) before it sets its own, so a developer's environment does not change
/// the results.
pub(crate) const VARIABLES: [&str; 20] = [
    "MONOBANK_USER_AGENT",
    "MONOBANK_PERSONAL_TOKEN",
    "MONOBANK_ACQUIRING_TOKEN",
    "MONOBANK_ACQUIRING_TEST_TOKEN",
    "MONOBANK_BUSINESS_TOKEN",
    "MONOBANK_BUSINESS_WEBHOOK_SIGNING_SECRET",
    "MONOBANK_BUSINESS_WEBHOOK_PREVIOUS_SIGNING_SECRET",
    "MONOBANK_BUSINESS_WEBHOOK_LOGIN",
    "MONOBANK_BUSINESS_WEBHOOK_TOKEN_SECRET",
    "MONOBANK_BUSINESS_WEBHOOK_PREVIOUS_LOGIN",
    "MONOBANK_BUSINESS_WEBHOOK_PREVIOUS_TOKEN_SECRET",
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

/// The key of the corporate crate's own docs.
pub(crate) const CORPORATE_KEY: &str = "-----BEGIN EC PRIVATE KEY-----
MHQCAQEEILRmTjxr+CQlx738nebsA2oF19zDYdah2DUQ/LusIkfvoAcGBSuBBAAK
oUQDQgAESD9xl/SigVh/Lmyca4mubQcHcIses7UW6q+J5kfkfBBtFHJIcCWWZWAe
rpC1/deaqGYMVZ/LnMOaKO12rpD8og==
-----END EC PRIVATE KEY-----
";

/// A certificate and its key made for these tests with `openssl req -x509 -newkey ec
/// -pkeyopt ec_paramgen_curve:prime256v1 -nodes`, valid for a hundred years, signed by
/// nobody and trusted by nobody. They are no credential of the bank's.
pub(crate) const OPENBANKING_CERT: &str = "-----BEGIN CERTIFICATE-----
MIIBgDCCASagAwIBAgIURpf3YlCPE2r3LOM0VDzCcmdXGcQwCgYIKoZIzj0EAwIw
JTEjMCEGA1UEAwwabW9ub2JhbmstbGFyYXZlbCB0ZXN0IG9ubHkwIBcNMjYxMjE4
MDEyNjI3WhgPMjEyNjExMjQwMTI2MjdaMCUxIzAhBgNVBAMMGm1vbm9iYW5rLWxh
cmF2ZWwgdGVzdCBvbmx5MFkwEwYHKoZIzj0CAQYIKoZIzj0DAQcDQgAE2GIBKd1U
908uXHjrPl5Fk9/WUGltak5dCoeHZm5IvELjKpGP360TEUtPwOyPVDK8NXmbXyJr
8zm8viIDg/5FzaMyMDAwHQYDVR0OBBYEFAISsMr0o9oaSGEG87z2/mE97MDPMA8G
A1UdEwEB/wQFMAMBAf8wCgYIKoZIzj0EAwIDSAAwRQIgW7RCaHwydq4uK7tht1MR
YFTNhSobkT1kDY5W7mKRb68CIQC6qlLncH62+uNamf/6V5bTQUY2mlwBwMOtMBmr
PrPOAw==
-----END CERTIFICATE-----
";
pub(crate) const OPENBANKING_KEY: &str = "-----BEGIN PRIVATE KEY-----
MIGHAgEAMBMGByqGSM49AgEGCCqGSM49AwEHBG0wawIBAQQgMCzCr7oMPd0BdO55
8FqRbzrbU+wocQliUfbcebZvr3ehRANCAATYYgEp3VT3Ty5ceOs+XkWT39ZQaW1q
Tl0Kh4dmbki8QuMqkY/frRMRS0/A7I9UMrw1eZtfImvzOby+IgOD/kXN
-----END PRIVATE KEY-----
";

/// Keeps every event as a line of text: its level and its fields.
#[derive(Clone, Default)]
pub(crate) struct Capture {
    pub(crate) lines: Arc<Mutex<Vec<String>>>,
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
    pub(crate) fn warnings(&self) -> Vec<String> {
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

/// The URL of an empty SQLite file of the test's own.
pub(crate) fn database(test: &str) -> String {
    let path = dir(test).join("cache.sqlite");
    let _ = fs::remove_file(&path);
    fs::write(&path, "").unwrap();
    format!("sqlite://{}?busy_timeout=5000", path.display())
}
