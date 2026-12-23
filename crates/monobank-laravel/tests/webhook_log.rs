//! What the Laravel log keeps of a delivery answered 503 because the bank's key could not
//! be fetched or the deduper's store failed: the kind of failure, and nothing of its
//! sources, which may name hosts, URLs, credentials or quote a body (#209).
//!
//! Its own test binary: the handler runs on another thread than the test, so the log is
//! caught by a process-wide subscriber, which no other test may share. One test for the
//! same reason.

#![cfg(all(feature = "personal", feature = "acquiring", feature = "installment"))]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "helpers outside #[test] functions: clippy.toml allows them only inside"
)]

mod support;

use std::future::{Future, ready};
use std::pin::Pin;
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use hmac::{Hmac, KeyInit as _, Mac as _};
use laravel::container::Container;
use laravel::event::Event;
use laravel::foundation::ApplicationBuilder;
use laravel::testing::prelude::*;
use monobank::RetryPolicy;
use monobank::webhook::{Claim, ClaimToken, Deduper};
use monobank_laravel::webhook::{ACQUIRING_PATH_PREFIX, INSTALLMENT_PATH, PERSONAL_PATH_PREFIX};
use monobank_laravel::{
    AcquiringWebhook, InstallmentCallback, MonobankServiceProvider, PersonalWebhook,
};
use sha2::Sha256;
use support::{Capture, VARIABLES};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

/// What must not reach the log: it stands for a host, a URL or a body in a source.
const SOURCE: &str = "cache.internal:6379 password=hunter2 refused";
const PATH_SECRET: &str = "path-secret_0123456789abcdefghijklmnop";
const KEY_KIND: &str = "the bank's webhook key is not available yet";
const DEDUPER_KIND: &str = "the webhook deduper failed";

const PERSONAL_BODY: &str = r#"{"type":"StatementItem","data":{"account":"kKGVoZuHWzqVoZuH","statementItem":{"id":"ZuHWzqkKGVo=","time":1554466347,"description":"coffee","mcc":7997,"originalMcc":7997,"hold":false,"amount":-95000,"operationAmount":-95000,"currencyCode":980,"commissionRate":0,"cashbackAmount":19000,"balance":10050000}}}"#;
const PERSONAL_KEY_ID: &str = "2626ff34473bb66260b930af946fa9641a06bcd4";
const ACQUIRING_BODY: &str = r#"{"invoiceId":"p2_9ZgpZVsl3","status":"success","amount":4200,"ccy":980,"modifiedDate":"2026-12-16T10:01:00Z"}"#;
const INSTALLMENT_BODY: &str = r#"{"order_id":"fa4a8249-336e-4e6d-9b85-79bc8be62377","state":"IN_PROCESS","order_sub_state":"WAITING_FOR_STORE_CONFIRM"}"#;
const STORE_SECRET: &str = "synthetic-store-secret";

/// What the `Deduper` trait's methods return; the facade does not export the alias.
type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// A deduper whose store is down.
struct Broken;

fn down<T: Send + 'static>() -> BoxFuture<'static, monobank::Result<T>> {
    Box::pin(ready(Err(monobank::Error::Deduper(SOURCE.into()))))
}

impl Deduper for Broken {
    fn claim<'a>(&'a self, _: &'a str, _: Duration) -> BoxFuture<'a, monobank::Result<Claim>> {
        down()
    }

    fn confirm<'a>(&'a self, _: &'a str) -> BoxFuture<'a, monobank::Result<()>> {
        down()
    }

    fn release<'a>(&'a self, _: &'a str, _: &'a ClaimToken) -> BoxFuture<'a, monobank::Result<()>> {
        down()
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

/// A bank whose key endpoints fail with a text of their own, which the SDK's error keeps.
async fn failing_bank() -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(500).set_body_json(serde_json::json!({
            "errorDescription": SOURCE,
            "errCode": "INTERNAL",
            "errText": SOURCE,
        })))
        .mount(&server)
        .await;
    server
}

/// An app with the provider, the three routes and receivers of its own: their keys come
/// from `bank` and their claims go to [`Broken`].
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
                            .deduper(Broken)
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
                            .deduper(Broken)
                            .build()
                    });
                ready(receiver.map_err(laravel::Error::from))
            });
            app.singleton(|_: Container| {
                let client = monobank::installment::Client::new("synthetic-store", STORE_SECRET);
                let receiver = monobank::installment::webhook::Receiver::builder(client)
                    .deduper(Broken)
                    .build();
                ready(receiver.map_err(laravel::Error::from))
            });
        })
        .with_routing(|routing, _| {
            routing.routes(monobank_laravel::webhook::personal_routes);
            routing.routes(monobank_laravel::webhook::acquiring_routes);
            routing.routes(monobank_laravel::webhook::installment_routes);
        })
        .with_events(|events, _| {
            events.listen(async |_: Event<PersonalWebhook>| {});
            events.listen(async |_: Event<AcquiringWebhook>| {});
            events.listen(async |_: Event<InstallmentCallback>| {});
        })
}

