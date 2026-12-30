//! The corp-api webhook route in a test app. Deliveries are signed as the protocol says
//! (HMAC-SHA256 of `timestamp.event.delivery.type.` and the body, with a Bearer token)
//! and sent with `sec-fetch-site: cross-site`, as the bank's would be.

#![cfg(feature = "business")]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "helpers outside #[test] functions: clippy.toml allows them only inside"
)]

mod support;

use std::fmt::Write as _;
use std::future::ready;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use hmac::{Hmac, KeyInit as _, Mac as _};
use laravel::axum::body::Body;
use laravel::axum::http::Request;
use laravel::container::Container;
use laravel::event::Event;
use laravel::foundation::ApplicationBuilder;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use monobank::Secret;
use monobank::business::webhook::{Receiver, WebhookEvent};
use monobank_laravel::webhook::BUSINESS_PATH;
use monobank_laravel::{BusinessWebhook, BusinessWebhookTokens, MonobankServiceProvider};
use sha2::Sha256;
use support::{Capture, VARIABLES, boot_error, database};
use tower::ServiceExt as _;

laravel::db::migrations!(fn migrations = "tests/migrations");

const SIGNING_SECRET: &str = "synthetic signing secret";
const SIGNING_VARIABLE: &str = "MONOBANK_BUSINESS_WEBHOOK_SIGNING_SECRET";
const PREVIOUS_SIGNING_SECRET: &str = "synthetic previous signing secret";
const PREVIOUS_SIGNING_VARIABLE: &str = "MONOBANK_BUSINESS_WEBHOOK_PREVIOUS_SIGNING_SECRET";
const TOKEN: &str = "synthetic-token";
const EVENT_ID: &str = "8e2dfb3c-b479-4623-a239-b0cc1b850d41";
const DELIVERY_ID: &str = "c886ec90-a348-42ad-8340-f8fa25807ec9";
const BODY: &str = r#"{"version":1,"payment":{"id":"pay","time":1789043696,"amount":10.00,"currencyCode":"UAH","reverse":false,"status":"DONE"}}"#;

/// What the listener saw, one entry a run, and how many first runs fail.
#[derive(Default)]
struct Runs {
    seen: Mutex<Vec<&'static str>>,
    fail_first: usize,
}

impl Runs {
    fn new(fail_first: usize) -> Arc<Self> {
        Arc::new(Self {
            seen: Mutex::default(),
            fail_first,
        })
    }

    fn seen(&self) -> Vec<&'static str> {
        self.seen.lock().unwrap().clone()
    }

    fn run(&self, event: &WebhookEvent) -> laravel::Result<()> {
        let mut seen = self.seen.lock().unwrap();
        seen.push(match event {
            WebhookEvent::Payment(_) => "payment",
            WebhookEvent::Unparsed(_) => "unparsed",
            _ => "other",
        });
        if seen.len() <= self.fail_first {
            return Err(laravel::Error::msg("the listener failed on purpose"));
        }
        Ok(())
    }
}

/// An app with the provider and every `MONOBANK_*` variable unset.
fn bare() -> ApplicationBuilder {
    Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_envs(VARIABLES.map(|name| (name, "null")))
        .with_providers(|providers| {
            providers.add(MonobankServiceProvider);
        })
}

fn with_tokens(builder: ApplicationBuilder) -> ApplicationBuilder {
    builder.with_services(|app| {
        app.singleton(|_: Container| {
            ready(Ok(BusinessWebhookTokens::new(|| Some(Secret::from(TOKEN)))))
        });
    })
}

fn with_route(builder: ApplicationBuilder) -> ApplicationBuilder {
    builder.with_routing(|routing, _| {
        routing.routes(monobank_laravel::webhook::business_routes);
    })
}

fn with_listener(builder: ApplicationBuilder, runs: &Arc<Runs>) -> ApplicationBuilder {
    let runs = Arc::clone(runs);
    builder.with_events(move |events, _| {
        let runs = Arc::clone(&runs);
        events.listen(move |event: Event<BusinessWebhook>| ready(runs.run(&event.event)));
    })
}

