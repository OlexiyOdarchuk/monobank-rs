//! The provider in a test app: which clients it registers, its startup checks and the
//! status of a bank error. No test calls the bank.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "helpers outside #[test] functions: clippy.toml allows them only inside"
)]

use laravel::foundation::ApplicationBuilder;
use laravel::testing::prelude::*;
use monobank_laravel::{MonobankConfig, MonobankServiceProvider};

const VARIABLES: [&str; 8] = [
    "MONOBANK_PERSONAL_TOKEN",
    "MONOBANK_ACQUIRING_TOKEN",
    "MONOBANK_ACQUIRING_TEST_TOKEN",
    "MONOBANK_BUSINESS_TOKEN",
    "MONOBANK_INSTALLMENT_STORE_ID",
    "MONOBANK_INSTALLMENT_SECRET",
    "MONOBANK_PERSONAL_WEBHOOK_PATH_SECRET",
    "MONOBANK_ACQUIRING_WEBHOOK_PATH_SECRET",
];

/// A test app with the provider. Every `MONOBANK_*` variable starts unset (`null` reads
/// as no value), so a developer's own environment does not change the results.
fn configure() -> ApplicationBuilder {
    Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_envs(VARIABLES.map(|name| (name, "null")))
        .with_providers(|providers| {
            providers.add(MonobankServiceProvider);
        })
}

fn create() -> Application {
    configure().create()
}

#[cfg(any(feature = "acquiring", feature = "installment"))]
async fn boot_error(app: ApplicationBuilder) -> String {
    format!(
        "{:#}",
        app.create().boot().await.expect_err("booting should fail")
    )
}

#[laravel::test(app = create)]
async fn nothing_set_boots_with_no_clients(app: Application) {
    app.boot().await.unwrap();
    let config = app.config().get::<MonobankConfig>().unwrap();
    assert!(config.personal_token.is_none());
    #[cfg(feature = "personal")]
    assert!(
        laravel::resolve::<monobank::personal::Client>()
            .await
            .is_err()
    );
}

#[cfg(feature = "personal")]
#[laravel::test]
async fn the_personal_token_gives_the_personal_client() {
    let app = configure()
        .with_env("MONOBANK_PERSONAL_TOKEN", "personal-token")
        .create();
    let client = app.resolve::<monobank::personal::Client>().await;
    assert!(!format!("{:?}", *client).contains("personal-token"));
}

#[cfg(all(feature = "personal", feature = "acquiring"))]
#[laravel::test]
async fn the_personal_token_never_makes_an_acquiring_client() {
    let app = configure()
        .with_env("MONOBANK_PERSONAL_TOKEN", "personal-token")
        .create();
    app.scope(async || {
        assert!(
            laravel::resolve::<monobank::personal::Client>()
                .await
                .is_ok()
        );
        assert!(
            laravel::resolve::<monobank::acquiring::Client>()
                .await
                .is_err()
        );
    })
    .await;
}

#[cfg(all(feature = "acquiring", feature = "business", feature = "installment"))]
#[laravel::test]
async fn each_api_gets_its_client_from_its_own_variables() {
    let app = configure()
        .with_envs([
            ("MONOBANK_ACQUIRING_TOKEN", "acquiring-token"),
            ("MONOBANK_BUSINESS_TOKEN", "business-token"),
            ("MONOBANK_INSTALLMENT_STORE_ID", "store"),
            ("MONOBANK_INSTALLMENT_SECRET", "installment-secret"),
        ])
        .create();
    app.resolve::<monobank::acquiring::Client>().await;
    app.resolve::<monobank::business::Client>().await;
    let installment = app.resolve::<monobank::installment::Client>().await;
    assert_eq!(installment.store_id(), "store");
}

#[cfg(feature = "acquiring")]
#[laravel::test]
async fn the_acquiring_token_gives_a_production_client() {
    let app = configure()
        .with_env("MONOBANK_ACQUIRING_TOKEN", "merchant-token")
        .create();
    app.boot().await.unwrap();
    let client = app.resolve::<monobank::acquiring::Client>().await;
    assert_eq!(client.mode(), monobank::acquiring::Mode::Production);
    assert!(!format!("{:?}", *client).contains("merchant-token"));
}

