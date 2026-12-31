use super::*;
use std::fmt::Write as _;

const BODY: &str = r#"{"version":1,"payment":{"id":"pay","time":1789043696,"amount":9007199254740993.00,"currencyCode":"UAH","reverse":false,"status":"PENDING","companyIban":"PRIVATE","counterName":"PRIVATE","ultimateDebit":{"name":"PRIVATE"},"externalReference":null,"new":42}}"#;
const KEY: &str = "synthetic signing secret";
const TOKEN: &str = "synthetic-token";
const EVENT: &str = "8e2dfb3c-b479-4623-a239-b0cc1b850d41";
const ATTEMPT: &str = "c886ec90-a348-42ad-8340-f8fa25807ec9";

fn receiver() -> Receiver {
    Receiver::new(Secret::new(KEY), || Some(Secret::new(TOKEN))).unwrap()
}

fn signed(body: impl AsRef<[u8]>, time: i64, event: &str, kind: &str) -> HeaderMap {
    signed_by(body, time, event, ATTEMPT, kind)
}

fn signed_by(
    body: impl AsRef<[u8]>,
    time: i64,
    event: &str,
    delivery: &str,
    kind: &str,
) -> HeaderMap {
    sign(KEY, body, &time.to_string(), event, delivery, kind)
}

fn sign(
    key: &str,
    body: impl AsRef<[u8]>,
    time: &str,
    event: &str,
    delivery: &str,
    kind: &str,
) -> HeaderMap {
    let mut headers = HeaderMap::new();
    let mut mac = Hmac::<Sha256>::new_from_slice(key.as_bytes()).unwrap();
    mac.update(format!("{time}.{event}.{delivery}.{kind}.").as_bytes());
    mac.update(body.as_ref());
    for (name, value) in [
        ("authorization", format!("Bearer {TOKEN}")),
        ("content-type", "application/json".into()),
        ("x-bank-event-id", event.into()),
        ("x-bank-delivery-id", delivery.into()),
        ("x-bank-event-type", kind.into()),
        ("x-bank-timestamp", time.to_owned()),
        ("x-bank-signature-version", "1".into()),
        (
            "x-bank-signature",
            mac.finalize()
                .into_bytes()
                .iter()
                .fold(String::new(), |mut s, b| {
                    write!(s, "{b:02x}").unwrap();
                    s
                }),
        ),
    ] {
        headers.insert(name, value.parse().unwrap());
    }
    headers
}

fn payment(event: WebhookEvent) -> PaymentEvent {
    match event {
        WebhookEvent::Payment(event) => event,
        other => panic!("expected a payment, got {other:?}"),
    }
}

fn unparsed(event: WebhookEvent) -> UnparsedEvent {
    match event {
        WebhookEvent::Unparsed(event) => event,
        other => panic!("expected an unparsed event, got {other:?}"),
    }
}

fn sha256_hex(body: &[u8]) -> String {
    Sha256::digest(body)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// The signing secret comes from the application, whatever way it is given.
#[test]
fn reports_of_deliveries_are_held() {
    let via = format!("{:?}", report_via());
    assert!(via.contains("comes from the application"), "{via}");
}

#[test]
fn spec_vector_only_tests_the_mac() {
    verify_signature(
        &[Secret::new("some-hmac-secret")],
        [
            "1753700000",
            "some-event-id",
            "some-delivery-id",
            "payment.incoming",
        ],
        br#"{"version":1,"payment":{"id":"payment_123"}}"#,
        "10e827e4181ec0dfcc0116d66e7bd00551c8547196b65b78b697f0b15de1aa64",
    )
    .unwrap();
}

#[test]
fn authenticated_envelope() {
    let r = receiver();
    let h = signed(BODY, 1000, EVENT, "payment.incoming");
    for now in [700, 1300] {
        let event = payment(r.verify(&h, BODY.as_bytes(), now).unwrap());
        assert_eq!(event.payment.amount.as_str(), "9007199254740993.00");
        assert_eq!(event.payment.currency_code, "UAH");
        assert_eq!(event.kind, EventType::Incoming);
        assert!(!format!("{event:?}").contains("PRIVATE"));
    }
    // A valid MAC outside the window is 503 (the maintainer, 2026-12-23, #177).
    for now in [699, 1301, i64::MIN] {
        assert_eq!(
            r.verify(&h, BODY.as_bytes(), now).unwrap_err().status(),
            503
        );
    }
    // Every header but Content-Type is required once (#177: no refusal on it).
    for field in h.keys().filter(|field| *field != "content-type") {
        let mut duplicate = h.clone();
        duplicate.append(field, h[field].clone());
        assert!(r.verify(&duplicate, BODY.as_bytes(), 1000).is_err());
        duplicate.remove(field);
        assert!(r.verify(&duplicate, BODY.as_bytes(), 1000).is_err());
    }
    for (name, value) in [
        ("authorization", "Bearer wrong"),
        ("x-bank-event-id", ATTEMPT),
        ("x-bank-delivery-id", EVENT),
        ("x-bank-event-type", "payment.outgoing"),
        ("x-bank-timestamp", "1001"),
        ("x-bank-signature-version", "2"),
        ("x-bank-signature", "bad"),
    ] {
        let mut changed = h.clone();
        changed.insert(name, value.parse().unwrap());
        assert!(r.verify(&changed, BODY.as_bytes(), 1000).is_err());
    }
    assert_eq!(
        r.verify(&h, format!("{BODY} ").as_bytes(), 1000)
            .unwrap_err()
            .status(),
        401
    );
    assert!(Receiver::new(Secret::new(" "), || None::<Secret>).is_err());
    // An unknown token is 401; no token at all is 503 (#177, see below).
    let rotated = Receiver::new(Secret::new(KEY), || Some(Secret::new("rotated"))).unwrap();
    assert_eq!(
        rotated
            .verify(&h, BODY.as_bytes(), 1000)
            .unwrap_err()
            .status(),
        401
    );
}

// A signed body the SDK cannot read is answered 200 and handed over as `Unparsed`
// (maintainer's decision for every receiver, #109/#130): corp-api treats a 4xx other
// than 408/429 as final, so a 400 would lose the payment event.
#[test]
fn signed_body_that_cannot_be_read_is_unparsed() {
    let not_utf8 = b"{\"version\":1,\"payment\":\"\xff\"}".to_vec();
    let cases: Vec<(Vec<u8>, &str)> = vec![
        (b"{".to_vec(), "the body is not JSON"),
        (b"".to_vec(), "the body is not JSON"),
        (not_utf8, "the body holds bytes that are not UTF-8"),
        (b"[]".to_vec(), "body: expected an object, got an array"),
        (br#"{"version":1}"#.to_vec(), "payment: missing"),
        (
            br#"{"payment":"PRIVATE"}"#.to_vec(),
            "payment: expected an object, got a string",
        ),
        (BODY.replace("\"pay\"", "\"\"").into(), "payment.id: empty"),
        (
            BODY.replace("\"time\":1789043696,", "").into(),
            "payment.time: missing",
        ),
        (
            BODY.replace("1789043696", "1.5").into(),
            "payment.time: expected an integer, got a number with a fraction or an exponent",
        ),
        (
            BODY.replace("1789043696", "99999999999999").into(),
            "payment.time: an integer out of range",
        ),
        (
            BODY.replace("9007199254740993.00", "\"PRIVATE\"").into(),
            "payment.amount: expected a number, got a string",
        ),
        (
            BODY.replace("\"reverse\":false", "\"reverse\":\"PRIVATE\"")
                .into(),
            "payment.reverse: expected a boolean, got a string",
        ),
        (
            BODY.replace("\"PENDING\"", "null").into(),
            "payment.status: expected a string, got null",
        ),
        (
            BODY.replace("\"PENDING\"", "\"\"").into(),
            "payment.status: empty",
        ),
        (
            BODY.replace("{\"name\":\"PRIVATE\"}", "{\"name\":7}")
                .into(),
            "payment.ultimateDebit.name: expected a string, got an integer",
        ),
    ];
    for (body, reason) in cases {
        let h = signed(&body, 1000, EVENT, "payment.outgoing");
        let event = unparsed(receiver().verify(&h, &body, 1000).unwrap());
        assert_eq!(event.reason(), reason);
        assert_eq!(event.body(), body.as_slice());
        assert_eq!(event.kind(), &EventType::Outgoing);
        assert_eq!(event.event_id().as_str(), EVENT);
        assert_eq!(event.delivery_id().as_str(), ATTEMPT);
        assert_eq!(event.timestamp().as_second(), 1000);
        let key = WebhookEvent::Unparsed(event.clone())
            .dedup_key()
            .unwrap()
            .into_owned();
        assert_eq!(key, format!("body|payment.outgoing|{}", sha256_hex(&body)));
        let report = event.report();
        assert!(report.issue_url().contains("&where=webhook%3Abusiness&"));
        assert!(report.issue_url().contains("&kind=unparsed&"));
        for text in [
            report.issue_url().to_owned(),
            report.message().to_owned(),
            format!("{event:?}"),
        ] {
            assert!(!text.contains("PRIVATE"), "{text}");
        }
    }
}

#[test]
fn unparsed_report_shape_keeps_only_known_keys() {
    let body = r#"{"version":1,"payment":{"id":"","PRIVATE":"x","ultimateDebit":{"idCode":1}}}"#;
    let h = signed(body, 1000, EVENT, "payment.incoming");
    let event = unparsed(receiver().verify(&h, body.as_bytes(), 1000).unwrap());
    let url = event.report().issue_url().to_owned();
    let shape = url.split("&shape=").nth(1).unwrap();
    // Keys come sorted as shown, whether or not `serde_json/preserve_order` is on in
    // the build (CI's workspace build turns it on, a crate alone does not).
    let expected = r#"{"payment":{"?":"string","id":"string","ultimateDebit":{"idCode":"number"}},"version":"number"}"#;
    let mut encoded = String::new();
    for b in expected.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            encoded.push(char::from(b));
        } else {
            write!(encoded, "%{b:02X}").unwrap();
        }
    }
    assert_eq!(shape, encoded);
}

#[test]
fn unparsed_shape_is_cut_inside_the_json() {
    let deep = format!("{}1{}", "[".repeat(100), "]".repeat(100));
    for limit in [0, 10, 40, 200] {
        let shape = unparsed::shape_of_text(&deep, limit).unwrap();
        let parsed: serde_json::Value = serde_json::from_str(&shape).unwrap();
        assert!(shape.contains("cut to fit the link"), "{shape}");
        assert!(shape.len() <= limit.max(31), "{limit}: {shape}");
        let _ = parsed;
    }
    assert_eq!(
        unparsed::shape_of_text(r#"{"payment":{}}"#, 6144).unwrap(),
        r#"{"payment":{}}"#
    );
}

#[tokio::test]
async fn unparsed_is_answered_once_and_a_failed_handler_gets_500() {
    let r = receiver();
    let body = BODY.replace("1789043696", "\"PRIVATE\"");
    let h = signed(
        &body,
        Timestamp::now().as_second(),
        EVENT,
        "payment.incoming",
    );
    let failed = r
        .handle(&h, body.as_bytes(), |_| async { Err("storage down") })
        .await
        .unwrap_err();
    assert_eq!(failed.status(), 500);
    let calls = &std::sync::atomic::AtomicUsize::new(0);
    for _ in 0..2 {
        r.handle(&h, body.as_bytes(), |event| async move {
            calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            assert!(matches!(event, WebhookEvent::Unparsed(_)));
            Ok::<_, String>(())
        })
        .await
        .unwrap();
    }
    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);
}

