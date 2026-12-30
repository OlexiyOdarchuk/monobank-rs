//! One webhook, one run of the handler, on axum and actix-web (`once` has the tests).

#![cfg(all(feature = "axum", feature = "actix-web"))]
#![allow(
    clippy::unwrap_used,
    reason = "helpers outside #[test] functions: clippy.toml allows unwrap only inside them"
)]

#[path = "../../monobank-core/tests/support/webhook_once.rs"]
mod once;

use std::sync::Arc;

mod support;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use monobank_acquiring::invoice::Invoice;
use monobank_acquiring::webhook::{HeaderMap, Receiver};
use once::{Event, Framework, PATH, Route, Setup, Subject};
use p256::ecdsa::signature::Signer as _;
use p256::ecdsa::{Signature, SigningKey};
use p256::pkcs8::{EncodePublicKey as _, LineEnding};
use support::setup;

struct Acquiring;

fn key(first: u8) -> SigningKey {
    let scalar: Vec<u8> = (first..first + 32).collect();
    SigningKey::from_slice(&scalar).unwrap()
}

fn body(event: Event) -> String {
    let (invoice, status) = match event {
        Event::First => ("invoice-1", "processing"),
        Event::NextState => ("invoice-1", "success"),
        Event::Other => ("invoice-2", "processing"),
    };
    format!(
        r#"{{"invoiceId":"{invoice}","status":"{status}","amount":4200,"ccy":980,"modifiedDate":"2026-12-16T10:01:00Z"}}"#
    )
}

fn sign(key: &SigningKey, body: &str) -> HeaderMap {
    let signature: Signature = key.sign(body.as_bytes());
    let mut headers = HeaderMap::new();
    let value = STANDARD.encode(signature.to_der().as_bytes());
    headers.insert("x-sign", value.parse().unwrap());
    headers
}

impl Subject for Acquiring {
    const IN_TURN: bool = true;

    async fn route(setup_: Setup) -> Route {
        let (server, client) = setup().await;
        let pem = key(1).verifying_key().to_public_key_pem(LineEnding::LF);
        let answer = format!(r#"{{"key":"{}"}}"#, STANDARD.encode(pem.unwrap()));
        support::mount(&server, "GET", "/api/merchant/pubkey", 200, &answer).await;
        let receiver = Receiver::builder(client)
            .deduper(setup_.store)
            .handler_timeout(setup_.handler_timeout.unwrap_or_default())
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
        let script = setup_.script;
        let handler = move |_: Invoice| Arc::clone(&script).run();
        let waits = receiver.clone();
        let wait = move |limit| -> std::pin::Pin<Box<dyn Future<Output = usize>>> {
            let waits = waits.clone();
            Box::pin(async move { waits.wait_for_handlers(limit).await })
        };
        match setup_.framework {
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

once::on_each_framework!(Acquiring);
