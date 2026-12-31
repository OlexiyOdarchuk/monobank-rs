//! The pure calls (`monobank_installment::calls`) against the spec, without a server:
//! method, path, query, headers, body, the statuses each call expects and whether it is
//! repeated; then the spec's example answers read through `Call::finish`. The bodies
//! are the ones the mock-server tests check byte for byte (built from the spec's
//! examples and go-monobank-sdk's vectors).

#![allow(deprecated, reason = "the deprecated calls are tested too")]
#![allow(
    clippy::unwrap_used,
    reason = "helpers outside #[test] functions: clippy.toml allows unwrap only inside them"
)]

use jiff::civil::date;
use monobank_core::{Answer, ApiRequest, Headers, Method, StatusCode};
use monobank_installment::calls::{self, Call};
use monobank_installment::guarantee::GuaranteeLetterRequest;
use monobank_installment::order::{
    CreateOrderRequest, OrderInvoice, OrderState, OrderSubState, Product, RefundMethod,
    ReturnRequest, ReturnStatus, SalesChannel,
};
use monobank_installment::qr::QrCartRequest;
use monobank_installment::{
    Currency, Error, Money, OrderId, Phone, QrId, StoreOrderId, StoreReturnId,
};

const ORDER: &str = "fa4a8249-336e-4e6d-9b85-79bc8be62377";
const ORDER_BODY: &str = r#"{"order_id":"fa4a8249-336e-4e6d-9b85-79bc8be62377"}"#;
const STATE: &str = r#"{"order_id":"fa4a8249-336e-4e6d-9b85-79bc8be62377","state":"SUCCESS","order_sub_state":"ACTIVE","message":"ok"}"#;

fn uah(kopecks: i64) -> Money {
    Money::new(kopecks, Currency::UAH)
}

fn order_id() -> OrderId {
    OrderId::new(ORDER)
}

/// What every call of this API sends: `POST`, JSON, no query. The store id and
/// signature are added by the front-end's authorizer, so the pure request has neither.
fn assert_post(request: &ApiRequest, route: &str, body: &str) {
    assert_eq!(*request.method(), Method::POST, "{route}");
    assert_eq!(request.route(), route);
    assert_eq!(request.path().unwrap(), route);
    assert_eq!(request.query_string(), None, "{route}");
    let headers = request.headers();
    assert_eq!(
        headers.get_str("content-type"),
        Some("application/json"),
        "{route}"
    );
    assert!(!headers.contains_key("store-id"), "{route}");
    assert!(!headers.contains_key("signature"), "{route}");
    assert_eq!(
        std::str::from_utf8(request.body_bytes().unwrap()).unwrap(),
        body,
        "{route}"
    );
}

fn finish<T>(
    call: Call<T>,
    status: u16,
    headers: &Headers,
    body: &[u8],
) -> monobank_installment::Result<T> {
    let status = StatusCode::from_u16(status).unwrap();
    call.finish(&Answer::new(status, headers, body), None)
}

fn finish_json<T>(call: Call<T>, status: u16, body: &str) -> monobank_installment::Result<T> {
    finish(call, status, &Headers::new(), body.as_bytes())
}

