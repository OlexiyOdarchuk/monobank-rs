//! What the Laravel log keeps of a delivery whose listener, or whose receiver, panicked:
//! the class of the failure, and nothing of the panic's message, which is free text from
//! the app's code and may hold request data (#253).
//!
//! Its own test binary: the handler runs on another thread than the test, so the log is
//! caught by a process-wide subscriber, which no other test may share. One test for the
//! same reason.

#![cfg(all(feature = "personal", feature = "acquiring"))]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "helpers outside #[test] functions: clippy.toml allows them only inside; \
              the panics are what the test is about"
)]

mod support;

use std::future::{Future, ready};
use std::pin::Pin;
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use laravel::container::Container;
use laravel::event::Event;
use laravel::foundation::ApplicationBuilder;
use laravel::testing::prelude::*;
use monobank::RetryPolicy;
use monobank::webhook::{Claim, ClaimToken, Deduper};
use monobank_laravel::webhook::{ACQUIRING_PATH_PREFIX, PERSONAL_PATH_PREFIX};
use monobank_laravel::{AcquiringWebhook, MonobankServiceProvider, PersonalWebhook};
use support::{Capture, VARIABLES};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

/// What must not reach the log: it stands for request data in a panic's message.
const MARKER: &str = "card 4441111122223333 of client Ivanenko";
const PATH_SECRET: &str = "path-secret_0123456789abcdefghijklmnop";

const PERSONAL_BODY: &str = r#"{"type":"StatementItem","data":{"account":"kKGVoZuHWzqVoZuH","statementItem":{"id":"ZuHWzqkKGVo=","time":1554466347,"description":"coffee","mcc":7997,"originalMcc":7997,"hold":false,"amount":-95000,"operationAmount":-95000,"currencyCode":980,"commissionRate":0,"cashbackAmount":19000,"balance":10050000}}}"#;
const PERSONAL_KEY_ID: &str = "2626ff34473bb66260b930af946fa9641a06bcd4";
const ACQUIRING_BODY: &str = r#"{"invoiceId":"p2_9ZgpZVsl3","status":"success","amount":4200,"ccy":980,"modifiedDate":"2026-12-16T10:01:00Z"}"#;

/// What the `Deduper` trait's methods return; the facade does not export the alias.
type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// A deduper that panics with [`MARKER`]: a panic in the receiver, outside the listeners.
struct Panicking;

impl Deduper for Panicking {
    fn claim<'a>(&'a self, _: &'a str, _: Duration) -> BoxFuture<'a, monobank::Result<Claim>> {
        Box::pin(async { panic!("the store choked on {MARKER}") })
    }

    fn confirm<'a>(&'a self, _: &'a str) -> BoxFuture<'a, monobank::Result<()>> {
        Box::pin(ready(Ok(())))
    }

    fn release<'a>(&'a self, _: &'a str, _: &'a ClaimToken) -> BoxFuture<'a, monobank::Result<()>> {
        Box::pin(ready(Ok(())))
    }
}

fn personal_key() -> k256::ecdsa::SigningKey {
    k256::ecdsa::SigningKey::from_slice(&(1..=32).collect::<Vec<u8>>()).unwrap()
}

fn acquiring_key() -> p256::ecdsa::SigningKey {
    p256::ecdsa::SigningKey::from_slice(&(1..=32).collect::<Vec<u8>>()).unwrap()
}

/// A bank that serves the keys.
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

/// The personal route with the provider's receiver and a listener that panics; the
/// acquiring route with a receiver whose deduper panics.
fn app(bank: &MockServer) -> ApplicationBuilder {
    let uri = bank.uri();
    Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_envs(VARIABLES.map(|name| (name, "null")))
        .with_envs([
            ("MONOBANK_PERSONAL_WEBHOOK_PATH_SECRET", PATH_SECRET),
            ("MONOBANK_ACQUIRING_WEBHOOK_PATH_SECRET", PATH_SECRET),
        ])
        .with_providers(|providers| {
            providers.add(MonobankServiceProvider);
        })
        .with_services(move |app| {
            let personal = uri.clone();
            app.singleton(move |_: Container| {
                let receiver = monobank::personal::PublicClient::builder()
                    .base_url(personal.clone())
                    .retry(RetryPolicy::none())
                    .build()
                    .and_then(|client| {
                        monobank::personal::webhook::Receiver::builder()
                            .key_client(client)
                            .build()
                    });
                ready(receiver.map_err(laravel::Error::from))
            });
            let acquiring = uri;
            app.singleton(move |_: Container| {
                let receiver = monobank::acquiring::Client::builder("acquiring-token")
                    .base_url(acquiring.clone())
                    .retry(RetryPolicy::none())
                    .build()
                    .and_then(|client| {
                        monobank::acquiring::webhook::Receiver::builder(client)
                            .deduper(Panicking)
                            .build()
                    });
                ready(receiver.map_err(laravel::Error::from))
            });
        })
        .with_routing(|routing, _| {
            routing.routes(monobank_laravel::webhook::personal_routes);
            routing.routes(monobank_laravel::webhook::acquiring_routes);
        })
        .with_events(|events, _| {
            events.listen(async |_: Event<PersonalWebhook>| -> laravel::Result<()> {
                panic!("the listener choked on {MARKER}")
            });
            events.listen(async |_: Event<AcquiringWebhook>| {});
        })
}

/// Sends one signed delivery, expects 500, and checks what the log holds of it.
async fn check(
    capture: &Capture,
    app: &Application,
    route: &str,
    headers: Vec<(&'static str, String)>,
    body: &'static str,
) {
    capture.lines.lock().unwrap().clear();
    let mut request = app
        .post(route)
        .header("sec-fetch-site", "cross-site")
        .header("content-type", "application/json");
    for (name, value) in headers {
        request = request.header(name, value);
    }
    request.body(body).await.assert_status(500);
    let lines = capture.lines.lock().unwrap().clone();
    assert!(
        lines
            .iter()
            .any(|line| line.starts_with("ERROR:") && line.contains("panicked")),
        "{route}: Laravel reports the 500 with its class: {lines:?}"
    );
    assert!(
        !lines.iter().any(|line| line.contains(MARKER)),
        "{route}: the panic's message is in the log: {lines:?}"
    );
}

#[laravel::test]
async fn a_panic_message_stays_out_of_the_laravel_log() {
    let capture = Capture::default();
    tracing::subscriber::set_global_default(capture.clone()).unwrap();

    let personal = || {
        use k256::ecdsa::signature::Signer as _;
        let signature: k256::ecdsa::Signature = personal_key().sign(PERSONAL_BODY.as_bytes());
        vec![
            ("x-key-id", PERSONAL_KEY_ID.to_owned()),
            ("x-sign", STANDARD.encode(signature.to_bytes())),
        ]
    };
    let acquiring = || {
        use p256::ecdsa::signature::Signer as _;
        let signature: p256::ecdsa::Signature = acquiring_key().sign(ACQUIRING_BODY.as_bytes());
        vec![("x-sign", STANDARD.encode(signature.to_der().as_bytes()))]
    };

    let serving = bank().await;
    let app = app(&serving).create();
    let personal_path = format!("{PERSONAL_PATH_PREFIX}/{PATH_SECRET}");
    check(&capture, &app, &personal_path, personal(), PERSONAL_BODY).await;
    let acquiring_path = format!("{ACQUIRING_PATH_PREFIX}/{PATH_SECRET}");
    check(&capture, &app, &acquiring_path, acquiring(), ACQUIRING_BODY).await;
}