// The spec: "ignore unknown fields" for later compatible versions. Neither the version
// nor the form of a `currencyCode` that is not blank refuses a payment.
#[test]
fn bodies_the_spec_allows_are_payments() {
    for (body, currency) in [
        (BODY.replace("\"version\":1", "\"version\":2"), "UAH"),
        (BODY.replace("\"version\":1,", ""), "UAH"),
        (BODY.replace("\"UAH\"", "\"980\""), "980"),
        (BODY.replace("\"UAH\"", "\"uah\""), "uah"),
    ] {
        let h = signed(&body, 1000, EVENT, "payment.incoming");
        let event = payment(receiver().verify(&h, body.as_bytes(), 1000).unwrap());
        assert_eq!(event.payment.currency_code, currency);
    }
}

#[tokio::test]
async fn dedup_by_payment_and_status() {
    let r = receiver();
    let h = signed(
        BODY,
        Timestamp::now().as_second(),
        EVENT,
        "payment.incoming",
    );
    let pending = r
        .receive(&h, BODY.as_bytes())
        .await
        .unwrap()
        .into_new()
        .unwrap();
    let retry = signed(
        BODY,
        Timestamp::now().as_second(),
        ATTEMPT,
        "payment.incoming",
    );
    // The next attempt waits for this one.
    let second = r.receive(&retry, BODY.as_bytes());
    assert!(
        tokio::time::timeout(Duration::from_millis(50), second)
            .await
            .is_err()
    );
    pending.release().await.unwrap();
    assert!(matches!(
        r.handle(&h, BODY.as_bytes(), |_| async { Err("busy") })
            .await,
        Err(WebhookError::Handler(_))
    ));
    r.receive(&h, BODY.as_bytes())
        .await
        .unwrap()
        .into_new()
        .unwrap()
        .confirm()
        .await;
    assert!(
        r.receive(&retry, BODY.as_bytes())
            .await
            .unwrap()
            .is_duplicate()
    );
    for status in ["DONE", "DECLINED", "FUTURE"] {
        let body = BODY.replace("PENDING", status);
        let h = signed(
            &body,
            Timestamp::now().as_second(),
            EVENT,
            "payment.outgoing",
        );
        r.handle(&h, body.as_bytes(), |event| async move {
            let event = payment(event);
            assert_eq!(event.payment.status.as_str(), status);
            assert_eq!(event.kind, EventType::Outgoing);
            Ok::<_, String>(())
        })
        .await
        .unwrap();
        assert!(r.receive(&h, body.as_bytes()).await.unwrap().is_duplicate());
    }
    assert!(matches!(
        r.receive(&h, &vec![0; DEFAULT_MAX_BODY_BYTES + 1]).await,
        Err(WebhookError::TooLarge { .. })
    ));
}

#[cfg(feature = "axum")]
#[tokio::test]
async fn router_releases_on_panic() {
    use tower::ServiceExt;
    let r = receiver();
    let app = r.clone().into_router(|_| async {
        panic!("handler failed");
        #[allow(unreachable_code)]
        Ok::<_, String>(())
    });
    let h = signed(
        BODY,
        Timestamp::now().as_second(),
        EVENT,
        "payment.incoming",
    );
    let mut req = http::Request::post("/")
        .body(axum::body::Body::from(BODY))
        .unwrap();
    *req.headers_mut() = h.clone();
    assert_eq!(app.oneshot(req).await.unwrap().status(), 500);
    assert!(
        r.receive(&h, BODY.as_bytes())
            .await
            .unwrap()
            .into_new()
            .is_some()
    );
}

#[test]
fn overlapping_token_lifetimes() {
    let r = Receiver::new(Secret::new(KEY), || {
        vec![Secret::new("new-token"), Secret::new(TOKEN)]
    })
    .unwrap();
    let mut headers = signed(BODY, 1000, EVENT, "payment.incoming");
    for bearer in ["Bearer synthetic-token", "Bearer new-token"] {
        headers.insert("authorization", bearer.parse().unwrap());
        assert!(r.verify(&headers, BODY.as_bytes(), 1000).is_ok());
    }
}

#[test]
fn dedup_key_keeps_delimiters_unambiguous() {
    let key = |id: &str, status: &str| {
        let body = BODY
            .replace("\"pay\"", &format!("\"{id}\""))
            .replace("PENDING", status);
        let headers = signed(&body, 1000, EVENT, "payment.incoming");
        let event = receiver().verify(&headers, body.as_bytes(), 1000).unwrap();
        event.dedup_key().unwrap().into_owned()
    };
    assert_eq!(key("pay", "DONE"), "pay|DONE|false|payment.incoming");
    assert_ne!(key("pay|next", "DONE"), key("pay", "next|DONE"));
    assert_ne!(key("pay|next", "DONE"), key("pay%7Cnext", "DONE"));
}

#[test]
fn payment_event_from_spec() {
    // corp-api 1.0.2 §4. The signature vector in §5 uses a different body.
    let body = r#"
      {
        "version": 1,
        "payment": {
          "id": "payment_123",
          "externalReference": "external_ref_456",
          "time": 1789043696,
          "completedTime": 1789043700,
          "description": "Оплата рахунку",
          "amount": 1500.00,
          "currencyCode": "UAH",
          "receiptId": "receipt_789",
          "salaryRegistryId": "42d72595-e256-4fcd-aa2f-bc92ae5fe4e4",
          "counterEdrpou": "12345678",
          "counterIban": "UA000000000000000000000000000",
          "companyIban": "UA000000000000000000000000001",
          "counterName": "Контрагент компанії",
          "reverse": false,
          "status": "DONE",
          "ultimateDebit": {
            "name": "Назва кінцевого платника",
            "idCode": "87654321"
          }
        }
      }
    "#;
    let h = signed(body, 1789043800, EVENT, "payment.incoming");
    let event = payment(receiver().verify(&h, body.as_bytes(), 1789043800).unwrap());
    assert_eq!(event.event_id.as_str(), EVENT);
    assert_eq!(event.delivery_id.as_str(), ATTEMPT);
    assert_eq!(event.kind, EventType::Incoming);
    assert_eq!(event.timestamp, Timestamp::from_second(1789043800).unwrap());
    let p = event.payment;
    assert_eq!(p.id.as_str(), "payment_123");
    assert_eq!(p.external_reference.unwrap().as_str(), "external_ref_456");
    assert_eq!(p.time.as_second(), 1789043696);
    assert_eq!(p.completed_time.unwrap().as_second(), 1789043700);
    assert_eq!(p.description.unwrap(), "Оплата рахунку");
    assert_eq!(p.amount.as_str(), "1500.00");
    assert_eq!(p.currency_code, "UAH");
    assert_eq!(p.receipt_id.unwrap().as_str(), "receipt_789");
    assert_eq!(
        p.salary_registry_id.unwrap().as_str(),
        "42d72595-e256-4fcd-aa2f-bc92ae5fe4e4"
    );
    assert_eq!(p.counter_edrpou.unwrap(), "12345678");
    assert_eq!(
        p.counter_iban.unwrap().as_str(),
        "UA000000000000000000000000000"
    );
    assert_eq!(
        p.company_iban.unwrap().as_str(),
        "UA000000000000000000000000001"
    );
    assert_eq!(p.counter_name.unwrap(), "Контрагент компанії");
    assert!(!p.reverse);
    assert_eq!(p.status, OperationStatus::Done);
    let payer = p.ultimate_debit.unwrap();
    assert_eq!(payer.name.unwrap(), "Назва кінцевого платника");
    assert_eq!(payer.id_code.unwrap(), "87654321");
}

#[test]
fn a_malformed_event_type_is_401() {
    let r = receiver();
    let mut h = signed(BODY, 1000, EVENT, "payment.new_kind-2");
    h.insert("x-bank-event-type", "payment.other".parse().unwrap());
    assert_eq!(
        r.verify(&h, BODY.as_bytes(), 1000).unwrap_err().status(),
        401
    );
    for invalid in [
        "payment.",
        "payment..outgoing",
        "payment.invalid kind",
        "payment.incoming.extra",
        "payment.{",
        "invoice.new",
    ] {
        let h = signed(BODY, 1000, EVENT, invalid);
        assert_eq!(
            r.verify(&h, BODY.as_bytes(), 1000).unwrap_err().status(),
            401
        );
    }
}

// A well-formed type the SDK does not know becomes Unparsed only under a valid MAC.
#[test]
fn an_unknown_event_type_with_a_bad_mac_is_401() {
    let r = receiver();
    let kind = "payment.PRIVATE_1";
    // Signed for another body.
    let h = signed("{}", 1000, EVENT, kind);
    let error = r.verify(&h, BODY.as_bytes(), 1000).unwrap_err();
    assert!(matches!(error, WebhookError::Signature(_)), "{error:?}");
    // Signed as a known type, sent as an unknown one.
    let mut h = signed(BODY, 1000, EVENT, "payment.incoming");
    h.insert("x-bank-event-type", kind.parse().unwrap());
    let error = r.verify(&h, BODY.as_bytes(), 1000).unwrap_err();
    assert!(matches!(error, WebhookError::Signature(_)), "{error:?}");
    assert_eq!(error.status(), 401);
}

// The key is `<id>|<status>|<reverse>|<event type>` (maintainer's decision, 2026-12-23):
// a redelivery repeats all four, while a reversal with the same id and status, or the
// incoming leg of a transfer between the company's own accounts, is a new event.
#[tokio::test]
async fn dedup_key_tells_reversals_and_directions_apart() {
    let r = receiver();
    let now = Timestamp::now().as_second();
    let done = BODY.replace("PENDING", "DONE");
    let reversal = done.replace("\"reverse\":false", "\"reverse\":true");
    let calls = std::sync::atomic::AtomicUsize::new(0);
    let count = |event: WebhookEvent| {
        let _ = payment(event);
        calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        async { Ok::<_, String>(()) }
    };
    for (body, kind) in [
        (&done, "payment.outgoing"),
        (&reversal, "payment.outgoing"),
        (&done, "payment.incoming"),
    ] {
        let h = signed(body, now, EVENT, kind);
        r.handle(&h, body.as_bytes(), count).await.unwrap();
    }
    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 3);
    // A redelivery: new event and delivery UUIDs and a later timestamp.
    let retry = signed_by(&reversal, now + 60, ATTEMPT, EVENT, "payment.outgoing");
    r.handle(&retry, reversal.as_bytes(), count).await.unwrap();
    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 3);
    let key = |body: &str, kind| {
        let h = signed(body, 1000, EVENT, kind);
        let event = receiver().verify(&h, body.as_bytes(), 1000).unwrap();
        event.dedup_key().unwrap().into_owned()
    };
    assert_eq!(
        key(&reversal, "payment.outgoing"),
        "pay|DONE|true|payment.outgoing"
    );
    assert_eq!(
        key(
            "{\"payment\":{\"id\":\"a|b\",\"time\":1,\"amount\":1,\"currencyCode\":\"UAH\",\"reverse\":false,\"status\":\"DONE\"}}",
            "payment.incoming"
        ),
        "a%7Cb|DONE|false|payment.incoming"
    );
}

#[test]
fn bearer_scheme_is_case_insensitive() {
    let r = receiver();
    let mut h = signed(BODY, 1000, EVENT, "payment.incoming");
    // RFC 9110, section 11.4: `1*SP` between the scheme and the token.
    for value in [
        "bearer synthetic-token",
        "BEARER synthetic-token",
        "Bearer   synthetic-token",
    ] {
        h.insert("authorization", value.parse().unwrap());
        assert!(r.verify(&h, BODY.as_bytes(), 1000).is_ok(), "{value}");
    }
    for value in [
        "Bearer",
        "Bearer ",
        "Bearersynthetic-token",
        "Basic synthetic-token",
        "Bearer wrong",
    ] {
        h.insert("authorization", value.parse().unwrap());
        assert_eq!(
            r.verify(&h, BODY.as_bytes(), 1000).unwrap_err().status(),
            401,
            "{value}"
        );
    }
}

