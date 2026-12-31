//! One event, one run of the handler, on axum and actix-web (`once` has the tests).

#![cfg(all(feature = "axum", feature = "actix-web"))]
#![allow(
    clippy::unwrap_used,
    reason = "helpers outside #[test] functions: clippy.toml allows unwrap only inside them"
)]

#[path = "../../monobank-core/tests/support/webhook_once.rs"]
mod once;

use std::sync::Arc;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use k256::ecdsa::signature::Signer as _;
use k256::ecdsa::{Signature, SigningKey};
use monobank_personal::webhook::{HeaderMap, Receiver, WebhookEvent};
use monobank_personal::{PublicClient, RetryPolicy};
use once::{Event, Framework, PATH, Route, Setup, Subject};
use wiremock::matchers::path;
use wiremock::{Mock, MockServer, ResponseTemplate};

struct Personal;

const KEY_ID: &str = "2626ff34473bb66260b930af946fa9641a06bcd4";

fn key(first: u8) -> SigningKey {
    let scalar: Vec<u8> = (first..first + 32).collect();
    SigningKey::from_slice(&scalar).unwrap()
}

fn body(event: Event) -> String {
    let (account, id) = match event {
        Event::First => ("account-1", "tx-1"),
        // Personal transactions have no states: another one of the same account.
        Event::NextState => ("account-1", "tx-2"),
        Event::Other => ("account-2", "tx-3"),
    };
    format!(
        r#"{{"type":"StatementItem","data":{{"account":"{account}","statementItem":{{"id":"{id}","time":1554466347,"description":"","mcc":7997,"originalMcc":7997,"hold":false,"amount":-95000,"operationAmount":-95000,"currencyCode":980,"commissionRate":0,"cashbackAmount":19000,"balance":10050000}}}}}}"#
    )
}

fn sign(key: &SigningKey, body: &str) -> HeaderMap {
    let signature: Signature = key.sign(body.as_bytes());
    let mut headers = HeaderMap::new();
    let value = STANDARD.encode(signature.to_bytes());
    headers.insert("x-sign", value.parse().unwrap());
    headers.insert("x-key-id", KEY_ID.parse().unwrap());
    headers
}

impl Subject for Personal {
    const IN_TURN: bool = false;

    async fn route(setup: Setup) -> Route {
        let server = MockServer::start().await;
        let point = key(1).verifying_key().to_sec1_point(false);
        let answer = serde_json::json!({
            "serverKeyId": KEY_ID,
            "serverPubKey": STANDARD.encode(point.as_bytes()),
            "serverTimeMsec": 1_755_509_467_397_i64,
        });
        Mock::given(path("/bank/sync"))
            .respond_with(ResponseTemplate::new(200).set_body_json(answer))
            .mount(&server)
            .await;
        let client = PublicClient::builder()
            .base_url(server.uri())
            .retry(RetryPolicy::none())
            .build()
            .unwrap();
        let receiver = Receiver::builder()
            .key_client(client)
            .deduper(setup.store)
            .handler_timeout(setup.handler_timeout.unwrap_or_default())
            .build()
            .unwrap();
        // The key is fetched for the first signature that could be the bank's; this one
        // is not, so it leaves nothing behind.
        let body = body(Event::First);
        let forged = receiver
            .receive(&sign(&key(101), &body), body.as_bytes())
            .await;
        assert_eq!(forged.unwrap_err().status(), 401);
        assert!(receiver.cached_key().is_some());
        tokio::time::pause();
        let script = setup.script;
        let handler = move |_: WebhookEvent| Arc::clone(&script).run();
        let waits = receiver.clone();
        let wait = move |limit| -> std::pin::Pin<Box<dyn Future<Output = usize>>> {
            let waits = waits.clone();
            Box::pin(async move { waits.wait_for_handlers(limit).await })
        };
        match setup.framework {
            Framework::Axum => Route::axum(receiver.into_router(handler), wait, server),
            Framework::Actix => {
                Route::actix(receiver.into_actix_resource(PATH, handler), wait, server).await
            }
        }
    }

    fn signed(event: Event) -> (HeaderMap, String) {
        let body = body(event);
        (sign(&key(1), &body), body)
    }

    fn forged(event: Event) -> [(HeaderMap, String); 3] {
        let body = body(event);
        [
            (HeaderMap::new(), body.clone()),
            (sign(&key(1), "another body"), body.clone()),
            (sign(&key(101), &body), body),
        ]
    }
}

once::on_each_framework!(Personal);
