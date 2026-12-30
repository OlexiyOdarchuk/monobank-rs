//! The payment endpoints against a local server with the spec's per-field examples.

use monobank_personal::{Client, Currency, Error, Iban, Money, RetryPolicy, Secret, payment::*};
use serde_json::json;
use wiremock::{
    Mock, MockServer, ResponseTemplate,
    matchers::{body_json, header, method, path},
};

const ID: &str = "2026121500012345";
const EXTERNAL: &str = "order-2026-000123";
const PURPOSE: &str = "Оплата за послуги";
const CALLBACK: &str = "https://example.com/payment-callback";
// The spec's example card, 4441111111111111, fails the Luhn check the spec requires
// (#263); this one differs in the check digit only.
const CARD: &str = "4441111111111112";

fn card() -> Payee {
    Payee::Card {
        card: Secret::new(CARD),
    }
}

fn order() -> PaymentRequest {
    PaymentRequest::new(
        ExternalId::new(EXTERNAL),
        card(),
        Money::new(15000, Currency::UAH),
        PURPOSE,
    )
    .callback_url(CALLBACK)
}

fn endpoint(route: &str) -> wiremock::MockBuilder {
    Mock::given(method("POST"))
        .and(path(route))
        .and(header("X-Token", "token"))
        .and(header("Content-Type", "application/json"))
        .and(|r: &wiremock::Request| r.url.query().is_none())
}

#[tokio::test]
async fn create_sends_only_the_selected_receiver_fields() {
    let server = MockServer::start().await;
    let client = Client::builder("token")
        .base_url(server.uri())
        .build()
        .unwrap();
    for (receiver, wire, callback) in [
        (card(), json!({"type":"card","card":CARD}), true),
        (
            Payee::Phone {
                phone: Secret::new("380501234567"),
            },
            json!({"type":"phone","phone":"380501234567"}),
            false,
        ),
        (
            Payee::Iban(
                IbanPayee::new(Iban::new("UA213223130000026007233566001"))
                    .name("ТОВ Ромашка")
                    .code("12345678"),
            ),
            json!({"type":"iban","iban":"UA213223130000026007233566001","name":"ТОВ Ромашка","code":"12345678"}),
            false,
        ),
        (
            Payee::Iban(IbanPayee::new(Iban::new("UA213223130000026007233566001"))),
            json!({"type":"iban","iban":"UA213223130000026007233566001"}),
            false,
        ),
    ] {
        let mut body = json!({
            "externalId": EXTERNAL, "receiver": wire, "amount": 15000, "ccy": 980,
            "purpose": PURPOSE
        });
        let mut request = PaymentRequest::new(
            ExternalId::new(EXTERNAL),
            receiver.clone(),
            Money::new(15000, Currency::UAH),
            PURPOSE,
        );
        if callback {
            body["callbackUrl"] = json!(CALLBACK);
            request = request.callback_url(CALLBACK);
        }
        let response = json!({
            "paymentId": ID, "status": "awaiting_confirmation", "expiresAt": "2026-12-15T10:03:00Z",
            "payer": {"maskedPan":"444111******1111","type":"personal"},
            "receiver": {"maskedName":"Іван П."}
        });
        endpoint("/personal/payment/create")
            .and(body_json(body))
            .respond_with(ResponseTemplate::new(200).set_body_json(response))
            .expect(1)
            .mount(&server)
            .await;
        let created = client.create_payment(&request).await.unwrap();
        assert_eq!(created.payment_id.as_str(), ID);
        assert_eq!(created.status, Some(PaymentState::AwaitingConfirmation));
        assert_eq!(
            created.expires_at.unwrap().to_string(),
            "2026-12-15T10:03:00Z"
        );
        assert_eq!(
            created.payer.as_ref().unwrap().card_type,
            Some(CardType::Personal)
        );
        assert_eq!(
            created.receiver.as_ref().unwrap().masked_name.as_deref(),
            Some("Іван П.")
        );
        let debug = format!("{request:?} {receiver:?} {created:?}");
        for hidden in [
            CARD,
            "380501",
            "Ромашка",
            "UA21",
            "12345678",
            EXTERNAL,
            PURPOSE,
            "payment-callback",
            "444111",
            "Іван",
        ] {
            assert!(!debug.contains(hidden));
        }
    }
}

