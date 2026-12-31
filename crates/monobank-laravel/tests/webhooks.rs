//! The webhook routes in a test app, against a fake bank that serves the keys. Every
//! delivery is sent with `sec-fetch-site: cross-site`, as the bank's would be: Laravel's
//! test requests say `same-origin` by default, which the CSRF check lets through, so a
//! test without it could not tell a group-less route from a `web` one.

#![cfg(all(feature = "personal", feature = "acquiring", feature = "installment"))]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "helpers outside #[test] functions: clippy.toml allows them only inside"
)]

mod support;

use std::future::ready;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use laravel::container::Container;
use laravel::event::Event;
use laravel::foundation::ApplicationBuilder;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use monobank::RetryPolicy;
use monobank_laravel::webhook::{ACQUIRING_PATH_PREFIX, INSTALLMENT_PATH, PERSONAL_PATH_PREFIX};
use monobank_laravel::{
    AcquiringWebhook, InstallmentCallback, MonobankServiceProvider, PersonalWebhook,
};
use support::VARIABLES;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

laravel::db::migrations!(fn migrations = "tests/migrations");

/// The path secrets of the test app, and the addresses they give.
const PERSONAL_SECRET: &str = "personal-path-secret_0123456789abcdef";
const ACQUIRING_SECRET: &str = "acquiring-path-secret_0123456789abcdef";
/// Valid in form, but not the app's.
const OTHER_SECRET: &str = "another-path-secret_0123456789abcdefgh";

fn personal_path() -> String {
    monobank_laravel::webhook::personal_path(&monobank::Secret::from(PERSONAL_SECRET))
        .expose_secret()
        .to_owned()
}

fn acquiring_path() -> String {
    monobank_laravel::webhook::acquiring_path(&monobank::Secret::from(ACQUIRING_SECRET))
        .expose_secret()
        .to_owned()
}

/// The spec's example of a personal `StatementItem` event.
const PERSONAL_BODY: &str = r#"{"type":"StatementItem","data":{"account":"kKGVoZuHWzqVoZuH","statementItem":{"id":"ZuHWzqkKGVo=","time":1554466347,"description":"Покупка щастя","mcc":7997,"originalMcc":7997,"hold":false,"amount":-95000,"operationAmount":-95000,"currencyCode":980,"commissionRate":0,"cashbackAmount":19000,"balance":10050000,"comment":"За каву","receiptId":"XXXX-XXXX-XXXX-XXXX"}}}"#;
const PERSONAL_KEY_ID: &str = "2626ff34473bb66260b930af946fa9641a06bcd4";

const ACQUIRING_BODY: &str = r#"{"invoiceId":"p2_9ZgpZVsl3","status":"success","amount":4200,"ccy":980,"modifiedDate":"2026-12-16T10:01:00Z"}"#;

/// The sandbox store of Покупка частинами and go-monobank-sdk's signature of the body
/// with its secret (the vector of `monobank-installment`'s own tests).
const STORE_ID: &str = "test_store_with_confirm";
const STORE_SECRET: &str = "secret_98765432--123-123";
const INSTALLMENT_BODY: &str = r#"{"order_id":"fa4a8249-336e-4e6d-9b85-79bc8be62377","state":"IN_PROCESS","order_sub_state":"WAITING_FOR_STORE_CONFIRM"}"#;
const INSTALLMENT_SIGNATURE: &str = "CE1ALTdJn2dCaK6XWvxgcsOwVx8l5eB9n9gwnpwV4Bs=";

fn personal_key() -> k256::ecdsa::SigningKey {
    k256::ecdsa::SigningKey::from_slice(&(1..=32).collect::<Vec<u8>>()).unwrap()
}

fn acquiring_key() -> p256::ecdsa::SigningKey {
    p256::ecdsa::SigningKey::from_slice(&(1..=32).collect::<Vec<u8>>()).unwrap()
}

/// `X-Sign` of the personal webhook: base64 of a raw `r||s` signature.
fn personal_sign(key: &k256::ecdsa::SigningKey, body: &str) -> String {
    use k256::ecdsa::signature::Signer as _;
    let signature: k256::ecdsa::Signature = key.sign(body.as_bytes());
    STANDARD.encode(signature.to_bytes())
}

/// `X-Sign` of the acquiring webhook: base64 of a DER signature.
fn acquiring_sign(key: &p256::ecdsa::SigningKey, body: &str) -> String {
    use p256::ecdsa::signature::Signer as _;
    let signature: p256::ecdsa::Signature = key.sign(body.as_bytes());
    STANDARD.encode(signature.to_der().as_bytes())
}

/// A fake bank: `/bank/sync` with the personal key and `/api/merchant/pubkey` with the
/// acquiring one.
async fn bank() -> MockServer {
    use p256::pkcs8::{EncodePublicKey as _, LineEnding};

    let server = MockServer::start().await;
    let point = personal_key().verifying_key().to_sec1_point(false);
    Mock::given(method("GET"))
        .and(path("/bank/sync"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "serverKeyId": PERSONAL_KEY_ID,
            "serverPubKey": STANDARD.encode(point.as_bytes()),
            "serverTimeMsec": 1_755_509_467_397_i64,
        })))
        // Through the app's `PublicClient` (its base URL is this server), and at most
        // once: the receiver keeps the key. Tests without a personal delivery fetch none.
        .expect(..=1)
        .mount(&server)
        .await;
    let pem = acquiring_key()
        .verifying_key()
        .to_public_key_pem(LineEnding::LF)
        .unwrap();
    Mock::given(method("GET"))
        .and(path("/api/merchant/pubkey"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(serde_json::json!({ "key": STANDARD.encode(pem) })),
        )
        .mount(&server)
        .await;
    server
}

/// How often the listeners ran, and how many first runs fail.
#[derive(Default)]
struct Runs {
    count: AtomicUsize,
    fail_first: usize,
}

impl Runs {
    fn failing_first(fail_first: usize) -> Arc<Self> {
        Arc::new(Self {
            count: AtomicUsize::new(0),
            fail_first,
        })
    }

    fn count(&self) -> usize {
        self.count.load(Ordering::SeqCst)
    }

    fn run(&self) -> laravel::Result<()> {
        let run = self.count.fetch_add(1, Ordering::SeqCst) + 1;
        if run <= self.fail_first {
            return Err(laravel::Error::msg("the listener failed on purpose"));
        }
        Ok(())
    }
}

/// The base app: the provider, every `MONOBANK_*` unset but the acquiring token, the
/// installment sandbox store and the path secrets, and the receivers' keys from `bank`.
fn base(bank: &MockServer) -> ApplicationBuilder {
    base_with(bank, true)
}