#[cfg(feature = "acquiring")]
#[laravel::test]
async fn the_acquiring_test_token_gives_a_test_client() {
    let app = configure()
        .with_env("MONOBANK_ACQUIRING_TEST_TOKEN", "test-token")
        .create();
    app.boot().await.unwrap();
    let client = app.resolve::<monobank::acquiring::Client>().await;
    assert_eq!(client.mode(), monobank::acquiring::Mode::Test);
    let shown = format!("{:?}", *client);
    assert!(shown.contains("Test"), "{shown}");
    assert!(!shown.contains("test-token"), "{shown}");
}

/// The client the container hands out is the guarded one: a call that is known to go
/// wrong on a test token is refused before anything is sent (this client has the bank's
/// real address, so a request that was sent would not be a test).
#[cfg(feature = "acquiring")]
#[laravel::test]
async fn the_test_client_refuses_what_a_test_token_cannot_do() {
    let app = configure()
        .with_env("MONOBANK_ACQUIRING_TEST_TOKEN", "test-token")
        .create();
    let client = app.resolve::<monobank::acquiring::Client>().await;
    let error = client.split_receivers().await.unwrap_err();
    assert!(
        matches!(error, monobank::Error::InvalidRequest(_)),
        "{error}"
    );
    let shown = error.to_string();
    assert!(shown.contains("refused on a test token"), "{shown}");
    assert!(!shown.contains("test-token"), "{shown}");
}

/// A test token is the personal token, so the same value in both is what it is.
#[cfg(all(feature = "personal", feature = "acquiring"))]
#[laravel::test]
async fn a_test_token_equal_to_the_personal_token_is_allowed() {
    let app = configure()
        .with_envs([
            ("MONOBANK_PERSONAL_TOKEN", "the-same-token"),
            ("MONOBANK_ACQUIRING_TEST_TOKEN", "the-same-token"),
        ])
        .create();
    app.boot().await.unwrap();
    app.scope(async || {
        assert!(
            laravel::resolve::<monobank::personal::Client>()
                .await
                .is_ok()
        );
        let client = laravel::resolve::<monobank::acquiring::Client>()
            .await
            .unwrap();
        assert_eq!(client.mode(), monobank::acquiring::Mode::Test);
    })
    .await;
}

/// The personal token is never read for acquiring, test or not.
#[cfg(all(feature = "personal", feature = "acquiring"))]
#[laravel::test]
async fn the_personal_token_never_makes_a_test_client() {
    let app = configure()
        .with_env("MONOBANK_PERSONAL_TOKEN", "personal-token")
        .create();
    app.boot().await.unwrap();
    app.scope(async || {
        assert!(
            laravel::resolve::<monobank::acquiring::Client>()
                .await
                .is_err()
        );
    })
    .await;
}

#[cfg(feature = "acquiring")]
#[laravel::test]
async fn both_acquiring_tokens_stop_the_start() {
    let error = boot_error(configure().with_envs([
        ("MONOBANK_ACQUIRING_TOKEN", "merchant-token-value"),
        ("MONOBANK_ACQUIRING_TEST_TOKEN", "test-token-value"),
    ]))
    .await;
    assert!(
        error.contains("MONOBANK_ACQUIRING_TOKEN and MONOBANK_ACQUIRING_TEST_TOKEN are both set"),
        "{error}"
    );
    assert!(error.contains("set one of them"), "{error}");
    assert!(!error.contains("-token-value"), "{error}");
}

#[cfg(feature = "acquiring")]
#[laravel::test]
async fn a_blank_test_token_stops_the_start() {
    let error = boot_error(configure().with_env("MONOBANK_ACQUIRING_TEST_TOKEN", "   ")).await;
    assert!(
        error.contains("MONOBANK_ACQUIRING_TEST_TOKEN is set but blank"),
        "{error}"
    );
}