/// Only the business route, whatever other features are on.
fn configured(runs: &Arc<Runs>) -> ApplicationBuilder {
    let builder = with_tokens(bare().with_env(SIGNING_VARIABLE, SIGNING_SECRET));
    with_listener(with_route(builder), runs)
}

fn signed(body: &str) -> Vec<(&'static str, String)> {
    signed_with(SIGNING_SECRET, body)
}

fn signed_with(secret: &str, body: &str) -> Vec<(&'static str, String)> {
    let time = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let kind = "payment.incoming";
    let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes()).unwrap();
    mac.update(format!("{time}.{EVENT_ID}.{DELIVERY_ID}.{kind}.").as_bytes());
    mac.update(body.as_bytes());
    let signature = mac
        .finalize()
        .into_bytes()
        .iter()
        .fold(String::new(), |mut hex, byte| {
            write!(hex, "{byte:02x}").unwrap();
            hex
        });
    vec![
        ("authorization", format!("Bearer {TOKEN}")),
        ("content-type", "application/json".into()),
        ("x-bank-event-id", EVENT_ID.into()),
        ("x-bank-delivery-id", DELIVERY_ID.into()),
        ("x-bank-event-type", kind.into()),
        ("x-bank-timestamp", time.to_string()),
        ("x-bank-signature-version", "1".into()),
        ("x-bank-signature", signature),
    ]
}

