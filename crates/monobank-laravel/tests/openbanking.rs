//! The Open Banking client from `MONOBANK_OPENBANKING_*`: injectable for each
//! environment, and a start that fails naming the variable when a file is missing or
//! not usable, or the config is half set. No test calls the bank.

#![cfg(all(
    feature = "openbanking",
    any(feature = "rustls", feature = "native-tls")
))]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "helpers outside #[test] functions: clippy.toml allows them only inside"
)]

mod support;

use support::{boot_error, configure, dir, missing, write, write_bytes};

/// A certificate and its key made for these tests with `openssl req -x509 -newkey ec
/// -pkeyopt ec_paramgen_curve:prime256v1 -nodes`, valid for a hundred years, signed by
/// nobody and trusted by nobody. They are no credential of the bank's.
const CERT: &str = "-----BEGIN CERTIFICATE-----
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
const KEY: &str = "-----BEGIN PRIVATE KEY-----
MIGHAgEAMBMGByqGSM49AgEGCCqGSM49AwEHBG0wawIBAQQgMCzCr7oMPd0BdO55
8FqRbzrbU+wocQliUfbcebZvr3ehRANCAATYYgEp3VT3Ty5ceOs+XkWT39ZQaW1q
Tl0Kh4dmbki8QuMqkY/frRMRS0/A7I9UMrw1eZtfImvzOby+IgOD/kXN
-----END PRIVATE KEY-----
";
/// A line of the key's body, to look for in what must not show it.
const KEY_BODY: &str = "8FqRbzrbU+wocQliUfbc";
const CONTENT: &str = "FILE-CONTENT-THAT-MUST-NOT-SHOW";

/// The paths of the certificate and key files of a test.
fn files(test: &str) -> (String, String) {
    (write(test, "qwac.pem", CERT), write(test, "qwac.key", KEY))
}

fn with_files(test: &str) -> laravel::foundation::ApplicationBuilder {
    let (cert, key) = files(test);
    configure().with_envs([
        ("MONOBANK_OPENBANKING_CERT_FILE", cert),
        ("MONOBANK_OPENBANKING_KEY_FILE", key),
    ])
}

#[laravel::test]
async fn the_certificate_and_key_give_a_production_client() {
    let app = with_files("ob_production").create();
    app.boot().await.unwrap();
    let client = app.resolve::<monobank::openbanking::Client>().await;
    let shown = format!("{:?}", *client);
    assert!(shown.contains("openbanking.mono.bank"), "{shown}");
    assert!(!shown.contains("st4g3"), "{shown}");
    assert!(!shown.contains(KEY_BODY), "{shown}");
}

#[laravel::test]
async fn the_environment_variable_picks_stage() {
    let app = with_files("ob_stage")
        .with_env("MONOBANK_OPENBANKING_ENVIRONMENT", "stage")
        .create();
    app.boot().await.unwrap();
    let client = app.resolve::<monobank::openbanking::Client>().await;
    let shown = format!("{:?}", *client);
    assert!(shown.contains("openbanking-ext.mono.st4g3.com"), "{shown}");
}

#[laravel::test]
async fn production_is_named_the_same_as_the_default() {
    let app = with_files("ob_named_production")
        .with_env("MONOBANK_OPENBANKING_ENVIRONMENT", "production")
        .create();
    app.boot().await.unwrap();
    let client = app.resolve::<monobank::openbanking::Client>().await;
    assert!(format!("{:?}", *client).contains("openbanking.mono.bank"));
}

#[laravel::test]
async fn a_root_certificate_file_is_accepted() {
    // The test certificate is a CA of its own (it is its own issuer), so it serves as one.
    let root = write("ob_root", "root.pem", CERT);
    let app = with_files("ob_root")
        .with_env("MONOBANK_OPENBANKING_ROOT_CERT_FILE", &root)
        .create();
    app.boot().await.unwrap();
    app.resolve::<monobank::openbanking::Client>().await;
}

#[laravel::test]
async fn without_the_variables_there_is_no_client() {
    let app = configure().create();
    app.boot().await.unwrap();
    app.scope(async || {
        assert!(
            laravel::resolve::<monobank::openbanking::Client>()
                .await
                .is_err()
        );
    })
    .await;
}

