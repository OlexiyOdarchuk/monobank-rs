//! `monobank:webhook` in a test app, against a fake bank: what it sends, and that it
//! sends nothing when something is missing. The URL it builds holds the path secret, so
//! every test also looks for the secret in the output.

#![cfg(feature = "personal")]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "helpers outside #[test] functions: clippy.toml allows them only inside"
)]

use laravel::event::Event;
use laravel::foundation::ApplicationBuilder;
use laravel::testing::prelude::*;
use monobank::RetryPolicy;
use monobank_laravel::{MonobankServiceProvider, PersonalWebhook};
use wiremock::matchers::{body_json, header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const SECRET: &str = "personal-path-secret_0123456789abcdef";
const TOKEN: &str = "test-token-value";
const URL_WITH_SECRET: &str =
    "https://shop.example.com/webhooks/monobank/personal/personal-path-secret_0123456789abcdef";

/// The app with its personal client pointed at `bank`, the personal route mounted and a
/// listener for its event (the boot checks ask for both), and `APP_URL` set.
fn base(bank: &MockServer) -> ApplicationBuilder {
    let uri = bank.uri();
    Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_envs([
            ("MONOBANK_PERSONAL_TOKEN", TOKEN),
            ("MONOBANK_PERSONAL_WEBHOOK_PATH_SECRET", SECRET),
            ("APP_URL", "https://shop.example.com"),
        ])
        .with_providers(|providers| {
            providers.add(MonobankServiceProvider);
        })
        .with_services(move |app| {
            app.singleton(move |_| {
                let client = monobank::personal::Client::builder(TOKEN)
                    .base_url(uri.clone())
                    .retry(RetryPolicy::none())
                    .build();
                std::future::ready(client.map_err(laravel::Error::from))
            });
        })
        .with_events(|events, _| {
            events.listen(async |_: Event<PersonalWebhook>| {});
        })
}

fn mounted(app: ApplicationBuilder) -> ApplicationBuilder {
    app.with_routing(|routing, _| {
        routing.routes(monobank_laravel::webhook::personal_routes);
    })
}

/// A bank that accepts `POST /personal/webhook` with `url`, if it is the expected one.
async fn accepting(url: &str) -> MockServer {
    let bank = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/personal/webhook"))
        .and(header("X-Token", TOKEN))
        .and(body_json(serde_json::json!({ "webHookUrl": url })))
        .respond_with(ResponseTemplate::new(200).set_body_string("{}"))
        .expect(1)
        .mount(&bank)
        .await;
    bank
}

async fn requests(bank: &MockServer) -> usize {
    bank.received_requests().await.unwrap().len()
}

#[laravel::test]
async fn without_a_url_it_sets_app_url_and_the_route_with_its_secret() {
    let bank = accepting(URL_WITH_SECRET).await;
    let app = mounted(base(&bank)).create();
    app.boot().await.unwrap();

    app.command("monobank:webhook")
        .await
        .assert_successful()
        .assert_error_output_contains("The personal webhook is set for https://shop.example.com.")
        .assert_error_output_missing(SECRET)
        .assert_output_missing(SECRET)
        .assert_error_output_missing("/webhooks");

    assert_eq!(requests(&bank).await, 1);
}

#[laravel::test]
async fn a_url_argument_is_sent_as_given() {
    let given = "https://hook.example.org/mono/with-its-own-path-segment";
    let bank = accepting(given).await;
    // The route is not mounted: with a URL it is not needed.
    let app = base(&bank).create();
    app.boot().await.unwrap();

    app.command_args(["monobank:webhook", given])
        .await
        .assert_successful()
        .assert_error_output_contains("https://hook.example.org.")
        .assert_error_output_missing("with-its-own-path-segment");
    assert_eq!(requests(&bank).await, 1);
}

/// A handler the app mounts at a path of its own is at the address the app chose.
#[laravel::test]
async fn a_handler_at_the_apps_own_path_gives_that_path() {
    let bank = accepting("https://shop.example.com/pay/mono-hook").await;
    let app = base(&bank)
        .with_routing(|routing, _| {
            routing.routes(|route| {
                route
                    .post("/pay/mono-hook", monobank_laravel::webhook::personal)
                    .middleware(monobank_laravel::webhook::body_limit());
            });
        })
        .create();
    app.boot().await.unwrap();

    app.command("monobank:webhook")
        .await
        .assert_successful()
        .assert_error_output_missing("mono-hook");
    assert_eq!(requests(&bank).await, 1);
}

#[laravel::test]
async fn without_a_url_and_without_the_route_it_fails_and_sends_nothing() {
    let bank = MockServer::start().await;
    let app = base(&bank).create();
    app.boot().await.unwrap();

    app.command("monobank:webhook")
        .await
        .assert_exit_code(1)
        .assert_error_output_contains("the personal webhook route is not mounted")
        .assert_error_output_contains("personal_routes");
    assert_eq!(requests(&bank).await, 0);
}

#[laravel::test]
async fn without_a_personal_client_it_names_the_token_and_sends_nothing() {
    let bank = MockServer::start().await;
    let app = Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_envs([
            ("MONOBANK_PERSONAL_TOKEN", "null"),
            ("APP_URL", "https://shop.example.com"),
        ])
        .with_providers(|providers| {
            providers.add(MonobankServiceProvider);
        })
        .create();
    app.boot().await.unwrap();

    app.command_args(["monobank:webhook", "https://hook.example.org/x"])
        .await
        .assert_exit_code(1)
        .assert_error_output_contains("MONOBANK_PERSONAL_TOKEN")
        .assert_error_output_contains("nothing was sent");
    assert_eq!(requests(&bank).await, 0);
}

#[laravel::test]
async fn a_refusal_of_the_bank_is_shown_without_the_secret() {
    let bank = MockServer::start().await;
    // The bank repeats the URL, as an API may.
    Mock::given(method("POST"))
        .and(path("/personal/webhook"))
        .respond_with(ResponseTemplate::new(400).set_body_json(serde_json::json!({
            "errorDescription": format!("the URL {URL_WITH_SECRET} did not answer GET with 200"),
        })))
        .expect(1)
        .mount(&bank)
        .await;
    let app = mounted(base(&bank)).create();
    app.boot().await.unwrap();

    app.command("monobank:webhook")
        .await
        .assert_exit_code(1)
        .assert_error_output_contains("monobank did not set the webhook")
        .assert_error_output_contains("did not answer GET with 200")
        .assert_error_output_missing(SECRET)
        .assert_output_missing(SECRET);
}

#[laravel::test]
async fn a_url_the_sdk_refuses_is_reported_and_sends_nothing() {
    let bank = MockServer::start().await;
    let app = base(&bank).create();
    app.boot().await.unwrap();

    app.command_args(["monobank:webhook", "http://shop.example.com/not-https"])
        .await
        .assert_exit_code(1)
        .assert_error_output_contains("monobank did not set the webhook")
        .assert_error_output_missing("not-https");
    assert_eq!(requests(&bank).await, 0);
}

#[laravel::test]
async fn an_empty_url_is_refused() {
    let bank = MockServer::start().await;
    let app = base(&bank).create();
    app.boot().await.unwrap();

    app.command_args(["monobank:webhook", " "])
        .await
        .assert_exit_code(1)
        .assert_error_output_contains("the URL is empty");
    assert_eq!(requests(&bank).await, 0);
}