/// Sends one signed delivery, expects 503, and checks what the log holds of it.
async fn check(
    capture: &Capture,
    app: &Application,
    route: &str,
    headers: Vec<(&'static str, String)>,
    body: &'static str,
    kind: &str,
) {
    capture.lines.lock().unwrap().clear();
    let mut request = app
        .post(route)
        .header("sec-fetch-site", "cross-site")
        .header("content-type", "application/json");
    for (name, value) in headers {
        request = request.header(name, value);
    }
    request.body(body).await.assert_status(503);

    let lines = capture.lines.lock().unwrap().clone();
    assert!(
        lines
            .iter()
            .any(|line| line.starts_with("ERROR:") && line.contains(kind)),
        "{route}: Laravel reports the 503: {lines:?}"
    );
    // The report line has no status; Laravel's access line of the request has it.
    let access = format!("DEBUG: message=POST {route} 503 ");
    assert!(
        lines
            .iter()
            .any(|line| line.starts_with(&access) && line.contains(" status=503 ")),
        "{route}: Laravel logs the status: {lines:?}"
    );
    // One line is not the route's: monobank-core's own warning about a failed key fetch,
    // written by the fetch itself with the bank's answer.
    assert!(
        !lines
            .iter()
            .filter(|line| !line.contains("fetching the bank's webhook key failed"))
            .any(|line| line.contains(SOURCE)),
        "{route}: {lines:?}"
    );
}

#[laravel::test]
async fn error_sources_stay_out_of_the_laravel_log() {
    let capture = Capture::default();
    tracing::subscriber::set_global_default(capture.clone()).unwrap();

    let personal_path = format!("{PERSONAL_PATH_PREFIX}/{PATH_SECRET}");
    let personal = || {
        use k256::ecdsa::signature::Signer as _;
        let signature: k256::ecdsa::Signature = personal_key().sign(PERSONAL_BODY.as_bytes());
        vec![
            ("x-key-id", PERSONAL_KEY_ID.to_owned()),
            ("x-sign", STANDARD.encode(signature.to_bytes())),
        ]
    };
    let acquiring_path = format!("{ACQUIRING_PATH_PREFIX}/{PATH_SECRET}");
    let acquiring = || {
        use p256::ecdsa::signature::Signer as _;
        let signature: p256::ecdsa::Signature = acquiring_key().sign(ACQUIRING_BODY.as_bytes());
        vec![("x-sign", STANDARD.encode(signature.to_der().as_bytes()))]
    };
    let installment = || {
        let mut mac = Hmac::<Sha256>::new_from_slice(STORE_SECRET.as_bytes()).unwrap();
        mac.update(INSTALLMENT_BODY.as_bytes());
        vec![("signature", STANDARD.encode(mac.finalize().into_bytes()))]
    };

    let failing = failing_bank().await;
    let without_keys = app(&failing).create();
    for (route, headers, body) in [
        (&personal_path, personal(), PERSONAL_BODY),
        (&acquiring_path, acquiring(), ACQUIRING_BODY),
    ] {
        check(&capture, &without_keys, route, headers, body, KEY_KIND).await;
    }

    let serving = bank().await;
    let with_keys = app(&serving).create();
    for (route, headers, body) in [
        (&personal_path, personal(), PERSONAL_BODY),
        (&acquiring_path, acquiring(), ACQUIRING_BODY),
        (
            &INSTALLMENT_PATH.to_owned(),
            installment(),
            INSTALLMENT_BODY,
        ),
    ] {
        check(&capture, &with_keys, route, headers, body, DEDUPER_KIND).await;
    }

    #[cfg(feature = "business")]
    business(&capture).await;
}

/// The corp-api route's deduper; its token store is `business_webhook_log.rs`'s.
#[cfg(feature = "business")]
async fn business(capture: &Capture) {
    use std::fmt::Write as _;

    use monobank::Secret;
    use monobank::business::webhook::Receiver;
    use monobank_laravel::BusinessWebhook;
    use monobank_laravel::webhook::BUSINESS_PATH;

    const SIGNING_SECRET: &str = "synthetic signing secret";
    const BODY: &str = r#"{"version":1,"payment":{"id":"pay","time":1789043696,"amount":10.00,"currencyCode":"UAH","reverse":false,"status":"DONE"}}"#;
    let time = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let event = "8e2dfb3c-b479-4623-a239-b0cc1b850d41";
    let delivery = "c886ec90-a348-42ad-8340-f8fa25807ec9";
    let kind = "payment.incoming";
    let mut mac = Hmac::<Sha256>::new_from_slice(SIGNING_SECRET.as_bytes()).unwrap();
    mac.update(format!("{time}.{event}.{delivery}.{kind}.").as_bytes());
    mac.update(BODY.as_bytes());
    let signature = mac
        .finalize()
        .into_bytes()
        .iter()
        .fold(String::new(), |mut hex, byte| {
            write!(hex, "{byte:02x}").unwrap();
            hex
        });
    let headers = vec![
        ("authorization", "Bearer synthetic-token".into()),
        ("x-bank-event-id", event.into()),
        ("x-bank-delivery-id", delivery.into()),
        ("x-bank-event-type", kind.into()),
        ("x-bank-timestamp", time.to_string()),
        ("x-bank-signature-version", "1".into()),
        ("x-bank-signature", signature),
    ];

    let app = Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_envs(VARIABLES.map(|name| (name, "null")))
        .with_providers(|providers| {
            providers.add(MonobankServiceProvider);
        })
        .with_services(|app| {
            app.singleton(|_: Container| {
                let receiver = Receiver::builder(Secret::from(SIGNING_SECRET), || {
                    Some(Secret::from("synthetic-token"))
                })
                .deduper(Broken)
                .build();
                ready(receiver.map_err(laravel::Error::from))
            });
        })
        .with_routing(|routing, _| {
            routing.routes(monobank_laravel::webhook::business_routes);
        })
        .with_events(|events, _| {
            events.listen(async |_: Event<BusinessWebhook>| {});
        })
        .create();
    check(capture, &app, BUSINESS_PATH, headers, BODY, DEDUPER_KIND).await;
}