#[laravel::test]
async fn a_missing_certificate_file_names_its_variable() {
    let cert = missing("ob_no_cert", "qwac.pem");
    let key = write("ob_no_cert", "qwac.key", KEY);
    let error = boot_error(configure().with_envs([
        ("MONOBANK_OPENBANKING_CERT_FILE", cert.clone()),
        ("MONOBANK_OPENBANKING_KEY_FILE", key),
    ]))
    .await;
    assert!(error.contains("MONOBANK_OPENBANKING_CERT_FILE"), "{error}");
    assert!(error.contains("cannot read"), "{error}");
    assert!(error.contains(&cert), "{error}");
    assert!(!error.contains("MONOBANK_OPENBANKING_KEY_FILE"), "{error}");
}

#[laravel::test]
async fn a_missing_key_file_names_its_variable() {
    let cert = write("ob_no_key", "qwac.pem", CERT);
    let key = missing("ob_no_key", "qwac.key");
    let error = boot_error(configure().with_envs([
        ("MONOBANK_OPENBANKING_CERT_FILE", cert),
        ("MONOBANK_OPENBANKING_KEY_FILE", key.clone()),
    ]))
    .await;
    assert!(error.contains("MONOBANK_OPENBANKING_KEY_FILE"), "{error}");
    assert!(error.contains("cannot read"), "{error}");
    assert!(error.contains(&key), "{error}");
}

#[laravel::test]
async fn files_that_are_not_a_certificate_and_key_name_both_variables() {
    for (cert_content, key_content) in [
        (CONTENT, KEY),
        (CERT, CONTENT),
        (
            CERT,
            "-----BEGIN CERTIFICATE-----\nFILE-CONTENT-THAT-MUST-NOT-SHOW\n-----END CERTIFICATE-----\n",
        ),
    ] {
        let cert = write("ob_garbage", "qwac.pem", cert_content);
        let key = write("ob_garbage", "qwac.key", key_content);
        let error = boot_error(configure().with_envs([
            ("MONOBANK_OPENBANKING_CERT_FILE", cert),
            ("MONOBANK_OPENBANKING_KEY_FILE", key),
        ]))
        .await;
        assert!(error.contains("MONOBANK_OPENBANKING_CERT_FILE"), "{error}");
        assert!(error.contains("MONOBANK_OPENBANKING_KEY_FILE"), "{error}");
        assert!(
            error.contains("do not hold a usable certificate and key"),
            "{error}"
        );
        assert!(!error.contains(CONTENT), "{error}");
        assert!(!error.contains(KEY_BODY), "{error}");
    }
}

#[laravel::test]
async fn a_wrong_root_certificate_names_the_root_variable() {
    let missing_root = missing("ob_bad_root", "missing.pem");
    let error = boot_error(
        with_files("ob_bad_root").with_env("MONOBANK_OPENBANKING_ROOT_CERT_FILE", &missing_root),
    )
    .await;
    assert!(
        error.contains("MONOBANK_OPENBANKING_ROOT_CERT_FILE"),
        "{error}"
    );
    assert!(error.contains("cannot read"), "{error}");

    // The client is built once, with all three files, so the message names all three
    // variables, and the SDK's own words say that it was the root certificate.
    let garbage = write("ob_bad_root", "garbage.pem", CONTENT);
    let error = boot_error(
        with_files("ob_bad_root").with_env("MONOBANK_OPENBANKING_ROOT_CERT_FILE", &garbage),
    )
    .await;
    for variable in [
        "MONOBANK_OPENBANKING_CERT_FILE",
        "MONOBANK_OPENBANKING_KEY_FILE",
        "MONOBANK_OPENBANKING_ROOT_CERT_FILE",
    ] {
        assert!(error.contains(variable), "{error}");
    }
    assert!(error.contains("the root certificate"), "{error}");
    assert!(!error.contains(CONTENT), "{error}");
}

/// A relative path is relative to the app's base path, not to the directory the process
/// runs in (here the crate's, where there are no such files).
#[laravel::test]
async fn relative_paths_are_relative_to_the_base_path() {
    let base = dir("ob_relative");
    std::fs::create_dir_all(base.join("storage")).unwrap();
    std::fs::write(base.join("storage/qwac.pem"), CERT).unwrap();
    std::fs::write(base.join("storage/qwac.key"), KEY).unwrap();
    std::fs::write(base.join("storage/root.pem"), CERT).unwrap();
    let app = configure()
        .with_envs([
            ("APP_BASE_PATH", base.to_str().unwrap()),
            ("MONOBANK_OPENBANKING_CERT_FILE", "storage/qwac.pem"),
            ("MONOBANK_OPENBANKING_KEY_FILE", "storage/qwac.key"),
            ("MONOBANK_OPENBANKING_ROOT_CERT_FILE", "storage/root.pem"),
        ])
        .create();
    app.boot().await.unwrap();
    app.resolve::<monobank::openbanking::Client>().await;

    // The error names the file that was opened: under the base path.
    let error = boot_error(configure().with_envs([
        ("APP_BASE_PATH", base.to_str().unwrap()),
        ("MONOBANK_OPENBANKING_CERT_FILE", "storage/absent.pem"),
        ("MONOBANK_OPENBANKING_KEY_FILE", "storage/qwac.key"),
    ]))
    .await;
    assert!(
        error.contains(base.join("storage/absent.pem").to_str().unwrap()),
        "{error}"
    );
}

