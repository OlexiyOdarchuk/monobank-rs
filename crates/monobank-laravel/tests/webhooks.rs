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
use monobank_laravel::webhook::{ACQUIRING_PATH, INSTALLMENT_PATH, PERSONAL_PATH};
use monobank_laravel::{
    AcquiringWebhook, InstallmentCallback, MonobankServiceProvider, PersonalWebhook,
};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const VARIABLES: [&str; 5] = [
    "MONOBANK_PERSONAL_TOKEN",
    "MONOBANK_ACQUIRING_TOKEN",
    "MONOBANK_BUSINESS_TOKEN",
    "MONOBANK_INSTALLMENT_STORE_ID",
    "MONOBANK_INSTALLMENT_SECRET",
];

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

/// The base app: the provider, every `MONOBANK_*` unset but the acquiring token and the
/// installment sandbox store, and the receivers' keys from `bank`.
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
        ])
        .with_providers(|providers| {
            providers.add(MonobankServiceProvider);
        })
        .with_services(move |app| {
            let personal = uri.clone();
            app.singleton(move |_: Container| {
                let key_client = monobank::personal::PublicClient::builder()
                    .base_url(personal.clone())
                    .retry(RetryPolicy::none())
                    .build();
                ready(
                    key_client
                        .and_then(|client| {
                            monobank::personal::webhook::Receiver::builder()
                                .key_client(client)
                                .build()
                        })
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
            let personal = Arc::clone(&runs);
            events.listen(move |event: Event<PersonalWebhook>| {
                assert_eq!(event.event.event_type(), "StatementItem");
                ready(personal.run())
            });
            let acquiring = Arc::clone(&runs);
            events.listen(move |event: Event<AcquiringWebhook>| {
                assert_eq!(event.invoice.invoice_id.as_str(), "p2_9ZgpZVsl3");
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
    let mut request = app
        .post(PERSONAL_PATH)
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
    app.post(ACQUIRING_PATH)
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

    // Valid JSON: Laravel reads a JSON body before the handler and answers 400 for a
    // broken one, which would hide the receiver's limit.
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

    app.get(PERSONAL_PATH)
        .header("sec-fetch-site", "cross-site")
        .await
        .assert_status(200);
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

    app.post(ACQUIRING_PATH)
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
    app.post(ACQUIRING_PATH)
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

/// `url::route` fails for these too ("more than one route", a missing parameter), so
/// they must not count as unmounted.
#[laravel::test]
async fn a_handler_at_two_paths_or_with_a_parameter_still_needs_a_listener() {
    let bank = bank().await;
    let twice = base(&bank)
        .with_routing(|routing, _| {
            routing.routes(|route| {
                monobank_laravel::webhook::acquiring_routes(route);
                route.post("/shop/mono", monobank_laravel::webhook::acquiring);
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
        error.contains("MONOBANK_ACQUIRING_TOKEN is not set"),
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
    assert_eq!(event.invoice.invoice_id.as_str(), "p2_9ZgpZVsl3");
    assert_eq!(event.invoice.amount, 4200);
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