#[test]
fn debug_shows_no_secrets_or_personal_data() {
    let h = signed(BODY, 1000, EVENT, "payment.incoming");
    let event = payment(receiver().verify(&h, BODY.as_bytes(), 1000).unwrap());
    let debug = format!("{:?}", event.payment);
    // `OperationStatus` debugs as its variant (`Pending`), not the wire text.
    for shown in ["\"pay\"", "Pending", "9007199254740993.00"] {
        assert!(debug.contains(shown), "{debug}");
    }
    assert!(!debug.contains("PRIVATE"), "{debug}");
    let builder = Receiver::builder(Secret::new(KEY), || Some(Secret::new(TOKEN)));
    let builder_debug = format!("{builder:?}");
    let receiver_debug = format!("{:?}", builder.build().unwrap());
    for text in [builder_debug, receiver_debug] {
        assert!(!text.contains(KEY) && !text.contains(TOKEN), "{text}");
        assert!(text.contains("max_body_bytes"), "{text}");
    }
}

// `1e400` is out of `f64` range, so `serde_json::Value` refuses it, but it is JSON: the
// reason and the shape must still read the body.
#[test]
fn numbers_out_of_range_are_still_json() {
    for (body, reason) in [
        (r#"{"version":1e400}"#.to_owned(), "payment: missing"),
        (
            BODY.replace("1789043696", "1e400"),
            "payment.time: expected an integer, got a number with a fraction or an exponent",
        ),
        (
            BODY.replace("1789043696", "99999999999999999999"),
            "payment.time: expected an integer, got a number outside the 64-bit range",
        ),
    ] {
        let h = signed(&body, 1000, EVENT, "payment.incoming");
        let event = unparsed(receiver().verify(&h, body.as_bytes(), 1000).unwrap());
        assert_eq!(event.reason(), reason);
        assert!(!event.report().issue_url().contains("not%20JSON"));
    }
    assert_eq!(
        unparsed::shape_of_text(r#"{"version":1e400}"#, 6144).unwrap(),
        r#"{"version":"number"}"#
    );
}

#[test]
fn a_repeated_field_is_named_as_such() {
    let body = BODY.replace(
        "\"status\":\"PENDING\"",
        "\"status\":\"PENDING\",\"status\":\"DONE\"",
    );
    let h = signed(&body, 1000, EVENT, "payment.incoming");
    let event = unparsed(receiver().verify(&h, body.as_bytes(), 1000).unwrap());
    assert_eq!(event.reason(), "payment.status: duplicate field");
    // One the SDK does not read has no name to give.
    for member in [
        r#""version":1,"version":2"#,
        r#""version":1,"x":{"a":1,"a":2}"#,
    ] {
        let body = BODY.replacen(r#""version":1"#, member, 1);
        let h = signed(&body, 1000, EVENT, "payment.incoming");
        let event = unparsed(receiver().verify(&h, body.as_bytes(), 1000).unwrap());
        assert_eq!(event.reason(), "the body has a key twice", "{body}");
    }
}

// Unknown keys all show as `"?"`; their order must not depend on their names or on
// `serde_json/preserve_order`, so ties are sorted by the shape written for them.
#[test]
fn unknown_keys_sort_by_their_shape() {
    let a = unparsed::shape_of_text(r#"{"b":"x","a":1,"c":{"version":true}}"#, 6144).unwrap();
    let b = unparsed::shape_of_text(r#"{"z":{"version":true},"y":"x","a":1}"#, 6144).unwrap();
    assert_eq!(a, b);
    assert_eq!(
        a,
        r#"{"?":"number","?":"string","?":{"version":"boolean"}}"#
    );
}

#[test]
fn not_json_is_reported_by_its_length() {
    let h = signed("{", 1000, EVENT, "payment.incoming");
    let event = unparsed(receiver().verify(&h, b"{", 1000).unwrap());
    // "(not JSON: 1 bytes)", percent-encoded.
    assert!(
        event
            .report()
            .issue_url()
            .ends_with("&shape=%28not%20JSON%3A%201%20bytes%29")
    );
}

// The signed event type is part of the key (maintainer's decision, 2026-12-23): two
// legs with byte-identical unreadable bodies both get through, while a redelivery
// (new UUIDs and time, same type and body) is a duplicate.
#[tokio::test]
async fn unparsed_dedup_tells_legs_apart_and_drops_redeliveries() {
    let r = receiver();
    let now = Timestamp::now().as_second();
    let body = "{";
    let calls = &std::sync::atomic::AtomicUsize::new(0);
    let count = |event: WebhookEvent| {
        let _ = unparsed(event);
        calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        async { Ok::<_, String>(()) }
    };
    for kind in ["payment.outgoing", "payment.incoming"] {
        let h = signed(body, now, EVENT, kind);
        r.handle(&h, body.as_bytes(), count).await.unwrap();
    }
    let retry = signed_by(body, now + 60, ATTEMPT, EVENT, "payment.incoming");
    r.handle(&retry, body.as_bytes(), count).await.unwrap();
    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 2);
}

// An unreadable body is delivered only after the token, the MAC and the time passed.
#[tokio::test]
async fn unreadable_body_without_a_valid_mac_or_time_never_reaches_the_handler() {
    let r = receiver();
    let now = Timestamp::now().as_second();
    let mut bad_mac = signed("{", now, EVENT, "payment.incoming");
    bad_mac.insert("x-bank-signature", "0".repeat(64).parse().unwrap());
    let stale = signed("{", now - 301, EVENT, "payment.incoming");
    for (headers, status) in [(bad_mac, 401), (stale, 503)] {
        let error = r
            .handle(&headers, b"{", |_| async {
                panic!("the handler must not run");
                #[allow(unreachable_code)]
                Ok::<_, String>(())
            })
            .await
            .unwrap_err();
        assert_eq!(error.status(), status);
    }
}

// ---- #177: the maintainer's decisions of 2026-12-23 -------------------------------
//
// corp-api retries a timeout, a connection error, a 3xx, a 408, a 429 and a 5xx, and
// no other 4xx (spec, tag `webhooks`). The expected statuses come from the decisions
// listed in the issue, the order of the checks from go-monobank-sdk's handler
// (`business/webhook_handler.go`, `accept`), so both SDKs answer alike.

fn status(r: &Receiver, h: &HeaderMap, body: &str, now: i64) -> u16 {
    match r.verify(h, body.as_bytes(), now) {
        Ok(_) => 200,
        Err(error) => error.status().as_u16(),
    }
}

// 1. `active_tokens` can fail; failing or empty answers 503, an unknown token with a
// nonempty list stays 401.
#[test]
fn tokens_that_cannot_be_read_or_are_none_answer_503() {
    let h = signed(BODY, 1000, EVENT, "payment.incoming");
    let failing = Receiver::new(Secret::new(KEY), || {
        Err::<Vec<Secret>, _>(std::io::Error::other("PRIVATE store down"))
    })
    .unwrap();
    let error = failing.verify(&h, BODY.as_bytes(), 1000).unwrap_err();
    assert!(
        matches!(error, WebhookError::TokensUnavailable(Some(_))),
        "{error:?}"
    );
    assert_eq!(error.status(), 503);
    assert!(!error.to_string().contains("PRIVATE"));
    let empty = |r: Receiver| {
        let error = r.verify(&h, BODY.as_bytes(), 1000).unwrap_err();
        assert!(
            matches!(error, WebhookError::TokensUnavailable(None)),
            "{error:?}"
        );
    };
    empty(Receiver::new(Secret::new(KEY), || None::<Secret>).unwrap());
    empty(Receiver::new(Secret::new(KEY), Vec::<Secret>::new).unwrap());
    empty(Receiver::new(Secret::new(KEY), || Some(Secret::new(""))).unwrap());
    empty(Receiver::new(Secret::new(KEY), || [Secret::new(""), Secret::new(" ")]).unwrap());
    empty(Receiver::new(Secret::new(KEY), || Ok::<_, std::io::Error>(None::<Secret>)).unwrap());
    // A nonempty list without the token: 401, as before.
    let other = Receiver::new(Secret::new(KEY), || {
        vec![Secret::new(""), Secret::new("new")]
    })
    .unwrap();
    assert_eq!(status(&other, &h, BODY, 1000), 401);
    // The list as a `Result`, an array, a vector.
    for r in [
        Receiver::new(Secret::new(KEY), || {
            Ok::<_, std::io::Error>(vec![Secret::new(TOKEN)])
        })
        .unwrap(),
        Receiver::new(Secret::new(KEY), || {
            [Secret::new("new"), Secret::new(TOKEN)]
        })
        .unwrap(),
        Receiver::new(Secret::new(KEY), || vec![Secret::new(TOKEN)]).unwrap(),
    ] {
        assert_eq!(status(&r, &h, BODY, 1000), 200);
    }
    // No bearer token at all is 401 before the list is asked for (Go's order).
    let mut anonymous = h.clone();
    anonymous.remove("authorization");
    let asked = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counter = Arc::clone(&asked);
    let counting = Receiver::new(Secret::new(KEY), move || {
        counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        None::<Secret>
    })
    .unwrap();
    assert_eq!(status(&counting, &anonymous, BODY, 1000), 401);
    assert_eq!(asked.load(std::sync::atomic::Ordering::SeqCst), 0);
    assert_eq!(status(&counting, &h, BODY, 1000), 503);
    assert_eq!(asked.load(std::sync::atomic::Ordering::SeqCst), 1);
}

// The other headers are looked at before the list is asked for: one that is missing, there
// twice or malformed is 401 whatever the list would say, and with a list that fails too.
#[test]
fn a_malformed_header_is_401_before_the_tokens_are_asked_for() {
    let asked = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counter = Arc::clone(&asked);
    let asked = || asked.load(std::sync::atomic::Ordering::SeqCst);
    let r = Receiver::new(Secret::new(KEY), move || {
        counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        None::<Secret>
    })
    .unwrap();
    let h = signed(BODY, 1000, EVENT, "payment.incoming");
    for name in [
        "x-bank-signature-version",
        "x-bank-event-id",
        "x-bank-delivery-id",
        "x-bank-event-type",
        "x-bank-timestamp",
        "x-bank-signature",
    ] {
        let mut missing = h.clone();
        missing.remove(name);
        let mut twice = h.clone();
        twice.append(name, h[name].clone());
        let mut malformed = h.clone();
        malformed.insert(name, "not / this".parse().unwrap());
        for headers in [missing, twice, malformed] {
            assert_eq!(status(&r, &headers, BODY, 1000), 401, "{name}");
        }
    }
    assert_eq!(asked(), 0);
    assert_eq!(status(&r, &h, BODY, 1000), 503, "no token");
    assert_eq!(asked(), 1);
    // The form of another version's headers is not known: the token decides first.
    let mut version = h;
    version.insert("x-bank-signature-version", "2".parse().unwrap());
    version.remove("x-bank-event-id");
    assert_eq!(status(&r, &version, BODY, 1000), 503);
    assert_eq!(asked(), 2);
}

// 2. A valid MAC with a timestamp outside ±300 s is 503; the MAC comes first, so a bad
// one stays 401 whatever the time (the maintainer, 2026-12-23).
#[test]
fn a_valid_mac_outside_the_window_answers_503() {
    let r = receiver();
    let h = signed(BODY, 1000, EVENT, "payment.incoming");
    for (now, behind) in [(1301, 301), (699, -301), (i64::MAX, i64::MAX - 1000)] {
        let error = r.verify(&h, BODY.as_bytes(), now).unwrap_err();
        match error {
            WebhookError::OutsideWindow { seconds_behind } => assert_eq!(seconds_behind, behind),
            other => panic!("{other:?}"),
        }
    }
    for now in [700, 1000, 1300] {
        assert_eq!(status(&r, &h, BODY, now), 200);
    }
    let mut forged = h;
    forged.insert("x-bank-signature", "0".repeat(64).parse().unwrap());
    for now in [i64::MIN, 699, 700, 1000, 1300, 1301, i64::MAX] {
        assert_eq!(status(&r, &forged, BODY, now), 401, "{now}");
    }
    // A time the signature covers but no `i64` holds is malformed: 401.
    let h = sign(
        KEY,
        BODY,
        "99999999999999999999",
        EVENT,
        ATTEMPT,
        "payment.incoming",
    );
    assert_eq!(status(&r, &h, BODY, 1000), 401);
    // Far outside jiff's range but signed: outside the window, never a panic.
    let h = sign(
        KEY,
        BODY,
        &i64::MAX.to_string(),
        EVENT,
        ATTEMPT,
        "payment.incoming",
    );
    assert_eq!(status(&r, &h, BODY, 1000), 503);
    let h = sign(KEY, BODY, "", EVENT, ATTEMPT, "payment.incoming");
    assert_eq!(status(&r, &h, BODY, 1000), 401);
}

// 3a. An unknown `X-Bank-Event-Type` under a valid MAC is `Unparsed`, whatever the
// body, with an `unknown-value` report that never shows the value. The bodies, the
// reason and the report's fields are go-monobank-sdk's
// (`business/webhook_unparsed_test.go`, `TestUnparsedWebhook_UnknownEventType`).
#[test]
fn an_unknown_event_type_is_unparsed() {
    const SPEC: &str = r#"{"version":1,"payment":{"id":"payment_123","externalReference":"external_ref_456","time":1789043696,"completedTime":1789043700,"description":"Оплата рахунку","amount":1500.00,"currencyCode":"UAH","receiptId":"receipt_789","salaryRegistryId":"42d72595-e256-4fcd-aa2f-bc92ae5fe4e4","counterEdrpou":"12345678","counterIban":"UA000000000000000000000000000","companyIban":"UA000000000000000000000000001","counterName":"Контрагент компанії","reverse":false,"status":"DONE","ultimateDebit":{"name":"Назва кінцевого платника","idCode":"87654321"}}}"#;
    let kind = "payment.PRIVATE_1";
    let reason = "X-Bank-Event-Type: a value the SDK does not know (class other, length 17)";
    for body in [SPEC, BODY, r#"{"payment":{}}"#] {
        let h = signed(body, 1000, EVENT, kind);
        let event = unparsed(receiver().verify(&h, body.as_bytes(), 1000).unwrap());
        assert_eq!(event.kind(), &EventType::Unknown(kind.to_owned()));
        assert_eq!(event.body(), body.as_bytes());
        assert_eq!(event.reason(), reason);
        let key = WebhookEvent::Unparsed(event.clone())
            .dedup_key()
            .unwrap()
            .into_owned();
        assert_eq!(key, format!("body|{kind}|{}", sha256_hex(body.as_bytes())));
        let report = event.report();
        let url = report.issue_url();
        assert!(url.contains("&kind=unknown-value&"), "{url}");
        assert!(url.contains("&where=webhook%3Abusiness&"), "{url}");
        assert!(
            url.contains(&format!("&reason={}&", encode(reason))),
            "{url}"
        );
        assert!(
            url.contains(&format!(
                "&title={}&",
                encode(
                    "Undocumented behaviour: unknown-value webhook:business (X-Bank-Event-Type)"
                )
            )),
            "{url}"
        );
        assert!(url.contains(&encode(r#""payment":{"#)), "{url}");
        assert!(report.message().starts_with(&format!(
            "monobank sent a payment event of a type this SDK does not know: {reason}.\n"
        )));
        // The value is for the application (`kind()`, `Debug`), not for a public issue.
        for public in [event.reason(), report.message(), url] {
            assert!(!public.contains("PRIVATE"), "{public}");
        }
    }
    // The listed types are payments; the type is compared as sent.
    for (listed, expected) in [
        ("payment.incoming", EventType::Incoming),
        ("payment.outgoing", EventType::Outgoing),
    ] {
        let h = signed(SPEC, 1000, EVENT, listed);
        assert_eq!(
            payment(receiver().verify(&h, SPEC.as_bytes(), 1000).unwrap()).kind,
            expected
        );
    }
    let h = signed(SPEC, 1000, EVENT, "payment.Incoming");
    unparsed(receiver().verify(&h, SPEC.as_bytes(), 1000).unwrap());
    // The length has a limit, as in every report.
    let long = format!("payment.{}", "a".repeat(5000));
    let h = signed(SPEC, 1000, EVENT, &long);
    let event = unparsed(receiver().verify(&h, SPEC.as_bytes(), 1000).unwrap());
    assert!(event.reason().ends_with("length 64)"), "{}", event.reason());
}

// 3b. An unknown `X-Bank-Signature-Version` cannot be verified: 503, so the bank tries
// again until the SDK is updated. One that is missing or not a version is 401. The
// token is checked first.
#[test]
fn an_unknown_signature_version_answers_503() {
    let r = receiver();
    let h = signed(BODY, 1000, EVENT, "payment.incoming");
    for version in ["2", "1.1", "v2", "2_beta-1", "01"] {
        let mut changed = h.clone();
        changed.insert("x-bank-signature-version", version.parse().unwrap());
        let error = r.verify(&changed, BODY.as_bytes(), 1000).unwrap_err();
        assert!(
            matches!(error, WebhookError::UnsupportedVersion),
            "{version}: {error:?}"
        );
        assert_eq!(error.status(), 503);
        // Before the MAC: it cannot be checked.
        changed.insert("x-bank-signature", "0".repeat(64).parse().unwrap());
        assert_eq!(status(&r, &changed, BODY, 1000), 503, "{version}");
        // After the token.
        changed.insert("authorization", "Bearer wrong".parse().unwrap());
        assert_eq!(status(&r, &changed, BODY, 1000), 401, "{version}");
    }
    for version in ["", " 1", "1 ", "1/2", "2;x"] {
        let mut changed = h.clone();
        changed.insert("x-bank-signature-version", version.parse().unwrap());
        assert_eq!(status(&r, &changed, BODY, 1000), 401, "{version:?}");
    }
    let mut missing = h;
    missing.remove("x-bank-signature-version");
    assert_eq!(status(&r, &missing, BODY, 1000), 401);
}

// 5. Several signing secrets: both keys work while `save_webhook` replaces one.
#[test]
fn deliveries_signed_with_any_listed_secret_are_accepted() {
    let r = Receiver::builder(Secret::new("new key"), || Some(Secret::new(TOKEN)))
        .add_signing_secret(Secret::new(KEY))
        .build()
        .unwrap();
    for key in ["new key", KEY] {
        let h = sign(key, BODY, "1000", EVENT, ATTEMPT, "payment.incoming");
        assert_eq!(status(&r, &h, BODY, 1000), 200, "{key}");
    }
    let h = sign(
        "another key",
        BODY,
        "1000",
        EVENT,
        ATTEMPT,
        "payment.incoming",
    );
    assert_eq!(status(&r, &h, BODY, 1000), 401);
    // Only the listed ones: the default receiver knows one key.
    let h = sign("new key", BODY, "1000", EVENT, ATTEMPT, "payment.incoming");
    assert_eq!(status(&receiver(), &h, BODY, 1000), 401);
    for blank in ["", " "] {
        let built = Receiver::builder(Secret::new(KEY), || Some(Secret::new(TOKEN)))
            .add_signing_secret(Secret::new(blank))
            .build();
        assert!(built.is_err(), "{blank:?}");
    }
    let debug = format!(
        "{:?}",
        Receiver::builder(Secret::new(KEY), || Some(Secret::new(TOKEN)))
            .add_signing_secret(Secret::new("new key"))
    );
    assert!(
        !debug.contains(KEY) && !debug.contains("new key"),
        "{debug}"
    );
}

// 6. No refusal on `Content-Type`: the MAC and the body decide.
#[test]
fn the_content_type_refuses_nothing() {
    let r = receiver();
    let h = signed(BODY, 1000, EVENT, "payment.incoming");
    let mut missing = h.clone();
    missing.remove("content-type");
    let mut repeated = h.clone();
    repeated.append("content-type", "application/json".parse().unwrap());
    let mut other = h.clone();
    other.insert("content-type", "text/plain".parse().unwrap());
    let mut charset = h;
    charset.insert(
        "content-type",
        "Application/JSON; charset=utf-8".parse().unwrap(),
    );
    for headers in [missing, repeated, other, charset] {
        payment(r.verify(&headers, BODY.as_bytes(), 1000).unwrap());
    }
}

// 7. Every rejection of `handle` and `receive` goes to `on_rejected`; answers do not.
#[tokio::test]
async fn every_rejection_reaches_on_rejected_and_answers_do_not() {
    let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
    let hook = Arc::clone(&seen);
    let store = Arc::new(MemoryDeduper::new());
    let another_instance = Receiver::builder(Secret::new(KEY), || Some(Secret::new(TOKEN)))
        .deduper(Arc::clone(&store))
        .build()
        .unwrap();
    let r = Receiver::builder(Secret::new(KEY), || Some(Secret::new(TOKEN)))
        .deduper(store)
        .max_body_bytes(4096)
        .on_rejected(move |error: &WebhookError| {
            hook.lock()
                .unwrap()
                .push((error.log_name(), error.status().as_u16()));
        })
        .build()
        .unwrap();
    assert!(format!("{r:?}").contains("on_rejected: true"));
    let now = Timestamp::now().as_second();
    let ok = |_| async { Ok::<_, String>(()) };
    let h = signed(BODY, now, EVENT, "payment.incoming");
    // 401, 413, 503 (window), 503 (version), 503 (another instance holds the claim), 500.
    let _ = r.handle(&HeaderMap::new(), BODY.as_bytes(), ok).await;
    let _ = r.handle(&h, &[b' '; 4097], ok).await;
    let stale = signed(BODY, now - 400, EVENT, "payment.incoming");
    let _ = r.handle(&stale, BODY.as_bytes(), ok).await;
    let mut version = h.clone();
    version.insert("x-bank-signature-version", "2".parse().unwrap());
    let _ = r.receive(&version, BODY.as_bytes()).await;
    let pending = another_instance
        .receive(&h, BODY.as_bytes())
        .await
        .unwrap()
        .into_new()
        .unwrap();
    let _ = r.receive(&h, BODY.as_bytes()).await;
    pending.release().await.unwrap();
    let _ = r
        .handle(&h, BODY.as_bytes(), |_| async { Err("PRIVATE") })
        .await;
    // 200s: a new event, its duplicate, an unparsed one.
    r.handle(&h, BODY.as_bytes(), ok).await.unwrap();
    r.handle(&h, BODY.as_bytes(), ok).await.unwrap();
    let h = signed("{", now, EVENT, "payment.incoming");
    r.handle(&h, b"{", ok).await.unwrap();
    assert_eq!(
        *seen.lock().unwrap(),
        vec![
            ("Signature", 401),
            ("TooLarge", 413),
            ("OutsideWindow", 503),
            ("UnsupportedVersion", 503),
            ("InProgress", 503),
            ("Handler", 500),
        ]
    );
}

#[tokio::test]
async fn a_panicking_hook_keeps_the_answer_and_runs_once() {
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counter = Arc::clone(&calls);
    let r = Receiver::builder(Secret::new(KEY), || Some(Secret::new(TOKEN)))
        .on_rejected(move |_: &WebhookError| {
            counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            panic!("the hook failed");
        })
        .build()
        .unwrap();
    let error = r
        .handle(&HeaderMap::new(), BODY.as_bytes(), |_| async {
            Ok::<_, String>(())
        })
        .await
        .unwrap_err();
    assert_eq!(error.status(), 401);
    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);
}

/// The percent-encoding of the report's link (RFC 3986's unreserved characters stay).
fn encode(text: &str) -> String {
    let mut out = String::new();
    for b in text.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            out.push(char::from(b));
        } else {
            write!(out, "%{b:02X}").unwrap();
        }
    }
    out
}

/// A host that reads the body itself (the Laravel routes, a framework of your own)
/// reports what it refused before `handle` through the receiver: logged, given to
/// `on_rejected` and answered with the receiver's statuses (#334).
#[tokio::test]
async fn refusals_made_before_handle_reach_the_hook() {
    let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
    let hook = Arc::clone(&seen);
    let receiver = Receiver::builder(Secret::new(KEY), || Some(Secret::new(TOKEN)))
        .max_body_bytes(4096)
        .on_rejected(move |error: &WebhookError| {
            hook.lock()
                .unwrap()
                .push((error.log_name(), error.status().as_u16()));
        })
        .build()
        .unwrap();
    let too_large = receiver.refuse_too_large();
    assert!(
        matches!(too_large, WebhookError::TooLarge { limit: 4096 }),
        "{too_large:?}"
    );
    let incomplete = receiver.refuse_incomplete_body();
    assert!(
        matches!(incomplete, WebhookError::IncompleteBody),
        "{incomplete:?}"
    );
    assert_eq!(
        *seen.lock().unwrap(),
        [("TooLarge", 413), ("IncompleteBody", 408)]
    );
}

/// A panicking hook changes no refusal made before `handle`.
#[tokio::test]
async fn a_panicking_hook_changes_no_refusal_made_before_handle() {
    let receiver = Receiver::builder(Secret::new(KEY), || Some(Secret::new(TOKEN)))
        .on_rejected(|_: &WebhookError| panic!("the hook fails"))
        .build()
        .unwrap();
    assert_eq!(receiver.refuse_too_large().status().as_u16(), 413);
    assert_eq!(receiver.refuse_incomplete_body().status().as_u16(), 408);
}

/// The first chunk arrives immediately. Both gaps fit the default 10 s
/// separately, but the deadline must cover the entire request.
#[cfg(any(feature = "axum", feature = "actix-web"))]
fn spaced_body<B: From<&'static [u8]>, E>(
    gap: Duration,
) -> impl futures_util::Stream<Item = Result<B, E>> {
    use futures_util::StreamExt as _;
    let (first, rest) = BODY.as_bytes().split_at(10);
    let (second, last) = rest.split_at(10);
    futures_util::stream::iter([(Duration::ZERO, first), (gap, second), (gap, last)]).then(
        |(delay, bytes)| async move {
            if !delay.is_zero() {
                tokio::time::sleep(delay).await;
            }
            Ok(B::from(bytes))
        },
    )
}

#[cfg(feature = "axum")]
mod router {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};

    use axum::body::{Body, Bytes};
    use monobank_core::BoxFuture;
    use tower::ServiceExt as _;

    use super::*;

    fn post(headers: &HeaderMap, body: Body) -> http::Request<Body> {
        let mut request = http::Request::post("/").body(body).unwrap();
        *request.headers_mut() = headers.clone();
        request
    }

    fn reporting(seen: &Arc<Mutex<Vec<(&'static str, u16)>>>) -> ReceiverBuilder {
        let hook = Arc::clone(seen);
        Receiver::builder(Secret::new(KEY), || Some(Secret::new(TOKEN))).on_rejected(
            move |error: &WebhookError| {
                hook.lock()
                    .unwrap()
                    .push((error.log_name(), error.status().as_u16()));
            },
        )
    }

    /// Only POST is served; the 405 names it in `Allow`, as the actix-web resource's does.
    #[tokio::test]
    async fn only_post_is_answered() {
        let app = receiver().into_router(|_| async { Ok::<_, String>(()) });
        let get = http::Request::get("/").body(Body::empty()).unwrap();
        let answer = app.oneshot(get).await.unwrap();
        assert_eq!(answer.status(), 405);
        assert_eq!(answer.headers()["allow"], "POST");
    }

    /// A signed delivery is 200 and reaches the handler once; a body signed with another
    /// key is 401, reported, and does not.
    #[tokio::test]
    async fn the_router_runs_a_signed_delivery_and_refuses_a_forged_one() {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let runs = Arc::new(AtomicUsize::new(0));
        let handler_runs = Arc::clone(&runs);
        let app = reporting(&seen).build().unwrap().into_router(move |_| {
            handler_runs.fetch_add(1, Ordering::SeqCst);
            async { Ok::<_, String>(()) }
        });
        let now = Timestamp::now().as_second();
        let forged = sign(
            "another key",
            BODY,
            &now.to_string(),
            EVENT,
            ATTEMPT,
            "payment.incoming",
        );
        let answer = app
            .clone()
            .oneshot(post(&forged, Body::from(BODY)))
            .await
            .unwrap();
        assert_eq!(answer.status(), 401);
        assert_eq!(runs.load(Ordering::SeqCst), 0);
        let h = signed(BODY, now, EVENT, "payment.incoming");
        let answer = app.oneshot(post(&h, Body::from(BODY))).await.unwrap();
        assert_eq!(answer.status(), 200);
        assert_eq!(runs.load(Ordering::SeqCst), 1);
        assert_eq!(*seen.lock().unwrap(), vec![("Signature", 401)]);
    }

    #[tokio::test(start_paused = true)]
    async fn body_timeout_covers_both_gaps_but_excludes_the_handler() {
        for (gap_secs, expected) in [(6, 408), (4, 200)] {
            let gap = Duration::from_secs(gap_secs);
            let seen = Arc::new(Mutex::new(Vec::new()));
            let receiver = reporting(&seen).build().unwrap();
            let h = signed(
                BODY,
                Timestamp::now().as_second(),
                EVENT,
                "payment.incoming",
            );
            let handler = |_| async {
                tokio::time::sleep(Duration::from_secs(15)).await;
                Ok::<_, String>(())
            };
            let start = tokio::time::Instant::now();
            let body = Body::from_stream(spaced_body::<Bytes, std::io::Error>(gap));
            let app = receiver.into_router(handler);
            let status = app.oneshot(post(&h, body)).await.unwrap().status().as_u16();
            assert_eq!(status, expected);
            if expected == 408 {
                assert!(
                    (Duration::from_secs(10)..Duration::from_millis(10_005))
                        .contains(&start.elapsed())
                );
                assert_eq!(*seen.lock().unwrap(), [("IncompleteBody", 408)]);
            } else {
                assert!(start.elapsed() >= Duration::from_secs(23));
                assert!(seen.lock().unwrap().is_empty());
            }
        }
    }

    // 4. A body that does not arrive whole is 408 (the bank retries it), not axum's 400;
    // 7. it and axum's own 413 go to the hook.
    #[tokio::test]
    async fn the_router_answers_408_and_413_and_reports_them() {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let app = reporting(&seen)
            .max_body_bytes(64)
            .build()
            .unwrap()
            .into_router(|_| async { Ok::<_, String>(()) });
        let h = signed(
            BODY,
            Timestamp::now().as_second(),
            EVENT,
            "payment.incoming",
        );
        let broken = futures_util::stream::iter([
            Ok(Bytes::from_static(b"{\"version\":1,")),
            Err(std::io::Error::other("connection reset")),
        ]);
        let answer = app
            .clone()
            .oneshot(post(&h, Body::from_stream(broken)))
            .await
            .unwrap();
        assert_eq!(answer.status(), 408);
        let answer = app
            .oneshot(post(&h, Body::from(" ".repeat(65))))
            .await
            .unwrap();
        assert_eq!(answer.status(), 413);
        assert_eq!(
            *seen.lock().unwrap(),
            vec![("IncompleteBody", 408), ("TooLarge", 413)]
        );
    }

    /// A deduper that panics when asked to claim: a panic in `handle` outside the
    /// handler's own task.
    struct PanickingDeduper;

    impl Deduper for PanickingDeduper {
        #[allow(clippy::panic, reason = "the panic is what this test deduper is for")]
        fn claim<'a>(
            &'a self,
            _: &'a str,
            _: Duration,
        ) -> BoxFuture<'a, monobank_core::Result<Claim>> {
            panic!("the store is broken")
        }

        fn confirm<'a>(&'a self, _: &'a str) -> BoxFuture<'a, monobank_core::Result<()>> {
            Box::pin(async { Ok(()) })
        }

        fn release<'a>(
            &'a self,
            _: &'a str,
            _: &'a ClaimToken,
        ) -> BoxFuture<'a, monobank_core::Result<()>> {
            Box::pin(async { Ok(()) })
        }
    }

    #[tokio::test]
    async fn a_panic_outside_the_handler_answers_500_and_is_reported_once() {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let runs = Arc::new(AtomicUsize::new(0));
        let handler_runs = Arc::clone(&runs);
        let app = reporting(&seen)
            .deduper(PanickingDeduper)
            .build()
            .unwrap()
            .into_router(move |_| {
                handler_runs.fetch_add(1, Ordering::SeqCst);
                async { Ok::<_, String>(()) }
            });
        let h = signed(
            BODY,
            Timestamp::now().as_second(),
            EVENT,
            "payment.incoming",
        );
        let answer = app.oneshot(post(&h, Body::from(BODY))).await.unwrap();
        assert_eq!(answer.status(), 500);
        assert_eq!(runs.load(Ordering::SeqCst), 0);
        assert_eq!(*seen.lock().unwrap(), vec![("Handler", 500)]);
    }
}