#[laravel::test]
async fn files_that_are_not_utf_8_say_so() {
    let mut bytes = KEY.as_bytes().to_vec();
    bytes[40] = 0xff;
    let cert = write("ob_binary", "qwac.pem", CERT);
    let key = write_bytes("ob_binary", "qwac.key", &bytes);
    let error = boot_error(configure().with_envs([
        ("MONOBANK_OPENBANKING_CERT_FILE", cert.clone()),
        ("MONOBANK_OPENBANKING_KEY_FILE", key.clone()),
    ]))
    .await;
    assert!(error.contains("MONOBANK_OPENBANKING_KEY_FILE"), "{error}");
    assert!(error.contains("is not valid UTF-8 PEM"), "{error}");
    assert!(!error.contains(KEY_BODY), "{error}");

    // The certificate and the root certificate are read the same way.
    let cert = write_bytes("ob_binary", "binary.pem", &[0xff, 0xfe, 0x00]);
    let error = boot_error(configure().with_envs([
        ("MONOBANK_OPENBANKING_CERT_FILE", cert),
        (
            "MONOBANK_OPENBANKING_KEY_FILE",
            write("ob_binary", "ok.key", KEY),
        ),
    ]))
    .await;
    assert!(error.contains("MONOBANK_OPENBANKING_CERT_FILE"), "{error}");
    assert!(error.contains("is not valid UTF-8 PEM"), "{error}");
}

/// A file the process may not read: the kind of error is shown, never the content. Not
/// run where the permission cannot be taken away (Windows) or does not apply (root).
#[cfg(unix)]
#[laravel::test]
async fn a_key_file_that_cannot_be_read_says_so() {
    use std::os::unix::fs::PermissionsExt as _;

    let (cert, key) = files("ob_denied");
    std::fs::set_permissions(&key, std::fs::Permissions::from_mode(0o000)).unwrap();
    if std::fs::read(&key).is_ok() {
        return;
    }
    let error = boot_error(configure().with_envs([
        ("MONOBANK_OPENBANKING_CERT_FILE", cert),
        ("MONOBANK_OPENBANKING_KEY_FILE", key),
    ]))
    .await;
    assert!(error.contains("MONOBANK_OPENBANKING_KEY_FILE"), "{error}");
    assert!(error.contains("cannot read the file"), "{error}");
    assert!(error.contains("permission denied"), "{error}");
    assert!(!error.contains(KEY_BODY), "{error}");
}

#[laravel::test]
async fn half_of_the_config_stops_the_start() {
    let (cert, key) = files("ob_half");
    let error = boot_error(configure().with_env("MONOBANK_OPENBANKING_CERT_FILE", &cert)).await;
    assert!(
        error.contains("MONOBANK_OPENBANKING_KEY_FILE is not set"),
        "{error}"
    );
    let error = boot_error(configure().with_env("MONOBANK_OPENBANKING_KEY_FILE", &key)).await;
    assert!(
        error.contains("MONOBANK_OPENBANKING_CERT_FILE is not set"),
        "{error}"
    );
    let error = boot_error(configure().with_env("MONOBANK_OPENBANKING_ENVIRONMENT", "stage")).await;
    assert!(
        error.contains(
            "MONOBANK_OPENBANKING_CERT_FILE and MONOBANK_OPENBANKING_KEY_FILE are not set"
        ),
        "{error}"
    );
}

#[laravel::test]
async fn an_unknown_environment_stops_the_start() {
    let error = boot_error(
        with_files("ob_bad_environment").with_env("MONOBANK_OPENBANKING_ENVIRONMENT", "sandbox"),
    )
    .await;
    assert!(
        error.contains("MONOBANK_OPENBANKING_ENVIRONMENT must be production or stage"),
        "{error}"
    );
}
