//! The blocking client against the same mock server as the async one: for every
//! endpoint, the same request (method, path, query, the headers the SDK sets, body,
//! signature) and the same result. The answers are the examples the async tests
//! decode.

#![cfg(all(feature = "blocking", feature = "tokio"))]
#![allow(deprecated, reason = "the deprecated calls have blocking forms too")]
#![allow(
    clippy::unwrap_used,
    reason = "helpers outside #[test] functions: clippy.toml allows unwrap only inside them"
)]

mod support;

use jiff::civil::date;
use monobank_installment::guarantee::GuaranteeLetterRequest;
use monobank_installment::order::{
    CreateOrderRequest, OrderInvoice, Product, RefundMethod, ReturnRequest, SalesChannel,
};
use monobank_installment::qr::QrCartRequest;
use monobank_installment::{
    Currency, Money, OrderId, Phone, QrId, RetryPolicy, StoreOrderId, StoreReturnId, blocking,
};
use support::{SECRET, STORE_ID, assert_call, mount, setup};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, Request, ResponseTemplate};

const ORDER: &str = "fa4a8249-336e-4e6d-9b85-79bc8be62377";
const STATE: &str = r#"{"order_id":"fa4a8249-336e-4e6d-9b85-79bc8be62377","state":"SUCCESS","order_sub_state":"ACTIVE","message":"ok"}"#;
const DETAILS: &str = r#"{"total_sum":2499.99,"source":"INTERNET","invoice_number":"INV-001234","invoice_date":"2024-01-23","point_id":"STORE-001","store_order_id":"ORD-2024-001234","create_timestamp":"2024-01-16T16:49:51","reverse_list":[{"sum":500,"timestamp":"2024-01-16T16:49:51"}],"maskedCard":"5375 41** **** 1234","iban":"UA123456789012345678901234567"}"#;
const LETTER: &str = r#"{"header":{"request_id":"fa4a8249-336e-4e6d-9b85-79bc8be62377","answer_datetime":"2018-01-25T12:36:01","contract_number":"12345678"},"expansion":{"customer":{"first_name":"Олександр","inn":"AA123456"},"bank":{"credit_amount":1234.56,"available_parts_count":12}}}"#;
const REPORT: &str = r#"{"orders":[{"order_id":"fa4a8249-336e-4e6d-9b85-79bc8be62377","invoice_number":"INV-001234","order_date":"2024-01-15","pay_parts":10,"commission_percent":2.5,"total_sum":2499.99,"transferred_sum":2437.49,"commission":62.5,"operation_timestamp":"2024-01-15T14:30:00"}]}"#;

fn uah(kopecks: i64) -> Money {
    Money::new(kopecks, Currency::UAH)
}

fn order_id() -> OrderId {
    OrderId::new(ORDER)
}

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
    .vat(uah(41_667))
}

fn return_request() -> ReturnRequest {
    ReturnRequest::new(
        order_id(),
        uah(125_050),
        StoreReturnId::new("RET-12345"),
        RefundMethod::ToCard,
    )
}

fn cart() -> QrCartRequest {
    QrCartRequest::new(
        QrId::new("qr-abc-123"),
        StoreOrderId::new(ORDER),
        [Product::new("Телевізор", 1, uah(999_999))],
        "https://shop.example.com/callback",
    )
}

fn letter() -> GuaranteeLetterRequest {
    GuaranteeLetterRequest::new(order_id())
        .invoice_number("INV-002334")
        .invoice_date(date(2024, 1, 23))
}

fn blocking_on(server: &MockServer) -> blocking::Client {
    blocking::Client::builder(STORE_ID, SECRET)
        .base_url(server.uri())
        .retry(RetryPolicy::none())
        .build()
        .unwrap()
}

/// What the SDK decides about a request: everything but the headers of the HTTP
/// library (connection, length, host).
fn sent(request: &Request) -> (String, String, Vec<(String, String)>, Vec<u8>) {
    let mut headers: Vec<(String, String)> = request
        .headers
        .iter()
        .filter(|(name, _)| {
            matches!(
                name.as_str(),
                "store-id" | "signature" | "accept" | "content-type" | "user-agent"
            )
        })
        .map(|(name, value)| (name.to_string(), value.to_str().unwrap().to_owned()))
        .collect();
    headers.sort();
    (
        request.method.to_string(),
        format!(
            "{}?{}",
            request.url.path(),
            request.url.query().unwrap_or("")
        ),
        headers,
        request.body.clone(),
    )
}

/// Both requests the server got are the same, and the first is a signed call of
/// `route`.
async fn same_requests(server: &MockServer, route: &str) {
    let requests = server.received_requests().await.unwrap();
    assert_eq!(requests.len(), 2);
    let (first, second) = (requests.first().unwrap(), requests.last().unwrap());
    assert_call(first, route);
    assert_eq!(sent(first), sent(second));
}