/// The tests of `router` above, on the actix-web resource, in process with actix-web's
/// test service as those use tower's.
#[cfg(feature = "actix-web")]
mod actix_resource {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};

    use actix_web::dev::Payload;
    use actix_web::error::PayloadError;
    use actix_web::test::{TestRequest, call_service, init_service};
    use actix_web::web::Bytes;
    use actix_web::{App, Resource};
    use monobank_core::BoxFuture;

    use super::*;

    const PATH: &str = "/webhooks/monobank/business";

    fn reporting(seen: &Arc<Mutex<Vec<(&'static str, u16)>>>) -> ReceiverBuilder {
        let hook = Arc::clone(seen);
        Receiver::builder(Secret::new(KEY), || Some(Secret::new(TOKEN))).on_rejected(
            move |error: &WebhookError| {
                hook.lock()
                    .unwrap()
                    .push((error.log_name(), error.status().as_u16()));
            },
        )
    }

    fn post(headers: &HeaderMap) -> TestRequest {
        headers
            .iter()
            .fold(TestRequest::post().uri(PATH), |request, (name, value)| {
                request.append_header((name.as_str(), value.as_bytes()))
            })
    }

    /// Sends `request` to an app with `resource`, with `payload` as its body if given,
    /// and returns the status.
    async fn status(resource: Resource, request: TestRequest, payload: Option<Payload>) -> u16 {
        let app = init_service(App::new().service(resource)).await;
        let mut request = request.to_request();
        if let Some(payload) = payload {
            request = request.replace_payload(payload).0;
        }
        call_service(&app, request).await.status().as_u16()
    }

    #[tokio::test]
    async fn the_resource_releases_on_panic() {
        let r = receiver();
        let resource = r.clone().into_actix_resource(PATH, |_| async {
            panic!("handler failed");
            #[allow(unreachable_code)]
            Ok::<_, String>(())
        });
        let h = signed(
            BODY,
            Timestamp::now().as_second(),
            EVENT,
            "payment.incoming",
        );
        let request = post(&h).set_payload(BODY);
        assert_eq!(status(resource, request, None).await, 500);
        assert!(
            r.receive(&h, BODY.as_bytes())
                .await
                .unwrap()
                .into_new()
                .is_some(),
            "the claim was released"
        );
    }

    #[tokio::test]
    async fn the_resource_runs_a_signed_delivery_and_refuses_a_forged_one() {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let runs = Arc::new(AtomicUsize::new(0));
        let resource = || {
            let handler_runs = Arc::clone(&runs);
            reporting(&seen)
                .build()
                .unwrap()
                .into_actix_resource(PATH, move |_| {
                    handler_runs.fetch_add(1, Ordering::SeqCst);
                    async { Ok::<_, String>(()) }
                })
        };
        let now = Timestamp::now().as_second();
        let forged = sign(
            "another key",
            BODY,
            &now.to_string(),
            EVENT,
            ATTEMPT,
            "payment.incoming",
        );
        let request = post(&forged).set_payload(BODY);
        assert_eq!(status(resource(), request, None).await, 401);
        assert_eq!(runs.load(Ordering::SeqCst), 0);
        let h = signed(BODY, now, EVENT, "payment.incoming");
        let request = post(&h).set_payload(BODY);
        assert_eq!(status(resource(), request, None).await, 200);
        assert_eq!(runs.load(Ordering::SeqCst), 1);
        assert_eq!(*seen.lock().unwrap(), vec![("Signature", 401)]);
    }

    #[tokio::test(start_paused = true)]
    async fn body_timeout_covers_both_gaps_but_excludes_the_handler() {
        for (gap_secs, expected) in [(6, 408), (4, 200)] {
            let gap = Duration::from_secs(gap_secs);
            let seen = Arc::new(Mutex::new(Vec::new()));
            let receiver = reporting(&seen).build().unwrap();
            let h = signed(
                BODY,
                Timestamp::now().as_second(),
                EVENT,
                "payment.incoming",
            );
            let handler = |_| async {
                tokio::time::sleep(Duration::from_secs(15)).await;
                Ok::<_, String>(())
            };
            let start = tokio::time::Instant::now();
            let payload: Payload = Payload::Stream {
                payload: Box::pin(spaced_body(gap)),
            };
            let resource = receiver.into_actix_resource(PATH, handler);
            let status = status(resource, post(&h), Some(payload)).await;
            assert_eq!(status, expected);
            if expected == 408 {
                assert!(
                    (Duration::from_secs(10)..Duration::from_millis(10_005))
                        .contains(&start.elapsed())
                );
                assert_eq!(*seen.lock().unwrap(), [("IncompleteBody", 408)]);
            } else {
                assert!(start.elapsed() >= Duration::from_secs(23));
                assert!(seen.lock().unwrap().is_empty());
            }
        }
    }

    #[tokio::test]
    async fn the_resource_answers_408_and_413_and_reports_them() {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let resource = || {
            reporting(&seen)
                .max_body_bytes(64)
                .build()
                .unwrap()
                .into_actix_resource(PATH, |_| async { Ok::<_, String>(()) })
        };
        let h = signed(
            BODY,
            Timestamp::now().as_second(),
            EVENT,
            "payment.incoming",
        );
        let broken = futures_util::stream::iter([
            Ok(Bytes::from_static(b"{\"version\":1,")),
            Err(PayloadError::Incomplete(None)),
        ]);
        let broken: Pin<Box<dyn futures_util::Stream<Item = _>>> = Box::pin(broken);
        let broken = Some(Payload::Stream { payload: broken });
        assert_eq!(status(resource(), post(&h), broken).await, 408);
        let request = post(&h).set_payload(" ".repeat(65));
        assert_eq!(status(resource(), request, None).await, 413);
        assert_eq!(
            *seen.lock().unwrap(),
            vec![("IncompleteBody", 408), ("TooLarge", 413)]
        );
    }

    #[tokio::test]
    async fn only_post_is_answered() {
        let app = init_service(
            App::new()
                .service(receiver().into_actix_resource(PATH, |_| async { Ok::<_, String>(()) })),
        )
        .await;
        let get = call_service(&app, TestRequest::get().uri(PATH).to_request()).await;
        assert_eq!(get.status().as_u16(), 405);
        assert_eq!(get.headers().get("allow").unwrap(), "POST");
    }

    /// A deduper that panics when asked to claim: a panic in `handle` outside the
    /// handler's own task.
    struct PanickingDeduper;

    impl Deduper for PanickingDeduper {
        #[allow(clippy::panic, reason = "the panic is what this test deduper is for")]
        fn claim<'a>(
            &'a self,
            _: &'a str,
            _: Duration,
        ) -> BoxFuture<'a, monobank_core::Result<Claim>> {
            panic!("the store is broken")
        }

        fn confirm<'a>(&'a self, _: &'a str) -> BoxFuture<'a, monobank_core::Result<()>> {
            Box::pin(async { Ok(()) })
        }

        fn release<'a>(
            &'a self,
            _: &'a str,
            _: &'a ClaimToken,
        ) -> BoxFuture<'a, monobank_core::Result<()>> {
            Box::pin(async { Ok(()) })
        }
    }

    #[tokio::test]
    async fn a_panic_outside_the_handler_answers_500_and_is_reported_once() {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let runs = Arc::new(AtomicUsize::new(0));
        let handler_runs = Arc::clone(&runs);
        let resource = reporting(&seen)
            .deduper(PanickingDeduper)
            .build()
            .unwrap()
            .into_actix_resource(PATH, move |_| {
                handler_runs.fetch_add(1, Ordering::SeqCst);
                async { Ok::<_, String>(()) }
            });
        let h = signed(
            BODY,
            Timestamp::now().as_second(),
            EVENT,
            "payment.incoming",
        );
        let request = post(&h).set_payload(BODY);
        assert_eq!(status(resource, request, None).await, 500);
        assert_eq!(runs.load(Ordering::SeqCst), 0);
        assert_eq!(*seen.lock().unwrap(), vec![("Handler", 500)]);
    }
}