/// `base`, with or without the app's own acquiring client (the one that gets the key
/// from `bank`).
fn base_with(bank: &MockServer, own_acquiring_client: bool) -> ApplicationBuilder {
    let uri = bank.uri();
    Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_envs(VARIABLES.map(|name| (name, "null")))
        .with_envs([
            ("MONOBANK_ACQUIRING_TOKEN", "acquiring-token"),
            ("MONOBANK_INSTALLMENT_STORE_ID", STORE_ID),
            ("MONOBANK_INSTALLMENT_SECRET", STORE_SECRET),
            ("MONOBANK_PERSONAL_WEBHOOK_PATH_SECRET", PERSONAL_SECRET),
            ("MONOBANK_ACQUIRING_WEBHOOK_PATH_SECRET", ACQUIRING_SECRET),
        ])
        .with_providers(|providers| {
            providers.add(MonobankServiceProvider);
        })
        .with_envs(
            cfg!(feature = "business")
                .then_some(("MONOBANK_BUSINESS_WEBHOOK_SIGNING_SECRET", "signing secret")),
        )
        .with_services(move |app| {
            #[cfg(feature = "business")]
            app.singleton(|_: Container| {
                ready(Ok(monobank_laravel::BusinessWebhookTokens::new(
                    Vec::<monobank::Secret>::new,
                )))
            });
            // The provider's personal receiver fetches the bank's key with this client.
            let personal = uri.clone();
            app.singleton(move |_: Container| {
                ready(
                    monobank::personal::PublicClient::builder()
                        .base_url(personal.clone())
                        .retry(RetryPolicy::none())
                        .build()
                        .map_err(laravel::Error::from),
                )
            });
            if !own_acquiring_client {
                return;
            }
            // The provider's acquiring receiver is built from this client.
            let acquiring = uri;
            app.singleton(move |_: Container| {
                ready(
                    monobank::acquiring::Client::builder("acquiring-token")
                        .base_url(acquiring.clone())
                        .retry(RetryPolicy::none())
                        .build()
                        .map_err(laravel::Error::from),
                )
            });
        })
}

/// The app with the webhook routes and a counting listener on every event.
fn app(bank: &MockServer, runs: &Arc<Runs>) -> Application {
    let runs = Arc::clone(runs);
    base(bank)
        .with_routing(|routing, _| {
            routing.routes(monobank_laravel::webhooks);
        })
        .with_events(move |events, _| {
            #[cfg(feature = "business")]
            events.listen(async |_: Event<monobank_laravel::BusinessWebhook>| {});
            let personal = Arc::clone(&runs);
            events.listen(move |event: Event<PersonalWebhook>| {
                assert_eq!(event.event.event_type(), "StatementItem");
                ready(personal.run())
            });
            let acquiring = Arc::clone(&runs);
            events.listen(move |event: Event<AcquiringWebhook>| {
                match &event.event {
                    monobank::acquiring::webhook::WebhookEvent::Unparsed(unparsed) => {
                        assert_eq!(unparsed.body(), NOT_JSON.as_bytes());
                    }
                    event => {
                        let invoice = event.as_invoice().unwrap();
                        assert_eq!(invoice.invoice_id.as_str(), "p2_9ZgpZVsl3");
                    }
                }
                ready(acquiring.run())
            });
            let installment = Arc::clone(&runs);
            events.listen(move |event: Event<InstallmentCallback>| {
                assert!(event.state.is_waiting_for_store_confirm());
                ready(installment.run())
            });
        })
        .create()
}

async fn post_personal(app: &Application, x_sign: Option<&str>, body: &str) -> TestResponse {
    post_personal_at(app, &personal_path(), x_sign, body).await
}

async fn post_personal_at(
    app: &Application,
    path: &str,
    x_sign: Option<&str>,
    body: &str,
) -> TestResponse {
    let mut request = app
        .post(path)
        .header("sec-fetch-site", "cross-site")
        .header("content-type", "application/json")
        .header("x-key-id", PERSONAL_KEY_ID);
    if let Some(x_sign) = x_sign {
        request = request.header("x-sign", x_sign);
    }
    request.body(body.to_owned()).await
}

async fn signed_personal(app: &Application) -> TestResponse {
    let x_sign = personal_sign(&personal_key(), PERSONAL_BODY);
    post_personal(app, Some(&x_sign), PERSONAL_BODY).await
}

async fn signed_acquiring(app: &Application) -> TestResponse {
    signed_acquiring_at(app, &acquiring_path()).await
}

async fn signed_acquiring_at(app: &Application, path: &str) -> TestResponse {
    app.post(path)
        .header("sec-fetch-site", "cross-site")
        .header("content-type", "application/json")
        .header("x-sign", acquiring_sign(&acquiring_key(), ACQUIRING_BODY))
        .body(ACQUIRING_BODY)
        .await
}

async fn installment_with(app: &Application, signature: &str) -> TestResponse {
    app.post(INSTALLMENT_PATH)
        .header("sec-fetch-site", "cross-site")
        .header("content-type", "application/json")
        .header("signature", signature)
        .body(INSTALLMENT_BODY)
        .await
}

#[laravel::test]
async fn a_signed_personal_event_runs_the_listener_once() {
    let bank = bank().await;
    let runs = Runs::failing_first(0);
    let app = app(&bank, &runs);

    signed_personal(&app).await.assert_status(200);
    assert_eq!(runs.count(), 1);

    // The bank's redelivery of the same event: answered, not run again.
    signed_personal(&app).await.assert_status(200);
    assert_eq!(runs.count(), 1);
}

#[laravel::test]
async fn an_unsigned_or_forged_personal_event_is_401() {
    let bank = bank().await;
    let runs = Runs::failing_first(0);
    let app = app(&bank, &runs);

    post_personal(&app, None, PERSONAL_BODY)
        .await
        .assert_status(401);

    let other_key = k256::ecdsa::SigningKey::from_slice(&(101..=132).collect::<Vec<u8>>()).unwrap();
    let forged = personal_sign(&other_key, PERSONAL_BODY);
    post_personal(&app, Some(&forged), PERSONAL_BODY)
        .await
        .assert_status(401);
    assert_eq!(runs.count(), 0);
}