/// One test per endpoint: `$call` (a method call on `$c`) through the async client,
/// then through the blocking one, against `POST $route` answering `$status $answer`.
macro_rules! same_on_both {
    ($name:ident: $route:literal => $status:literal $answer:expr, |$c:ident| $call:expr) => {
        #[tokio::test(flavor = "multi_thread")]
        async fn $name() {
            let (server, client) = setup().await;
            mount(&server, $route, $status, $answer).await;
            let asynchronous = {
                let $c = &client;
                $call.await
            };
            let blocking_client = blocking_on(&server);
            let blocking = tokio::task::spawn_blocking(move || {
                let $c = &blocking_client;
                $call
            })
            .await
            .unwrap();
            assert!(asynchronous.is_ok(), "{asynchronous:?}");
            assert_eq!(format!("{asynchronous:?}"), format!("{blocking:?}"));
            same_requests(&server, $route).await;
        }
    };
}

same_on_both!(create_order: "/api/order/create" => 201 &format!(r#"{{"order_id":"{ORDER}"}}"#),
    |c| c.create_order(&create_request()));
same_on_both!(order_state: "/api/order/state" => 200 STATE, |c| c.order_state(&order_id()));
same_on_both!(confirm_order: "/api/order/confirm" => 200 STATE, |c| c.confirm_order(&order_id()));
same_on_both!(reject_order: "/api/order/reject" => 200 STATE, |c| c.reject_order(&order_id()));
same_on_both!(return_order: "/api/order/return" => 200 r#"{"status":"OK"}"#,
    |c| c.return_order(&return_request()));
same_on_both!(order_data: "/api/order/data" => 200 DETAILS, |c| c.order_data(&order_id()));
same_on_both!(order_info: "/api/order/info" => 200 DETAILS, |c| c.order_info(&order_id()));
same_on_both!(check_paid: "/api/order/check/paid" => 200
    r#"{"fully_paid":true,"bank_can_return_money_to_card":false}"#,
    |c| c.check_paid(&order_id()));
same_on_both!(create_qr_cart: "/api/v1/qr/cart" => 201 &format!(r#"{{"id":"{ORDER}"}}"#),
    |c| c.create_qr_cart(&cart()));
// Plain `http` to another machine goes only when the request allows it, as it was written;
// the choice itself is not sent.
same_on_both!(create_order_with_an_insecure_callback: "/api/order/create"
    => 201 &format!(r#"{{"order_id":"{ORDER}"}}"#),
    |c| c.create_order(&insecure_order().allow_insecure_result_callback(true)));
same_on_both!(create_qr_cart_with_an_insecure_callback: "/api/v1/qr/cart"
    => 201 &format!(r#"{{"id":"{ORDER}"}}"#),
    |c| c.create_qr_cart(&insecure_cart().allow_insecure_result_callback(true)));
same_on_both!(cancel_qr_cart: "/api/v1/qr/cart/cancel" => 200 "",
    |c| c.cancel_qr_cart(&QrId::new("qr-abc-123")));
same_on_both!(validate_client: "/api/v2/client/validate" => 200 r#"{"found":true}"#,
    |c| c.validate_client(&Phone::new("+380501234567")));
same_on_both!(validate_client_v1: "/api/client/validate" => 200
    r#"{"found":true,"client":{"first_name":"Олександр","inn":"1234567890"}}"#,
    |c| c.validate_client_v1(&Phone::new("+380501234567")));
same_on_both!(guarantee_letter: "/api/v2/order/data/for/guarantee/letter" => 200 LETTER,
    |c| c.guarantee_letter(&letter()));
same_on_both!(guarantee_letter_v1: "/api/order/data/for/guarantee/letter" => 200 LETTER,
    |c| c.guarantee_letter_v1(&letter()));
same_on_both!(daily_report: "/api/store/report" => 200 REPORT,
    |c| c.daily_report(date(2024, 1, 15)));
same_on_both!(daily_report_rows: "/api/store/report" => 200
    r#"{"orders":[null,{"order_id":"a","total_sum":1}]}"#,
    |c| c.daily_report_rows(date(2024, 1, 15)));

/// The PDF: `Bytes` from the async client, `Vec<u8>` from the blocking one, the same
/// bytes and the same request.
#[tokio::test(flavor = "multi_thread")]
async fn guarantee_letter_pdf() {
    let (server, client) = setup().await;
    let pdf = b"%PDF-1.4 a letter".to_vec();
    Mock::given(method("POST"))
        .and(path("/api/order/guarantee/letter"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(pdf.clone(), "application/pdf"))
        .mount(&server)
        .await;
    let asynchronous = client.guarantee_letter_pdf(&letter()).await.unwrap();
    let blocking_client = blocking_on(&server);
    let blocking =
        tokio::task::spawn_blocking(move || blocking_client.guarantee_letter_pdf(&letter()))
            .await
            .unwrap()
            .unwrap();
    assert_eq!(asynchronous.as_ref(), pdf.as_slice());
    assert_eq!(blocking, pdf);
    same_requests(&server, "/api/order/guarantee/letter").await;
}

/// The same refusal before sending, from both clients.
#[tokio::test(flavor = "multi_thread")]
async fn refusals_are_the_same() {
    let (server, client) = setup().await;
    let asynchronous = client.order_state(&OrderId::new(" ")).await;
    let blocking_client = blocking_on(&server);
    let blocking =
        tokio::task::spawn_blocking(move || blocking_client.order_state(&OrderId::new(" ")))
            .await
            .unwrap();
    assert!(asynchronous.is_err());
    assert_eq!(format!("{asynchronous:?}"), format!("{blocking:?}"));
    assert!(server.received_requests().await.unwrap().is_empty());
}

/// An error status: the same `Error::Api` from both clients, with the bank's message
/// and `Trace-Id`.
#[tokio::test(flavor = "multi_thread")]
async fn an_error_status_is_the_same_error() {
    let (server, client) = setup().await;
    Mock::given(method("POST"))
        .and(path("/api/order/state"))
        .respond_with(
            ResponseTemplate::new(404)
                .insert_header("Trace-Id", "trace-42")
                .set_body_raw(r#"{"message":"order not found"}"#, "application/json"),
        )
        .mount(&server)
        .await;
    let asynchronous = client.order_state(&order_id()).await;
    let blocking_client = blocking_on(&server);
    let blocking = tokio::task::spawn_blocking(move || blocking_client.order_state(&order_id()))
        .await
        .unwrap();
    let Err(monobank_installment::Error::Api(api)) = &asynchronous else {
        panic!("{asynchronous:?}");
    };
    assert_eq!(api.status(), 404);
    assert_eq!(api.trace_id(), Some("trace-42"));
    assert_eq!(format!("{asynchronous:?}"), format!("{blocking:?}"));
    same_requests(&server, "/api/order/state").await;
}

/// The report's limit is the same on both clients: a day of 9 MiB is read.
#[tokio::test(flavor = "multi_thread")]
async fn a_report_past_8_mib() {
    let (server, _) = setup().await;
    let body = format!(
        r#"{{"orders":[{{"order_id":"a","total_sum":1}}]{}}}"#,
        " ".repeat(9 << 20)
    );
    mount(&server, "/api/store/report", 200, &body).await;
    let client = blocking_on(&server);
    let rows = tokio::task::spawn_blocking(move || client.daily_report(date(2024, 1, 15)))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(rows.len(), 1);
}

/// The bank's failure after a confirm says on both clients that it may be done.
#[tokio::test(flavor = "multi_thread")]
async fn a_failed_confirm_says_it_may_be_done() {
    let (server, client) = setup().await;
    mount(&server, "/api/order/confirm", 500, r#"{"message":"m"}"#).await;
    let asynchronous = client.confirm_order(&order_id()).await.unwrap_err();
    let blocking_client = blocking_on(&server);
    let blocking = tokio::task::spawn_blocking(move || blocking_client.confirm_order(&order_id()))
        .await
        .unwrap()
        .unwrap_err();
    for error in [asynchronous, blocking] {
        assert!(
            error.to_string().contains("may have been confirmed"),
            "{error}"
        );
    }
}

const INSECURE: &str = "http://shop.test:8080/callback";

fn insecure_order() -> CreateOrderRequest {
    create_request().result_callback(INSECURE)
}

fn insecure_cart() -> QrCartRequest {
    QrCartRequest::new(
        QrId::new("qr-abc-123"),
        StoreOrderId::new(ORDER),
        [Product::new("Телевізор", 1, uah(999_999))],
        INSECURE,
    )
}

/// By default, and with the choice taken back, neither client sends such a callback URL.
#[tokio::test(flavor = "multi_thread")]
async fn an_insecure_callback_is_refused_by_default() {
    let (server, client) = setup().await;
    fn refused(error: &monobank_installment::Error) {
        assert!(
            matches!(error, monobank_installment::Error::InvalidRequest(_)),
            "{error:?}"
        );
        let text = format!("{error} {error:?}");
        assert!(text.contains("allow_insecure_result_callback"), "{text}");
        assert!(!text.contains("shop.test"), "{text}");
    }
    let orders = [
        insecure_order(),
        insecure_order()
            .allow_insecure_result_callback(true)
            .allow_insecure_result_callback(false),
    ];
    let carts = [
        insecure_cart(),
        insecure_cart()
            .allow_insecure_result_callback(true)
            .allow_insecure_result_callback(false),
    ];
    for order in &orders {
        refused(&client.create_order(order).await.unwrap_err());
    }
    for cart in &carts {
        refused(&client.create_qr_cart(cart).await.unwrap_err());
    }
    let blocking = blocking_on(&server);
    tokio::task::spawn_blocking(move || {
        for order in &orders {
            refused(&blocking.create_order(order).unwrap_err());
        }
        for cart in &carts {
            refused(&blocking.create_qr_cart(cart).unwrap_err());
        }
    })
    .await
    .unwrap();
    assert!(server.received_requests().await.unwrap().is_empty());
}