// ---- The body: go-monobank-sdk's fixtures and the four differences ----------------
//
// The bodies and reasons below are those of go-monobank-sdk's
// `business/webhook_event_test.go` (`TestWebhookPayment_Accepted`,
// `TestWebhookPayment_OptionalFields`, `TestUnparsedWebhook_RequiredFields`,
// `TestUnparsedWebhook_MoreReasons`, `TestUnparsedWebhook_DeepNesting`), so both SDKs
// read and refuse the same bodies with the same words. Where this SDK settles one of
// the four differences of #177 otherwise, the test says so.

fn read(body: &str) -> Payment {
    let h = signed(body, 1000, EVENT, "payment.incoming");
    match receiver().verify(&h, body.as_bytes(), 1000) {
        Ok(WebhookEvent::Payment(event)) => event.payment,
        other => panic!("{other:?} for {}", &body[..body.len().min(200)]),
    }
}

fn refused(body: &str) -> UnparsedEvent {
    let h = signed(body, 1000, EVENT, "payment.incoming");
    match receiver().verify(&h, body.as_bytes(), 1000) {
        Ok(WebhookEvent::Unparsed(event)) => event,
        other => panic!("{other:?} for {}", &body[..body.len().min(200)]),
    }
}

/// `BODY` with its one `old` replaced.
fn replace(old: &str, with: &str) -> String {
    assert_eq!(BODY.matches(old).count(), 1, "{old}");
    BODY.replacen(old, with, 1)
}

