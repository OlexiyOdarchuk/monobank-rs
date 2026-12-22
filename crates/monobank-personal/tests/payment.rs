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

fn order() -> PaymentRequest {
    PaymentRequest {
        external_id: ExternalId::new(EXTERNAL),
        receiver: Receiver::Card {
            card: Secret::new(CARD),
        },
        amount: Money::new(15000, Currency::UAH),
        purpose: PURPOSE.into(),
        callback_url: Some(Secret::new(CALLBACK)),
    }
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
        (order().receiver, json!({"type":"card","card":CARD}), true),
        (
            Receiver::Phone {
                phone: Secret::new("380501234567"),
            },
            json!({"type":"phone","phone":"380501234567"}),
            false,
        ),
        (
            Receiver::Iban {
                iban: Iban::new("UA213223130000026007233566001"),
                name: Some("ТОВ Ромашка".into()),
                code: Some("12345678".into()),
            },
            json!({"type":"iban","iban":"UA213223130000026007233566001","name":"ТОВ Ромашка","code":"12345678"}),
            false,
        ),
        (
            Receiver::Iban {
                iban: Iban::new("UA213223130000026007233566001"),
                name: None,
                code: None,
            },
            json!({"type":"iban","iban":"UA213223130000026007233566001"}),
            false,
        ),
    ] {
        let mut body = json!({
            "externalId": EXTERNAL, "receiver": wire, "amount": 15000, "ccy": 980,
            "purpose": PURPOSE
        });
        let mut request = order();
        request.receiver = receiver;
        if callback {
            body["callbackUrl"] = json!(CALLBACK);
        } else {
            request.callback_url = None;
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
        assert_eq!(created.expires_at.to_string(), "2026-12-15T10:03:00Z");
        assert_eq!(created.payer.card_type, CardType::Personal);
        assert_eq!(created.receiver.masked_name, "Іван П.");
        let debug = format!("{request:?} {:?} {created:?}", request.receiver);
        for hidden in [
            CARD,
            "380501",
            "Ромашка",
            "UA21",
            "12345678",
            EXTERNAL,
            PURPOSE,
            "payment-callback",
            ID,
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
        assert_eq!(payment.amount(), order().amount);
        assert_eq!(payment.modified.to_string(), "2026-12-15T10:00:21.123456Z");
        assert_eq!(payment.receiver.receiver_type, ReceiverType::Card);
        let debug = format!(
            "{payment:?} {:?} {:?}",
            payment.receiver, payment.external_id
        );
        for hidden in [EXTERNAL, PURPOSE, ID, "444111", "Іван"] {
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
                future.receiver.receiver_type,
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
    for request in [
        PaymentRequest {
            amount: Money::new(99, Currency::UAH),
            ..order()
        },
        PaymentRequest {
            amount: Money::new(100, Currency::USD),
            ..order()
        },
        PaymentRequest {
            purpose: "АБ".into(),
            ..order()
        },
        PaymentRequest {
            purpose: "а".repeat(421),
            ..order()
        },
        PaymentRequest {
            external_id: ExternalId::new("x".repeat(51)),
            ..order()
        },
        PaymentRequest {
            callback_url: Some(Secret::new(
                "https://example.org/".to_owned() + &"x".repeat(1981),
            )),
            ..order()
        },
    ] {
        assert!(matches!(
            client.create_payment(&request).await,
            Err(Error::InvalidRequest(_))
        ));
    }
    let insecure = PaymentRequest {
        callback_url: Some(Secret::new("http://example.org/secret")),
        ..order()
    };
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
        let request = PaymentRequest {
            amount: Money::new(100, Currency::UAH),
            purpose,
            external_id: ExternalId::new("ї".repeat(50)),
            callback_url: Some(Secret::new(
                "https://example.org/".to_owned() + &"x".repeat(1980),
            )),
            ..order()
        };
        let error = client.create_payment(&request).await.unwrap_err();
        assert!(error.api_error().unwrap().is_forbidden());
    }
}
