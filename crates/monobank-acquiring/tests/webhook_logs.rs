//! A rejected webhook is logged by its variant and status, and nothing from the
//! request (body, ids, the handler's error) reaches `tracing`.
//!
//! Its own test binary: the subscriber is installed for this thread only, and no other
//! test should share the callsite cache with it.

#![allow(
    clippy::unwrap_used,
    reason = "helpers outside #[test] functions: clippy.toml allows unwrap only inside them"
)]

mod support;

use std::fmt::{self, Write as _};
use std::sync::{Arc, Mutex};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use monobank_acquiring::webhook::{Delivery, HeaderMap, Receiver};
use p256::ecdsa::signature::Signer as _;
use p256::ecdsa::{Signature, SigningKey};
use p256::pkcs8::{EncodePublicKey as _, LineEnding};
use support::setup;
use tracing::field::{Field, Visit};
use tracing::span::{Attributes, Id, Record};
use tracing::{Event, Level, Metadata, Subscriber};

/// Writes every event as a line of text: its level and its fields.
#[derive(Clone, Default)]
struct Capture {
    lines: Arc<Mutex<Vec<String>>>,
}

struct Line(String);

impl Visit for Line {
    fn record_debug(&mut self, field: &Field, value: &dyn fmt::Debug) {
        let _ = write!(self.0, " {}={:?}", field.name(), value);
    }
}

impl Subscriber for Capture {
    fn enabled(&self, _: &Metadata<'_>) -> bool {
        true
    }

    fn new_span(&self, attrs: &Attributes<'_>) -> Id {
        let mut line = Line(format!("span {}:", attrs.metadata().name()));
        attrs.record(&mut line);
        self.lines.lock().unwrap().push(line.0);
        Id::from_u64(1)
    }

    fn record(&self, _: &Id, values: &Record<'_>) {
        let mut line = Line("record:".to_owned());
        values.record(&mut line);
        self.lines.lock().unwrap().push(line.0);
    }

    fn record_follows_from(&self, _: &Id, _: &Id) {}

    fn event(&self, event: &Event<'_>) {
        let level = *event.metadata().level();
        let mut line = Line(format!("{level}:"));
        event.record(&mut line);
        self.lines.lock().unwrap().push(line.0);
    }

    fn enter(&self, _: &Id) {}

    fn exit(&self, _: &Id) {}
}

fn signed(signer: &SigningKey, body: &str) -> HeaderMap {
    let signature: Signature = signer.sign(body.as_bytes());
    let mut headers = HeaderMap::new();
    let value = STANDARD.encode(signature.to_der().as_bytes());
    headers.insert("x-sign", value.parse().unwrap());
    headers
}

const SECRETS: [&str; 4] = ["ID-SECRET", "BODY-SECRET", "HANDLER-SECRET", "QUERY-SECRET"];

#[tokio::test]
async fn rejections_are_logged_by_variant_and_status_only() {
    let capture = Capture::default();
    let _guard = tracing::subscriber::set_default(capture.clone());

    let signer = SigningKey::from_slice(&(1..=32).collect::<Vec<u8>>()).unwrap();
    let pem = signer
        .verifying_key()
        .to_public_key_pem(LineEnding::LF)
        .unwrap();
    let (server, client) = setup().await;
    let answer = format!(r#"{{"key":"{}"}}"#, STANDARD.encode(pem));
    support::mount(&server, "GET", "/api/merchant/pubkey", 200, &answer).await;
    let receiver = Receiver::new(client.clone());
    let ok = |_| async { Ok::<_, std::convert::Infallible>(()) };

    let paid = r#"{"invoiceId":"ID-SECRET","status":"success","amount":1,"ccy":980,
        "reference":"BODY-SECRET","modifiedDate":"2026-12-16T10:01:00Z"}"#;
    // 401: no signature.
    let error = receiver
        .handle(&HeaderMap::new(), paid.as_bytes(), ok)
        .await;
    assert_eq!(error.unwrap_err().status().as_u16(), 401);
    // 400: signed, not an invoice.
    let bad = r#"{"invoiceId":"","note":"BODY-SECRET QUERY-SECRET"}"#;
    let error = receiver
        .handle(&signed(&signer, bad), bad.as_bytes(), ok)
        .await;
    assert_eq!(error.unwrap_err().status().as_u16(), 400);
    // 500: the handler failed, with an error that quotes data.
    let error = receiver
        .handle(&signed(&signer, paid), paid.as_bytes(), |_| async {
            Err("HANDLER-SECRET for ID-SECRET")
        })
        .await;
    assert_eq!(error.unwrap_err().status().as_u16(), 500);
    // 413.
    let small = Receiver::builder(client)
        .max_body_bytes(16)
        .build()
        .unwrap();
    let error = small
        .handle(&signed(&signer, paid), paid.as_bytes(), ok)
        .await;
    assert_eq!(error.unwrap_err().status().as_u16(), 413);
    // 503: the key cannot be fetched (the bank has no key endpoint here).
    let (_keyless, keyless_client) = setup().await;
    let keyless = Receiver::new(keyless_client);
    let error = keyless
        .handle(&signed(&signer, paid), paid.as_bytes(), ok)
        .await;
    assert_eq!(error.unwrap_err().status().as_u16(), 503);
    // 503: another delivery holds the state.
    let headers = signed(&signer, paid);
    let Delivery::New(pending) = receiver.receive(&headers, paid.as_bytes()).await.unwrap() else {
        panic!("a first delivery is new");
    };
    let error = receiver.receive(&headers, paid.as_bytes()).await;
    assert_eq!(error.unwrap_err().status().as_u16(), 503);
    pending.release().await.unwrap();

    let lines = capture.lines.lock().unwrap().clone();
    let rejected: Vec<&String> = lines
        .iter()
        .filter(|line| line.contains("was rejected"))
        .collect();
    assert_eq!(rejected.len(), 6, "{lines:#?}");
    let debug = Level::DEBUG.to_string();
    let warn = Level::WARN.to_string();
    for (line, level, variant, status) in [
        (rejected[0], &debug, "Signature", 401),
        (rejected[1], &warn, "InvalidBody", 400),
        (rejected[2], &warn, "Handler", 500),
        (rejected[3], &debug, "TooLarge", 413),
        (rejected[4], &debug, "KeyUnavailable", 503),
        (rejected[5], &debug, "InProgress", 503),
    ] {
        assert!(line.starts_with(&format!("{level}:")), "{line}");
        assert!(line.contains(&format!("variant=\"{variant}\"")), "{line}");
        assert!(line.contains(&format!("status={status}")), "{line}");
    }
    for line in &lines {
        for secret in SECRETS {
            assert!(!line.contains(secret), "{secret} in {line}");
        }
    }
}
