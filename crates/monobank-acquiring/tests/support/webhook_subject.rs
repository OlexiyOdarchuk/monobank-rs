//! How the bank of this API signs, for the shared tests of the webhook routes (`once`).

#![allow(dead_code, reason = "each test binary uses a part of it")]
#![allow(
    clippy::unwrap_used,
    reason = "helpers outside #[test] functions: clippy.toml allows unwrap only inside them"
)]

#[path = "../../../monobank-core/tests/support/webhook_once.rs"]
pub(crate) mod once;

use std::sync::Arc;

#[path = "mod.rs"]
mod support;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use monobank_acquiring::webhook::{HeaderMap, Receiver, WebhookEvent};
use once::{Event, Framework, Odd, PATH, Route, Setup, Signer, Subject};
use p256::ecdsa::signature::Signer as _;
use p256::ecdsa::{Signature, SigningKey};
use p256::pkcs8::{EncodePublicKey as _, LineEnding};
use support::setup;

pub(crate) struct Acquiring;

fn key(first: u8) -> SigningKey {
    let scalar: Vec<u8> = (first..first + 32).collect();
    SigningKey::from_slice(&scalar).unwrap()
}

fn sign(key: &SigningKey, body: &str) -> HeaderMap {
    let signature: Signature = key.sign(body.as_bytes());
    let mut headers = HeaderMap::new();
    let value = STANDARD.encode(signature.to_der().as_bytes());
    headers.insert("x-sign", value.parse().unwrap());
    headers
}

impl Subject for Acquiring {
    const API: &'static str = "acquiring";
    const IN_TURN: bool = true;
    const ODD: Odd = Odd::Unparsed;

    async fn route(setup_: Setup) -> Route {
        let (server, client) = setup().await;
        let pem = key(1).verifying_key().to_public_key_pem(LineEnding::LF);
        let answer = format!(r#"{{"key":"{}"}}"#, STANDARD.encode(pem.unwrap()));
        support::mount(&server, "GET", "/api/merchant/pubkey", 200, &answer).await;
        let receiver = Receiver::builder(client)
            .deduper(setup_.store)
            .on_notice(setup_.notices.hook())
            .handler_timeout(setup_.handler_timeout.unwrap_or_default())
            .build()
            .unwrap();
        // The key is fetched for the first signature that could be the bank's; this one
        // is not, so it leaves nothing behind.
        let body = Self::body(Event::First);
        let forged = receiver
            .receive(&sign(&key(101), &body), body.as_bytes())
            .await;
        assert_eq!(forged.unwrap_err().status(), 401);
        assert!(receiver.cached_key().is_some());
        tokio::time::pause();
        let script = setup_.script;
        let handler =
            move |event: WebhookEvent| Arc::clone(&script).run(event.as_invoice().is_some());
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
            Framework::ActixSocket => {
                let resource = move || receiver.clone().into_actix_resource(PATH, handler.clone());
                Route::actix_socket(resource, wait, server)
            }
        }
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

    fn sign(signer: Signer, body: &str) -> HeaderMap {
        match signer {
            Signer::Bank => sign(&key(1), body),
            Signer::Stranger => sign(&key(101), body),
            Signer::Nobody => HeaderMap::new(),
        }
    }

    fn misread(value: &str) -> String {
        Self::body(Event::First).replacen("4200", value, 1)
    }

    fn odd_bodies() -> Vec<String> {
        let whole = Self::body(Event::First);
        let but = |from: &str, to: &str| {
            assert!(whole.contains(from), "{from}");
            whole.replacen(from, to, 1)
        };
        let refund = |ccy: &str| {
            let item = format!(r#"{{"status":"success","amount":4200,"ccy":{ccy}}}"#);
            but(
                r#""ccy":980"#,
                &format!(r#""ccy":980,"cancelList":[{item}]"#),
            )
        };
        vec![
            "not json".to_owned(),
            "{}".to_owned(),
            but(r#""invoiceId":"invoice-1","#, ""),
            but(r#""invoice-1""#, r#""""#),
            but(r#""status":"processing","#, ""),
            but(r#""processing""#, r#"" ""#),
            but(r#""amount":4200,"#, ""),
            but("4200", "null"),
            but("4200", r#""4200""#),
            but(r#","ccy":980"#, ""),
            but("980", "null"),
            but("980", "0"),
            but("980", "1000"),
            refund("1000"),
            // No currency code is negative or that large.
            but("980", "-5"),
            but("980", "3000000000"),
            refund("-5"),
            refund("3000000000"),
            but(r#""amount":4200"#, r#""amount":4200,"amount":1"#),
            but(
                r#""status":"processing""#,
                r#""status":"processing","status":"success""#,
            ),
            but(
                r#""invoiceId":"invoice-1""#,
                r#""invoiceId":"invoice-1","invoiceId":"invoice-2""#,
            ),
        ]
    }
}