#[cfg(feature = "installment")]
#[laravel::test]
async fn half_of_the_installment_pair_stops_the_start() {
    let error = boot_error(configure().with_env("MONOBANK_INSTALLMENT_STORE_ID", "store")).await;
    assert!(
        error.contains("MONOBANK_INSTALLMENT_SECRET is not set"),
        "{error}"
    );

    let error =
        boot_error(configure().with_env("MONOBANK_INSTALLMENT_SECRET", "secret-value")).await;
    assert!(
        error.contains("MONOBANK_INSTALLMENT_STORE_ID is not set"),
        "{error}"
    );
    assert!(!error.contains("secret-value"), "{error}");
}

#[cfg(feature = "acquiring")]
#[laravel::test]
async fn a_blank_token_stops_the_start() {
    let error = boot_error(configure().with_env("MONOBANK_ACQUIRING_TOKEN", "   ")).await;
    assert!(
        error.contains("MONOBANK_ACQUIRING_TOKEN is set but blank"),
        "{error}"
    );
}

#[cfg(feature = "acquiring")]
#[laravel::test]
async fn the_personal_token_in_the_acquiring_slot_stops_the_start() {
    let error = boot_error(configure().with_envs([
        ("MONOBANK_PERSONAL_TOKEN", "the-same-token"),
        ("MONOBANK_ACQUIRING_TOKEN", "the-same-token"),
    ]))
    .await;
    assert!(
        error.contains("MONOBANK_ACQUIRING_TOKEN equals MONOBANK_PERSONAL_TOKEN"),
        "{error}"
    );
    assert!(!error.contains("the-same-token"), "{error}");
}

/// Checked when set, whether or not the route is mounted, as a blank token is.
#[cfg(feature = "acquiring")]
#[laravel::test]
async fn a_wrong_path_secret_stops_the_start_without_the_route() {
    let error = boot_error(configure().with_env(
        "MONOBANK_ACQUIRING_WEBHOOK_PATH_SECRET",
        "too-short-path-secret",
    ))
    .await;
    assert!(
        error.contains("MONOBANK_ACQUIRING_WEBHOOK_PATH_SECRET must be at least 32"),
        "{error}"
    );
    assert!(!error.contains("too-short-path-secret"), "{error}");
}

#[cfg(feature = "personal")]
#[laravel::test]
async fn the_app_replaces_a_client() {
    let app = configure()
        .with_env("MONOBANK_PERSONAL_TOKEN", "from-env")
        .with_services(|app| {
            app.singleton(|_| async {
                Ok(monobank::personal::Client::builder("replaced")
                    .base_url("http://127.0.0.1:9")
                    .build()?)
            });
        })
        .create();
    let client = app.resolve::<monobank::personal::Client>().await;
    assert!(format!("{:?}", *client).contains("127.0.0.1:9"));
}

#[cfg(feature = "personal")]
#[laravel::test]
async fn the_app_changes_the_section_in_with_config() {
    let app = configure()
        .with_config(|config, _| {
            config.section_mut::<MonobankConfig>().personal_token =
                Some(monobank::Secret::from("from-config"));
        })
        .create();
    app.resolve::<monobank::personal::Client>().await;
}

/// A request the SDK refuses before sending anything: an empty token.
#[cfg(feature = "personal")]
async fn bank_call() -> laravel::Result<String> {
    monobank::personal::Client::new("").client_info().await?;
    Ok("unreachable".into())
}

#[cfg(feature = "personal")]
fn with_bank_route(app: ApplicationBuilder) -> ApplicationBuilder {
    app.with_routing(|routing, _| {
        routing.routes(|route| {
            route.get("/bank", bank_call);
        });
    })
}

#[cfg(feature = "personal")]
#[laravel::test]
async fn a_bank_error_answers_502() {
    let response = with_bank_route(configure()).create().get("/bank").await;
    response.assert_status(monobank_laravel::BANK_ERROR_STATUS);
    response.assert_error::<monobank::Error>();
}

#[cfg(feature = "personal")]
#[laravel::test]
async fn the_app_sets_its_own_status_for_bank_errors() {
    let app = with_bank_route(configure())
        .with_errors(|errors, _| {
            errors.status::<monobank::Error>(503);
        })
        .create();
    app.get("/bank").await.assert_status(503);
}
