use super::*;

const BODY: &str = r#"{"version":1,"payment":{"id":"pay","time":1789043696,"amount":9007199254740993.00,"currencyCode":"UAH","reverse":false,"status":"PENDING","companyIban":"PRIVATE","counterName":"PRIVATE","ultimateDebit":{"name":"PRIVATE"},"externalReference":null,"new":42}}"#;
const KEY: &str = "synthetic signing secret";
const TOKEN: &str = "synthetic-token";
const EVENT: &str = "8e2dfb3c-b479-4623-a239-b0cc1b850d41";
const ATTEMPT: &str = "c886ec90-a348-42ad-8340-f8fa25807ec9";

fn receiver() -> Receiver {
    Receiver::new(Secret::new(KEY), || Some(Secret::new(TOKEN))).unwrap()
}

fn signed(body: &str, time: i64, event: &str, kind: &str) -> HeaderMap {
    let mut headers = HeaderMap::new();
    let mut mac = Hmac::<Sha256>::new_from_slice(KEY.as_bytes()).unwrap();
    mac.update(format!("{time}.{event}.{ATTEMPT}.{kind}.{body}").as_bytes());
    for (name, value) in [
        ("authorization", format!("Bearer {TOKEN}")),
        ("content-type", "application/json".into()),
        ("x-bank-event-id", event.into()),
        ("x-bank-delivery-id", ATTEMPT.into()),
        ("x-bank-event-type", kind.into()),
        ("x-bank-timestamp", time.to_string()),
        ("x-bank-signature-version", "1".into()),
        (
            "x-bank-signature",
            mac.finalize()
                .into_bytes()
                .iter()
                .fold(String::new(), |mut s, b| {
                    use std::fmt::Write;
                    write!(s, "{b:02x}").unwrap();
                    s
                }),
        ),
    ] {
        headers.insert(name, value.parse().unwrap());
    }
    headers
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
        let event = r.verify(&h, BODY.as_bytes(), now).unwrap();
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

#[test]
fn invalid_signed_body() {
    for body in [
        "{".into(),
        BODY.replace("pay\"", "\""),
        BODY.replace("UAH", "980"),
        BODY.replace("PENDING", ""),
        BODY.replace("version\":1", "version\":2"),
    ] {
        let h = signed(&body, 1000, EVENT, "payment.outgoing");
        assert_eq!(
            receiver()
                .verify(&h, body.as_bytes(), 1000)
                .unwrap_err()
                .status(),
            400
        );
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
    assert_eq!(key("pay", "DONE"), "pay|DONE");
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
    let event = receiver().verify(&h, body.as_bytes(), 1789043800).unwrap();
    assert_eq!(event.event_id.as_str(), EVENT);
    assert_eq!(event.delivery_id.as_str(), ATTEMPT);
    assert_eq!(event.kind, EventType::Incoming);
    assert_eq!(event.timestamp, 1789043800);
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
    let event = r.verify(&h, BODY.as_bytes(), 1000).unwrap();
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
