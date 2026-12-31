//! Orders against a mock server. The answers are built from the examples of the spec
//! (`specs/installment.json`, the schemas' `example` values).

#![cfg(feature = "tokio")]
#![allow(
    clippy::unwrap_used,
    reason = "helpers outside #[test] functions: clippy.toml allows unwrap only inside them"
)]

mod support;

use std::time::Duration;

use jiff::civil::date;
use monobank_installment::order::{
    CreateOrderRequest, OrderInvoice, OrderState, OrderSubState, Product, RefundMethod,
    ReturnRequest, ReturnStatus, SalesChannel,
};
use monobank_installment::qr::QrCartRequest;
use monobank_installment::{
    BankTime, Currency, Error, Iban, Money, OrderId, Phone, QrId, RetryPolicy, StoreOrderId,
    StoreReturnId,
};
use serde_json::json;
use support::{assert_call, hmac_of, mount, nothing_sent, only_request, setup, setup_with};
use wiremock::matchers::{method, path};
use wiremock::{Mock, ResponseTemplate};

const ORDER: &str = "fa4a8249-336e-4e6d-9b85-79bc8be62377";

const STATE: &str = r#"{"order_id":"fa4a8249-336e-4e6d-9b85-79bc8be62377","state":"SUCCESS","order_sub_state":"ACTIVE","message":"ok"}"#;

const DETAILS: &str = r#"{
  "total_sum": 2499.99,
  "source": "INTERNET",
  "invoice_number": "INV-001234",
  "invoice_date": "2024-01-23",
  "point_id": "STORE-001",
  "store_order_id": "ORD-2024-001234",
  "create_timestamp": "2024-01-16T16:49:51",
  "reverse_list": [{"sum": 500, "timestamp": "2024-01-16T16:49:51"}],
  "maskedCard": "5375 41** **** 1234",
  "iban": "UA123456789012345678901234567"
}"#;

fn uah(kopecks: i64) -> Money {
    Money::new(kopecks, Currency::UAH)
}

fn order_id() -> OrderId {
    OrderId::new(ORDER)
}

/// The request go-monobank-sdk was given for its vector (see `create_order_body`).
fn create_request() -> CreateOrderRequest {
    CreateOrderRequest::new(
        StoreOrderId::new("ORD-2024-001234"),
        Phone::new("+380501234567"),
        uah(249_999),
        OrderInvoice::new("INV-2024-001234", date(2024, 1, 15), SalesChannel::Internet)
            .point_id("STORE-001"),
        [3, 6, 10],
        [Product::new("Телевізор Samsung 55\"", 2, uah(999_999))],
    )
    .result_callback("https://shop.example.com/api/order/callback")
    .seller_phone(Phone::new("+380501234568"))
    .vat(uah(41_667))
}

#[tokio::test]
async fn create_order_sends_the_bytes_and_signature_of_go_monobank_sdk() {
    let (server, client) = setup().await;
    mount(
        &server,
        "/api/order/create",
        201,
        r#"{"order_id":"fa4a8249-336e-4e6d-9b85-79bc8be62377"}"#,
    )
    .await;

    let created = client.create_order(&create_request()).await.unwrap();
    assert_eq!(created.order_id, order_id());

    let sent = only_request(&server).await;
    assert_call(&sent, "/api/order/create");
    // json.Marshal of the same request in go-monobank-sdk (with `Program.Type` set, which
    // is optional there), and its `Client.Sign`.
    assert_eq!(
        std::str::from_utf8(&sent.body).unwrap(),
        r#"{"store_order_id":"ORD-2024-001234","client_phone":"+380501234567","total_sum":2499.99,"invoice":{"number":"INV-2024-001234","date":"2024-01-15","source":"INTERNET","point_id":"STORE-001"},"available_programs":[{"type":"payment_installments","available_parts_count":[3,6,10]}],"products":[{"name":"Телевізор Samsung 55\"","count":2,"sum":9999.99}],"result_callback":"https://shop.example.com/api/order/callback","additional_params":{"seller_phone":"+380501234568","nds":416.67}}"#
    );
    assert_eq!(
        sent.headers.get("signature").unwrap(),
        "gU22MrXAmhMUWEh3hyZCCyz4h9fzxliaMkhZxJdunEA="
    );
}