#[laravel::test]
async fn a_body_over_the_limit_is_413() {
    let bank = bank().await;
    let runs = Runs::failing_first(0);
    let app = app(&bank, &runs);

    let padding = "x".repeat(monobank::webhook::DEFAULT_MAX_BODY_BYTES);
    let body = format!(r#"{{"padding":"{padding}"}}"#);
    post_personal(&app, Some("AAAA"), &body)
        .await
        .assert_status(413);
    assert_eq!(runs.count(), 0);
}

#[laravel::test]
async fn a_failed_listener_answers_500_and_the_redelivery_runs_it_again() {
    let bank = bank().await;
    let runs = Runs::failing_first(1);
    let app = app(&bank, &runs);

    signed_personal(&app).await.assert_status(500);
    assert_eq!(runs.count(), 1);

    signed_personal(&app).await.assert_status(200);
    assert_eq!(runs.count(), 2);

    signed_personal(&app).await.assert_status(200);
    assert_eq!(runs.count(), 2);
}

#[laravel::test]
async fn the_banks_get_on_the_personal_route_is_200() {
    let bank = bank().await;
    let runs = Runs::failing_first(0);
    let app = app(&bank, &runs);

    app.get(personal_path())
        .header("sec-fetch-site", "cross-site")
        .await
        .assert_status(200);
}

/// The corporate bank tests a new webhook URL with a POST that has no body and no
/// signature; the receiver answers it 200 (before, it was 401) and no listener runs.
#[laravel::test]
async fn the_banks_empty_test_post_on_the_personal_route_is_200() {
    let bank = bank().await;
    let runs = Runs::failing_first(0);
    let app = app(&bank, &runs);

    app.post(personal_path())
        .header("sec-fetch-site", "cross-site")
        .await
        .assert_status(200);
    post_personal(&app, None, "").await.assert_status(200);
    assert_eq!(runs.count(), 0);
    // Only a body of no bytes is the test.
    post_personal(&app, None, "{}").await.assert_status(401);
}

/// The control for the 401s above: the same handler in the `web` group never gets to
/// check the signature, because the CSRF check answers a cross-site POST 403 first.
#[laravel::test]
async fn in_the_web_group_the_same_delivery_would_be_403() {
    let bank = bank().await;
    let runs = Arc::clone(&Runs::failing_first(0));
    let listener = Arc::clone(&runs);
    let app = base(&bank)
        .with_routing(|routing, _| {
            routing.web(|route| {
                route.post("/web/monobank", monobank_laravel::webhook::personal);
            });
        })
        .with_events(move |events, _| {
            events.listen(move |_: Event<PersonalWebhook>| ready(listener.run()));
        })
        .create();

    let x_sign = personal_sign(&personal_key(), PERSONAL_BODY);
    app.post("/web/monobank")
        .header("sec-fetch-site", "cross-site")
        .header("content-type", "application/json")
        .header("x-key-id", PERSONAL_KEY_ID)
        .header("x-sign", x_sign)
        .body(PERSONAL_BODY)
        .await
        .assert_status(403)
        .assert_error::<laravel::http::middleware::TokenMismatch>();
    assert_eq!(runs.count(), 0);
}

#[laravel::test]
async fn a_signed_acquiring_webhook_runs_the_listener_once() {
    let bank = bank().await;
    let runs = Runs::failing_first(0);
    let app = app(&bank, &runs);

    signed_acquiring(&app).await.assert_status(200);
    signed_acquiring(&app).await.assert_status(200);
    assert_eq!(runs.count(), 1);

    app.post(acquiring_path())
        .header("sec-fetch-site", "cross-site")
        .body(ACQUIRING_BODY)
        .await
        .assert_status(401);
    assert_eq!(runs.count(), 1);
}

#[laravel::test]
async fn an_acquiring_webhook_signed_with_another_key_is_401() {
    let bank = bank().await;
    let runs = Runs::failing_first(0);
    let app = app(&bank, &runs);

    let other_key = p256::ecdsa::SigningKey::from_slice(&(101..=132).collect::<Vec<u8>>()).unwrap();
    app.post(acquiring_path())
        .header("sec-fetch-site", "cross-site")
        .header("content-type", "application/json")
        .header("x-sign", acquiring_sign(&other_key, ACQUIRING_BODY))
        .header("accept", "application/json")
        .body(ACQUIRING_BODY)
        .await
        .assert_status(401)
        // The fixed text, not the receiver's error.
        .assert_json_path("message", "invalid signature");
    assert_eq!(runs.count(), 0);
}

#[laravel::test]
async fn a_signed_installment_callback_runs_the_listener_once() {
    let bank = bank().await;
    let runs = Runs::failing_first(0);
    let app = app(&bank, &runs);

    installment_with(&app, INSTALLMENT_SIGNATURE)
        .await
        .assert_status(200);
    installment_with(&app, INSTALLMENT_SIGNATURE)
        .await
        .assert_status(200);
    assert_eq!(runs.count(), 1);

    let forged = STANDARD.encode([0_u8; 32]);
    installment_with(&app, &forged).await.assert_status(401);
    assert_eq!(runs.count(), 1);
}

#[laravel::test]
async fn a_mounted_route_without_a_listener_stops_the_start() {
    let bank = bank().await;
    let error = base(&bank)
        .with_routing(|routing, _| {
            routing.routes(monobank_laravel::webhook::acquiring_routes);
        })
        .create()
        .boot()
        .await
        .expect_err("booting should fail");
    let error = format!("{error:#}");
    assert!(
        error.contains("AcquiringWebhook has no listener"),
        "{error}"
    );
}

#[laravel::test]
async fn the_personal_route_without_a_listener_stops_the_start() {
    let bank = bank().await;
    let error = base(&bank)
        .with_routing(|routing, _| {
            routing.routes(monobank_laravel::webhook::personal_routes);
        })
        .create()
        .boot()
        .await
        .expect_err("booting should fail");
    let error = format!("{error:#}");
    assert!(error.contains("PersonalWebhook has no listener"), "{error}");
    assert!(!error.contains(PERSONAL_SECRET), "{error}");
}

/// `url::route` fails for these too ("more than one route", a missing parameter), so
/// they must not count as unmounted.
#[laravel::test]
async fn a_handler_at_two_paths_or_with_a_parameter_still_needs_a_listener() {
    let bank = bank().await;
    let twice = base(&bank)
        .with_routing(|routing, _| {
            routing.routes(|route| {
                route.post("/shop/mono", monobank_laravel::webhook::acquiring);
                route.post("/store/mono", monobank_laravel::webhook::acquiring);
            });
        })
        .create()
        .boot()
        .await
        .expect_err("booting should fail");
    let with_parameter = base(&bank)
        .with_routing(|routing, _| {
            routing.routes(|route| {
                route.post("/shops/{shop}/mono", monobank_laravel::webhook::acquiring);
            });
        })
        .create()
        .boot()
        .await
        .expect_err("booting should fail");
    for error in [twice, with_parameter] {
        let error = format!("{error:#}");
        assert!(
            error.contains("AcquiringWebhook has no listener"),
            "{error}"
        );
    }
}

/// An app that builds its clients itself, without the variables, gets the routes too.
#[laravel::test]
async fn the_apps_own_clients_serve_the_routes() {
    let bank = bank().await;
    let runs = Runs::failing_first(0);
    let listener = Arc::clone(&runs);
    let app = base(&bank)
        .with_envs([
            ("MONOBANK_ACQUIRING_TOKEN", "null"),
            ("MONOBANK_INSTALLMENT_STORE_ID", "null"),
            ("MONOBANK_INSTALLMENT_SECRET", "null"),
        ])
        .with_services(|app| {
            app.singleton(|_: Container| {
                ready(Ok(monobank::installment::Client::new(
                    STORE_ID,
                    STORE_SECRET,
                )))
            });
        })
        .with_routing(|routing, _| {
            routing.routes(|route| {
                monobank_laravel::webhook::acquiring_routes(route);
                monobank_laravel::webhook::installment_routes(route);
            });
        })
        .with_events(move |events, _| {
            let acquiring = Arc::clone(&listener);
            events.listen(move |_: Event<AcquiringWebhook>| ready(acquiring.run()));
            let installment = Arc::clone(&listener);
            events.listen(move |_: Event<InstallmentCallback>| ready(installment.run()));
        })
        .create();
    app.boot().await.unwrap();

    signed_acquiring(&app).await.assert_status(200);
    installment_with(&app, INSTALLMENT_SIGNATURE)
        .await
        .assert_status(200);
    assert_eq!(runs.count(), 2);
}

#[laravel::test]
async fn a_mounted_route_without_its_variables_stops_the_start() {
    let bank = bank().await;
    let error = base_with(&bank, false)
        .with_env("MONOBANK_ACQUIRING_TOKEN", "null")
        .with_routing(|routing, _| {
            routing.routes(monobank_laravel::webhook::acquiring_routes);
        })
        .with_events(|events, _| {
            events.listen(async |_: Event<AcquiringWebhook>| {});
        })
        .create()
        .boot()
        .await
        .expect_err("booting should fail");
    let error = format!("{error:#}");
    assert!(
        error.contains("neither MONOBANK_ACQUIRING_TOKEN nor MONOBANK_ACQUIRING_TEST_TOKEN is set"),
        "{error}"
    );

    let error = base(&bank)
        .with_env("MONOBANK_INSTALLMENT_SECRET", "null")
        .with_env("MONOBANK_INSTALLMENT_STORE_ID", "null")
        .with_routing(|routing, _| {
            routing.routes(monobank_laravel::webhook::installment_routes);
        })
        .with_events(|events, _| {
            events.listen(async |_: Event<InstallmentCallback>| {});
        })
        .create()
        .boot()
        .await
        .expect_err("booting should fail");
    let error = format!("{error:#}");
    assert!(
        error.contains("MONOBANK_INSTALLMENT_STORE_ID and MONOBANK_INSTALLMENT_SECRET are not set"),
        "{error}"
    );
}

/// The test token serves the acquiring route as the production one does: the bank's
/// webhook key is the same for both, so the receiver needs nothing else.
#[laravel::test]
async fn the_test_token_serves_the_acquiring_route() {
    let bank = bank().await;
    let app = base_with(&bank, false)
        .with_envs([
            ("MONOBANK_ACQUIRING_TOKEN", "null"),
            ("MONOBANK_ACQUIRING_TEST_TOKEN", "test-token"),
        ])
        .with_routing(|routing, _| {
            routing.routes(monobank_laravel::webhook::acquiring_routes);
        })
        .with_events(|events, _| {
            events.listen(async |_: Event<AcquiringWebhook>| {});
        })
        .create();
    app.boot().await.unwrap();
    app.resolve::<monobank::acquiring::webhook::Receiver>()
        .await;
}

#[laravel::test]
async fn routes_that_are_not_mounted_need_nothing() {
    let bank = bank().await;
    base(&bank)
        .with_env("MONOBANK_ACQUIRING_TOKEN", "null")
        .create()
        .boot()
        .await
        .unwrap();
}

#[laravel::test]
async fn a_panicking_listener_answers_500_and_releases_the_event() {
    let bank = bank().await;
    let runs = Runs::failing_first(0);
    let listener = Arc::clone(&runs);
    let app = base(&bank)
        .with_routing(|routing, _| {
            routing.routes(monobank_laravel::webhook::personal_routes);
        })
        .with_events(move |events, _| {
            events.listen(move |_: Event<PersonalWebhook>| {
                let run = listener.count.fetch_add(1, Ordering::SeqCst) + 1;
                assert!(run > 1, "the first run panics on purpose");
                ready(())
            });
        })
        .create();

    signed_personal(&app).await.assert_status(500);
    // Released at once, not after the lease: the redelivery is processed.
    signed_personal(&app).await.assert_status(200);
    assert_eq!(runs.count(), 2);
}

/// Counts the runs of the queued listener below (one test uses it).
static QUEUED_RUNS: AtomicUsize = AtomicUsize::new(0);

/// Queued: the event goes through the queue's serialization (the `sync` connection in
/// tests runs the job at once).
#[laravel::event::listener(queued)]
pub async fn queued_invoice(event: Event<AcquiringWebhook>) -> laravel::Result<()> {
    let invoice = event.event.as_invoice().unwrap();
    assert_eq!(invoice.invoice_id.as_str(), "p2_9ZgpZVsl3");
    assert_eq!(invoice.amount, 4200);
    QUEUED_RUNS.fetch_add(1, Ordering::SeqCst);
    Ok(())
}

#[laravel::test]
async fn an_acquiring_webhook_reaches_a_queued_listener() {
    let bank = bank().await;
    let app = base(&bank)
        .with_routing(|routing, _| {
            routing.routes(monobank_laravel::webhook::acquiring_routes);
        })
        .with_events(|events, _| {
            events.discover(env!("CARGO_CRATE_NAME"));
        })
        .create();

    signed_acquiring(&app).await.assert_status(200);
    assert_eq!(QUEUED_RUNS.load(Ordering::SeqCst), 1);
}

/// What the queued personal listener below received, in order (one test uses it).
static QUEUED_PERSONAL: std::sync::Mutex<Vec<&'static str>> = std::sync::Mutex::new(Vec::new());

/// Queued: the personal event goes through the queue's serialization.
#[laravel::event::listener(queued)]
pub async fn queued_personal(event: Event<PersonalWebhook>) -> laravel::Result<()> {
    use monobank::personal::webhook::WebhookEvent;
    let got = match &event.event {
        WebhookEvent::StatementItem(item) => {
            assert_eq!(item.account.as_str(), "kKGVoZuHWzqVoZuH");
            assert_eq!(item.statement_item.amount, -95_000);
            assert_eq!(item.statement_item.comment.as_deref(), Some("За каву"));
            "statement"
        }
        WebhookEvent::Unparsed(unparsed) => {
            assert_eq!(unparsed.body(), NOT_JSON.as_bytes());
            "unparsed"
        }
        WebhookEvent::Unknown(unknown) => {
            assert_eq!(unknown.event_type(), "CardBlocked");
            assert_eq!(
                unknown.data(),
                &serde_json::json!({"card": "x", "n": [1, null]})
            );
            "unknown"
        }
        // The test compares the list, so another kind fails it there.
        _ => "other",
    };
    QUEUED_PERSONAL.lock().unwrap().push(got);
    Ok(())
}

#[laravel::test]
async fn a_personal_webhook_reaches_a_queued_listener() {
    let bank = bank().await;
    let app = base(&bank)
        .with_routing(|routing, _| {
            routing.routes(monobank_laravel::webhook::personal_routes);
        })
        .with_events(|events, _| {
            events.discover(env!("CARGO_CRATE_NAME"));
        })
        .create();

    signed_personal(&app).await.assert_status(200);
    let x_sign = personal_sign(&personal_key(), NOT_JSON);
    post_personal(&app, Some(&x_sign), NOT_JSON)
        .await
        .assert_status(200);
    // A type the SDK does not know, its data spaced as a sender might write it.
    let unknown = r#"{"type":"CardBlocked","data":{"card": "x", "n": [1, null]}}"#;
    let x_sign = personal_sign(&personal_key(), unknown);
    post_personal(&app, Some(&x_sign), unknown)
        .await
        .assert_status(200);
    assert_eq!(
        *QUEUED_PERSONAL.lock().unwrap(),
        ["statement", "unparsed", "unknown"]
    );
}

/// Another last segment is an unknown path: 404 before the body is read, the signature
/// checked or a listener run, whatever the method and body.
#[laravel::test]
async fn a_wrong_path_secret_is_404() {
    let bank = bank().await;
    let runs = Runs::failing_first(0);
    let app = app(&bank, &runs);

    let x_sign = personal_sign(&personal_key(), PERSONAL_BODY);
    for path in [
        format!("{PERSONAL_PATH_PREFIX}/{OTHER_SECRET}"),
        format!("{PERSONAL_PATH_PREFIX}/{ACQUIRING_SECRET}"),
        format!("{PERSONAL_PATH_PREFIX}/{}", &PERSONAL_SECRET[1..]),
        format!("{PERSONAL_PATH_PREFIX}/{PERSONAL_SECRET}x"),
    ] {
        post_personal_at(&app, &path, Some(&x_sign), PERSONAL_BODY)
            .await
            .assert_status(404);
        // Not JSON: the 404 comes before Laravel would parse the body.
        post_personal_at(&app, &path, Some(&x_sign), "{not json")
            .await
            .assert_status(404);
        app.get(&path)
            .header("sec-fetch-site", "cross-site")
            .await
            .assert_status(404);
    }
    for path in [
        format!("{ACQUIRING_PATH_PREFIX}/{OTHER_SECRET}"),
        format!("{ACQUIRING_PATH_PREFIX}/{PERSONAL_SECRET}"),
    ] {
        signed_acquiring_at(&app, &path).await.assert_status(404);
    }
    // The prefix alone was the address before the secret; it is unknown now.
    post_personal_at(&app, PERSONAL_PATH_PREFIX, Some(&x_sign), PERSONAL_BODY)
        .await
        .assert_status(404);
    signed_acquiring_at(&app, ACQUIRING_PATH_PREFIX)
        .await
        .assert_status(404);
    assert_eq!(runs.count(), 0);

    // The right address still works.
    signed_personal(&app).await.assert_status(200);
    signed_acquiring(&app).await.assert_status(200);
    assert_eq!(runs.count(), 2);
}

/// Every wrong segment gets the same answer: status, body and headers (but the request
/// id), so the answer tells nothing about a guess.
#[laravel::test]
async fn every_wrong_path_secret_gets_the_same_answer() {
    let bank = bank().await;
    let runs = Runs::failing_first(0);
    let app = app(&bank, &runs);

    let mut answers = Vec::new();
    for path in [
        format!("{ACQUIRING_PATH_PREFIX}/{OTHER_SECRET}"),
        format!("{ACQUIRING_PATH_PREFIX}/{}", &ACQUIRING_SECRET[1..]),
        format!("{ACQUIRING_PATH_PREFIX}/{ACQUIRING_SECRET}x"),
        format!("{ACQUIRING_PATH_PREFIX}/x"),
    ] {
        let response = app
            .post(path)
            .header("sec-fetch-site", "cross-site")
            .header("accept", "application/json")
            .header("x-sign", acquiring_sign(&acquiring_key(), ACQUIRING_BODY))
            .body(ACQUIRING_BODY)
            .await;
        response.assert_status(404);
        let mut headers: Vec<_> = response
            .headers()
            .iter()
            .filter(|(name, _)| name.as_str() != "x-request-id")
            .map(|(name, value)| (name.to_string(), value.as_bytes().to_vec()))
            .collect();
        headers.sort();
        answers.push((response.status(), response.text(), headers));
    }
    for answer in &answers[1..] {
        assert_eq!(answer, &answers[0]);
    }
    assert_eq!(runs.count(), 0);
}

#[laravel::test]
async fn the_route_list_shows_no_path_secret() {
    let bank = bank().await;
    let runs = Runs::failing_first(0);
    let app = app(&bank, &runs);

    let mut uris = Vec::new();
    for route in app.routes().iter() {
        let shown = format!(
            "{} {} {} {}",
            route.methods.join(","),
            route.uri,
            route.handler,
            route.middleware.join(",")
        );
        assert!(!shown.contains(PERSONAL_SECRET), "{shown}");
        assert!(!shown.contains(ACQUIRING_SECRET), "{shown}");
        uris.push(route.uri.clone());
    }
    for uri in [
        "/webhooks/monobank/personal/{secret}",
        "/webhooks/monobank/acquiring/{secret}",
        "/webhooks/monobank/installment",
    ] {
        assert!(uris.iter().any(|shown| shown == uri), "{uris:?}");
    }
}

async fn path_secret_error(api: &str, value: &str) -> String {
    let bank = bank().await;
    let (variable, mount): (_, fn(&mut Router)) = if api == "personal" {
        (
            "MONOBANK_PERSONAL_WEBHOOK_PATH_SECRET",
            monobank_laravel::webhook::personal_routes,
        )
    } else {
        (
            "MONOBANK_ACQUIRING_WEBHOOK_PATH_SECRET",
            monobank_laravel::webhook::acquiring_routes,
        )
    };
    let error = base(&bank)
        .with_env(variable, value)
        .with_routing(move |routing, _| {
            routing.routes(mount);
        })
        .with_events(|events, _| {
            events.listen(async |_: Event<PersonalWebhook>| {});
            events.listen(async |_: Event<AcquiringWebhook>| {});
        })
        .create()
        .boot()
        .await
        .expect_err("booting should fail");
    format!("{error:#}")
}

#[laravel::test]
async fn a_mounted_route_without_a_valid_path_secret_stops_the_start() {
    for api in ["personal", "acquiring"] {
        let variable = format!("MONOBANK_{}_WEBHOOK_PATH_SECRET", api.to_uppercase());

        let error = path_secret_error(api, "null").await;
        assert!(
            error.contains(&format!(
                "{variable} is not set, which the mounted {api} webhook route needs"
            )),
            "{error}"
        );

        let short = "short-path-secret-0123456789abc";
        let forbidden = "path-secret/with-a-slash-0123456789abcdef";
        let not_ascii = "path-secret-with-ї-0123456789abcdefghijk";
        let with_space = "path secret with a space 0123456789abc";
        for value in [short, forbidden, not_ascii, with_space] {
            let error = path_secret_error(api, value).await;
            assert!(
                error.contains(&format!("{variable} must be at least 32 characters")),
                "{error}"
            );
            assert!(!error.contains(value), "{error}");
        }
    }
}

/// A handler at a path of the app's own needs no path secret: the app chose that
/// address.
#[laravel::test]
async fn a_path_of_the_apps_own_needs_no_path_secret() {
    let bank = bank().await;
    let runs = Runs::failing_first(0);
    let listener = Arc::clone(&runs);
    let app = base(&bank)
        .with_envs([
            ("MONOBANK_PERSONAL_WEBHOOK_PATH_SECRET", "null"),
            ("MONOBANK_ACQUIRING_WEBHOOK_PATH_SECRET", "null"),
        ])
        .with_routing(|routing, _| {
            routing.routes(|route| {
                route
                    .post("/shop/mono", monobank_laravel::webhook::acquiring)
                    .middleware(monobank_laravel::webhook::body_limit());
            });
        })
        .with_events(move |events, _| {
            events.listen(move |_: Event<AcquiringWebhook>| ready(listener.run()));
        })
        .create();
    app.boot().await.unwrap();

    signed_acquiring_at(&app, "/shop/mono")
        .await
        .assert_status(200);
    assert_eq!(runs.count(), 1);
}

/// The installment route keeps its path and needs no path secret.
#[laravel::test]
async fn the_installment_route_needs_no_path_secret() {
    let bank = bank().await;
    let runs = Runs::failing_first(0);
    let listener = Arc::clone(&runs);
    let app = base(&bank)
        .with_envs([
            ("MONOBANK_PERSONAL_WEBHOOK_PATH_SECRET", "null"),
            ("MONOBANK_ACQUIRING_WEBHOOK_PATH_SECRET", "null"),
        ])
        .with_routing(|routing, _| {
            routing.routes(monobank_laravel::webhook::installment_routes);
        })
        .with_events(move |events, _| {
            events.listen(move |_: Event<InstallmentCallback>| ready(listener.run()));
        })
        .create();
    app.boot().await.unwrap();

    assert_eq!(INSTALLMENT_PATH, "/webhooks/monobank/installment");
    installment_with(&app, INSTALLMENT_SIGNATURE)
        .await
        .assert_status(200);
    assert_eq!(runs.count(), 1);
}

/// One instance of an app whose cache is the database at `url`, with the acquiring and
/// installment receivers the provider builds.
async fn instance(bank: &MockServer, runs: &Arc<Runs>, url: &str) -> Application {
    instance_on("database", bank, runs, url).await
}

/// [`instance`] with another default cache store.
async fn instance_on(store: &str, bank: &MockServer, runs: &Arc<Runs>, url: &str) -> Application {
    let installment = Arc::clone(runs);
    let acquiring = Arc::clone(runs);
    let app = base(bank)
        .with_envs([("CACHE_STORE", store), ("DATABASE_URL", url)])
        .with_migrations(migrations())
        .with_routing(|routing, _| {
            routing.routes(monobank_laravel::webhooks);
        })
        .with_events(move |events, _| {
            #[cfg(feature = "business")]
            events.listen(async |_: Event<monobank_laravel::BusinessWebhook>| {});
            events.listen(async |_: Event<PersonalWebhook>| {});
            events.listen(move |_: Event<AcquiringWebhook>| ready(acquiring.run()));
            events.listen(move |_: Event<InstallmentCallback>| ready(installment.run()));
        })
        .create();
    app.boot().await.unwrap();
    app
}

#[laravel::test]
async fn two_instances_on_one_cache_process_a_delivery_once() {
    let bank = bank().await;
    let url = support::database("webhooks_shared");
    let runs = Runs::failing_first(0);
    let first = instance(&bank, &runs, &url).await;
    first.command("migrate").await.assert_successful();
    let second = instance(&bank, &runs, &url).await;

    signed_acquiring(&first).await.assert_status(200);
    installment_with(&first, INSTALLMENT_SIGNATURE)
        .await
        .assert_status(200);
    assert_eq!(runs.count(), 2);

    signed_acquiring(&second).await.assert_status(200);
    installment_with(&second, INSTALLMENT_SIGNATURE)
        .await
        .assert_status(200);
    assert_eq!(runs.count(), 2);
}

/// A claim the listener's failure releases is free for the other instance.
#[laravel::test]
async fn a_delivery_that_failed_on_one_instance_runs_on_the_other() {
    let bank = bank().await;
    let url = support::database("webhooks_released");
    let runs = Runs::failing_first(1);
    let first = instance(&bank, &runs, &url).await;
    first.command("migrate").await.assert_successful();
    let second = instance(&bank, &runs, &url).await;

    signed_acquiring(&first).await.assert_status(500);
    signed_acquiring(&second).await.assert_status(200);
    assert_eq!(runs.count(), 2);
}

/// A shared store that cannot be written answers 503, so the bank delivers again.
#[laravel::test]
async fn a_delivery_the_cache_cannot_claim_is_503() {
    let bank = bank().await;
    let url = support::database("webhooks_unmigrated");
    let runs = Runs::failing_first(0);
    let app = instance(&bank, &runs, &url).await;

    signed_acquiring(&app).await.assert_status(503);
    assert_eq!(runs.count(), 0);
}

/// The provider's receivers claim in the shared store: a processed delivery leaves its
/// lock and its done key in the database. The personal receiver takes the bank's key
/// from the app's `PublicClient`, the fake bank (#186).
#[laravel::test]
async fn the_providers_receivers_claim_in_the_cache_store() {
    let bank = bank().await;
    let url = support::database("webhooks_wiring");
    let runs = Runs::failing_first(0);
    let app = instance(&bank, &runs, &url).await;
    app.command("migrate").await.assert_successful();

    signed_personal(&app).await.assert_status(200);
    signed_acquiring(&app).await.assert_status(200);
    installment_with(&app, INSTALLMENT_SIGNATURE)
        .await
        .assert_status(200);

    app.scope(async || {
        for count in [
            laravel::db::query!(
                "SELECT COUNT(*) FROM cache_locks WHERE key LIKE '%monobank:webhook:claim:%'"
            ),
            laravel::db::query!(
                "SELECT COUNT(*) FROM cache WHERE key LIKE '%monobank:webhook:done:%'"
            ),
        ] {
            assert_eq!(count.scalar::<i64>().await.unwrap(), Some(3));
        }
    })
    .await;
}

/// A `failover` store keeps its locks in its first store and lets values fall over to
/// the next: the done keys would then live elsewhere. So a first store that cannot hold
/// a done key is a 503, not a delivery handled and remembered in one process.
#[laravel::test]
async fn a_failover_store_does_not_fall_over_for_webhooks() {
    let bank = bank().await;
    let url = support::database("webhooks_failover");
    let runs = Runs::failing_first(0);
    let app = instance_on("failover", &bank, &runs, &url).await;
    app.command("migrate").await.assert_successful();
    app.scope(async || {
        laravel::db::query!("DROP TABLE cache")
            .statement()
            .await
            .unwrap();
    })
    .await;

    signed_acquiring(&app).await.assert_status(503);
    assert_eq!(runs.count(), 0);
}

/// Not JSON, though sent as `application/json`: the body is the receiver's to judge, not
/// Laravel's (#192).
const NOT_JSON: &str = "not json {";

/// A signed personal delivery the SDK cannot parse is kept, as `Unparsed`, and answered
/// 200: the decision of 2026-12-23 (#177).
#[laravel::test]
async fn a_signed_personal_body_that_is_not_json_reaches_the_listener() {
    let bank = bank().await;
    let unparsed = Arc::new(Runs::default());
    let listener = Arc::clone(&unparsed);
    let app = base(&bank)
        .with_routing(|routing, _| {
            routing.routes(monobank_laravel::webhook::personal_routes);
        })
        .with_events(move |events, _| {
            events.listen(move |event: Event<PersonalWebhook>| {
                assert!(matches!(
                    event.event,
                    monobank::personal::webhook::WebhookEvent::Unparsed(_)
                ));
                ready(listener.run())
            });
        })
        .create();

    let x_sign = personal_sign(&personal_key(), NOT_JSON);
    post_personal(&app, Some(&x_sign), NOT_JSON)
        .await
        .assert_status(200);
    assert_eq!(unparsed.count(), 1);
}

/// The acquiring receiver judges a body that is not JSON: 401 unless the bank signed it,
/// then the listeners get it as `Unparsed`, once.
#[laravel::test]
async fn an_acquiring_body_that_is_not_json_reaches_the_receiver() {
    let bank = bank().await;
    let runs = Runs::failing_first(0);
    let app = app(&bank, &runs);
    let post = |x_sign: String| {
        app.post(acquiring_path())
            .header("sec-fetch-site", "cross-site")
            .header("content-type", "application/json")
            .header("accept", "application/json")
            .header("x-sign", x_sign)
            .body(NOT_JSON)
    };

    post(acquiring_sign(&acquiring_key(), ACQUIRING_BODY))
        .await
        .assert_status(401);
    assert_eq!(runs.count(), 0, "not signed by the bank");
    for _ in 0..2 {
        post(acquiring_sign(&acquiring_key(), NOT_JSON))
            .await
            .assert_status(200);
    }
    assert_eq!(runs.count(), 1);
}

/// As the acquiring one, for the installment callback.
#[laravel::test]
async fn an_installment_body_that_is_not_json_reaches_the_receiver() {
    use hmac::{Hmac, KeyInit as _, Mac as _};

    let bank = bank().await;
    let runs = Runs::failing_first(0);
    let app = app(&bank, &runs);
    let post = |signature: String| {
        app.post(INSTALLMENT_PATH)
            .header("sec-fetch-site", "cross-site")
            .header("content-type", "application/json")
            .header("accept", "application/json")
            .header("signature", signature)
            .body(NOT_JSON)
    };
    let mut mac = Hmac::<sha2::Sha256>::new_from_slice(STORE_SECRET.as_bytes()).unwrap();
    mac.update(NOT_JSON.as_bytes());
    let signed = STANDARD.encode(mac.finalize().into_bytes());

    post(INSTALLMENT_SIGNATURE.to_owned())
        .await
        .assert_status(401);
    post(signed)
        .await
        .assert_status(400)
        .assert_json_path("message", "invalid body");
    assert_eq!(runs.count(), 0);
}

/// What the receivers' `on_rejected` hooks saw: the API, the variant and the status.
type Seen = Arc<std::sync::Mutex<Vec<(&'static str, &'static str, u16)>>>;

/// `builder` with receivers of the app's own, each reporting to `seen`: their keys come
/// from `bank`.
fn with_reporting_receivers(
    builder: ApplicationBuilder,
    bank: &MockServer,
    seen: &Seen,
) -> ApplicationBuilder {
    use monobank::webhook::WebhookError;

    fn hook(seen: &Seen, api: &'static str) -> impl Fn(&WebhookError) + Send + Sync + 'static {
        let seen = Arc::clone(seen);
        move |error: &WebhookError| {
            seen.lock()
                .unwrap()
                .push((api, error.log_name(), error.status().as_u16()));
        }
    }

    let uri = bank.uri();
    let seen = Arc::clone(seen);
    builder.with_services(move |app| {
        let (personal, on_personal) = (uri.clone(), Arc::clone(&seen));
        app.singleton(move |_: Container| {
            let receiver = monobank::personal::PublicClient::builder()
                .base_url(personal.clone())
                .retry(RetryPolicy::none())
                .build()
                .and_then(|client| {
                    monobank::personal::webhook::Receiver::builder()
                        .key_client(client)
                        .on_rejected(hook(&on_personal, "personal"))
                        .build()
                });
            ready(receiver.map_err(laravel::Error::from))
        });
        let (acquiring, on_acquiring) = (uri.clone(), Arc::clone(&seen));
        app.singleton(move |_: Container| {
            let receiver = monobank::acquiring::Client::builder("acquiring-token")
                .base_url(acquiring.clone())
                .retry(RetryPolicy::none())
                .build()
                .and_then(|client| {
                    monobank::acquiring::webhook::Receiver::builder(client)
                        .on_rejected(hook(&on_acquiring, "acquiring"))
                        .build()
                });
            ready(receiver.map_err(laravel::Error::from))
        });
        let on_installment = Arc::clone(&seen);
        app.singleton(move |_: Container| {
            let client = monobank::installment::Client::new(STORE_ID, STORE_SECRET);
            let receiver = monobank::installment::webhook::Receiver::builder(client)
                .on_rejected(hook(&on_installment, "installment"))
                .build();
            ready(receiver.map_err(laravel::Error::from))
        });
    })
}

/// An `x-sign` and a `signature` that could be the bank's: the routes read the body of a
/// delivery only then.
const OF_THE_RIGHT_FORM: (&str, &str) = (
    "MAYCAQECAQE=",
    "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=",
);

/// The routes check the signature header before the body: without one, or with one that
/// cannot be a signature, the answer is 401 though the body never comes, and the
/// receiver's hook sees it. Personal's empty test POST stays 200, chunked too.
#[laravel::test]
async fn a_request_without_a_signature_is_401_before_its_body() {
    use futures_util::StreamExt as _;
    use laravel::axum::body::Body;
    use laravel::axum::http::Request;
    use tower::ServiceExt as _;

    let bank = bank().await;
    let seen = Seen::default();
    let stalled = |chunks: Vec<&'static str>| {
        let chunks = chunks.into_iter().map(Ok::<_, std::io::Error>);
        Body::from_stream(futures_util::stream::iter(chunks).chain(futures_util::stream::pending()))
    };
    let mut expected = Vec::new();
    for (api, path) in [
        ("personal", personal_path()),
        ("acquiring", acquiring_path()),
        ("installment", INSTALLMENT_PATH.to_owned()),
    ] {
        let app = with_reporting_receivers(base(&bank), &bank, &seen)
            .with_routing(|routing, _| {
                routing.routes(monobank_laravel::webhooks);
            })
            .with_events(|events, _| {
                #[cfg(feature = "business")]
                events.listen(async |_: Event<monobank_laravel::BusinessWebhook>| {});
                events.listen(async |_: Event<PersonalWebhook>| {});
                events.listen(async |_: Event<AcquiringWebhook>| {});
                events.listen(async |_: Event<InstallmentCallback>| {});
            })
            .create();
        app.boot().await.unwrap();
        let router = app.into_router();
        let send = async |sign: Option<&str>, length: Option<&str>, body: Body| {
            let mut request = Request::post(&path)
                .header("sec-fetch-site", "cross-site")
                .header("content-type", "application/json");
            if let Some(sign) = sign {
                request = request.header("x-sign", sign).header("signature", sign);
            }
            if let Some(length) = length {
                request = request.header("content-length", length);
            }
            let answer = router.clone().oneshot(request.body(body).unwrap());
            let answer = tokio::time::timeout(std::time::Duration::from_secs(30), answer);
            let answer = answer.await.expect("the answer must not wait for the body");
            answer.unwrap().status().as_u16()
        };
        for sign in [None, Some(""), Some("not base64!"), Some("AAAA")] {
            for (length, chunks) in [
                (Some("100"), vec![]),
                (Some("100"), vec!["{"]),
                (None, vec!["{"]),
                (None, vec![]),
            ] {
                let status = send(sign, length, stalled(chunks)).await;
                assert_eq!(status, 401, "{api} {sign:?} {length:?}");
                expected.push((api, "Signature", 401));
            }
            let none = || Body::from_stream(futures_util::stream::empty::<std::io::Result<&str>>());
            for (length, body) in [(Some("0"), Body::empty()), (None, none())] {
                let status = send(sign, length, body).await;
                if api == "personal" {
                    assert_eq!(status, 200, "{sign:?} {length:?}");
                } else {
                    assert_eq!(status, 401, "{api} {sign:?} {length:?}");
                    expected.push((api, "Signature", 401));
                }
            }
        }
    }
    assert_eq!(*seen.lock().unwrap(), expected);
}

/// A body that breaks off, or that goes over the limit while it is read (with no
/// `Content-Length` to refuse it by), is refused through the route's receiver: 408 and
/// 413, as its `into_router` answers, and its `on_rejected` hook sees both (#334).
/// Laravel's own answer to the first would be 400.
#[laravel::test]
async fn refusals_while_the_body_is_read_reach_the_receivers_hooks() {
    use laravel::axum::body::Body;
    use laravel::axum::http::Request;
    use tower::ServiceExt as _;

    let bank = bank().await;
    let seen = Seen::default();
    let half: &'static str = Box::leak("x".repeat(600 * 1024).into_boxed_str());
    for path in [
        personal_path(),
        acquiring_path(),
        INSTALLMENT_PATH.to_owned(),
    ] {
        let broken = vec![Ok("{"), Err(std::io::Error::other("connection reset"))];
        for (chunks, status) in [(broken, 408), (vec![Ok(half), Ok(half)], 413)] {
            let app = with_reporting_receivers(base(&bank), &bank, &seen)
                .with_routing(|routing, _| {
                    routing.routes(monobank_laravel::webhooks);
                })
                .with_events(|events, _| {
                    #[cfg(feature = "business")]
                    events.listen(async |_: Event<monobank_laravel::BusinessWebhook>| {});
                    events.listen(async |_: Event<PersonalWebhook>| {});
                    events.listen(async |_: Event<AcquiringWebhook>| {});
                    events.listen(async |_: Event<InstallmentCallback>| {});
                })
                .create();
            app.boot().await.unwrap();
            let request = Request::post(&path)
                .header("sec-fetch-site", "cross-site")
                .header("content-type", "application/json")
                .header("x-sign", OF_THE_RIGHT_FORM.0)
                .header("signature", OF_THE_RIGHT_FORM.1)
                .body(Body::from_stream(futures_util::stream::iter(chunks)))
                .unwrap();
            let response = app.into_router().oneshot(request).await.unwrap();
            assert_eq!(response.status().as_u16(), status, "{status} at {path}");
        }
    }
    assert_eq!(
        *seen.lock().unwrap(),
        [
            ("personal", "IncompleteBody", 408),
            ("personal", "TooLarge", 413),
            ("acquiring", "IncompleteBody", 408),
            ("acquiring", "TooLarge", 413),
            ("installment", "IncompleteBody", 408),
            ("installment", "TooLarge", 413),
        ]
    );
}

/// A body slower than the `server` config's `body_timeout` is 408 too, through
/// `refuse_incomplete_body`: the receiver's hook sees `IncompleteBody`. The server
/// enforces the timeout (a router run in process has none), so the app is served on a
/// port, and the request sends one byte of a longer body and then nothing.
#[laravel::test]
async fn a_body_slower_than_the_body_timeout_is_reported_as_incomplete() {
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

    let bank = bank().await;
    let seen = Seen::default();
    let app = with_reporting_receivers(base(&bank), &bank, &seen)
        .with_config(|config, _| {
            config.server.body_timeout = std::time::Duration::from_millis(500).into();
        })
        .with_routing(|routing, _| {
            routing.routes(monobank_laravel::webhooks);
        })
        .with_events(|events, _| {
            #[cfg(feature = "business")]
            events.listen(async |_: Event<monobank_laravel::BusinessWebhook>| {});
            events.listen(async |_: Event<PersonalWebhook>| {});
            events.listen(async |_: Event<AcquiringWebhook>| {});
            events.listen(async |_: Event<InstallmentCallback>| {});
        })
        .create();
    // `serve` takes an address, not a listener, so the port is chosen here: the one of a
    // listener that is gone, while a connection it accepted is open. No other `bind(0)` is
    // given it, and `serve` can still bind it.
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let client = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
    let server = listener.accept().unwrap().0;
    drop(listener);
    let _held = (client, server);
    tokio::spawn(app.serve(("127.0.0.1", port)));
    let mut stream = loop {
        match tokio::net::TcpStream::connect(("127.0.0.1", port)).await {
            Ok(stream) => break stream,
            Err(_) => tokio::time::sleep(std::time::Duration::from_millis(20)).await,
        }
    };
    let head = format!(
        "POST {} HTTP/1.1\r\nhost: 127.0.0.1\r\nsec-fetch-site: cross-site\r\n\
         content-type: application/json\r\nx-sign: {}\r\ncontent-length: 100\r\n\r\n{{",
        acquiring_path(),
        OF_THE_RIGHT_FORM.0
    );
    stream.write_all(head.as_bytes()).await.unwrap();
    let mut status = [0; 12];
    tokio::time::timeout(
        std::time::Duration::from_secs(10),
        stream.read_exact(&mut status),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(&status, b"HTTP/1.1 408");
    assert_eq!(
        *seen.lock().unwrap(),
        [("acquiring", "IncompleteBody", 408)]
    );
}

/// A `Content-Length` over the limit is refused by Laravel before the route's handler
/// runs: 413, and nothing reaches the receiver's hook, as the module docs say.
#[laravel::test]
async fn a_content_length_over_the_limit_is_413_and_not_reported() {
    use laravel::axum::body::Body;
    use laravel::axum::http::Request;
    use tower::ServiceExt as _;

    let bank = bank().await;
    let seen = Seen::default();
    for path in [
        personal_path(),
        acquiring_path(),
        INSTALLMENT_PATH.to_owned(),
    ] {
        let app = with_reporting_receivers(base(&bank), &bank, &seen)
            .with_routing(|routing, _| {
                routing.routes(monobank_laravel::webhooks);
            })
            .with_events(|events, _| {
                #[cfg(feature = "business")]
                events.listen(async |_: Event<monobank_laravel::BusinessWebhook>| {});
                events.listen(async |_: Event<PersonalWebhook>| {});
                events.listen(async |_: Event<AcquiringWebhook>| {});
                events.listen(async |_: Event<InstallmentCallback>| {});
            })
            .create();
        app.boot().await.unwrap();
        let request = Request::post(&path)
            .header("sec-fetch-site", "cross-site")
            .header("content-type", "application/json")
            .header("content-length", (1024 * 1024 + 1).to_string())
            .body(Body::from("{}"))
            .unwrap();
        let response = app.into_router().oneshot(request).await.unwrap();
        assert_eq!(response.status().as_u16(), 413, "{path}");
    }
    assert!(
        seen.lock().unwrap().is_empty(),
        "{:?}",
        seen.lock().unwrap()
    );
}

/// No bank sends a form with files; such a body stays 400.
#[laravel::test]
async fn a_multipart_body_is_400() {
    let bank = bank().await;
    let runs = Runs::failing_first(0);
    let app = app(&bank, &runs);

    app.post(acquiring_path())
        .header("sec-fetch-site", "cross-site")
        .header("content-type", "multipart/form-data; boundary=x")
        .header("x-sign", acquiring_sign(&acquiring_key(), ACQUIRING_BODY))
        .body("--x\r\ncontent-disposition: form-data; name=\"a\"\r\n\r\nb\r\n--x--\r\n")
        .await
        .assert_status(400);
    assert_eq!(runs.count(), 0);
}

/// The route's `LimitBody` still holds the body as the handler reads it: here a limit
/// smaller than the receiver's own. The `Content-Length` claims less than the body has,
/// so the router's check of that header lets it through and only the read can refuse it.
#[laravel::test]
async fn the_routes_own_body_limit_still_applies() {
    let bank = bank().await;
    let app = base(&bank)
        .with_routing(|routing, _| {
            routing.routes(|route| {
                route
                    .post("/tight", monobank_laravel::webhook::acquiring)
                    .middleware(laravel::http::middleware::LimitBody::bytes(16));
            });
        })
        .with_events(|events, _| {
            events.listen(async |_: Event<AcquiringWebhook>| {});
        })
        .create();

    app.post("/tight")
        .header("sec-fetch-site", "cross-site")
        .header("content-type", "application/json")
        .header("content-length", "1")
        .header("x-sign", acquiring_sign(&acquiring_key(), ACQUIRING_BODY))
        .body(ACQUIRING_BODY)
        .await
        .assert_status(413);
}

/// `monobank_laravel::webhooks` mounts the corp-api route with the others: an unsigned
/// delivery gets as far as its receiver.
#[cfg(feature = "business")]
#[laravel::test]
async fn webhooks_mounts_the_business_route_too() {
    let bank = bank().await;
    let runs = Runs::failing_first(0);
    let app = app(&bank, &runs);

    app.post(monobank_laravel::webhook::BUSINESS_PATH)
        .header("sec-fetch-site", "cross-site")
        .header("content-type", "application/json")
        .body("{}")
        .await
        .assert_status(401);
}