/// Every field, to compare two payments (`Payment` has no `PartialEq`).
fn fields(p: &Payment) -> String {
    format!(
        "{:?}",
        (
            p.id.as_str(),
            p.external_reference.as_ref().map(|r| r.as_str().to_owned()),
            p.time,
            p.completed_time,
            &p.description,
            p.amount.as_str(),
            &p.currency_code,
            p.receipt_id.as_ref().map(|r| r.as_str().to_owned()),
            p.salary_registry_id.as_ref().map(|r| r.as_str().to_owned()),
            (
                &p.counter_edrpou,
                p.counter_iban.as_ref().map(|i| i.as_str().to_owned()),
                p.company_iban.as_ref().map(|i| i.as_str().to_owned()),
                &p.counter_name,
                p.reverse,
                p.status.as_str(),
                p.ultimate_debit
                    .as_ref()
                    .map(|u| (u.name.clone(), u.id_code.clone())),
            ),
        )
    )
}

#[test]
fn go_fixtures_bodies_that_are_read() {
    let p = read(BODY);
    assert_eq!(p.amount.as_str(), "9007199254740993.00");
    assert!(p.external_reference.is_none() && p.completed_time.is_none());
    assert_eq!(p.status, OperationStatus::Pending);
    assert!(read(&replace("\"reverse\":false", "\"reverse\":true")).reverse);
    // A number in a string is read.
    assert_eq!(
        read(&replace("9007199254740993.00", "\"12.50\""))
            .amount
            .as_str(),
        "12.50"
    );
    assert_eq!(
        read(&replace("9007199254740993.00", "1.5E+3"))
            .amount
            .as_str(),
        "1500"
    );
    read(&replace("9007199254740993.00", "1e64"));
    assert_eq!(read(&replace("PENDING", "NEW")).status.as_str(), "NEW");
    assert_eq!(read(&replace("1789043696", "-5")).time.as_second(), -5);
    let empty = read(&replace("{\"name\":\"PRIVATE\"}", "{}"))
        .ultimate_debit
        .unwrap();
    assert!(empty.name.is_none() && empty.id_code.is_none());
    // The spec asks to ignore what it does not list, and `version` is not checked.
    let deep = format!("{}{}", "[".repeat(100_000), "]".repeat(100_000));
    for body in [
        replace("\"version\":1,", ""),
        replace("\"version\":1", "\"version\":2"),
        replace("\"version\":1", "\"version\":1e400"),
        replace(
            "\"version\":1",
            "\"version\":1,\"Version\":\"x\",\"Payment\":7",
        ),
        replace(
            "\"new\":42",
            r#""new":[[{"id":1}]],"more":"\ud800","Reverse":"x","ID":1"#,
        ),
        replace("\"id\":\"pay\"", r#""\u0069d":"pay""#),
        format!(" \r\n\t{BODY}\n"),
        // Nesting in a field nobody reads is no reason to refuse.
        replace("\"new\":42", &format!("\"new\":{deep}")),
    ] {
        assert_eq!(
            fields(&read(&body)),
            fields(&p),
            "{}",
            &body[..body.len().min(200)]
        );
    }
    // Bytes that are not UTF-8 inside a field nobody reads.
    let mut bytes = replace("\"new\":42", "\"new\":\"#\"").into_bytes();
    let at = bytes.iter().position(|&b| b == b'#').unwrap();
    bytes[at] = 0xff;
    let h = signed(&bytes, 1000, EVENT, "payment.incoming");
    payment(receiver().verify(&h, &bytes, 1000).unwrap());
    for code in ["980", "uah", "XYZ1", "гривня"] {
        assert_eq!(read(&replace("UAH", code)).currency_code, code);
    }
}

#[test]
fn go_fixtures_optional_fields() {
    let required =
        r#""id":"pay","time":1,"amount":2,"currencyCode":"UAH","reverse":true,"status":"DONE""#;
    let want = fields(&read(&format!(r#"{{"payment":{{{required}}}}}"#)));
    for f in [
        "externalReference",
        "completedTime",
        "description",
        "receiptId",
        "salaryRegistryId",
        "counterEdrpou",
        "counterIban",
        "companyIban",
        "counterName",
        "ultimateDebit",
    ] {
        let body = format!(r#"{{"payment":{{{required},"{f}":null}}}}"#);
        assert_eq!(fields(&read(&body)), want, "{f}");
        let body = format!(r#"{{"payment":{{{required},"{f}":null,"{f}":null}}}}"#);
        assert_eq!(
            refused(&body).reason(),
            format!("payment.{f}: duplicate field")
        );
    }
    let body =
        format!(r#"{{"payment":{{{required},"ultimateDebit":{{"name":null,"idCode":null}}}}}}"#);
    let debit = read(&body).ultimate_debit.unwrap();
    assert!(debit.name.is_none() && debit.id_code.is_none());
}

#[test]
fn go_fixtures_required_fields() {
    let order = ["id", "time", "amount", "currencyCode", "reverse", "status"];
    let value = |f: &str| match f {
        "id" => r#""pay""#,
        "time" => "1789043696",
        "amount" => "15.5",
        "currencyCode" => r#""UAH""#,
        "reverse" => "false",
        _ => r#""DONE""#,
    };
    let noun = |f: &str| match f {
        "time" => "an integer",
        "amount" => "a number",
        "reverse" => "a boolean",
        _ => "a string",
    };
    let build = |field: &str, member: &str| {
        let members: Vec<String> = order
            .iter()
            .map(|f| {
                if *f == field {
                    member.to_owned()
                } else {
                    format!(r#""{f}":{}"#, value(f))
                }
            })
            .filter(|m| !m.is_empty())
            .collect();
        format!(r#"{{"payment":{{{}}}}}"#, members.join(","))
    };
    read(&build("", ""));
    for f in order {
        let (v, noun) = (value(f), noun(f));
        let upper = format!("{}{}", f[..1].to_uppercase(), &f[1..]);
        let mut cases: Vec<(String, String)> = vec![
            (String::new(), "missing".into()),
            (format!(r#""{upper}":{v}"#), "missing".into()),
            (format!(r#""{}":{v}"#, f.to_uppercase()), "missing".into()),
            (
                format!(r#""{f}":null"#),
                format!("expected {noun}, got null"),
            ),
            (format!(r#""{f}":{v},"{f}":{v}"#), "duplicate field".into()),
            (format!(r#""{f}":null,"{f}":{v}"#), "duplicate field".into()),
            (
                format!(r#""{f}":{v},"\u00{:02x}{}":{v}"#, f.as_bytes()[0], &f[1..]),
                "duplicate field".into(),
            ),
            (
                format!(r#""{f}":[{v}]"#),
                format!("expected {noun}, got an array"),
            ),
            (
                format!(r#""{f}":{{"a":1}}"#),
                format!("expected {noun}, got an object"),
            ),
        ];
        for (other, got) in [
            ("true", "a boolean"),
            ("7", "an integer"),
            ("1.5", "a number with a fraction or an exponent"),
            ("-99999999999999999999", "a number outside the 64-bit range"),
            (r#""PRIVATE""#, "a string"),
        ] {
            let accepted = got == noun || (f == "amount" && other != "true" && got != "a string");
            if !accepted {
                cases.push((
                    format!(r#""{f}":{other}"#),
                    format!("expected {noun}, got {got}"),
                ));
            }
        }
        for (member, want) in cases {
            let body = build(f, &member);
            assert_eq!(
                refused(&body).reason(),
                format!("payment.{f}: {want}"),
                "{body}"
            );
        }
    }
    let concatenated = format!("{BODY}{BODY}");
    let bom = format!("\u{feff}{BODY}");
    let trailing = format!("{BODY},");
    for (body, want) in [
        ("null", "body: expected an object, got null"),
        (r#""PRIVATE""#, "body: expected an object, got a string"),
        ("12", "body: expected an object, got an integer"),
        (" true ", "body: expected an object, got a boolean"),
        ("{}", "payment: missing"),
        (
            r#"{"payment":null}"#,
            "payment: expected an object, got null",
        ),
        (
            r#"{"payment":[]}"#,
            "payment: expected an object, got an array",
        ),
        (r#"{"payment":{},"payment":{}}"#, "payment: duplicate field"),
        (r#"{"Payment":{}}"#, "payment: missing"),
        (r#"{"payment":{}}"#, "payment.id: missing"),
        (trailing.as_str(), "the body is not JSON"),
        (concatenated.as_str(), "the body is not JSON"),
        (bom.as_str(), "the body is not JSON"),
    ] {
        assert_eq!(refused(body).reason(), want, "{body}");
    }
}

#[test]
fn go_fixtures_more_reasons() {
    let amount = "9007199254740993.00";
    for (old, with, want) in [
        (amount, "1e400", "payment.amount: a number out of range"),
        (amount, "-1e-400", "payment.amount: a number out of range"),
        (amount, "1e65", "payment.amount: a number out of range"),
        (amount, "1e-65", "payment.amount: a number out of range"),
        (
            amount,
            "0e99999999999999999999999",
            "payment.amount: a number out of range",
        ),
        (
            amount,
            r#""1e400""#,
            "payment.amount: expected a number, got a string",
        ),
        (
            amount,
            r#""""#,
            "payment.amount: expected a number, got a string",
        ),
        (
            amount,
            r#"" 12""#,
            "payment.amount: expected a number, got a string",
        ),
        (
            amount,
            r#""12,50""#,
            "payment.amount: expected a number, got a string",
        ),
        (
            amount,
            r#""+1""#,
            "payment.amount: expected a number, got a string",
        ),
        (
            amount,
            r#""\ud800""#,
            "payment.amount: expected a number, got a string",
        ),
        ("\"pay\"", r#"" \t\u00a0""#, "payment.id: empty"),
        ("\"UAH\"", "\"\"", "payment.currencyCode: empty"),
        ("\"UAH\"", r#"" \t\u00a0""#, "payment.currencyCode: empty"),
        ("\"PENDING\"", r#"" \t""#, "payment.status: empty"),
        // A blank field is named before a number that is no code, and that before a time.
        (
            r#""UAH","reverse":false,"status":"PENDING""#,
            r#""0","reverse":false,"status":"""#,
            "payment.status: empty",
        ),
        (
            r#""time":1789043696,"amount":9007199254740993.00,"currencyCode":"UAH""#,
            r#""time":99999999999999,"amount":9007199254740993.00,"currencyCode":"0""#,
            "payment.currencyCode: an integer out of range",
        ),
        // The id is named first, then the currency, then the status.
        (
            r#""id":"pay","time":1789043696,"amount":9007199254740993.00,"currencyCode":"UAH""#,
            r#""id":"","time":1789043696,"amount":9007199254740993.00,"currencyCode":"""#,
            "payment.id: empty",
        ),
        (
            r#""UAH","reverse":false,"status":"PENDING""#,
            r#""","reverse":false,"status":"""#,
            "payment.currencyCode: empty",
        ),
        (
            "\"pay\"",
            r#""\ud800""#,
            "payment.id: expected a string, got a string that is not valid Unicode",
        ),
        (
            "\"externalReference\":null",
            "\"externalReference\":7",
            "payment.externalReference: expected a string, got an integer",
        ),
        (
            "\"externalReference\":null",
            "\"completedTime\":\"PRIVATE\"",
            "payment.completedTime: expected an integer, got a string",
        ),
        (
            "\"externalReference\":null",
            "\"completedTime\":253402207201",
            "payment.completedTime: an integer out of range",
        ),
        (
            "{\"name\":\"PRIVATE\"}",
            "\"PRIVATE\"",
            "payment.ultimateDebit: expected an object, got a string",
        ),
        (
            "{\"name\":\"PRIVATE\"}",
            "{\"name\":{\"PRIVATE\":1}}",
            "payment.ultimateDebit.name: expected a string, got an object",
        ),
        (
            "{\"name\":\"PRIVATE\"}",
            "{\"idCode\":[\"PRIVATE\"]}",
            "payment.ultimateDebit.idCode: expected a string, got an array",
        ),
        (
            "{\"name\":\"PRIVATE\"}",
            "{\"name\":null,\"name\":null}",
            "payment.ultimateDebit.name: duplicate field",
        ),
        (
            "1789043696",
            "9223372036854775808",
            "payment.time: an integer out of range",
        ),
        (
            "1789043696",
            "18446744073709551616",
            "payment.time: expected an integer, got a number outside the 64-bit range",
        ),
        (
            "1789043696",
            "-377705023202",
            "payment.time: an integer out of range",
        ),
        // A field of another type comes before an empty one, whatever the body's order.
        (
            "\"id\":\"pay\",\"time\":1789043696",
            "\"id\":\"\",\"time\":\"PRIVATE\"",
            "payment.time: expected an integer, got a string",
        ),
        // The first field in the order of the spec, not of the body.
        (
            "\"reverse\":false,\"status\":\"PENDING\"",
            "\"status\":1,\"reverse\":1",
            "payment.reverse: expected a boolean, got an integer",
        ),
    ] {
        assert_eq!(refused(&replace(old, with)).reason(), want, "{with}");
    }
    for last in ["253402207200", "-377705023201"] {
        read(&replace("1789043696", last));
    }
}

// The four differences of #177, settled against the spec (2026-12-23, the maintainer
// may overrule).
#[test]
fn the_four_differences() {
    // 1. `"007"` in a string: the spec types `amount` as a number, and `007` is no JSON
    // number (RFC 8259, section 6, forbids leading zeros), so it is refused, as Go
    // does. Refused means `Unparsed`: the event still reaches the handler.
    for text in ["007", "-01", "00.5", "1e+-3", "1.", ".5", "1e", "0x1"] {
        let body = replace("9007199254740993.00", &format!("\"{text}\""));
        assert_eq!(
            refused(&body).reason(),
            "payment.amount: expected a number, got a string",
            "{text}"
        );
    }
    for (text, amount) in [("7", "7"), ("-0.5", "-0.5"), ("1E+2", "100"), ("0", "0")] {
        let body = replace("9007199254740993.00", &format!("\"{text}\""));
        assert_eq!(read(&body).amount.as_str(), amount, "{text}");
    }
    // 2. Time `-0`: JSON's grammar allows it, and it is the integer 0, which the
    // reason already calls an integer. Read, as Go does.
    assert_eq!(read(&replace("1789043696", "-0")).time.as_second(), 0);
    let body = replace("\"externalReference\":null", "\"completedTime\":-0");
    assert_eq!(read(&body).completed_time.unwrap().as_second(), 0);
    for fraction in ["-0.0", "0.0", "0e0", "-0e1"] {
        let body = replace("1789043696", fraction);
        assert_eq!(
            refused(&body).reason(),
            "payment.time: expected an integer, got a number with a fraction or an exponent",
            "{fraction}"
        );
    }
    // 3. A string holding `\ud800`: the field is named, as Go does.
    for (field, old) in [
        ("id", "\"pay\""),
        ("status", "\"PENDING\""),
        ("currencyCode", "\"UAH\""),
        ("counterName", "\"PRIVATE\",\"ultimate"),
    ] {
        let with = old.replacen(old.split('"').nth(1).unwrap(), r"\ud800", 1);
        let body = replace(old, &with);
        assert_eq!(
            refused(&body).reason(),
            format!("payment.{field}: expected a string, got a string that is not valid Unicode"),
            "{body}"
        );
    }
    let body = replace("{\"name\":\"PRIVATE\"}", r#"{"name":"a\udc00b"}"#);
    assert_eq!(
        refused(&body).reason(),
        "payment.ultimateDebit.name: expected a string, got a string that is not valid Unicode"
    );
    // A pair is Unicode.
    read(&replace("\"pay\"", r#""\ud83d\ude00""#));
    // 4. Deep nesting: the field is named with the JSON type that came at any depth
    // (Go says `a value of another kind` past encoding/json's 10 000 levels).
    // Go's case is 100 000 levels of arrays; objects are shallower only to keep the
    // test quick in a debug build.
    for depth in [200, 100_000] {
        let deep = format!("{}{}", "[".repeat(depth), "]".repeat(depth));
        let event = refused(&replace("\"pay\"", &deep));
        assert_eq!(
            event.reason(),
            "payment.id: expected a string, got an array"
        );
        assert!(!event.report().issue_url().is_empty());
    }
    for depth in [200, 2_000] {
        let deep = format!("{}{}", "{\"a\":".repeat(depth), "}".repeat(depth));
        let deep = deep.replacen("{\"a\":}", "{}", 1);
        let event = refused(&replace("\"pay\"", &deep));
        assert_eq!(
            event.reason(),
            "payment.id: expected a string, got an object"
        );
    }
}

// RFC 8259, section 6: `-? (0 | [1-9][0-9]*) (\.[0-9]+)? ([eE][+-]?[0-9]+)?`.
#[test]
fn json_numbers_by_the_grammar() {
    for number in [
        "0",
        "-0",
        "7",
        "10",
        "-12",
        "0.5",
        "-0.0",
        "12.50",
        "1e5",
        "1E5",
        "1e+5",
        "1e-5",
        "1.5E+3",
        "0e0",
        "9007199254740993.00",
        "123456789012345678901234567890",
    ] {
        assert!(is_json_number(number), "{number}");
    }
    for not in [
        "", "-", "+1", "007", "01", "-01", "00", "1.", ".5", "-.5", "1e", "1e+", "1e+-3", "1e--3",
        "1.e5", " 1", "1 ", "1\n", "0x1", "1_000", "NaN", "Infinity", "1,5", "١", "1.5.5", "1e5e5",
        "--1", "e5",
    ] {
        assert!(!is_json_number(not), "{not:?}");
    }
}

/// The checks that need no body come before it is read, on both frameworks (#456).
#[cfg(all(feature = "axum", feature = "actix-web"))]
mod before_the_body {
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    use super::*;

    #[derive(Clone, Copy, Debug)]
    enum Framework {
        Axum,
        Actix,
    }
    const BOTH: [Framework; 2] = [Framework::Axum, Framework::Actix];

    /// What the sender sees, and whether its body was read.
    #[derive(Debug, PartialEq)]
    struct Seen {
        status: u16,
        content_type: String,
        text: String,
        read: bool,
    }

    fn json(status: u16, text: &str, read: bool) -> Seen {
        Seen {
            status,
            content_type: "application/json".to_owned(),
            text: format!("{{\"error\":\"{text}\"}}\n"),
            read,
        }
    }

    /// Posts `BODY` as a stream that notes whether it was asked for.
    async fn post(
        on: Framework,
        receiver: Receiver,
        method: http::Method,
        headers: &HeaderMap,
    ) -> Seen {
        let read = Arc::new(AtomicBool::new(false));
        let note = Arc::clone(&read);
        let chunk = async move {
            note.store(true, Ordering::SeqCst);
            bytes(BODY)
        };
        let handler = |_| async { Ok::<_, String>(()) };
        let (status, content_type, text) = match on {
            Framework::Axum => {
                use futures_util::{FutureExt as _, StreamExt as _};
                use tower::ServiceExt as _;
                let stream = chunk.into_stream().map(Ok::<_, std::io::Error>);
                let body = axum::body::Body::from_stream(stream);
                let mut request = http::Request::builder().method(method).body(body).unwrap();
                *request.headers_mut() = headers.clone();
                let answer = receiver
                    .into_router(handler)
                    .oneshot(request)
                    .await
                    .unwrap();
                let (parts, body) = answer.into_parts();
                let kind = parts.headers.get("content-type").cloned();
                let text = axum::body::to_bytes(body, 1000).await.unwrap();
                let kind = kind.map(|kind| kind.to_str().unwrap().to_owned());
                (parts.status.as_u16(), kind, text)
            }
            Framework::Actix => {
                use actix_web::dev::Payload;
                use actix_web::test::{TestRequest, call_service, init_service, read_body};
                use futures_util::{FutureExt as _, StreamExt as _};
                let resource = receiver.into_actix_resource("/", handler);
                let app = init_service(actix_web::App::new().service(resource)).await;
                let method = actix_web::http::Method::from_bytes(method.as_str().as_bytes());
                let mut request = TestRequest::default().method(method.unwrap()).uri("/");
                for (name, value) in headers {
                    request = request.append_header((name.as_str(), value.as_bytes()));
                }
                let stream = chunk
                    .into_stream()
                    .map(Ok::<_, actix_web::error::PayloadError>);
                let payload: Payload = Payload::Stream {
                    payload: Box::pin(stream),
                };
                let request = request.to_request().replace_payload(payload).0;
                let answer = call_service(&app, request).await;
                let kind = answer.headers().get("content-type").cloned();
                let kind = kind.map(|kind| kind.to_str().unwrap().to_owned());
                (answer.status().as_u16(), kind, read_body(answer).await)
            }
        };
        Seen {
            status,
            content_type: content_type.unwrap_or_default(),
            text: String::from_utf8(text.to_vec()).unwrap(),
            read: read.load(Ordering::SeqCst),
        }
    }

    fn bytes(text: &'static str) -> axum::body::Bytes {
        axum::body::Bytes::from_static(text.as_bytes())
    }

    fn now() -> i64 {
        Timestamp::now().as_second()
    }

    /// A token that is not the app's, no token, a header missing, malformed or twice, an
    /// unknown version: refused unread, in JSON.
    #[tokio::test]
    async fn a_delivery_refused_by_its_headers_is_not_read() {
        let good = signed(BODY, now(), EVENT, "payment.incoming");
        let but = |name: &'static str, value: &str| {
            let mut headers = good.clone();
            headers.insert(name, value.parse().unwrap());
            headers
        };
        let without = |name: &'static str| {
            let mut headers = good.clone();
            headers.remove(name);
            headers
        };
        let mut twice = good.clone();
        twice.append("x-bank-event-id", EVENT.parse().unwrap());
        let refused = json(401, "invalid signature", false);
        for on in BOTH {
            for headers in [
                without("authorization"),
                but("authorization", "Bearer another"),
                without("x-bank-signature-version"),
                without("x-bank-event-id"),
                but("x-bank-delivery-id", "not-a-uuid"),
                but("x-bank-event-type", "payment"),
                but("x-bank-timestamp", "yesterday"),
                without("x-bank-signature"),
                but("x-bank-signature", "not hex"),
                twice.clone(),
            ] {
                let seen = post(on, receiver(), http::Method::POST, &headers).await;
                assert_eq!(seen, refused, "{on:?}");
            }
            let version = but("x-bank-signature-version", "2");
            assert_eq!(
                post(on, receiver(), http::Method::POST, &version).await,
                json(503, "signature version not supported", false)
            );
            assert_eq!(
                post(on, receiver(), http::Method::GET, &good).await,
                json(405, "method not allowed", false)
            );
            // The headers are right: the body is read, and then the signature decides.
            let forged = but("x-bank-signature", &"0".repeat(64));
            assert_eq!(
                post(on, receiver(), http::Method::POST, &forged).await,
                json(401, "invalid signature", true)
            );
            let accepted = post(on, receiver(), http::Method::POST, &good).await;
            assert_eq!((accepted.status, accepted.read), (200, true));
            assert_eq!(accepted.text, "");
        }
    }

    /// The time proves nothing until the MAC has covered it: a wrong MAC is 401 whatever
    /// the time says. A right one with an old or a future time is 503, and leaves no
    /// trace: the bank's next attempt at the same event is new.
    #[tokio::test]
    async fn the_time_is_checked_after_the_signature() {
        for on in BOTH {
            for off in [-400, 400] {
                let receiver = receiver();
                let late = signed(BODY, now() + off, EVENT, "payment.incoming");
                let mut forged = late.clone();
                forged.insert("x-bank-signature", "0".repeat(64).parse().unwrap());
                assert_eq!(
                    post(on, receiver.clone(), http::Method::POST, &forged).await,
                    json(401, "invalid signature", true),
                    "{on:?} {off}"
                );
                assert_eq!(
                    post(on, receiver.clone(), http::Method::POST, &late).await,
                    json(503, "timestamp outside the allowed window", true),
                    "{on:?} {off}"
                );
                let good = signed(BODY, now(), EVENT, "payment.incoming");
                let next = receiver.receive(&good, BODY.as_bytes()).await.unwrap();
                assert!(next.into_new().is_some(), "{on:?} {off}");
            }
        }
    }

    type Rejections = Arc<Mutex<Vec<(&'static str, u16)>>>;

    fn reporting(builder: ReceiverBuilder) -> (Receiver, Rejections) {
        let seen = Rejections::default();
        let hook = Arc::clone(&seen);
        let receiver = builder
            .on_rejected(move |error| {
                let mut seen = hook.lock().unwrap();
                seen.push((error.log_name(), error.status().as_u16()));
            })
            .build()
            .unwrap();
        (receiver, seen)
    }

    /// The tokens may come from a store: asked once a delivery, given 3 s, and a failure
    /// is the bank's 503 to retry. The body waits for none of it.
    #[tokio::test(start_paused = true)]
    async fn the_tokens_may_be_looked_up_asynchronously() {
        let good = signed(BODY, now(), EVENT, "payment.incoming");
        for on in BOTH {
            for (takes, tokens, status) in [
                (2, Ok(vec![Secret::new("older"), Secret::new(TOKEN)]), 200),
                (2, Ok(vec![Secret::new("older")]), 401),
                (0, Ok(Vec::new()), 503),
                (0, Err("the store is down"), 503),
                (4, Ok(vec![Secret::new(TOKEN)]), 503),
            ] {
                let asked = Arc::new(AtomicUsize::new(0));
                let count = Arc::clone(&asked);
                let builder = Receiver::builder_async(Secret::new(KEY), move || {
                    count.fetch_add(1, Ordering::SeqCst);
                    let tokens = tokens.clone();
                    async move {
                        tokio::time::sleep(Duration::from_secs(takes)).await;
                        tokens
                    }
                });
                let (receiver, seen) = reporting(builder);
                let start = tokio::time::Instant::now();
                let answer = post(on, receiver, http::Method::POST, &good).await;
                assert_eq!((answer.status, answer.read), (status, status == 200));
                assert_eq!(start.elapsed().as_secs(), takes.min(3));
                assert_eq!(asked.load(Ordering::SeqCst), 1);
                let expected = match status {
                    200 => vec![],
                    401 => vec![("Signature", 401)],
                    _ => vec![("TokensUnavailable", 503)],
                };
                assert_eq!(*seen.lock().unwrap(), expected);
            }
        }
    }

    /// A panic in the token lookup is answered 500 and reported, as one in a deduper.
    #[tokio::test]
    async fn a_panic_in_the_token_lookup_answers_500() {
        let good = signed(BODY, now(), EVENT, "payment.incoming");
        for on in BOTH {
            let builder = Receiver::builder(Secret::new(KEY), || -> Option<Secret> {
                panic!("the token store is broken")
            });
            let (receiver, seen) = reporting(builder);
            let answer = post(on, receiver, http::Method::POST, &good).await;
            assert_eq!(answer, json(500, "handler failed", false));
            assert_eq!(*seen.lock().unwrap(), [("Handler", 500)]);
        }
    }

    /// `handle`, for a host that read the body: its size first, then the same checks.
    #[tokio::test]
    async fn handle_looks_at_the_size_first() {
        let receiver = Receiver::builder(Secret::new(KEY), || Some(Secret::new(TOKEN)))
            .max_body_bytes(10)
            .build()
            .unwrap();
        let handled = receiver
            .handle(&HeaderMap::new(), BODY.as_bytes(), |_| async {
                Ok::<_, String>(())
            })
            .await;
        assert_eq!(handled.unwrap_err().status(), 413);
        let received = receiver.receive(&HeaderMap::new(), BODY.as_bytes()).await;
        assert_eq!(received.unwrap_err().status(), 413);
        let received = receiver.receive(&HeaderMap::new(), b"{}").await;
        assert_eq!(received.unwrap_err().status(), 401);
    }
}

/// A number that is no code names no currency, so the event is no payment. A name that the
/// SDK does not know may be a new one: it stays as the bank wrote it.
#[test]
fn a_currency_number_out_of_range_is_unparsed() {
    let with = |code: &str| BODY.replacen("\"UAH\"", &format!("\"{code}\""), 1);
    for code in [
        "UAH", "980", "1", "008", "999", "QQQ", "980 ", " 0", "0.0", "1e3",
    ] {
        assert_eq!(read(&with(code)).currency_code, code);
    }
    for code in [
        "0",
        "000",
        "1000",
        "7777",
        "65535",
        "66516",
        "99999999999999999999",
        "-1",
        "-980",
        "+980",
    ] {
        assert_eq!(
            refused(&with(code)).reason(),
            "payment.currencyCode: an integer out of range",
            "{code}"
        );
    }
}
