//! The payment endpoints against a local server with the spec's per-field examples.

use monobank_personal::{Client, Currency, Error, Iban, Money, Secret, payment::*};
use serde_json::json;
use wiremock::{
    Mock, MockServer, ResponseTemplate,
    matchers::{body_json, header, method, path},
};

const ID: &str = "2026121500012345";
const EXTERNAL: &str = "order-2026-000123";
const PURPOSE: &str = "Оплата за послуги";
const CALLBACK: &str = "https://example.com/payment-callback";
const CARD: &str = "4441111111111111";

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
        assert_eq!(created.status, PaymentState::AwaitingConfirmation);
        assert_eq!(
            created.expires_at.unwrap().to_string(),
            "2026-12-15T10:03:00Z"
        );
        assert_eq!(
            created.payer.as_ref().unwrap().card_type,
            CardType::Personal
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
        assert_eq!(payment.external_id.as_str(), EXTERNAL);
        assert_eq!(payment.status.as_str(), state);
        assert_eq!((payment.amount, payment.ccy), (15000, Currency::UAH));
        assert_eq!(
            payment.modified.unwrap().to_string(),
            "2026-12-15T10:00:21.123456Z"
        );
        let receiver = payment.receiver.as_ref().unwrap();
        assert_eq!(receiver.receiver_type, ReceiverType::Card);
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
            assert_eq!(payment.legs[0].status, LegState::Success);
            assert_eq!(payment.legs[0].amount, 15000);
            response["status"] = json!("new");
            response["receiver"]["type"] = json!("other");
            response["legs"][0]["status"] = json!("later");
            let future: PaymentStatus = serde_json::from_value(response).unwrap();
            assert_eq!(future.status, PaymentState::Unknown("new".into()));
            assert_eq!(
                future.receiver.unwrap().receiver_type,
                ReceiverType::Unknown("other".into())
            );
            assert_eq!(future.legs[0].status, LegState::Unknown("later".into()));
        } else {
            assert!(payment.legs.is_empty());
        }
    }
}

#[tokio::test]
async fn no_post_is_retried_with_the_default_policy() {
    let server = MockServer::start().await;
    let client = Client::builder("token")
        .base_url(server.uri())
        .build()
        .unwrap();
    for route in [
        "/personal/payment/create",
        "/personal/payment/status",
        "/personal/payment/cancel",
    ] {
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
        client.payment_status(&id).await,
        Err(Error::Api(_))
    ));
    assert!(matches!(
        client.cancel_payment(&id).await,
        Err(Error::Api(_))
    ));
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
// to do anything with a payment (and the status the amount it reports), so only those
// stay required; everything else may be missing without failing the call.
#[test]
fn minimal_responses_decode() {
    let created: CreatedPayment =
        serde_json::from_value(json!({"paymentId": ID, "status": "awaiting_confirmation"}))
            .unwrap();
    assert_eq!(created.payment_id.as_str(), ID);
    assert_eq!(created.status, PaymentState::AwaitingConfirmation);
    assert!(created.expires_at.is_none() && created.payer.is_none());
    assert!(created.receiver.is_none());

    let status: PaymentStatus = serde_json::from_value(json!({
        "paymentId": ID, "externalId": EXTERNAL, "status": "expired", "amount": 15000, "ccy": 980
    }))
    .unwrap();
    assert_eq!(status.status, PaymentState::Expired);
    assert!(status.legs.is_empty());
    assert!(status.purpose.is_none() && status.receiver.is_none());
    assert!(status.expires_at.is_none() && status.modified.is_none());

    let bare_receiver: PaymentStatus = serde_json::from_value(json!({
        "paymentId": ID, "externalId": EXTERNAL, "status": "success", "amount": 15000,
        "ccy": 980, "receiver": {"type": "phone"}
    }))
    .unwrap();
    let receiver = bare_receiver.receiver.unwrap();
    assert_eq!(receiver.receiver_type, ReceiverType::Phone);
    assert!(receiver.masked.is_none() && receiver.masked_name.is_none());

    for missing in ["paymentId", "status"] {
        let mut body = json!({"paymentId": ID, "status": "awaiting_confirmation"});
        body.as_object_mut().unwrap().remove(missing);
        assert!(serde_json::from_value::<CreatedPayment>(body).is_err());
    }
}
