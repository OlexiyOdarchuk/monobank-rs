//! What the Laravel log keeps of a business delivery refused because the token lookup
//! failed: the 503, and nothing of the lookup's error, which may name the store's host or
//! credentials (decision of 2026-12-23 in #202, owner may overrule).
//!
//! Its own test binary: the handler runs on another thread than the test, so the log is
//! caught by a process-wide subscriber, which no other test may share.

#![cfg(feature = "business")]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "helpers outside #[test] functions: clippy.toml allows them only inside"
)]

mod support;

use std::fmt::Write as _;
use std::future::ready;

use hmac::{Hmac, KeyInit as _, Mac as _};
use laravel::container::Container;
use laravel::event::Event;
use laravel::testing::prelude::*;
use monobank::Secret;
use monobank_laravel::webhook::BUSINESS_PATH;
use monobank_laravel::{BusinessWebhook, BusinessWebhookTokens, MonobankServiceProvider};
use sha2::Sha256;
use support::{Capture, VARIABLES};

const SIGNING_SECRET: &str = "synthetic signing secret";
const STORE_ERROR: &str = "tokens-db.internal:5432 refused";
const BODY: &str = r#"{"version":1,"payment":{"id":"pay","time":1789043696,"amount":10.00,"currencyCode":"UAH","reverse":false,"status":"DONE"}}"#;

fn signed() -> Vec<(&'static str, String)> {
    let time = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    // The ids are UUIDs: the tokens are asked for only once the headers are well formed.
    let (event, delivery, kind) = (
        "11111111-1111-4111-8111-111111111111",
        "22222222-2222-4222-8222-222222222222",
        "payment.incoming",
    );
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
    vec![
        ("authorization", "Bearer synthetic-token".into()),
        ("content-type", "application/json".into()),
        ("x-bank-event-id", event.into()),
        ("x-bank-delivery-id", delivery.into()),
        ("x-bank-event-type", kind.into()),
        ("x-bank-timestamp", time.to_string()),
        ("x-bank-signature-version", "1".into()),
        ("x-bank-signature", signature),
    ]
}

#[laravel::test]
async fn a_failing_token_store_stays_out_of_the_laravel_log() {
    let capture = Capture::default();
    tracing::subscriber::set_global_default(capture.clone()).unwrap();
    let app = Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_envs(VARIABLES.map(|name| (name, "null")))
        .with_env("MONOBANK_BUSINESS_WEBHOOK_SIGNING_SECRET", SIGNING_SECRET)
        .with_providers(|providers| {
            providers.add(MonobankServiceProvider);
        })
        .with_services(|app| {
            app.singleton(|_: Container| {
                ready(Ok(BusinessWebhookTokens::try_new(|| {
                    Err::<Vec<Secret>, _>(std::io::Error::other(STORE_ERROR))
                })))
            });
        })
        .with_routing(|routing, _| {
            routing.routes(monobank_laravel::webhook::business_routes);
        })
        // The route needs a listener; the delivery is refused before it would run.
        .with_events(|events, _| {
            events.listen(|_: Event<BusinessWebhook>| ready(laravel::Result::Ok(())));
        })
        .create();

    let mut request = app
        .post(BUSINESS_PATH)
        .header("sec-fetch-site", "cross-site");
    for (name, value) in signed() {
        request = request.header(name, value);
    }
    request.body(BODY.to_owned()).await.assert_status(503);

    let lines = capture.lines.lock().unwrap().clone();
    assert!(
        lines
            .iter()
            .any(|line| line.starts_with("ERROR:") && line.contains("no access token in force")),
        "Laravel reports the 503: {lines:?}"
    );
    assert!(
        !lines.iter().any(|line| line.contains(STORE_ERROR)),
        "{lines:?}"
    );
}
