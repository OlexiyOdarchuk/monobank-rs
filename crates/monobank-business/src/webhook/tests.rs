use super::*;
use sha2::Digest as _;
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
    let mut headers = HeaderMap::new();
    let mut mac = Hmac::<Sha256>::new_from_slice(KEY.as_bytes()).unwrap();
    mac.update(format!("{time}.{event}.{delivery}.{kind}.").as_bytes());
    mac.update(body.as_ref());
    for (name, value) in [
        ("authorization", format!("Bearer {TOKEN}")),
        ("content-type", "application/json".into()),
        ("x-bank-event-id", event.into()),
        ("x-bank-delivery-id", delivery.into()),
        ("x-bank-event-type", kind.into()),
        ("x-bank-timestamp", time.to_string()),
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

#[test]
fn spec_vector_only_tests_the_mac() {
    verify_signature(
        &Secret::new("some-hmac-secret"),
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
    for now in [699, 1301, i64::MIN] {
        assert_eq!(
            r.verify(&h, BODY.as_bytes(), now).unwrap_err().status(),
            401
        );
    }
    for field in h.keys() {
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
        ("content-type", "text/plain"),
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
    assert!(Receiver::new(Secret::new(" "), || None).is_err());
    for token in [None, Some(Secret::new("")), Some(Secret::new("rotated"))] {
        let expired = Receiver::new(Secret::new(KEY), move || token.clone()).unwrap();
        assert_eq!(
            expired
                .verify(&h, BODY.as_bytes(), 1000)
                .unwrap_err()
                .status(),
            401
        );
    }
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
// nor the form of `currencyCode` refuses a payment.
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
    assert!(matches!(
        r.receive(&retry, BODY.as_bytes()).await,
        Err(WebhookError::InProgress)
    ));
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
fn signed_payment_extension_preserves_its_wire_value() {
    let kind = "payment.new_kind-2";
    let r = receiver();
    let mut h = signed(BODY, 1000, EVENT, kind);
    let event = payment(r.verify(&h, BODY.as_bytes(), 1000).unwrap());
    assert_eq!(event.kind, EventType::Unknown(kind.to_owned()));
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

// An unreadable body is delivered only after the token, the time and the MAC passed.
#[tokio::test]
async fn unreadable_body_without_a_valid_mac_or_time_never_reaches_the_handler() {
    let r = receiver();
    let now = Timestamp::now().as_second();
    let mut bad_mac = signed("{", now, EVENT, "payment.incoming");
    bad_mac.insert("x-bank-signature", "0".repeat(64).parse().unwrap());
    let stale = signed("{", now - 301, EVENT, "payment.incoming");
    for headers in [bad_mac, stale] {
        let error = r
            .handle(&headers, b"{", |_| async {
                panic!("the handler must not run");
                #[allow(unreachable_code)]
                Ok::<_, String>(())
            })
            .await
            .unwrap_err();
        assert_eq!(error.status(), 401);
    }
}
