//! One callback, one run of the handler, on axum and actix-web (`once` has the tests).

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
use hmac::{Hmac, KeyInit as _, Mac as _};
use monobank_installment::webhook::{HeaderMap, Receiver};
use monobank_installment::{Client, OrderStateInfo};
use once::{Event, Framework, PATH, Route, Setup, Subject};
use sha2::Sha256;

const SECRET: &str = "secret_98765432--123-123";

struct Installment;

fn body(event: Event) -> String {
    let (order, state, sub_state) = match event {
        Event::First => ("order-1", "IN_PROCESS", "WAITING_FOR_STORE_CONFIRM"),
        Event::NextState => ("order-1", "FAIL", "CONFIRM_TIME_EXPIRED"),
        Event::Other => ("order-2", "IN_PROCESS", "WAITING_FOR_STORE_CONFIRM"),
    };
    format!(r#"{{"order_id":"{order}","state":"{state}","order_sub_state":"{sub_state}"}}"#)
}

fn signature(secret: &str, body: &str) -> HeaderMap {
    let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes()).unwrap();
    mac.update(body.as_bytes());
    let mut headers = HeaderMap::new();
    let value = STANDARD.encode(mac.finalize().into_bytes());
    headers.insert("signature", value.parse().unwrap());
    headers
}

impl Subject for Installment {
    const IN_TURN: bool = true;

    async fn route(setup: Setup) -> Route {
        let receiver = Receiver::builder(Client::new("store", SECRET))
            .deduper(setup.store)
            .handler_timeout(setup.handler_timeout.unwrap_or_default())
            .build()
            .unwrap();
        tokio::time::pause();
        let script = setup.script;
        let handler = move |_: OrderStateInfo| Arc::clone(&script).run();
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
        }
    }

    fn signed(event: Event) -> (HeaderMap, String) {
        let body = body(event);
        (signature(SECRET, &body), body)
    }

    fn forged(event: Event) -> [(HeaderMap, String); 3] {
        let body = body(event);
        [
            (HeaderMap::new(), body.clone()),
            (signature(SECRET, "another body"), body.clone()),
            (signature("another store's secret", &body), body),
        ]
    }
}

once::on_each_framework!(Installment);
