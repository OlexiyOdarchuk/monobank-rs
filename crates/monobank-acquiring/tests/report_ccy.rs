//! What a warning of undocumented behaviour says of `ccy`, and of a required status that
//! came blank.
//!
//! Its own test binary: a warning is given once in a process, and the subscriber is
//! installed for this thread only.

#![cfg(feature = "tokio")]
#![allow(
    clippy::unwrap_used,
    reason = "helpers outside #[test] functions: clippy.toml allows unwrap only inside them"
)]

mod support;

use std::fmt::{self, Write as _};
use std::sync::{Arc, Mutex};

use monobank_acquiring::Client;
use monobank_acquiring::invoice::{CardData, DirectPaymentRequest, InvoiceRequest};
use monobank_acquiring::merchant::StatementQuery;
use monobank_types::{Currency, Money};
use tracing::field::{Field, Visit};
use tracing::span::{Attributes, Id, Record};
use tracing::{Event, Metadata, Subscriber};

/// Keeps every event as a line of text.
#[derive(Clone, Default)]
struct Capture(Arc<Mutex<Vec<String>>>);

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
    fn new_span(&self, _: &Attributes<'_>) -> Id {
        Id::from_u64(1)
    }
    fn record(&self, _: &Id, _: &Record<'_>) {}
    fn record_follows_from(&self, _: &Id, _: &Id) {}
    fn event(&self, event: &Event<'_>) {
        let mut line = Line(String::new());
        event.record(&mut line);
        self.0.lock().unwrap().push(line.0);
    }
    fn enter(&self, _: &Id) {}
    fn exit(&self, _: &Id) {}
}

impl Capture {
    /// What the warnings since the last call say happened, without their links.
    fn warnings(&self) -> String {
        self.0
            .lock()
            .unwrap()
            .drain(..)
            .filter(|line| line.contains("undocumented API behaviour"))
            .map(|line| line.split("https://").next().unwrap().to_owned())
            .collect()
    }
}

/// Makes `call` with the answer `body` and gives the warnings it made.
macro_rules! warned {
    ($capture:expr, $verb:literal $route:literal, $body:expr, |$client:ident| $call:expr) => {{
        let (server, $client) = support::setup().await;
        support::mount(&server, $verb, $route, 200, $body).await;
        let _ = $call.await;
        $capture.warnings()
    }};
}

fn says(warnings: &str, part: &str) {
    assert!(warnings.contains(part), "no {part:?} in {warnings:?}");
}

async fn invoice(client: Client) {
    let _ = client.invoice_status(&"i".into()).await;
}

#[tokio::test]
async fn a_ccy_that_is_no_code_is_told_as_an_integer_expected() {
    let capture = Capture::default();
    let _guard = tracing::subscriber::set_default(capture.clone());

    let got = warned!(capture, "GET" "/api/merchant/invoice/status",
        r#"{"invoiceId":"i","status":"success","amount":1,"ccy":"zz"}"#,
        |c| invoice(c));
    says(&got, "ccy was a string where the SDK expects an integer");

    let got = warned!(capture, "GET" "/api/merchant/subscription/status",
        r#"{"subscriptionId":"s","status":"active","amount":1,"ccy":true}"#,
        |c| c.subscription_status(&"s".into()));
    says(&got, "ccy was a boolean where the SDK expects an integer");

    let got = warned!(capture, "GET" "/api/merchant/subscription/status",
        r#"{"subscriptionId":"s","status":"active","amount":1,"ccy":1000}"#,
        |c| c.subscription_status(&"s".into()));
    says(&got, "ccy");

    let got = warned!(capture, "GET" "/api/merchant/statement",
        r#"{"list":[{"invoiceId":"i","status":"success","amount":1,"ccy":"zz"}]}"#,
        |c| c.statement(&StatementQuery::since("2026-01-01T00:00:00Z".parse().unwrap())));
    says(
        &got,
        "list[].ccy was a string where the SDK expects an integer",
    );

    let got = warned!(capture, "GET" "/api/merchant/invoice/status",
        r#"{"invoiceId":"i","status":"success","amount":1,"ccy":980,"cancelList":[{"status":"success","ccy":[]}]}"#,
        |c| invoice(c));
    says(
        &got,
        "cancelList[].ccy was an array where the SDK expects an integer",
    );
}