#[tokio::test]
async fn status_and_cancel_decode_the_same_shape() {
    let server = MockServer::start().await;
    let client = Client::builder("token")
        .base_url(server.uri())
        .build()
        .unwrap();
    let id = PaymentId::new(ID);
    for (route, state) in [
        ("/personal/payment/status", "success"),
        ("/personal/payment/cancel", "cancelled"),
    ] {
        let mut response = json!({
            "paymentId":ID,"externalId":EXTERNAL,"status":state,"amount":15000,"ccy":980,"purpose":PURPOSE,
            "receiver":{"type":"card","masked":"444111******1111","maskedName":"Іван П."},
            "legs":[{"maskedPan":"444111******1111","amount":15000,"status":"success"}],
            "expiresAt":"2026-12-15T10:03:00Z","modified":"2026-12-15T10:00:21.123456Z"
        });
        if state == "cancelled" {
            response["legs"] = json!([]);
        }
        endpoint(route)
            .and(body_json(json!({"paymentId":ID})))
            .respond_with(ResponseTemplate::new(200).set_body_json(&response))
            .expect(1)
            .mount(&server)
            .await;
        let payment = if state == "success" {
            client.payment_status(&id).await.unwrap()
        } else {
            client.cancel_payment(&id).await.unwrap()
        };
        assert_eq!(payment.payment_id, id);
        assert_eq!(payment.external_id.as_ref().unwrap().as_str(), EXTERNAL);
        assert_eq!(payment.status.as_str(), state);
        assert_eq!(
            (payment.amount, payment.ccy),
            (Some(15000), Some(Currency::UAH))
        );
        assert_eq!(
            payment.modified.unwrap().to_string(),
            "2026-12-15T10:00:21.123456Z"
        );
        let receiver = payment.receiver.as_ref().unwrap();
        assert_eq!(receiver.receiver_type, Some(ReceiverType::Card));
        let debug = format!(
            "{payment:?} {:?} {:?}",
            payment.receiver, payment.external_id
        );
        // The bank's payment id is no personal data; logs need it to find the payment.
        assert!(format!("{payment:?}").contains(ID));
        for hidden in [EXTERNAL, PURPOSE, "444111", "Іван"] {
            assert!(!debug.contains(hidden));
        }
        if state == "success" {
            assert_eq!(
                payment.legs.as_ref().unwrap()[0].status,
                Some(LegState::Success)
            );
            assert_eq!(payment.legs.as_ref().unwrap()[0].amount, Some(15000));
            response["status"] = json!("new");
            response["receiver"]["type"] = json!("other");
            response["legs"][0]["status"] = json!("later");
            let future: PaymentStatus = serde_json::from_value(response).unwrap();
            assert_eq!(future.status, PaymentState::Unknown("new".into()));
            assert_eq!(
                future.receiver.unwrap().receiver_type,
                Some(ReceiverType::Unknown("other".into()))
            );
            assert_eq!(
                future.legs.as_ref().unwrap()[0].status,
                Some(LegState::Unknown("later".into()))
            );
        } else {
            assert!(payment.legs.unwrap().is_empty());
        }
    }
}

// Creating and cancelling change the payment, and a 503 can come after the bank did
// the work, so neither is sent twice.
#[tokio::test]
async fn create_and_cancel_are_not_retried_with_the_default_policy() {
    let server = MockServer::start().await;
    let client = Client::builder("token")
        .base_url(server.uri())
        .build()
        .unwrap();
    for route in ["/personal/payment/create", "/personal/payment/cancel"] {
        endpoint(route)
            .respond_with(ResponseTemplate::new(503))
            .expect(1)
            .mount(&server)
            .await;
    }
    let id = PaymentId::new(ID);
    assert!(matches!(
        client.create_payment(&order()).await,
        Err(Error::Api(_))
    ));
    assert!(matches!(
        client.cancel_payment(&id).await,
        Err(Error::Api(_))
    ));
}

// `POST /personal/payment/status` only reads, so a temporary failure is asked again,
// as `GET`s are.
#[tokio::test]
async fn payment_status_is_retried_as_a_read() {
    let server = MockServer::start().await;
    let client = Client::builder("token")
        .base_url(server.uri())
        .retry(
            RetryPolicy::default()
                .base_delay(std::time::Duration::from_millis(1))
                .max_attempts(2),
        )
        .build()
        .unwrap();
    endpoint("/personal/payment/status")
        .respond_with(ResponseTemplate::new(503))
        .up_to_n_times(1)
        .expect(1)
        .mount(&server)
        .await;
    endpoint("/personal/payment/status")
        .and(body_json(json!({"paymentId": ID})))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json!({"paymentId": ID, "status": "success"})),
        )
        .expect(1)
        .mount(&server)
        .await;
    let payment = client.payment_status(&PaymentId::new(ID)).await.unwrap();
    assert_eq!(payment.status, PaymentState::Success);
}

