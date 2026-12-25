//! A rejected payment webhook is logged by its variant and status, at the level of
//! `WebhookError::log_level`, and nothing from the request (body, token, signature, the
//! handler's or the token store's error) reaches `tracing`.
//!
//! Its own test binary: the subscriber is installed for this thread only, and no other
//! test should share the callsite cache with it.

#![cfg(feature = "tokio")]
#![allow(
    clippy::unwrap_used,
    reason = "helpers outside #[test] functions: clippy.toml allows unwrap only inside them"
)]

use std::fmt::{self, Write as _};
use std::sync::{Arc, Mutex};

use hmac::{Hmac, KeyInit as _, Mac as _};
use jiff::Timestamp;
use monobank_business::Secret;
use monobank_business::webhook::{HeaderMap, Receiver};
use sha2::Sha256;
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

const KEY: &str = "SIGNING-SECRET-VALUE";
const TOKEN: &str = "TOKEN-SECRET-VALUE";
const BODY: &str = r#"{"version":1,"payment":{"id":"PAYMENT-SECRET","time":1789043696,"amount":1.00,"currencyCode":"UAH","reverse":false,"status":"DONE","counterName":"BODY-SECRET"}}"#;
const SECRETS: [&str; 6] = [
    KEY,
    TOKEN,
    "PAYMENT-SECRET",
    "BODY-SECRET",
    "HANDLER-SECRET",
    "STORE-SECRET",
];

fn signed(body: &str, time: i64, version: &str) -> HeaderMap {
    let event = "8e2dfb3c-b479-4623-a239-b0cc1b850d41";
    let delivery = "c886ec90-a348-42ad-8340-f8fa25807ec9";
    let kind = "payment.incoming";
    let mut mac = Hmac::<Sha256>::new_from_slice(KEY.as_bytes()).unwrap();
    mac.update(format!("{time}.{event}.{delivery}.{kind}.").as_bytes());
    mac.update(body.as_bytes());
    let signature: String = mac
        .finalize()
        .into_bytes()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let mut headers = HeaderMap::new();
    for (name, value) in [
        ("authorization", format!("Bearer {TOKEN}")),
        ("content-type", "text/plain".to_owned()),
        ("x-bank-event-id", event.to_owned()),
        ("x-bank-delivery-id", delivery.to_owned()),
        ("x-bank-event-type", kind.to_owned()),
        ("x-bank-timestamp", time.to_string()),
        ("x-bank-signature-version", version.to_owned()),
        ("x-bank-signature", signature),
    ] {
        headers.insert(name, value.parse().unwrap());
    }
    headers
}

#[tokio::test]
async fn rejections_are_logged_by_variant_and_status_only() {
    let capture = Capture::default();
    let _guard = tracing::subscriber::set_default(capture.clone());

    let receiver = Receiver::new(Secret::new(KEY), || Some(Secret::new(TOKEN))).unwrap();
    let ok = |_| async { Ok::<_, std::convert::Infallible>(()) };
    let now = Timestamp::now().as_second();

    // 401: no token.
    let error = receiver
        .handle(&HeaderMap::new(), BODY.as_bytes(), ok)
        .await;
    assert_eq!(error.unwrap_err().status().as_u16(), 401);
    // 503: the token store failed, with an error that quotes data.
    let failing = Receiver::new(Secret::new(KEY), || {
        Err::<Vec<Secret>, _>(std::io::Error::other("STORE-SECRET down"))
    })
    .unwrap();
    let error = failing
        .handle(&signed(BODY, now, "1"), BODY.as_bytes(), ok)
        .await;
    assert_eq!(error.unwrap_err().status().as_u16(), 503);
    // 503: a signature version this SDK does not know.
    let error = receiver
        .handle(&signed(BODY, now, "2"), BODY.as_bytes(), ok)
        .await;
    assert_eq!(error.unwrap_err().status().as_u16(), 503);
    // 503: signed, outside the window.
    let error = receiver
        .handle(&signed(BODY, now - 3600, "1"), BODY.as_bytes(), ok)
        .await;
    assert_eq!(error.unwrap_err().status().as_u16(), 503);
    // 500: the handler failed, with an error that quotes data.
    let error = receiver
        .handle(&signed(BODY, now, "1"), BODY.as_bytes(), |_| async {
            Err("HANDLER-SECRET for PAYMENT-SECRET")
        })
        .await;
    assert_eq!(error.unwrap_err().status().as_u16(), 500);
    // 200, with an unusual Content-Type: logged at debug, not a rejection.
    receiver
        .handle(&signed(BODY, now, "1"), BODY.as_bytes(), ok)
        .await
        .unwrap();

    let lines = capture.lines.lock().unwrap().clone();
    let rejected: Vec<&String> = lines
        .iter()
        .filter(|line| line.contains("was rejected"))
        .collect();
    assert_eq!(rejected.len(), 5, "{lines:#?}");
    let (debug, warn, error) = (
        Level::DEBUG.to_string(),
        Level::WARN.to_string(),
        Level::ERROR.to_string(),
    );
    for (line, level, variant, status) in [
        (rejected[0], &debug, "Signature", 401),
        (rejected[1], &warn, "TokensUnavailable", 503),
        (rejected[2], &error, "UnsupportedVersion", 503),
        (rejected[3], &warn, "OutsideWindow", 503),
        (rejected[4], &warn, "Handler", 500),
    ] {
        assert!(line.starts_with(&format!("{level}:")), "{line}");
        assert!(line.contains(&format!("variant=\"{variant}\"")), "{line}");
        assert!(line.contains(&format!("status={status}")), "{line}");
    }
    assert!(
        lines
            .iter()
            .any(|line| line.starts_with(&format!("{debug}:")) && line.contains("Content-Type")),
        "{lines:#?}"
    );
    for line in &lines {
        for secret in SECRETS {
            assert!(!line.contains(secret), "{secret} in {line}");
        }
    }
}