#[tokio::test]
async fn create_order_sends_every_optional_field() {
    let (server, client) = setup().await;
    mount(&server, "/api/order/create", 201, r#"{"order_id":"o1"}"#).await;
    let request = create_request()
        .initial_payment(uah(50_000))
        .merchant_store_name("Електроніка Плюс")
        .merchant_edrpou("12345678")
        .merchant_iban(Iban::new("UA123456789012345678901234567"));
    client.create_order(&request).await.unwrap();
    let body = assert_call(&only_request(&server).await, "/api/order/create");
    assert_eq!(
        body["additional_params"],
        json!({"seller_phone": "+380501234568", "nds": 416.67, "ext_initial_sum": 500.00})
    );
    assert_eq!(
        body["financial_company_merchant_info"],
        json!({
            "store_name": "Електроніка Плюс",
            "edrpou_code": "12345678",
            "iban_account": "UA123456789012345678901234567"
        })
    );
}

#[tokio::test]
async fn create_order_refuses_bad_input_and_an_empty_answer() {
    let (server, client) = setup().await;
    let bad = CreateOrderRequest::new(
        StoreOrderId::new("o"),
        Phone::new("0501234567"),
        uah(100),
        OrderInvoice::new("INV", date(2024, 1, 1), SalesChannel::Store),
        [3],
        [Product::new("a", 1, uah(100))],
    );
    assert!(matches!(
        client.create_order(&bad).await,
        Err(Error::InvalidRequest(_))
    ));
    assert!(nothing_sent(&server).await);

    // The spec takes only `INTERNET` and `STORE` as `source`, and `count` is int32.
    let order = |source, count| {
        CreateOrderRequest::new(
            StoreOrderId::new("o"),
            Phone::new("+380501234567"),
            uah(100),
            OrderInvoice::new("INV", date(2024, 1, 1), source),
            [3],
            [Product::new("a", count, uah(100))],
        )
    };
    let source = "the order source must be INTERNET or STORE";
    let count = "a product count must be at most 2147483647";
    for (request, reason) in [
        (order(SalesChannel::Checkout, 1), source),
        (order(SalesChannel::Marketplace, 1), source),
        (order(SalesChannel::Unknown("KIOSK".into()), 1), source),
        (order(SalesChannel::Store, 2_147_483_648), count),
    ] {
        let error = client.create_order(&request).await.unwrap_err();
        assert!(matches!(error, Error::InvalidRequest(_)), "{error:?}");
        assert!(error.to_string().contains(reason), "{error}");
        assert!(nothing_sent(&server).await, "{reason}");
    }

    // go-monobank-sdk took an empty 201 for an order with an empty id.
    mount(&server, "/api/order/create", 201, "").await;
    assert!(matches!(
        client.create_order(&create_request()).await,
        Err(Error::Decode(_))
    ));
}

#[tokio::test]
async fn create_order_sends_the_largest_int32_count() {
    let (server, client) = setup().await;
    mount(&server, "/api/order/create", 201, r#"{"order_id":"o1"}"#).await;
    let request = CreateOrderRequest::new(
        StoreOrderId::new("o"),
        Phone::new("+380501234567"),
        uah(100),
        OrderInvoice::new("INV", date(2024, 1, 1), SalesChannel::Store),
        [3],
        [Product::new("a", 2_147_483_647, uah(100))],
    );
    client.create_order(&request).await.unwrap();
    let body = assert_call(&only_request(&server).await, "/api/order/create");
    assert_eq!(body["products"][0]["count"], json!(2_147_483_647_u32));
}

#[tokio::test]
async fn create_order_takes_200_for_a_repeated_store_order_id() {
    let (server, client) = setup().await;
    mount(
        &server,
        "/api/order/create",
        200,
        &format!(r#"{{"order_id":"{ORDER}"}}"#),
    )
    .await;
    let created = client.create_order(&create_request()).await.unwrap();
    assert_eq!(created.order_id, order_id());
}

#[tokio::test]
async fn order_state_confirm_and_reject_send_the_order_id() {
    for route in [
        "/api/order/state",
        "/api/order/confirm",
        "/api/order/reject",
    ] {
        let (server, client) = setup().await;
        mount(&server, route, 200, STATE).await;
        let info = match route {
            "/api/order/state" => client.order_state(&order_id()).await,
            "/api/order/confirm" => client.confirm_order(&order_id()).await,
            _ => client.reject_order(&order_id()).await,
        }
        .unwrap();
        assert_eq!(info.order_id, order_id());
        assert_eq!(info.state, OrderState::Success);
        assert_eq!(info.order_sub_state, Some(OrderSubState::Active));
        assert_eq!(info.message.as_deref(), Some("ok"));
        let body = assert_call(&only_request(&server).await, route);
        assert_eq!(body, json!({"order_id": ORDER}), "{route}");
    }
}

#[tokio::test]
async fn a_blank_order_id_is_not_sent() {
    let (server, client) = setup().await;
    let blank = OrderId::new(" ");
    assert!(client.order_state(&blank).await.is_err());
    assert!(client.confirm_order(&blank).await.is_err());
    assert!(client.reject_order(&blank).await.is_err());
    assert!(client.order_data(&blank).await.is_err());
    assert!(client.check_paid(&blank).await.is_err());
    assert!(nothing_sent(&server).await);
}

#[tokio::test]
async fn an_unknown_state_decodes() {
    let (server, client) = setup().await;
    mount(
        &server,
        "/api/order/state",
        200,
        r#"{"order_id":"o","state":"PAUSED","order_sub_state":"NEW_REASON"}"#,
    )
    .await;
    let info = client.order_state(&OrderId::new("o")).await.unwrap();
    assert_eq!(info.state, OrderState::Unknown("PAUSED".into()));
    assert!(!info.state.is_terminal());
    assert_eq!(
        info.order_sub_state,
        Some(OrderSubState::Unknown("NEW_REASON".into()))
    );
}

#[tokio::test]
async fn the_spec_example_of_the_state_decodes() {
    // `OrderStateInfo`'s example gives `order_sub_state` "SUCCESS", which is not in
    // the field's enum: it is kept as an unknown sub-state, not a decode error.
    let (server, client) = setup().await;
    mount(
        &server,
        "/api/order/state",
        200,
        r#"{"order_id":"fa4a8249-336e-4e6d-9b85-79bc8be62377","state":"SUCCESS","order_sub_state":"SUCCESS"}"#,
    )
    .await;
    let info = client
        .order_state(&OrderId::new("fa4a8249-336e-4e6d-9b85-79bc8be62377"))
        .await
        .unwrap();
    assert_eq!(info.state, OrderState::Success);
    assert_eq!(
        info.order_sub_state,
        Some(OrderSubState::Unknown("SUCCESS".into()))
    );
    assert_eq!(info.message, None);
}

#[tokio::test]
async fn return_order_sends_the_sum_as_hryvnias() {
    let (server, client) = setup().await;
    mount(&server, "/api/order/return", 200, r#"{"status":"OK"}"#).await;
    let request = ReturnRequest::new(
        order_id(),
        uah(125_050),
        StoreReturnId::new("RET-12345"),
        RefundMethod::ToCard,
    )
    .vat(uah(20_842));
    let result = client.return_order(&request).await.unwrap();
    assert_eq!(result.status, ReturnStatus::Ok);
    let sent = only_request(&server).await;
    assert_call(&sent, "/api/order/return");
    assert_eq!(
        std::str::from_utf8(&sent.body).unwrap(),
        r#"{"order_id":"fa4a8249-336e-4e6d-9b85-79bc8be62377","sum":1250.50,"store_return_id":"RET-12345","return_money_to_card":true,"additional_params":{"nds":208.42}}"#
    );

    let (server, client) = setup().await;
    mount(&server, "/api/order/return", 200, r#"{"status":"OK"}"#).await;
    let cash = ReturnRequest::new(
        order_id(),
        uah(110),
        StoreReturnId::new("RET-2"),
        RefundMethod::Cash,
    );
    client.return_order(&cash).await.unwrap();
    let body = assert_call(&only_request(&server).await, "/api/order/return");
    assert_eq!(
        body,
        json!({"order_id": ORDER, "sum": 1.10, "store_return_id": "RET-2", "return_money_to_card": false})
    );
}

/// Refused in a new order, but the bank's answers have it.
#[tokio::test]
async fn an_answer_with_a_checkout_source_decodes() {
    let (server, client) = setup().await;
    let details = DETAILS.replace("\"INTERNET\"", "\"CHECKOUT\"");
    mount(&server, "/api/order/data", 200, &details).await;
    let details = client.order_data(&order_id()).await.unwrap();
    assert_eq!(details.source, Some(SalesChannel::Checkout));
}

#[tokio::test]
#[allow(deprecated, reason = "the deprecated call is tested too")]
async fn order_data_and_info_decode_the_details() {
    for route in ["/api/order/data", "/api/order/info"] {
        let (server, client) = setup().await;
        mount(&server, route, 200, DETAILS).await;
        let details = if route == "/api/order/data" {
            client.order_data(&order_id()).await
        } else {
            client.order_info(&order_id()).await
        }
        .unwrap();
        assert_eq!(details.total_sum, Some(uah(249_999)));
        assert_eq!(details.source, Some(SalesChannel::Internet));
        assert_eq!(details.invoice_number.as_deref(), Some("INV-001234"));
        assert_eq!(
            details.invoice_date,
            Some(BankTime::Read(date(2024, 1, 23)))
        );
        assert_eq!(details.point_id.as_deref(), Some("STORE-001"));
        assert_eq!(
            details.store_order_id,
            Some(StoreOrderId::new("ORD-2024-001234"))
        );
        assert_eq!(
            details.create_timestamp,
            Some(BankTime::Read(date(2024, 1, 16).at(16, 49, 51, 0)))
        );
        assert_eq!(details.reverse_list.len(), 1);
        assert_eq!(details.reverse_list[0].sum, uah(50_000));
        assert_eq!(
            details.masked_card.as_ref().unwrap().as_str(),
            "5375 41** **** 1234"
        );
        assert_eq!(
            details.iban.as_ref().unwrap().as_str(),
            "UA123456789012345678901234567"
        );
        let debug = format!("{details:?}");
        assert!(
            !debug.contains("5375 41") && !debug.contains("4567890123"),
            "{debug}"
        );
        let body = assert_call(&only_request(&server).await, route);
        assert_eq!(body, json!({"order_id": ORDER}));
    }
}

#[tokio::test]
async fn check_paid_decodes_both_flags() {
    let (server, client) = setup().await;
    mount(
        &server,
        "/api/order/check/paid",
        200,
        r#"{"fully_paid":true,"bank_can_return_money_to_card":true}"#,
    )
    .await;
    let paid = client.check_paid(&order_id()).await.unwrap();
    assert!(paid.fully_paid);
    assert_eq!(paid.bank_can_return_money_to_card, Some(true));
    let body = assert_call(&only_request(&server).await, "/api/order/check/paid");
    assert_eq!(body, json!({"order_id": ORDER}));
}

#[tokio::test]
async fn a_read_is_repeated_with_the_same_bytes_and_signature() {
    let (server, client) =
        setup_with(|b| b.retry(RetryPolicy::default().base_delay(Duration::from_millis(1)))).await;
    Mock::given(method("POST"))
        .and(path("/api/order/state"))
        .respond_with(ResponseTemplate::new(503))
        .up_to_n_times(1)
        .mount(&server)
        .await;
    mount(&server, "/api/order/state", 200, STATE).await;

    client.order_state(&order_id()).await.unwrap();
    let requests = server.received_requests().await.unwrap();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0].body, requests[1].body);
    let signature = |i: usize| requests[i].headers.get("signature").unwrap().clone();
    assert_eq!(signature(0), signature(1));
    assert_eq!(signature(1), hmac_of(&requests[1].body).as_str());
}

#[tokio::test]
async fn calls_that_change_something_are_sent_once() {
    let (server, client) =
        setup_with(|b| b.retry(RetryPolicy::default().base_delay(Duration::from_millis(1)))).await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(503))
        .mount(&server)
        .await;
    assert!(client.create_order(&create_request()).await.is_err());
    assert!(client.confirm_order(&order_id()).await.is_err());
    assert!(client.reject_order(&order_id()).await.is_err());
    let request = ReturnRequest::new(
        order_id(),
        uah(100),
        StoreReturnId::new("r"),
        RefundMethod::Cash,
    );
    assert!(client.return_order(&request).await.is_err());
    let cart = QrCartRequest::new(
        QrId::new("qr"),
        StoreOrderId::new("fa4a8249-336e-4e6d-9b85-79bc8be62377"),
        [Product::new("a", 1, uah(100))],
        "https://shop.example/callback",
    );
    assert!(client.create_qr_cart(&cart).await.is_err());
    assert!(client.cancel_qr_cart(&QrId::new("qr")).await.is_err());
    assert_eq!(server.received_requests().await.unwrap().len(), 6);
}

#[tokio::test]
async fn the_banks_message_and_trace_id_are_kept() {
    let (server, client) = setup().await;
    Mock::given(method("POST"))
        .and(path("/api/order/state"))
        .respond_with(
            ResponseTemplate::new(404)
                .insert_header("Trace-Id", "abc-123")
                .set_body_raw(
                    br#"{"message":"Order not found"}"#.to_vec(),
                    "application/json",
                ),
        )
        .mount(&server)
        .await;
    let err = client.order_state(&order_id()).await.unwrap_err();
    let api = err.api_error().unwrap();
    assert!(api.is_not_found());
    assert_eq!(api.description(), Some("Order not found"));
    assert_eq!(api.trace_id(), Some("abc-123"));
    // The order id is in the body, never in what an error prints.
    assert!(!err.to_string().contains(ORDER), "{err}");
}

#[tokio::test]
async fn a_qr_cart_nobody_scanned_can_be_a_400_with_the_banks_message() {
    // The stage's answer on 2026-12-24, where the docs say 404.
    let (server, client) = setup().await;
    let message = format!("Order [{ORDER}] not found");
    let body = json!({ "message": message }).to_string();
    mount(&server, "/api/order/state", 400, &body).await;
    let err = client.order_state(&order_id()).await.unwrap_err();
    let api = err.api_error().unwrap();
    assert_eq!(api.status().as_u16(), 400);
    assert!(!api.is_not_found());
    assert_eq!(api.description(), Some(message.as_str()));
}

#[tokio::test]
async fn a_400_with_an_empty_body_is_an_api_error() {
    // The sandbox's answer for a confirmed test order on 2026-12-24.
    let (server, client) = setup().await;
    for route in ["/api/order/check/paid", "/api/order/data"] {
        Mock::given(method("POST"))
            .and(path(route))
            .respond_with(ResponseTemplate::new(400))
            .mount(&server)
            .await;
    }
    for err in [
        client.check_paid(&order_id()).await.unwrap_err(),
        client.order_data(&order_id()).await.unwrap_err(),
    ] {
        let api = err.api_error().unwrap();
        assert_eq!(api.status().as_u16(), 400);
        assert_eq!(api.description(), None);
    }
}

#[tokio::test]
async fn odd_timestamps_do_not_fail_the_details() {
    let (server, client) = setup().await;
    mount(
        &server,
        "/api/order/data",
        200,
        r#"{"create_timestamp":"2024-01-16T16:49:51Z","invoice_date":"","reverse_list":[{"sum":1,"timestamp":"2024-01-16T16:49:51+02:00"},{"sum":2,"timestamp":"garbage"}]}"#,
    )
    .await;
    let details = client.order_data(&order_id()).await.unwrap();
    let unread = |text: &str| Some(BankTime::Unread(text.into()));
    assert_eq!(details.create_timestamp, unread("2024-01-16T16:49:51Z"));
    assert_eq!(details.invoice_date, None);
    assert_eq!(details.reverse_list.len(), 2);
    assert_eq!(
        details.reverse_list[0].timestamp.as_ref().unwrap().unread(),
        Some("2024-01-16T16:49:51+02:00")
    );
    assert_eq!(
        details.reverse_list[1].timestamp.as_ref().unwrap().unread(),
        Some("garbage")
    );
}

#[tokio::test]
async fn an_amount_past_the_kopecks_is_a_decode_error() {
    let (server, client) = setup().await;
    mount(
        &server,
        "/api/order/data",
        200,
        r#"{"total_sum": 2499.995}"#,
    )
    .await;
    assert!(matches!(
        client.order_data(&order_id()).await,
        Err(Error::Decode(_))
    ));
}

#[tokio::test]
async fn check_paid_distinguishes_an_unpaid_order_from_an_incomplete_answer() {
    let route = "/api/order/check/paid";
    let (server, client) = setup().await;
    mount(&server, route, 200, r#"{"fully_paid":false}"#).await;
    let paid = client.check_paid(&order_id()).await.unwrap();
    assert!(!paid.fully_paid);
    assert_eq!(paid.bank_can_return_money_to_card, None);

    for answer in [
        r#"{"bank_can_return_money_to_card":true}"#,
        r#"{"fully_paid":null}"#,
    ] {
        let (server, client) = setup().await;
        mount(&server, route, 200, answer).await;
        assert!(matches!(
            client.check_paid(&order_id()).await,
            Err(Error::Decode(_))
        ));
    }
}