// go-monobank-sdk refuses an empty id with `ErrEmptyID`; the bank would only answer 400.
#[tokio::test]
async fn an_empty_payment_id_is_refused_before_io() {
    let server = MockServer::start().await;
    let client = Client::builder("token")
        .base_url(server.uri())
        .build()
        .unwrap();
    let empty = PaymentId::new("");
    assert!(matches!(
        client.payment_status(&empty).await,
        Err(Error::InvalidRequest(_))
    ));
    assert!(matches!(
        client.cancel_payment(&empty).await,
        Err(Error::InvalidRequest(_))
    ));
    assert!(server.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn invalid_payment_is_rejected_before_io() {
    let server = MockServer::start().await;
    let client = Client::builder("token")
        .base_url(server.uri())
        .build()
        .unwrap();
    let request = |id: &str, amount: Money, purpose: &str| {
        PaymentRequest::new(ExternalId::new(id), card(), amount, purpose)
    };
    let minimum = Money::new(100, Currency::UAH);
    for request in [
        request(EXTERNAL, Money::new(99, Currency::UAH), PURPOSE),
        request(EXTERNAL, Money::new(100, Currency::USD), PURPOSE),
        request(EXTERNAL, minimum, "АБ"),
        request(EXTERNAL, minimum, &"а".repeat(421)),
        request(&"x".repeat(51), minimum, PURPOSE),
        order().callback_url("https://example.org/".to_owned() + &"x".repeat(1981)),
    ] {
        assert!(matches!(
            client.create_payment(&request).await,
            Err(Error::InvalidRequest(_))
        ));
    }
    let insecure = order().callback_url("http://example.org/secret");
    assert!(matches!(
        client.create_payment(&insecure).await,
        Err(Error::InsecureUrl(_))
    ));
    assert!(server.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn valid_boundaries_reach_the_bank_and_disabled_payments_are_forbidden() {
    let server = MockServer::start().await;
    let client = Client::builder("token")
        .base_url(server.uri())
        .build()
        .unwrap();
    endpoint("/personal/payment/create")
        .respond_with(ResponseTemplate::new(403))
        .expect(2)
        .mount(&server)
        .await;
    for purpose in ["АБВ".into(), "я".repeat(420)] {
        let request = PaymentRequest::new(
            ExternalId::new("ї".repeat(50)),
            card(),
            Money::new(100, Currency::UAH),
            purpose,
        )
        .callback_url("https://example.org/".to_owned() + &"x".repeat(1980));
        let error = client.create_payment(&request).await.unwrap_err();
        assert!(error.api_error().unwrap().is_forbidden());
    }
}

// The spec marks no response field as required. The SDK needs `paymentId` and `status`
// to do anything with a payment, so only those stay required; everything else may be
// missing without failing the call.
#[test]
fn minimal_responses_decode() {
    let created: CreatedPayment =
        serde_json::from_value(json!({"paymentId": ID, "status": "awaiting_confirmation"}))
            .unwrap();
    assert_eq!(created.payment_id.as_str(), ID);
    assert_eq!(created.status, Some(PaymentState::AwaitingConfirmation));
    assert!(created.expires_at.is_none() && created.payer.is_none());
    assert!(created.receiver.is_none());

    let status: PaymentStatus =
        serde_json::from_value(json!({"paymentId": ID, "status": "expired"})).unwrap();
    assert_eq!(status.status, PaymentState::Expired);
    assert!(status.external_id.is_none() && status.amount.is_none() && status.ccy.is_none());
    assert!(status.legs.is_none());
    assert!(status.purpose.is_none() && status.receiver.is_none());
    assert!(status.expires_at.is_none() && status.modified.is_none());

    let bare_receiver: PaymentStatus = serde_json::from_value(json!({
        "paymentId": ID, "status": "success", "receiver": {"type": "phone"}
    }))
    .unwrap();
    let receiver = bare_receiver.receiver.unwrap();
    assert_eq!(receiver.receiver_type, Some(ReceiverType::Phone));
    assert!(receiver.masked.is_none() && receiver.masked_name.is_none());

    // The spec requires no field of the receiver either: one without `type` still
    // decodes, and the payment's own id and state are still there.
    let typeless: PaymentStatus = serde_json::from_value(json!({
        "paymentId": ID, "status": "success",
        "receiver": {"masked": "+38067*****67", "maskedName": "Іван П."}
    }))
    .unwrap();
    assert_eq!(typeless.status, PaymentState::Success);
    let receiver = typeless.receiver.unwrap();
    assert_eq!(receiver.receiver_type, None);
    assert_eq!(receiver.masked_name.as_deref(), Some("Іван П."));

    for missing in ["paymentId", "status"] {
        let mut body = json!({"paymentId": ID, "status": "awaiting_confirmation"});
        body.as_object_mut().unwrap().remove(missing);
        // The id alone is enough right after the creation.
        let created = serde_json::from_value::<CreatedPayment>(body.clone());
        assert_eq!(created.is_ok(), missing == "status");
        assert!(serde_json::from_value::<PaymentStatus>(body).is_err());
    }
}

// The spec marks no field of these three schemas required. Each field the SDK does not need
// to identify a payment may be missing on its own, and the rest of the answer still decodes.
// The values are the spec's per-field examples.
#[test]
fn each_optional_payment_field_may_be_missing() {
    let full_payer = json!({"maskedPan": "444111******1111", "type": "personal"});
    let payer: Payer = serde_json::from_value(full_payer.clone()).unwrap();
    assert_eq!(payer.card_type, Some(CardType::Personal));
    assert!(payer.masked_pan.is_some());
    for missing in ["maskedPan", "type"] {
        let mut body = full_payer.clone();
        body.as_object_mut().unwrap().remove(missing);
        let payer: Payer = serde_json::from_value(body).unwrap();
        assert_eq!(payer.masked_pan.is_none(), missing == "maskedPan");
        assert_eq!(payer.card_type.is_none(), missing == "type");
    }

    let full_leg = json!({"maskedPan": "444111******1111", "amount": 15000, "status": "success"});
    let leg: PaymentLeg = serde_json::from_value(full_leg.clone()).unwrap();
    assert_eq!(
        (leg.amount, leg.status),
        (Some(15000), Some(LegState::Success))
    );
    assert!(leg.masked_pan.is_some());
    for missing in ["maskedPan", "amount", "status"] {
        let mut body = full_leg.clone();
        body.as_object_mut().unwrap().remove(missing);
        let leg: PaymentLeg = serde_json::from_value(body).unwrap();
        assert_eq!(leg.masked_pan.is_none(), missing == "maskedPan");
        assert_eq!(leg.amount.is_none(), missing == "amount");
        assert_eq!(leg.status.is_none(), missing == "status");
    }

    let full_status = json!({
        "paymentId": ID, "externalId": EXTERNAL, "status": "success", "amount": 15000, "ccy": 980,
        "legs": [full_leg]
    });
    for missing in ["externalId", "amount", "ccy"] {
        let mut body = full_status.clone();
        body.as_object_mut().unwrap().remove(missing);
        let status: PaymentStatus = serde_json::from_value(body).unwrap();
        assert_eq!(status.payment_id.as_str(), ID);
        assert_eq!(status.status, PaymentState::Success);
        assert_eq!(status.legs.map(|legs| legs.len()), Some(1));
        assert_eq!(status.external_id.is_none(), missing == "externalId");
        assert_eq!(status.amount.is_none(), missing == "amount");
        assert_eq!(status.ccy.is_none(), missing == "ccy");
    }
    // A missing amount is not a zero amount.
    let mut body = full_status.clone();
    body.as_object_mut().unwrap().remove("amount");
    let status: PaymentStatus = serde_json::from_value(body).unwrap();
    assert_eq!(status.amount, None);

    // The id and the state still identify the payment, so they stay required.
    for missing in ["paymentId", "status"] {
        let mut body = full_status.clone();
        body.as_object_mut().unwrap().remove(missing);
        assert!(serde_json::from_value::<PaymentStatus>(body).is_err());
    }
}

// Each receiver format the spec states (`ClientPaymentReceiver`) is checked before
// sending; the values that break them are the spec's examples one step off.
#[tokio::test]
async fn malformed_receivers_are_rejected_before_io() {
    let server = MockServer::start().await;
    let client = Client::builder("token")
        .base_url(server.uri())
        .build()
        .unwrap();
    let iban = |iban: &str| Payee::Iban(IbanPayee::new(Iban::new(iban)));
    for receiver in [
        iban("UA21322313000002600723356600"),
        Payee::Iban(IbanPayee::new(Iban::new("UA213223130000026007233566001")).code("1234567a")),
        Payee::Iban(
            IbanPayee::new(Iban::new("UA213223130000026007233566001")).code("1".repeat(21)),
        ),
        Payee::Card {
            card: Secret::new("4441111111111111"),
        },
        Payee::Phone {
            phone: Secret::new("+380501234567"),
        },
    ] {
        let request = PaymentRequest::new(
            ExternalId::new(EXTERNAL),
            receiver,
            Money::new(15000, Currency::UAH),
            PURPOSE,
        );
        let error = client.create_payment(&request).await.unwrap_err();
        assert!(matches!(error, Error::InvalidRequest(_)), "{error:?}");
        for value in ["4441111111111111", "380501234567", "UA2132", "1234567"] {
            assert!(!error.to_string().contains(value), "{error}");
        }
    }
    assert!(server.received_requests().await.unwrap().is_empty());
}

#[derive(Default)]
struct RecordingLimiter(std::sync::Mutex<Vec<(String, Option<String>)>>);

impl monobank_personal::RateLimiter for RecordingLimiter {
    fn acquire<'a>(
        &'a self,
        call: monobank_personal::RateLimitContext<'a>,
    ) -> monobank_personal::BoxFuture<'a, monobank_personal::Result<()>> {
        if let Ok(mut calls) = self.0.lock() {
            calls.push((call.route().to_owned(), call.key().map(str::to_owned)));
        }
        Box::pin(async { Ok(()) })
    }
}

// Each payment call has its own key, its route: with `IntervalLimiter::per_key` it never
// shares the keyless interval of `client_info` and `set_webhook`, and a status poll or a
// cancel does not wait behind the create. Statements have a key of their own,
// `/personal/statement`, so the keys cannot meet.
#[tokio::test]
async fn each_payment_call_has_its_route_as_the_limiter_key() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(403))
        .mount(&server)
        .await;
    let limiter = std::sync::Arc::new(RecordingLimiter::default());
    let client = Client::builder("token")
        .base_url(server.uri())
        .rate_limiter(std::sync::Arc::clone(&limiter))
        .build()
        .unwrap();
    let id = PaymentId::new(ID);
    let _ = client.create_payment(&order()).await;
    let _ = client.payment_status(&id).await;
    let _ = client.cancel_payment(&id).await;
    let calls = limiter.0.lock().unwrap().clone();
    let route = |r: &str| (r.to_owned(), Some(r.to_owned()));
    assert_eq!(
        calls,
        [
            route("/personal/payment/create"),
            route("/personal/payment/status"),
            route("/personal/payment/cancel"),
        ]
    );
}

