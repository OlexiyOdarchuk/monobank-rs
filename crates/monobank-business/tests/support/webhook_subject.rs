//! How the bank of this API signs, for the shared tests of the webhook routes (`once`).

#![allow(dead_code, reason = "each test binary uses a part of it")]
#![allow(
    clippy::unwrap_used,
    reason = "helpers outside #[test] functions: clippy.toml allows unwrap only inside them"
)]

#[path = "../../../monobank-core/tests/support/webhook_once.rs"]
pub(crate) mod once;

use std::sync::Arc;

use std::fmt::Write as _;

use hmac::{Hmac, KeyInit as _, Mac as _};
use jiff::Timestamp;
use monobank_business::Secret;
use monobank_business::webhook::{HeaderMap, Receiver, WebhookEvent};
use once::{Event, Framework, Odd, PATH, Route, Setup, Signer, Subject};
use sha2::Sha256;

const KEY: &str = "synthetic signing secret";
const TOKEN: &str = "synthetic-token";

pub(crate) struct Business;

fn sign(token: &str, key: &str, body: &str) -> HeaderMap {
    let time = Timestamp::now().as_second().to_string();
    let event = "8e2dfb3c-b479-4623-a239-b0cc1b850d41";
    let delivery = "c886ec90-a348-42ad-8340-f8fa25807ec9";
    let kind = "payment.incoming";
    let mut mac = Hmac::<Sha256>::new_from_slice(key.as_bytes()).unwrap();
    mac.update(format!("{time}.{event}.{delivery}.{kind}.{body}").as_bytes());
    let tag = mac.finalize().into_bytes();
    let tag = tag.iter().fold(String::new(), |mut hex, byte| {
        let _ = write!(hex, "{byte:02x}");
        hex
    });
    let mut headers = HeaderMap::new();
    for (name, value) in [
        ("authorization", format!("Bearer {token}")),
        ("content-type", "application/json".to_owned()),
        ("x-bank-event-id", event.to_owned()),
        ("x-bank-delivery-id", delivery.to_owned()),
        ("x-bank-event-type", kind.to_owned()),
        ("x-bank-timestamp", time),
        ("x-bank-signature-version", "1".to_owned()),
        ("x-bank-signature", tag),
    ] {
        headers.insert(name, value.parse().unwrap());
    }
    headers
}

impl Subject for Business {
    const API: &'static str = "business";
    const IN_TURN: bool = true;
    const ODD: Odd = Odd::Unparsed;

    async fn route(setup: Setup) -> Route {
        let receiver = Receiver::builder(Secret::new(KEY), || Some(Secret::new(TOKEN)))
            .deduper(setup.store)
            .on_notice(setup.notices.hook())
            .handler_timeout(setup.handler_timeout.unwrap_or_default())
            .build()
            .unwrap();
        tokio::time::pause();
        let script = setup.script;
        let handler = move |event: WebhookEvent| {
            Arc::clone(&script).run(matches!(event, WebhookEvent::Payment(_)))
        };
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
        let (id, status) = match event {
            Event::First => ("payment-1", "PENDING"),
            Event::NextState => ("payment-1", "DONE"),
            Event::Other => ("payment-2", "PENDING"),
        };
        format!(
            r#"{{"version":1,"payment":{{"id":"{id}","time":1789043696,"amount":1500.00,"currencyCode":"UAH","reverse":false,"status":"{status}"}}}}"#
        )
    }

    fn sign(signer: Signer, body: &str) -> HeaderMap {
        // The token is right in all three, so only the signature tells.
        match signer {
            Signer::Bank => sign(TOKEN, KEY, body),
            Signer::Stranger => sign(TOKEN, "another secret", body),
            Signer::Nobody => {
                let mut headers = sign(TOKEN, KEY, body);
                headers.remove("x-bank-signature");
                headers
            }
        }
    }

    fn misread(value: &str) -> String {
        Self::body(Event::First).replacen(r#""payment-1""#, value, 1)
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
            but(r#""id":"payment-1","#, ""),
            but(r#""payment-1""#, r#""""#),
            but(r#""amount":1500.00,"#, ""),
            but("1500.00", "null"),
            but(r#""currencyCode":"UAH","#, ""),
            but(r#""UAH""#, r#""000""#),
            but(r#""UAH""#, r#""1000""#),
            but(r#","status":"PENDING""#, ""),
            but(r#""PENDING""#, "null"),
            but(r#""payment":{"#, r#""payment":{},"payment":{"#),
            but(r#""version":1"#, r#""version":1,"version":1"#),
            but(r#""amount":1500.00"#, r#""amount":1500.00,"amount":1.00"#),
            but(
                r#""id":"payment-1""#,
                r#""id":"payment-1","id":"payment-2""#,
            ),
            but(
                r#""status":"PENDING""#,
                r#""status":"PENDING","status":"DONE""#,
            ),
        ]
    }
}
