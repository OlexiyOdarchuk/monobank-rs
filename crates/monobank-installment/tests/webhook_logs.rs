//! A rejected callback is logged by its variant and status, and nothing from the
//! request (body, order id, the handler's error, the signature) reaches `tracing`.
//!
//! Its own test binary: the subscriber is installed for this thread only, and no other
//! test should share the callsite cache with it.

#![allow(
    clippy::unwrap_used,
    reason = "helpers outside #[test] functions: clippy.toml allows unwrap only inside them"
)]

use std::fmt::{self, Write as _};
use std::sync::{Arc, Mutex};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use hmac::{Hmac, KeyInit as _, Mac};
use monobank_installment::Client;
use monobank_installment::webhook::{Delivery, HeaderMap, Receiver};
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

const STORE_SECRET: &str = "STORE-SECRET-VALUE";

fn signed(body: &str) -> HeaderMap {
    let mut mac = Hmac::<Sha256>::new_from_slice(STORE_SECRET.as_bytes()).unwrap();
    mac.update(body.as_bytes());
    let mut headers = HeaderMap::new();
    headers.insert(
        "signature",
        STANDARD
            .encode(mac.finalize().into_bytes())
            .parse()
            .unwrap(),
    );
    headers
}

const SECRETS: [&str; 4] = [
    "ORDER-SECRET",
    "BODY-SECRET",
    "HANDLER-SECRET",
    STORE_SECRET,
];

#[tokio::test]
async fn rejections_are_logged_by_variant_and_status_only() {
    let capture = Capture::default();
    let _guard = tracing::subscriber::set_default(capture.clone());

    let client = Client::new("store", STORE_SECRET);
    let receiver = Receiver::new(client.clone());
    let ok = |_| async { Ok::<_, std::convert::Infallible>(()) };

    let accepted = r#"{"order_id":"ORDER-SECRET","state":"IN_PROCESS","order_sub_state":"WAITING_FOR_STORE_CONFIRM"}"#;
    // 401: no signature.
    let error = receiver
        .handle(&HeaderMap::new(), accepted.as_bytes(), ok)
        .await;
    assert_eq!(error.unwrap_err().status().as_u16(), 401);
    // 400: signed, not an order state.
    let bad = r#"{"order_id":"","note":"BODY-SECRET"}"#;
    let error = receiver.handle(&signed(bad), bad.as_bytes(), ok).await;
    assert_eq!(error.unwrap_err().status().as_u16(), 400);
    // 500: the handler failed, with an error that quotes data.
    let error = receiver
        .handle(&signed(accepted), accepted.as_bytes(), |_| async {
            Err("HANDLER-SECRET for ORDER-SECRET")
        })
        .await;
    assert_eq!(error.unwrap_err().status().as_u16(), 500);
    // 413.
    let small = Receiver::builder(client)
        .max_body_bytes(16)
        .build()
        .unwrap();
    let error = small
        .handle(&signed(accepted), accepted.as_bytes(), ok)
        .await;
    assert_eq!(error.unwrap_err().status().as_u16(), 413);
    // 503: another delivery holds the state.
    let headers = signed(accepted);
    let Delivery::New(pending) = receiver
        .receive(&headers, accepted.as_bytes())
        .await
        .unwrap()
    else {
        panic!("a first delivery is new");
    };
    let error = receiver.receive(&headers, accepted.as_bytes()).await;
    assert_eq!(error.unwrap_err().status().as_u16(), 503);
    pending.release().await.unwrap();

    let lines = capture.lines.lock().unwrap().clone();
    let rejected: Vec<&String> = lines
        .iter()
        .filter(|line| line.contains("was rejected"))
        .collect();
    assert_eq!(rejected.len(), 5, "{lines:#?}");
    let debug = Level::DEBUG.to_string();
    let warn = Level::WARN.to_string();
    for (line, level, variant, status) in [
        (rejected[0], &debug, "Signature", 401),
        (rejected[1], &warn, "InvalidBody", 400),
        (rejected[2], &warn, "Handler", 500),
        (rejected[3], &debug, "TooLarge", 413),
        (rejected[4], &debug, "InProgress", 503),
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