#[tokio::test]
async fn with_per_key_a_payment_call_does_not_wait_behind_client_info() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/personal/client-info"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"clientId": "c"})))
        .mount(&server)
        .await;
    endpoint("/personal/payment/status")
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json!({"paymentId": ID, "status": "success"})),
        )
        .mount(&server)
        .await;
    let client = Client::builder("token")
        .base_url(server.uri())
        .rate_limiter(monobank_personal::IntervalLimiter::per_key(
            std::time::Duration::from_secs(60),
        ))
        .build()
        .unwrap();
    let _ = client.client_info().await;
    let status = tokio::time::timeout(
        std::time::Duration::from_secs(10),
        client.payment_status(&PaymentId::new(ID)),
    )
    .await
    .expect("the status call waited behind client_info")
    .unwrap();
    assert_eq!(status.status, PaymentState::Success);
}

#[tokio::test]
async fn selected_debit_account_and_additional_payer_types() {
    use monobank_personal::AccountId;
    let server = MockServer::start().await;
    let client = Client::builder("token")
        .base_url(server.uri())
        .build()
        .unwrap();
    for (kind, expected) in [("white", CardType::White), ("fop", CardType::Fop)] {
        let id = "kKGVoZuHWzqVoZuH";
        let payment = order().account(AccountId::new(id));
        assert!(!format!("{payment:?}").contains(id));
        endpoint("/personal/payment/create")
            .and(body_json(json!({
                "externalId": EXTERNAL, "account": id, "receiver":{"type":"card","card":CARD},
                "amount":15000,"ccy":980,"purpose":PURPOSE,"callbackUrl":CALLBACK
            })))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "paymentId": ID,"status":"awaiting_confirmation","payer":{"type":kind}
            })))
            .up_to_n_times(1)
            .expect(1)
            .mount(&server)
            .await;
        let created = client.create_payment(&payment).await.unwrap();
        assert_eq!(created.payer.unwrap().card_type, Some(expected));
    }
    for blank in ["", "  "] {
        let payment = order().account(AccountId::new(blank));
        assert!(matches!(
            client.create_payment(&payment).await,
            Err(Error::InvalidRequest(_))
        ));
    }
    assert_eq!(server.received_requests().await.unwrap().len(), 2);
}