#[tokio::test]
async fn a_required_ccy_that_did_not_come_is_named_as_missing() {
    let capture = Capture::default();
    let _guard = tracing::subscriber::set_default(capture.clone());

    let got = warned!(capture, "GET" "/api/merchant/invoice/status",
        r#"{"invoiceId":"i","status":"success","amount":1,"ccy":0}"#,
        |c| invoice(c));
    says(&got, "and ccy was missing");

    let got = warned!(capture, "GET" "/api/merchant/subscription/status",
        r#"{"subscriptionId":"s","status":"active","amount":1,"ccy":null}"#,
        |c| c.subscription_status(&"s".into()));
    says(&got, "and ccy was missing");

    let got = warned!(capture, "GET" "/api/merchant/statement",
        r#"{"list":[{"invoiceId":"i","status":"success","amount":1,"ccy":" "}]}"#,
        |c| c.statement(&StatementQuery::since("2026-01-01T00:00:00Z".parse().unwrap())));
    says(&got, "and list[].ccy was missing");
}

#[tokio::test]
async fn a_blank_required_status_is_named_as_missing() {
    let capture = Capture::default();
    let _guard = tracing::subscriber::set_default(capture.clone());

    let got = warned!(capture, "GET" "/api/merchant/invoice/status",
        r#"{"invoiceId":"i","status":" ","amount":1,"ccy":980}"#,
        |c| invoice(c));
    says(&got, "and status was missing");
}

#[tokio::test]
async fn a_code_as_text_and_an_optional_ccy_that_did_not_come_say_nothing() {
    let capture = Capture::default();
    let _guard = tracing::subscriber::set_default(capture.clone());

    for body in [
        r#"{"invoiceId":"i","status":"success","amount":1,"ccy":"980"}"#,
        r#"{"invoiceId":"i","status":"success","amount":1,"ccy":"UAH"}"#,
    ] {
        let got = warned!(capture, "GET" "/api/merchant/invoice/status", body, |c| invoice(c));
        assert_eq!(got, "");
    }
    for body in [r#"{"shortQrId":"q"}"#, r#"{"shortQrId":"q","ccy":null}"#] {
        let got = warned!(capture, "GET" "/api/merchant/qr/details", body,
            |c| c.qr_details(&"q".into()));
        assert_eq!(got, "");
    }
    // The T2P status has its `ccy` as text, and takes a number.
    let got = warned!(capture, "GET" "/api/merchant/t2p/terminal/payment/external/status",
        r#"{"status":"success","ccy":980}"#,
        |c| c.t2p_payment_status(&"e".into()));
    assert_eq!(got, "");
}

#[tokio::test]
async fn an_answer_to_a_write_with_its_id_and_an_err_code_gives_only_the_error() {
    let capture = Capture::default();
    let _guard = tracing::subscriber::set_default(capture.clone());
    let request = InvoiceRequest::new(Money::new(4200, Currency::UAH));

    let got = warned!(capture, "POST" "/api/merchant/invoice/create",
        r#"{"invoiceId":"i","errCode":"SOME"}"#,
        |c| c.create_invoice(&request));
    assert_eq!(got, "");

    let got = warned!(capture, "POST" "/api/merchant/invoice/create",
        r#"{"invoiceId":"i"}"#,
        |c| c.create_invoice(&request));
    says(&got, "and pageUrl was missing");
}

/// The answer is read without it, and the report names the field and the JSON type.
#[tokio::test]
async fn an_optional_ccy_that_is_no_code_is_an_unknown_value() {
    let capture = Capture::default();
    let _guard = tracing::subscriber::set_default(capture.clone());

    let got = warned!(capture, "GET" "/api/merchant/qr/details",
        r#"{"shortQrId":"q","ccy":0}"#,
        |c| c.qr_details(&"q".into()));
    says(&got, "ccy was a value, which the SDK does not know");

    let got = warned!(capture, "GET" "/api/merchant/invoice/status",
        r#"{"invoiceId":"i","status":"success","amount":1,"ccy":980,"cancelList":[{"status":"success","ccy":0}]}"#,
        |c| invoice(c));
    says(
        &got,
        "cancelList[].ccy was a value, which the SDK does not know",
    );

    let request = DirectPaymentRequest::new(
        Money::new(4200, Currency::UAH),
        CardData::new("4242424242424242", "1230", "123"),
    );
    let got = warned!(capture, "POST" "/api/merchant/invoice/payment-direct",
        r#"{"invoiceId":"i","status":"success","amount":1,"ccy":0}"#,
        |c| c.payment_direct(&request));
    says(&got, "ccy was a value, which the SDK does not know");
}
