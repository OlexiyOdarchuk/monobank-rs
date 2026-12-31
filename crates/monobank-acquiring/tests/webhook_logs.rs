//! A rejected webhook is logged by its variant and status, and nothing from the
//! request (body, ids, the handler's error) reaches `tracing`.
//!
//! Its own test binary: the subscriber is installed for this thread only, and no other
//! test should share the callsite cache with it.

#![cfg(feature = "tokio")]
#![allow(
    clippy::unwrap_used,
    reason = "helpers outside #[test] functions: clippy.toml allows unwrap only inside them"
)]

mod support;

use std::fmt::{self, Write as _};
use std::sync::{Arc, Mutex};

use monobank_acquiring::Client;
use monobank_acquiring::webhook::{Delivery, HeaderMap, Receiver};
use monobank_testkit::{AcquiringWebhookSigner, MockMonobank};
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

const SECRETS: [&str; 4] = ["ID-SECRET", "BODY-SECRET", "HANDLER-SECRET", "QUERY-SECRET"];

#[tokio::test]
async fn rejections_are_logged_by_variant_and_status_only() {
    let capture = Capture::default();
    let _guard = tracing::subscriber::set_default(capture.clone());

    let signer = AcquiringWebhookSigner::new().unwrap();
    let server = MockMonobank::start().await;
    server.mount_pubkey(&signer).await;
    let client = Client::builder(support::TOKEN)
        .base_url(server.base_url())
        .retry(monobank_acquiring::RetryPolicy::none())
        .build()
        .unwrap();
    let receiver = Receiver::new(client.clone());
    let ok = |_| async { Ok::<_, std::convert::Infallible>(()) };

    let paid = r#"{"invoiceId":"ID-SECRET","status":"success","amount":1,"ccy":980,
        "reference":"BODY-SECRET","modifiedDate":"2026-12-16T10:01:00Z"}"#;
    // 401: no signature.
    let error = receiver
        .handle(&HeaderMap::new(), paid.as_bytes(), ok)
        .await;
    assert_eq!(error.unwrap_err().status().as_u16(), 401);
    // Not an invoice. Forged: 401, and nothing says what is wrong with the body.
    let bad = r#"{"invoiceId":"","note":"BODY-SECRET QUERY-SECRET"}"#;
    let before = capture.lines.lock().unwrap().len();
    let error = receiver
        .handle(&signer.sign("{}").unwrap().headers, bad.as_bytes(), ok)
        .await;
    assert_eq!(error.unwrap_err().status().as_u16(), 401);
    let about = |line: &&String| line.contains("could not read") || line.contains("invoiceId");
    let forged = capture.lines.lock().unwrap()[before..].to_vec();
    assert_eq!(forged.iter().filter(about).count(), 0, "{forged:#?}");
    // Signed: 200, with one line that names the field.
    let before = capture.lines.lock().unwrap().len();
    receiver
        .handle(&signer.sign(bad).unwrap().headers, bad.as_bytes(), ok)
        .await
        .unwrap();
    let signed = capture.lines.lock().unwrap()[before..].to_vec();
    assert!(signed.iter().filter(about).count() >= 1, "{signed:#?}");
    // 500: the handler failed, with an error that quotes data.
    let error = receiver
        .handle(
            &signer.sign(paid).unwrap().headers,
            paid.as_bytes(),
            |_| async { Err("HANDLER-SECRET for ID-SECRET") },
        )
        .await;
    assert_eq!(error.unwrap_err().status().as_u16(), 500);
    // 413.
    let small = Receiver::builder(client)
        .max_body_bytes(16)
        .build()
        .unwrap();
    let error = small
        .handle(&signer.sign(paid).unwrap().headers, paid.as_bytes(), ok)
        .await;
    assert_eq!(error.unwrap_err().status().as_u16(), 413);
    // 503: the key cannot be fetched (the bank has no key endpoint here).
    let (_keyless, keyless_client) = setup().await;
    let keyless = Receiver::new(keyless_client);
    let error = keyless
        .handle(&signer.sign(paid).unwrap().headers, paid.as_bytes(), ok)
        .await;
    assert_eq!(error.unwrap_err().status().as_u16(), 503);
    // 503: a delivery cut short left its claim.
    let headers = signer.sign(paid).unwrap().headers;
    let Delivery::New(pending) = receiver.receive(&headers, paid.as_bytes()).await.unwrap() else {
        panic!("a first delivery is new");
    };
    // Dropped, it no longer waits in the process; the claim holds until its lease ends.
    drop(pending);
    let error = receiver.receive(&headers, paid.as_bytes()).await;
    assert_eq!(error.unwrap_err().status().as_u16(), 503);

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
        (rejected[1], &debug, "Signature", 401),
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

/// With `receive` the app answers, and only `confirm` says how: 200. A stale state is not
/// reported, nor one that was released or dropped.
#[tokio::test]
async fn only_a_confirmed_state_is_reported() {
    let capture = Capture::default();
    let _guard = tracing::subscriber::set_default(capture.clone());
    let signer = AcquiringWebhookSigner::new().unwrap();
    let server = MockMonobank::start().await;
    server.mount_pubkey(&signer).await;
    let client = Client::builder(support::TOKEN)
        .base_url(server.base_url())
        .retry(monobank_acquiring::RetryPolicy::none())
        .build()
        .unwrap();
    let receiver = Receiver::builder(client)
        .max_age(std::time::Duration::from_secs(3600))
        .build()
        .unwrap();
    let reports = || {
        // The reports are written on another thread.
        std::thread::sleep(std::time::Duration::from_millis(300));
        let lines = capture.lines.lock().unwrap();
        let reports = lines
            .iter()
            .filter(|line| line.contains("undocumented API"));
        reports.cloned().collect::<Vec<_>>()
    };
    let state = |id: &str, status: &str, modified: &str| {
        let body = format!(
            r#"{{"invoiceId":"{id}","status":"{status}","amount":1,"ccy":980,"modifiedDate":"{modified}"}}"#
        );
        (signer.sign(body.as_str()).unwrap().headers, body)
    };
    let now = jiff::Timestamp::now().to_string();

    let (headers, old) = state("old", "newstale", "2026-01-01T00:00:00Z");
    receiver
        .handle(&headers, old.as_bytes(), |_| async { Err("never run") })
        .await
        .unwrap();
    let delivery = receiver.receive(&headers, old.as_bytes()).await.unwrap();
    assert!(matches!(delivery, Delivery::Stale(_)));
    assert_eq!(reports(), [""; 0]);

    let (headers, body) = state("one", "newstatus", &now);
    let receive = async || {
        let delivery = receiver.receive(&headers, body.as_bytes()).await;
        delivery.unwrap().into_new().unwrap()
    };
    receive().await.release().await.unwrap();
    let pending = receive().await;
    assert_eq!(reports(), [""; 0]);
    pending.confirm().await;
    let given = reports();
    assert_eq!(given.len(), 1, "{given:?}");
    assert!(given[0].contains("newstatus"), "{given:?}");

    let (headers, body) = state("two", "otherstatus", &now);
    drop(receiver.receive(&headers, body.as_bytes()).await.unwrap());
    let (headers, body) = state("three", "otherstatus", &now);
    let pending = receiver.receive(&headers, body.as_bytes()).await.unwrap();
    let _ = pending.into_new().unwrap().into_event();
    assert_eq!(reports().len(), 1);
}