async fn post(app: &Application, headers: Vec<(&'static str, String)>, body: &str) -> TestResponse {
    let mut request = app
        .post(BUSINESS_PATH)
        .header("sec-fetch-site", "cross-site");
    for (name, value) in headers {
        request = request.header(name, value);
    }
    request.body(body.to_owned()).await
}

#[laravel::test]
async fn a_signed_payment_runs_the_listener_once() {
    let runs = Runs::new(0);
    let app = configured(&runs).create();

    post(&app, signed(BODY), BODY).await.assert_status(200);
    assert_eq!(runs.seen(), ["payment"]);

    post(&app, signed(BODY), BODY).await.assert_status(200);
    assert_eq!(runs.seen(), ["payment"]);
}

#[laravel::test]
async fn a_signed_body_the_sdk_cannot_read_reaches_the_listener() {
    let runs = Runs::new(0);
    let app = configured(&runs).create();

    let body = r#"{"version":2,"something":"else"}"#;
    post(&app, signed(body), body).await.assert_status(200);
    assert_eq!(runs.seen(), ["unparsed"]);
}

/// Sent as `application/json` all the same: Laravel must not answer it 400 before the
/// receiver, since the bank does not deliver that event again (#192).
#[laravel::test]
async fn a_signed_body_that_is_not_json_reaches_the_listener() {
    let runs = Runs::new(0);
    let app = configured(&runs).create();

    let body = "not json {";
    post(&app, signed(body), body).await.assert_status(200);
    assert_eq!(runs.seen(), ["unparsed"]);
}

/// Sends a signed delivery to the app's router with `body` as the request's stream.
async fn stream(app: Application, chunks: Vec<std::io::Result<&'static str>>) -> u16 {
    let mut request = Request::post(BUSINESS_PATH).header("sec-fetch-site", "cross-site");
    for (name, value) in signed(BODY) {
        request = request.header(name, value);
    }
    let body = Body::from_stream(futures_util::stream::iter(chunks));
    app.into_router()
        .oneshot(request.body(body).unwrap())
        .await
        .unwrap()
        .status()
        .as_u16()
}

/// The bank delivers again after a 408 and not after a 400, so a body that breaks off is
/// 408, as through `Receiver::into_router` (the decision of 2026-12-23, #177; #206).
#[laravel::test]
async fn a_body_that_breaks_off_is_408() {
    let runs = Runs::new(0);
    let app = configured(&runs).create();
    app.boot().await.unwrap();
    let broken = vec![
        Ok(&BODY[..20]),
        Err(std::io::Error::other("connection reset")),
    ];
    assert_eq!(stream(app, broken).await, 408);
    assert!(runs.seen().is_empty());

    // The control: the same request with its whole body, in two chunks, is taken.
    let app = configured(&runs).create();
    app.boot().await.unwrap();
    let whole = vec![Ok(&BODY[..20]), Ok(&BODY[20..])];
    assert_eq!(stream(app, whole).await, 200);
    assert_eq!(runs.seen(), ["payment"]);
}

/// `builder` with a receiver of the app's own that reports to `seen`.
fn with_reporting_receiver(
    builder: ApplicationBuilder,
    seen: &Arc<Mutex<Vec<(&'static str, u16)>>>,
) -> ApplicationBuilder {
    let seen = Arc::clone(seen);
    builder.with_services(move |app| {
        let seen = Arc::clone(&seen);
        app.singleton(move |_: Container| {
            let seen = Arc::clone(&seen);
            let receiver =
                Receiver::builder(Secret::from(SIGNING_SECRET), || Some(Secret::from(TOKEN)))
                    .on_rejected(move |error| {
                        seen.lock()
                            .unwrap()
                            .push((error.log_name(), error.status().as_u16()));
                    })
                    .build();
            ready(receiver.map_err(laravel::Error::from))
        });
    })
}

/// What the route refuses while it reads the body goes through the receiver: a body
/// that breaks off (408) and one that goes over the limit with no `Content-Length` to
/// refuse it by (413) reach its `on_rejected` hook (#334).
#[laravel::test]
async fn refusals_while_the_body_is_read_reach_the_hook() {
    let runs = Runs::new(0);
    let seen = Arc::new(Mutex::new(Vec::new()));

    let app = with_reporting_receiver(configured(&runs), &seen).create();
    app.boot().await.unwrap();
    let broken = vec![
        Ok(&BODY[..20]),
        Err(std::io::Error::other("connection reset")),
    ];
    assert_eq!(stream(app, broken).await, 408);

    let app = with_reporting_receiver(configured(&runs), &seen).create();
    app.boot().await.unwrap();
    let half: &'static str = Box::leak("x".repeat(600 * 1024).into_boxed_str());
    assert_eq!(stream(app, vec![Ok(half), Ok(half)]).await, 413);

    assert!(runs.seen().is_empty());
    assert_eq!(
        *seen.lock().unwrap(),
        [("IncompleteBody", 408), ("TooLarge", 413)]
    );
}

#[laravel::test]
async fn a_forged_or_unsigned_delivery_is_401() {
    let runs = Runs::new(0);
    let app = configured(&runs).create();

    // Signed for another body.
    post(&app, signed("{}"), BODY).await.assert_status(401);
    // Not the app's token.
    let mut wrong = signed(BODY);
    wrong[0].1 = "Bearer another-token".into();
    post(&app, wrong, BODY).await.assert_status(401);
    post(
        &app,
        vec![("content-type", "application/json".into())],
        BODY,
    )
    .await
    .assert_status(401);
    assert!(runs.seen().is_empty());
}

/// The token and the headers are checked before the body: a stranger's body is not read
/// at all, and the refusal has the JSON body the corp-api spec suggests.
#[laravel::test]
async fn a_strangers_body_is_not_read_and_the_refusal_is_json() {
    let runs = Runs::new(0);
    for (token, read) in [("another-token", false), (TOKEN, true)] {
        let app = configured(&runs).create();
        app.boot().await.unwrap();
        let polled = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let seen = Arc::clone(&polled);
        let body = Body::from_stream(futures_util::stream::once(async move {
            seen.store(true, std::sync::atomic::Ordering::SeqCst);
            Ok::<_, std::io::Error>("{}")
        }));
        let mut request = Request::post(BUSINESS_PATH).header("sec-fetch-site", "cross-site");
        for (name, value) in signed(BODY) {
            let value = if name == "authorization" {
                format!("Bearer {token}")
            } else {
                value
            };
            request = request.header(name, value);
        }
        let answer = app
            .into_router()
            .oneshot(request.body(body).unwrap())
            .await
            .unwrap();
        // Signed for another body, so a known token is refused too, after the read.
        assert_eq!(answer.status().as_u16(), 401);
        assert_eq!(answer.headers()["content-type"], "application/json");
        let text = laravel::axum::body::to_bytes(answer.into_body(), 1024)
            .await
            .unwrap();
        assert_eq!(&text[..], b"{\"error\":\"invalid signature\"}\n");
        assert_eq!(polled.load(std::sync::atomic::Ordering::SeqCst), read);
    }
    assert!(runs.seen().is_empty());
}

/// A failed listener is the bank's 500 to retry, in the same JSON, without its text.
#[laravel::test]
async fn a_failed_listener_is_500_in_json_and_the_repeat_runs() {
    let runs = Runs::new(1);
    let app = configured(&runs).create();

    post(&app, signed(BODY), BODY)
        .await
        .assert_status(500)
        .assert_json_path("error", "handler failed");
    post(&app, signed(BODY), BODY).await.assert_status(200);
    assert_eq!(runs.seen(), ["payment", "payment"]);
}

#[laravel::test]
async fn a_body_over_the_limit_is_413() {
    let runs = Runs::new(0);
    let app = configured(&runs).create();

    let padding = "x".repeat(monobank::webhook::DEFAULT_MAX_BODY_BYTES);
    let body = format!(r#"{{"padding":"{padding}"}}"#);
    post(&app, signed(&body), &body).await.assert_status(413);
    assert!(runs.seen().is_empty());
}

/// The app with its own tokens registration instead of [`with_tokens`].
fn configured_with(runs: &Arc<Runs>, tokens: fn() -> BusinessWebhookTokens) -> ApplicationBuilder {
    let builder = bare()
        .with_env(SIGNING_VARIABLE, SIGNING_SECRET)
        .with_services(move |app| {
            app.singleton(move |_: Container| ready(Ok(tokens())));
        });
    with_listener(with_route(builder), runs)
}

// #177 (the maintainer, 2026-12-23): a token store that fails or has no token is 503, so
// the bank delivers the event again once a token is known; an unknown token stays 401.
#[laravel::test]
async fn a_failing_or_empty_token_store_is_503() {
    let runs = Runs::new(0);
    let failing: fn() -> BusinessWebhookTokens = || {
        BusinessWebhookTokens::try_new(|| {
            Err::<Vec<Secret>, _>(std::io::Error::other("store down"))
        })
    };
    let empty: fn() -> BusinessWebhookTokens = || BusinessWebhookTokens::new(Vec::<Secret>::new);
    let none: fn() -> BusinessWebhookTokens =
        || BusinessWebhookTokens::try_new(|| Ok::<_, std::io::Error>(None::<Secret>));
    for tokens in [failing, empty, none] {
        let app = configured_with(&runs, tokens).create();
        post(&app, signed(BODY), BODY).await.assert_status(503);
    }
    assert!(runs.seen().is_empty());
    let app = configured_with(&runs, || {
        BusinessWebhookTokens::try_new(|| Ok::<_, std::io::Error>(Some(Secret::from(TOKEN))))
    })
    .create();
    post(&app, signed(BODY), BODY).await.assert_status(200);
    assert_eq!(runs.seen(), ["payment"]);
}

#[laravel::test]
async fn a_failed_listener_answers_500_and_the_redelivery_runs_it_again() {
    let runs = Runs::new(1);
    let app = configured(&runs).create();

    post(&app, signed(BODY), BODY).await.assert_status(500);
    post(&app, signed(BODY), BODY).await.assert_status(200);
    assert_eq!(runs.seen(), ["payment", "payment"]);
    post(&app, signed(BODY), BODY).await.assert_status(200);
    assert_eq!(runs.seen(), ["payment", "payment"]);
}

#[laravel::test]
async fn two_instances_on_one_cache_process_a_payment_once() {
    let url = database("business_shared");
    let runs = Runs::new(0);
    let instance = || {
        configured(&runs)
            .with_envs([("CACHE_STORE", "database"), ("DATABASE_URL", url.as_str())])
            .with_migrations(migrations())
            .create()
    };
    let first = instance();
    first.boot().await.unwrap();
    first.command("migrate").await.assert_successful();
    let second = instance();

    post(&first, signed(BODY), BODY).await.assert_status(200);
    post(&second, signed(BODY), BODY).await.assert_status(200);
    assert_eq!(runs.seen(), ["payment"]);
}

#[laravel::test]
async fn a_mounted_route_needs_the_signing_secret() {
    let runs = Runs::new(0);
    let app = with_listener(with_route(with_tokens(bare())), &runs);

    let error = boot_error(app).await;
    assert!(error.contains(SIGNING_VARIABLE), "{error}");
}

/// While the signing secret is replaced, the route takes a delivery signed with either.
#[laravel::test]
async fn either_signing_secret_is_accepted_and_a_third_is_refused() {
    for (secret, status, expected) in [
        (SIGNING_SECRET, 200, vec!["payment"]),
        (PREVIOUS_SIGNING_SECRET, 200, vec!["payment"]),
        ("synthetic third signing secret", 401, vec![]),
    ] {
        let runs = Runs::new(0);
        let app = configured(&runs)
            .with_env(PREVIOUS_SIGNING_VARIABLE, PREVIOUS_SIGNING_SECRET)
            .create();
        app.boot().await.unwrap();

        post(&app, signed_with(secret, BODY), BODY)
            .await
            .assert_status(status);
        assert_eq!(runs.seen(), expected, "{secret}");
    }
}

#[laravel::test]
async fn a_previous_signing_secret_without_the_current_one_stops_the_start() {
    let app = bare().with_env(PREVIOUS_SIGNING_VARIABLE, PREVIOUS_SIGNING_SECRET);
    let error = boot_error(app).await;
    assert!(error.contains(SIGNING_VARIABLE), "{error}");
    assert!(error.contains(PREVIOUS_SIGNING_VARIABLE), "{error}");
    assert!(!error.contains(PREVIOUS_SIGNING_SECRET), "{error}");
}

#[laravel::test]
async fn a_blank_signing_secret_stops_the_start() {
    let app = bare().with_env(SIGNING_VARIABLE, "  ");

    let error = boot_error(app).await;
    assert!(error.contains(SIGNING_VARIABLE), "{error}");
}

#[laravel::test]
async fn a_mounted_route_needs_the_tokens() {
    let runs = Runs::new(0);
    let builder = with_route(bare().with_env(SIGNING_VARIABLE, SIGNING_SECRET));
    let app = with_listener(builder, &runs);

    let error = boot_error(app).await;
    assert!(error.contains("BusinessWebhookTokens"), "{error}");
    assert!(!error.contains(SIGNING_SECRET), "{error}");
}

#[laravel::test]
async fn a_mounted_route_needs_a_listener() {
    let app = with_route(with_tokens(
        bare().with_env(SIGNING_VARIABLE, SIGNING_SECRET),
    ));

    let error = boot_error(app).await;
    assert!(error.contains("BusinessWebhook has no listener"), "{error}");
}

/// The app's own receiver serves the route, without the variable or the tokens.
#[laravel::test]
async fn an_app_may_register_its_own_receiver() {
    let runs = Runs::new(0);
    let builder = bare().with_services(|app| {
        app.singleton(|_: Container| {
            ready(
                Receiver::new(Secret::from(SIGNING_SECRET), || Some(Secret::from(TOKEN)))
                    .map_err(laravel::Error::from),
            )
        });
    });
    let app = with_listener(with_route(builder), &runs).create();
    app.boot().await.unwrap();

    post(&app, signed(BODY), BODY).await.assert_status(200);
    assert_eq!(runs.seen(), ["payment"]);
}

/// Without the route nothing is asked of the app.
#[laravel::test]
async fn without_the_route_the_app_starts() {
    let app = bare().create();
    app.boot().await.unwrap();
}

/// An app that mounts `monobank_laravel::webhooks`, with every other enabled API
/// configured, so only the corp-api part varies.
fn with_webhooks(builder: ApplicationBuilder) -> ApplicationBuilder {
    #[cfg(any(feature = "personal", feature = "acquiring"))]
    let path_secret = "path-secret_0123456789abcdefghijklmnop";
    // A list and not one `with_envs`: with `business` alone it is empty.
    let other: &[(&str, &str)] = &[
        #[cfg(feature = "personal")]
        ("MONOBANK_PERSONAL_WEBHOOK_PATH_SECRET", path_secret),
        #[cfg(feature = "acquiring")]
        ("MONOBANK_ACQUIRING_WEBHOOK_PATH_SECRET", path_secret),
        #[cfg(feature = "acquiring")]
        ("MONOBANK_ACQUIRING_TOKEN", "synthetic-merchant-token"),
        #[cfg(feature = "installment")]
        ("MONOBANK_INSTALLMENT_STORE_ID", "synthetic-store"),
        #[cfg(feature = "installment")]
        ("MONOBANK_INSTALLMENT_SECRET", "synthetic-store-secret"),
    ];
    other
        .iter()
        .fold(builder, |builder, (name, value)| {
            builder.with_env(*name, *value)
        })
        .with_routing(|routing, _| {
            routing.routes(monobank_laravel::webhooks);
        })
        .with_events(|events, _| {
            #[cfg(feature = "personal")]
            events.listen(async |_: Event<monobank_laravel::PersonalWebhook>| {});
            #[cfg(feature = "acquiring")]
            events.listen(async |_: Event<monobank_laravel::AcquiringWebhook>| {});
            #[cfg(feature = "installment")]
            events.listen(async |_: Event<monobank_laravel::InstallmentCallback>| {});
            let _ = events;
        })
}

#[laravel::test]
async fn webhooks_serves_a_configured_business_route() {
    let runs = Runs::new(0);
    let builder = with_tokens(bare().with_env(SIGNING_VARIABLE, SIGNING_SECRET));
    let app = with_listener(with_webhooks(builder), &runs).create();
    app.boot().await.unwrap();

    post(&app, signed(BODY), BODY).await.assert_status(200);
    assert_eq!(runs.seen(), ["payment"]);
}

/// Neither the variable nor the tokens: the app does not use corp-api webhooks.
#[laravel::test]
async fn webhooks_leaves_an_unconfigured_business_route_off() {
    let capture = Capture::default();
    let _guard = tracing::subscriber::set_default(capture.clone());

    let app = with_webhooks(bare()).create();
    app.boot().await.unwrap();

    post(&app, signed(BODY), BODY).await.assert_status(404);
    let lines = capture.lines.lock().unwrap().clone();
    let notes: Vec<_> = lines
        .iter()
        .filter(|line| line.contains(SIGNING_VARIABLE))
        .collect();
    assert_eq!(notes.len(), 1, "{lines:?}");
    assert!(notes[0].starts_with("INFO:"), "{notes:?}");
}

#[laravel::test]
async fn webhooks_stops_the_start_with_a_secret_and_no_tokens() {
    let builder = bare().with_env(SIGNING_VARIABLE, SIGNING_SECRET);

    let error = boot_error(with_webhooks(builder)).await;
    assert!(error.contains("BusinessWebhookTokens"), "{error}");
    assert!(!error.contains(SIGNING_SECRET), "{error}");
}

#[laravel::test]
async fn webhooks_stops_the_start_with_tokens_and_no_secret() {
    let error = boot_error(with_webhooks(with_tokens(bare()))).await;
    assert!(error.contains(SIGNING_VARIABLE), "{error}");
}

/// Tokens that are registered but cannot be built are not "no tokens".
#[laravel::test]
async fn webhooks_does_not_hide_tokens_that_fail_to_build() {
    let builder = bare().with_services(|app| {
        app.singleton(|_: Container| {
            ready(Err::<BusinessWebhookTokens, _>(laravel::Error::msg(
                "the token store is down",
            )))
        });
    });

    let error = boot_error(with_webhooks(builder)).await;
    assert!(error.contains(SIGNING_VARIABLE), "{error}");
}

#[laravel::test]
async fn webhooks_needs_a_listener_for_a_configured_business_route() {
    let builder = with_tokens(bare().with_env(SIGNING_VARIABLE, SIGNING_SECRET));

    let error = boot_error(with_webhooks(builder)).await;
    assert!(error.contains("BusinessWebhook has no listener"), "{error}");
}

/// The app's own receiver is a configuration too.
#[laravel::test]
async fn webhooks_serves_the_apps_own_business_receiver() {
    let runs = Runs::new(0);
    let builder = bare().with_services(|app| {
        app.singleton(|_: Container| {
            ready(
                Receiver::new(Secret::from(SIGNING_SECRET), || Some(Secret::from(TOKEN)))
                    .map_err(laravel::Error::from),
            )
        });
    });
    let app = with_listener(with_webhooks(builder), &runs).create();
    app.boot().await.unwrap();

    post(&app, signed(BODY), BODY).await.assert_status(200);
    assert_eq!(runs.seen(), ["payment"]);
}

/// The provider registers a placeholder for the tokens; the app's own registration
/// comes later and takes its place.
#[laravel::test]
async fn the_apps_tokens_replace_the_providers_placeholder() {
    let runs = Runs::new(0);
    let builder = bare()
        .with_env(SIGNING_VARIABLE, SIGNING_SECRET)
        .with_services(|app| {
            app.instance(BusinessWebhookTokens::new(|| Some(Secret::from(TOKEN))));
        });
    let app = with_listener(with_webhooks(builder), &runs).create();
    app.boot().await.unwrap();

    post(&app, signed(BODY), BODY).await.assert_status(200);
    assert_eq!(runs.seen(), ["payment"]);
}

#[laravel::test]
async fn tokens_that_fail_to_build_are_reported_as_registered() {
    let builder = bare()
        .with_env(SIGNING_VARIABLE, SIGNING_SECRET)
        .with_services(|app| {
            app.singleton(|_: Container| {
                ready(Err::<BusinessWebhookTokens, _>(laravel::Error::msg(
                    "the token store is down",
                )))
            });
        });

    let error = boot_error(with_webhooks(builder)).await;
    assert!(
        error.contains("BusinessWebhookTokens is registered but could not be built"),
        "{error}"
    );
    assert!(error.contains("the token store is down"), "{error}");
    assert!(!error.contains("has to register"), "{error}");
}

/// A receiver the app registered and that fails is not an app without webhooks.
#[laravel::test]
async fn an_own_receiver_that_fails_stops_the_start() {
    let builder = bare().with_services(|app| {
        app.singleton(|_: Container| {
            ready(Err::<Receiver, _>(laravel::Error::msg("no secret store")))
        });
    });

    let error = boot_error(with_webhooks(builder)).await;
    assert!(error.contains("no secret store"), "{error}");
}

/// The route is on: a failure after the start is a 5xx, which the bank retries, and
/// never a final 404.
#[laravel::test]
async fn a_receiver_that_fails_after_the_start_answers_500() {
    let runs = Runs::new(0);
    let builds = Arc::new(AtomicUsize::new(0));
    let builder = bare().with_services(move |app| {
        let builds = Arc::clone(&builds);
        app.bind(move |_: Container| {
            let first = builds.fetch_add(1, Ordering::SeqCst) == 0;
            ready(if first {
                Receiver::new(Secret::from(SIGNING_SECRET), || Some(Secret::from(TOKEN)))
                    .map_err(laravel::Error::from)
            } else {
                Err(laravel::Error::msg("the secret store is down"))
            })
        });
    });
    let app = with_listener(with_webhooks(builder), &runs).create();
    app.boot().await.unwrap();

    post(&app, signed(BODY), BODY).await.assert_status(500);
    assert!(runs.seen().is_empty());
}