#[test]
fn create_order() {
    let request = CreateOrderRequest::new(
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
    .vat(uah(41_667));
    let call = calls::create_order(&request).unwrap();
    assert_post(
        call.request(),
        "/api/order/create",
        r#"{"store_order_id":"ORD-2024-001234","client_phone":"+380501234567","total_sum":2499.99,"invoice":{"number":"INV-2024-001234","date":"2024-01-15","source":"INTERNET","point_id":"STORE-001"},"available_programs":[{"type":"payment_installments","available_parts_count":[3,6,10]}],"products":[{"name":"Телевізор Samsung 55\"","count":2,"sum":9999.99}],"result_callback":"https://shop.example.com/api/order/callback","additional_params":{"seller_phone":"+380501234568","nds":416.67}}"#,
    );
    // Sent once; 201 for a new order, 200 for a repeat of the same store order id.
    assert!(!call.request().is_replay_safe());
    assert!(call.request().expects(StatusCode::CREATED));
    assert!(call.request().expects(StatusCode::OK));
    assert!(!call.request().expects(StatusCode::ACCEPTED));
    let created = finish_json(call, 201, &format!(r#"{{"order_id":"{ORDER}"}}"#)).unwrap();
    assert_eq!(created.order_id, order_id());

    // Refused before a call exists: no products.
    let empty = CreateOrderRequest::new(
        StoreOrderId::new("ORD-1"),
        Phone::new("+380501234567"),
        uah(150_000),
        OrderInvoice::new("INV-1", date(2024, 1, 15), SalesChannel::Internet),
        [3],
        Vec::<Product>::new(),
    );
    assert!(matches!(
        calls::create_order(&empty),
        Err(Error::InvalidRequest(_))
    ));
}

#[test]
fn calls_by_order_id() {
    type ByOrder =
        fn(&OrderId) -> monobank_installment::Result<Call<monobank_installment::OrderStateInfo>>;
    let forms: [(ByOrder, &str, bool); 3] = [
        (calls::order_state, "/api/order/state", true),
        (calls::confirm_order, "/api/order/confirm", false),
        (calls::reject_order, "/api/order/reject", false),
    ];
    for (call, route, replay) in forms {
        let made = call(&order_id()).unwrap();
        assert_post(made.request(), route, ORDER_BODY);
        assert_eq!(made.request().is_replay_safe(), replay, "{route}");
        let state = finish_json(made, 200, STATE).unwrap();
        assert_eq!(state.state, OrderState::Success);
        assert_eq!(state.order_sub_state, Some(OrderSubState::Active));
        assert!(matches!(
            call(&OrderId::new(" ")),
            Err(Error::InvalidRequest(_))
        ));
    }
}

#[test]
fn order_details_and_paid() {
    let details = r#"{"total_sum":2499.99,"source":"INTERNET","invoice_number":"INV-001234","invoice_date":"2024-01-23","point_id":"STORE-001","store_order_id":"ORD-2024-001234","create_timestamp":"2024-01-16T16:49:51","reverse_list":[{"sum":500,"timestamp":"2024-01-16T16:49:51"}],"maskedCard":"5375 41** **** 1234","iban":"UA123456789012345678901234567"}"#;
    for (call, route) in [
        (calls::order_data(&order_id()).unwrap(), "/api/order/data"),
        (calls::order_info(&order_id()).unwrap(), "/api/order/info"),
    ] {
        assert_post(call.request(), route, ORDER_BODY);
        assert!(call.request().is_replay_safe(), "{route}");
        let read = finish_json(call, 200, details).unwrap();
        assert_eq!(read.total_sum, Some(uah(249_999)));
        assert_eq!(read.reverse_list.len(), 1);
    }
    assert!(calls::order_data(&OrderId::new("")).is_err());

    let call = calls::check_paid(&order_id()).unwrap();
    assert_post(call.request(), "/api/order/check/paid", ORDER_BODY);
    assert!(call.request().is_replay_safe());
    let paid = finish_json(
        call,
        200,
        r#"{"fully_paid":true,"bank_can_return_money_to_card":true}"#,
    )
    .unwrap();
    assert!(paid.fully_paid);
    assert_eq!(paid.bank_can_return_money_to_card, Some(true));
}

#[test]
fn return_order() {
    let request = ReturnRequest::new(
        order_id(),
        uah(125_050),
        StoreReturnId::new("RET-12345"),
        RefundMethod::ToCard,
    )
    .vat(uah(20_842));
    let call = calls::return_order(&request).unwrap();
    assert_post(
        call.request(),
        "/api/order/return",
        r#"{"order_id":"fa4a8249-336e-4e6d-9b85-79bc8be62377","sum":1250.50,"store_return_id":"RET-12345","return_money_to_card":true,"additional_params":{"nds":208.42}}"#,
    );
    // A repeat could return the money twice.
    assert!(!call.request().is_replay_safe());
    assert_eq!(
        finish_json(call, 200, r#"{"status":"OK"}"#).unwrap().status,
        ReturnStatus::Ok
    );
    // Below 1 UAH: refused before sending.
    let small = ReturnRequest::new(
        order_id(),
        uah(99),
        StoreReturnId::new("RET-1"),
        RefundMethod::Cash,
    );
    assert!(matches!(
        calls::return_order(&small),
        Err(Error::InvalidRequest(_))
    ));
}

#[test]
fn qr_cart() {
    let cart = QrCartRequest::new(
        QrId::new("qr-abc-123"),
        StoreOrderId::new(ORDER),
        [Product::new("Телевізор Samsung 55\"", 2, uah(999_999))],
        "https://shop.example.com/callback",
    );
    let call = calls::create_qr_cart(&cart).unwrap();
    assert_post(
        call.request(),
        "/api/v1/qr/cart",
        r#"{"qr_id":"qr-abc-123","store_order_id":"fa4a8249-336e-4e6d-9b85-79bc8be62377","products":[{"name":"Телевізор Samsung 55\"","count":2,"sum":9999.99}],"result_callback":"https://shop.example.com/callback"}"#,
    );
    assert!(!call.request().is_replay_safe());
    assert!(call.request().expects(StatusCode::CREATED));
    assert!(!call.request().expects(StatusCode::OK));
    assert_eq!(
        finish_json(call, 201, &format!(r#"{{"id":"{ORDER}"}}"#))
            .unwrap()
            .id,
        order_id()
    );

    let call = calls::cancel_qr_cart(&QrId::new("qr-abc-123")).unwrap();
    assert_post(
        call.request(),
        "/api/v1/qr/cart/cancel",
        r#"{"qr_id":"qr-abc-123"}"#,
    );
    assert!(!call.request().is_replay_safe());
    // No body in the spec: nothing or any JSON is a success, a page is not the bank's answer.
    let again = calls::cancel_qr_cart(&QrId::new("qr-abc-123")).unwrap();
    finish_json(again, 200, "").unwrap();
    let error = finish_json(call, 200, "not json").unwrap_err();
    assert!(error.may_have_been_done(), "{error}");
    assert!(calls::cancel_qr_cart(&QrId::new(" ")).is_err());
}

#[test]
fn client_validation() {
    let call = calls::validate_client(&Phone::new("+380501234567")).unwrap();
    assert_post(
        call.request(),
        "/api/v2/client/validate",
        r#"{"phone":"+380501234567"}"#,
    );
    assert!(call.request().is_replay_safe());
    assert!(finish_json(call, 200, r#"{"found":true}"#).unwrap());

    let call = calls::validate_client_v1(&Phone::new("+380501234567")).unwrap();
    assert_post(
        call.request(),
        "/api/client/validate",
        r#"{"phone":"+380501234567"}"#,
    );
    let found = finish_json(
        call,
        200,
        r#"{"found":true,"client":{"first_name":"Олександр","last_name":"Сідоренко","middle_name":"Ігорович","inn":"1234567890"}}"#,
    )
    .unwrap();
    assert!(found.found);
    assert!(matches!(
        calls::validate_client(&Phone::new("0501234567")),
        Err(Error::InvalidRequest(_))
    ));
}

#[test]
fn guarantee_letters() {
    let request = GuaranteeLetterRequest::new(order_id())
        .invoice_number("INV-002334")
        .invoice_date(date(2024, 1, 23));
    let body = r#"{"order_id":"fa4a8249-336e-4e6d-9b85-79bc8be62377","invoice":{"number":"INV-002334","date":"2024-01-23"}}"#;

    let call = calls::guarantee_letter_pdf(&request).unwrap();
    assert_post(call.request(), "/api/order/guarantee/letter", body);
    assert!(call.request().is_replay_safe());
    assert_eq!(
        call.request().headers().get_str("accept"),
        Some("application/pdf, application/json")
    );
    assert_eq!(
        finish(call, 200, &Headers::new(), b"%PDF-1.4 a letter").unwrap(),
        b"%PDF-1.4 a letter"
    );
    // The magic decides, not the type.
    let mut pdf = Headers::new();
    pdf.insert("content-type", "Application/PDF");
    let call = calls::guarantee_letter_pdf(&request).unwrap();
    assert!(matches!(
        finish(call, 200, &pdf, b"\n%PDF"),
        Err(Error::Decode(_))
    ));
    // A success answer that is no PDF, such as a proxy's page.
    let call = calls::guarantee_letter_pdf(&request).unwrap();
    assert!(matches!(
        finish(call, 200, &Headers::new(), b"<html>"),
        Err(Error::Decode(_))
    ));
    // An empty body labelled a PDF is no letter either.
    let call = calls::guarantee_letter_pdf(&request).unwrap();
    assert!(matches!(
        finish(call, 200, &pdf, b""),
        Err(Error::Decode(_))
    ));

    let letter = r#"{"header":{"request_id":"fa4a8249-336e-4e6d-9b85-79bc8be62377","answer_datetime":"2018-01-25T12:36:01"},"expansion":{"bank":{"credit_amount":1234.56,"available_parts_count":12}}}"#;
    for (call, route) in [
        (
            calls::guarantee_letter(&request).unwrap(),
            "/api/v2/order/data/for/guarantee/letter",
        ),
        (
            calls::guarantee_letter_v1(&request).unwrap(),
            "/api/order/data/for/guarantee/letter",
        ),
    ] {
        assert_post(call.request(), route, body);
        assert!(call.request().is_replay_safe(), "{route}");
        let read = finish_json(call, 200, letter).unwrap();
        assert_eq!(
            read.expansion.bank.as_ref().unwrap().available_parts_count,
            Some(12)
        );
    }
    assert!(calls::guarantee_letter(&GuaranteeLetterRequest::new(OrderId::new(" "))).is_err());
}

#[test]
fn daily_report() {
    let call = calls::daily_report(date(2024, 1, 15)).unwrap();
    assert_post(
        call.request(),
        "/api/store/report",
        r#"{"date":"2024-01-15"}"#,
    );
    assert!(call.request().is_replay_safe());
    let rows = finish_json(
        call,
        200,
        r#"{"orders":[{"order_id":"fa4a8249-336e-4e6d-9b85-79bc8be62377","invoice_number":"INV-001234","order_date":"2024-01-15","pay_parts":10,"commission_percent":2.5,"total_sum":2499.99,"transferred_sum":2437.49,"commission":62.5,"operation_timestamp":"2024-01-15T14:30:00","odb_contract_number":"КД-2024-001234"}]}"#,
    )
    .unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].transferred_sum, Some(uah(243_749)));
    // `"orders": null` is not an empty day.
    let call = calls::daily_report(date(2024, 1, 15)).unwrap();
    assert!(matches!(
        finish_json(call, 200, r#"{"orders":null}"#),
        Err(Error::Decode(_))
    ));
}

#[test]
fn an_unexpected_status_is_the_banks_error() {
    let call = calls::order_state(&order_id()).unwrap();
    match finish_json(call, 404, r#"{"message":"order not found"}"#) {
        Err(Error::Api(e)) => {
            assert_eq!(e.status(), StatusCode::NOT_FOUND);
            assert_eq!(e.description(), Some("order not found"));
        }
        other => panic!("{other:?}"),
    }
}

/// No body is documented, so a 204 is a success as a 200 is.
#[test]
fn cancel_qr_cart_takes_200_and_204() {
    for status in [200, 204] {
        let call = calls::cancel_qr_cart(&QrId::new("qr")).unwrap();
        finish_json(call, status, "").unwrap();
    }
}
