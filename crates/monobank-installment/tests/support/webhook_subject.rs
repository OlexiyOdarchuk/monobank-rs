//! How the bank of this API signs, for the shared tests of the webhook routes (`once`).

#![allow(dead_code, reason = "each test binary uses a part of it")]
#![allow(
    clippy::unwrap_used,
    reason = "helpers outside #[test] functions: clippy.toml allows unwrap only inside them"
)]

#[path = "../../../monobank-core/tests/support/webhook_once.rs"]
pub(crate) mod once;

use std::sync::Arc;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use hmac::{Hmac, KeyInit as _, Mac as _};
use monobank_installment::webhook::{HeaderMap, Receiver};
use monobank_installment::{Client, OrderStateInfo};
use once::{Event, Framework, Odd, PATH, Route, Setup, Signer, Subject};
use sha2::Sha256;

const SECRET: &str = "secret_98765432--123-123";

pub(crate) struct Installment;

fn signature(secret: &str, body: &str) -> HeaderMap {
    let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes()).unwrap();
    mac.update(body.as_bytes());
    let mut headers = HeaderMap::new();
    let value = STANDARD.encode(mac.finalize().into_bytes());
    headers.insert("signature", value.parse().unwrap());
    headers
}

impl Subject for Installment {
    const API: &'static str = "installment";
    const IN_TURN: bool = true;
    const ODD: Odd = Odd::Refused;

    async fn route(setup: Setup) -> Route {
        let receiver = Receiver::builder(Client::new("store", SECRET))
            .deduper(setup.store)
            .on_notice(setup.notices.hook())
            .handler_timeout(setup.handler_timeout.unwrap_or_default())
            .build()
            .unwrap();
        tokio::time::pause();
        let script = setup.script;
        let handler = move |_: OrderStateInfo| Arc::clone(&script).run(true);
        let waits = receiver.clone();
        let wait = move |limit| -> std::pin::Pin<Box<dyn Future<Output = usize>>> {
            let waits = waits.clone();
            Box::pin(async move { waits.wait_for_handlers(limit).await })
        };
        match setup.framework {
            Framework::Axum => Route::axum(receiver.into_router(handler), wait, ()),
            Framework::Actix => {
                Route::actix(receiver.into_actix_resource(PATH, handler), wait, ()).await
            }
            Framework::ActixSocket => {
                let resource = move || receiver.clone().into_actix_resource(PATH, handler.clone());
                Route::actix_socket(resource, wait, ())
            }
        }
    }

    fn body(event: Event) -> String {
        let (order, state, sub_state) = match event {
            Event::First => ("order-1", "IN_PROCESS", "WAITING_FOR_STORE_CONFIRM"),
            Event::NextState => ("order-1", "FAIL", "CONFIRM_TIME_EXPIRED"),
            Event::Other => ("order-2", "IN_PROCESS", "WAITING_FOR_STORE_CONFIRM"),
        };
        format!(r#"{{"order_id":"{order}","state":"{state}","order_sub_state":"{sub_state}"}}"#)
    }

    fn sign(signer: Signer, body: &str) -> HeaderMap {
        match signer {
            Signer::Bank => signature(SECRET, body),
            Signer::Stranger => signature("another store's secret", body),
            Signer::Nobody => HeaderMap::new(),
        }
    }

    fn misread(value: &str) -> String {
        Self::body(Event::First).replacen(r#""order-1""#, value, 1)
    }

    fn odd_bodies() -> Vec<String> {
        let whole = Self::body(Event::First);
        let but = |from: &str, to: &str| {
            assert!(whole.contains(from), "{from}");
            whole.replacen(from, to, 1)
        };
        vec![
            "not json".to_owned(),
            "{}".to_owned(),
            but(r#""order_id":"order-1","#, ""),
            but(r#""order-1""#, r#"" ""#),
            but(r#""order-1""#, "null"),
            but(r#""IN_PROCESS""#, r#""""#),
            but(r#""IN_PROCESS""#, "7"),
            but(
                r#""order_id":"order-1""#,
                r#""order_id":"order-1","order_id":"order-2""#,
            ),
            but(
                r#""state":"IN_PROCESS""#,
                r#""state":"FAIL","state":"IN_PROCESS""#,
            ),
        ]
    }
}
