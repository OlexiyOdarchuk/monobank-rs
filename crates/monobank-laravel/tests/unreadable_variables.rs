//! A `MONOBANK_*` variable of the process that is not UTF-8. Changing the environment of a
//! running process is unsafe and would reach every test in it, so each case runs this test
//! binary again with the variable set.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "helpers outside #[test] functions: clippy.toml allows them only inside"
)]

mod support;

use std::ffi::OsString;
use std::process::Command;

use laravel::config::Env;
use laravel::testing::prelude::*;
use monobank_laravel::MonobankServiceProvider;

/// Set in the second process only: which application it builds.
const CASE: &str = "LARAVEL_TEST_CASE";
const VARIABLE: &str = "MONOBANK_PERSONAL_TOKEN";
/// A variable of the second process that one application overrides with no value.
const OTHER: &str = "LARAVEL_TEST_OTHER";

fn not_utf8() -> OsString {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStringExt as _;
        OsString::from_vec(b"private-\xff".to_vec())
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStringExt as _;
        let mut wide: Vec<u16> = "private-".encode_utf16().collect();
        wide.push(0xD800);
        OsString::from_wide(&wide)
    }
}

/// Runs [`the_second_process`] as `case`, in a directory whose `.env` sets the same
/// variable.
fn run(case: &str) {
    let test = format!("unreadable-{case}");
    support::write(&test, ".env", &format!("{VARIABLE}=from-dotenv\n"));
    let mut command = Command::new(std::env::current_exe().unwrap());
    command
        .args(["--exact", "the_second_process", "--nocapture"])
        .current_dir(support::dir(&test));
    for (name, _) in std::env::vars_os() {
        if name
            .to_str()
            .is_some_and(|name| name.starts_with("MONOBANK_"))
        {
            command.env_remove(name);
        }
    }
    let output = command
        .env(CASE, case)
        .env("APP_ENV", "local")
        .env(OTHER, "1")
        .env(VARIABLE, not_utf8())
        .output()
        .unwrap();
    let said = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(output.status.success(), "{said}");
    assert!(said.contains("1 passed"), "{said}");
}

/// The app starts, and one warning names the variable and not its value.
async fn starts_with_a_warning(app: laravel::foundation::ApplicationBuilder) {
    let capture = support::Capture::default();
    let _guard = tracing::subscriber::set_default(capture.clone());

    app.create().boot().await.unwrap();

    let warnings: Vec<String> = capture
        .warnings()
        .into_iter()
        .filter(|warning| warning.contains(VARIABLE))
        .collect();
    let [warning] = warnings.as_slice() else {
        panic!("one warning names {VARIABLE}: {:?}", capture.warnings());
    };
    assert!(warning.contains("not valid UTF-8"), "{warning}");
    assert!(!warning.contains("private"), "{warning}");
    assert!(!warning.contains("from-dotenv"), "{warning}");
}

#[laravel::test]
async fn the_second_process() {
    let Ok(case) = std::env::var(CASE) else {
        return;
    };
    let providers = |app: laravel::foundation::ApplicationBuilder| {
        app.with_providers(|providers| {
            providers.add(MonobankServiceProvider);
        })
    };
    match case.as_str() {
        // As `Application::run` reads it: the process and `.env`.
        "process" => {
            let error = support::boot_error(providers(Application::configure())).await;
            assert!(error.contains(VARIABLE), "{error}");
            assert!(error.contains("not valid UTF-8"), "{error}");
            assert!(!error.contains("private"), "{error}");
            assert!(!error.contains("from-dotenv"), "{error}");
        }
        "own" => {
            let app = Application::configure().replace_env(Env::from_iter([("APP_NAME", "x")]));
            starts_with_a_warning(providers(app)).await;
        }
        // Reads the process, but no longer looks like it does.
        "overridden" => {
            starts_with_a_warning(providers(Application::configure().with_env(OTHER, "null")))
                .await;
        }
        "testing" => support::configure().create().boot().await.unwrap(),
        other => panic!("no case {other}"),
    }
}

#[test]
fn a_value_that_is_not_utf8_stops_the_start() {
    run("process");
}

#[test]
fn an_app_with_its_own_environment_starts() {
    run("own");
}

#[test]
fn an_env_that_looks_hand_made_is_warned_about() {
    run("overridden");
}

#[test]
fn an_app_under_test_starts() {
    run("testing");
}
