//! QR carts, client validation, guarantee letters and the daily report against a mock
//! server. The answers are built from the examples of the spec
//! (`specs/installment.json`, the schemas' `example` values).

#![cfg(feature = "tokio")]
#![allow(
    clippy::unwrap_used,
    reason = "helpers outside #[test] functions: clippy.toml allows unwrap only inside them"
)]

mod support;

use jiff::civil::date;
use monobank_installment::guarantee::{GuaranteeLetterRequest, ProductType};
use monobank_installment::order::Product;
use monobank_installment::qr::QrCartRequest;
use monobank_installment::{BankTime, Currency, Error, Money, OrderId, Phone, QrId, StoreOrderId};
use serde_json::json;
use support::{assert_call, mount, nothing_sent, only_request, setup};
use wiremock::matchers::{method, path};
use wiremock::{Mock, ResponseTemplate};

const ORDER: &str = "fa4a8249-336e-4e6d-9b85-79bc8be62377";

/// `OrderDataHeaderV2` from the schemas' examples.
const LETTER: &str = r#"{
  "header": {
    "request_id": "fa4a8249-336e-4e6d-9b85-79bc8be62377",
    "answer_datetime": "2018-01-25T12:36:01",
    "from_organization": "Монобанк",
    "organization_id": "21133352",
    "contract_number": "12345678",
    "contract_date": "2018-01-25"
  },
  "expansion": {
    "customer": {
      "first_name": "Олександр",
      "last_name": "Сідоренко",
      "middle_name": "Ігорович",
      "inn": "AA123456",
      "document": {
        "passport": {"number": "123456", "issued": "1234", "date_of_issue": "1901-01-29", "series": "AA"}
      }
    },
    "invoice": {"invoice_number": "1234-1234-1234", "invoice_date": "2018-01-25", "invoice_amount": 1234.56},
    "payment_destination": {
      "dest_id": "12345678",
      "dest_name": "any super company",
      "dest_mfo": "123456",
      "dest_bank_name": "any bank",
      "dest_acc_number": "1234567890123"
    },
    "bank": {
      "agreement": "123-123-1234",
      "agreement_date": "2020-01-25",
      "credit_amount": 1234.56,
      "customer_pay_amount": 123.35,
      "product_types": "payment_installments",
      "bank_id": "12345678",
      "bank_name": "any bank",
      "bank_executive": "Сідоренко Олександр Ігорович",
      "available_parts_count": 12,
      "credit_product": "MONO 234"
    },
    "sign": "12E0F76458C6D1E4",
    "stamp": "1199A0F5E7C4A212"
  }
}"#;

fn uah(kopecks: i64) -> Money {
    Money::new(kopecks, Currency::UAH)
}

fn cart() -> QrCartRequest {
    QrCartRequest::new(
        QrId::new("qr-abc-123"),
        StoreOrderId::new(ORDER),
        [Product::new("Телевізор Samsung 55\"", 2, uah(999_999))],
        "https://shop.example.com/callback",
    )
}

#[tokio::test]
async fn create_qr_cart_returns_the_order_id() {
    let (server, client) = setup().await;
    mount(
        &server,
        "/api/v1/qr/cart",
        201,
        &format!(r#"{{"id":"{ORDER}"}}"#),
    )
    .await;
    let created = client.create_qr_cart(&cart()).await.unwrap();
    assert_eq!(created.id, OrderId::new(ORDER));
    let body = assert_call(&only_request(&server).await, "/api/v1/qr/cart");
    assert_eq!(
        body,
        json!({
            "qr_id": "qr-abc-123",
            "store_order_id": ORDER,
            "products": [{"name": "Телевізор Samsung 55\"", "count": 2, "sum": 9999.99}],
            "result_callback": "https://shop.example.com/callback"
        })
    );
}

#[tokio::test]
async fn create_qr_cart_errors() {
    let (server, client) = setup().await;
    // go-monobank-sdk took an empty 201 for a cart with an empty id.
    mount(&server, "/api/v1/qr/cart", 201, "").await;
    assert!(matches!(
        client.create_qr_cart(&cart()).await,
        Err(Error::Decode(_))
    ));

    let (server, client) = setup().await;
    mount(
        &server,
        "/api/v1/qr/cart",
        409,
        r#"{"message":"QR already has an active cart"}"#,
    )
    .await;
    let err = client.create_qr_cart(&cart()).await.unwrap_err();
    assert_eq!(err.api_error().unwrap().status(), 409);

    let (server, client) = setup().await;
    let empty = QrCartRequest::new(QrId::new(""), StoreOrderId::new(ORDER), [], "https://x");
    assert!(matches!(
        client.create_qr_cart(&empty).await,
        Err(Error::InvalidRequest(_))
    ));
    assert!(nothing_sent(&server).await);

    // `count` is int32 in a QR cart too.
    let too_many = QrCartRequest::new(
        QrId::new("qr-abc-123"),
        StoreOrderId::new(ORDER),
        [Product::new("a", 2_147_483_648, uah(100))],
        "https://x",
    );
    let error = client.create_qr_cart(&too_many).await.unwrap_err();
    assert!(matches!(error, Error::InvalidRequest(_)), "{error:?}");
    assert!(
        error
            .to_string()
            .contains("a product count must be at most 2147483647"),
        "{error}"
    );
    assert!(nothing_sent(&server).await);
}

#[tokio::test]
async fn cancel_qr_cart_accepts_an_empty_answer() {
    let (server, client) = setup().await;
    mount(&server, "/api/v1/qr/cart/cancel", 200, "").await;
    client
        .cancel_qr_cart(&QrId::new("qr-abc-123"))
        .await
        .unwrap();
    let body = assert_call(&only_request(&server).await, "/api/v1/qr/cart/cancel");
    assert_eq!(body, json!({"qr_id": "qr-abc-123"}));
    assert!(client.cancel_qr_cart(&QrId::new(" ")).await.is_err());
}

#[tokio::test]
async fn validate_client_v2_says_found() {
    let (server, client) = setup().await;
    mount(&server, "/api/v2/client/validate", 200, r#"{"found":true}"#).await;
    assert!(
        client
            .validate_client(&Phone::new("+380501234567"))
            .await
            .unwrap()
    );
    let body = assert_call(&only_request(&server).await, "/api/v2/client/validate");
    assert_eq!(body, json!({"phone": "+380501234567"}));
}

#[tokio::test]
#[allow(deprecated, reason = "the deprecated call is tested too")]
async fn validate_client_v1_masks_the_client() {
    let (server, client) = setup().await;
    mount(
        &server,
        "/api/client/validate",
        200,
        r#"{"found":true,"client":{"first_name":"Олександр","last_name":"Сідоренко","middle_name":"Ігорович","inn":"1234567890"}}"#,
    )
    .await;
    let found = client
        .validate_client_v1(&Phone::new("+380501234567"))
        .await
        .unwrap();
    assert!(found.found);
    let who = found.client.as_ref().unwrap();
    assert_eq!(who.first_name.as_deref(), Some("Олександр"));
    assert_eq!(who.inn.as_deref(), Some("1234567890"));
    assert!(!format!("{found:?}").contains("1234567890"));
    let body = assert_call(&only_request(&server).await, "/api/client/validate");
    assert_eq!(body, json!({"phone": "+380501234567"}));
}

#[tokio::test]
async fn validation_refuses_a_phone_in_another_form() {
    let (server, client) = setup().await;
    for bad in ["", "380501234567", "+38 050 123 45 67"] {
        assert!(matches!(
            client.validate_client(&Phone::new(bad)).await,
            Err(Error::InvalidRequest(_))
        ));
    }
    assert!(nothing_sent(&server).await);
}

#[tokio::test]
async fn guarantee_letter_pdf_returns_the_bytes() {
    let (server, client) = setup().await;
    let pdf = b"%PDF-1.4 a letter".to_vec();
    Mock::given(method("POST"))
        .and(path("/api/order/guarantee/letter"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(pdf.clone(), "application/pdf"))
        .mount(&server)
        .await;
    let request = GuaranteeLetterRequest::new(OrderId::new(ORDER))
        .invoice_number("INV-002334")
        .invoice_date(date(2024, 1, 23));
    let got = client.guarantee_letter_pdf(&request).await.unwrap();
    assert_eq!(got.as_ref(), pdf.as_slice());
    let sent = only_request(&server).await;
    let body = assert_call(&sent, "/api/order/guarantee/letter");
    assert_eq!(
        body,
        json!({"order_id": ORDER, "invoice": {"number": "INV-002334", "date": "2024-01-23"}})
    );
    assert_eq!(
        sent.headers.get("accept").unwrap(),
        "application/pdf, application/json"
    );
}

#[tokio::test]
async fn a_guarantee_letter_answer_that_is_no_pdf_is_a_decode_error() {
    let (server, client) = setup().await;
    Mock::given(method("POST"))
        .and(path("/api/order/guarantee/letter"))
        .respond_with(
            ResponseTemplate::new(200).set_body_raw(b"<html>proxy</html>".to_vec(), "text/html"),
        )
        .mount(&server)
        .await;
    let request = GuaranteeLetterRequest::new(OrderId::new(ORDER));
    assert!(matches!(
        client.guarantee_letter_pdf(&request).await,
        Err(Error::Decode(_))
    ));

    // The type alone decides nothing.
    let (server, client) = setup().await;
    Mock::given(method("POST"))
        .and(path("/api/order/guarantee/letter"))
        .respond_with(
            ResponseTemplate::new(200).set_body_raw(b"<html>".to_vec(), "application/pdf"),
        )
        .mount(&server)
        .await;
    assert!(matches!(
        client.guarantee_letter_pdf(&request).await,
        Err(Error::Decode(_))
    ));
}

#[tokio::test]
#[allow(deprecated, reason = "the deprecated call is tested too")]
async fn guarantee_letter_data_v1_and_v2() {
    for route in [
        "/api/v2/order/data/for/guarantee/letter",
        "/api/order/data/for/guarantee/letter",
    ] {
        let (server, client) = setup().await;
        mount(&server, route, 200, LETTER).await;
        let request = GuaranteeLetterRequest::new(OrderId::new(ORDER));
        let letter = if route.starts_with("/api/v2") {
            client.guarantee_letter(&request).await
        } else {
            client.guarantee_letter_v1(&request).await
        }
        .unwrap();
        assert_eq!(letter.header.contract_number.as_deref(), Some("12345678"));
        let bank = letter.expansion.bank.as_ref().unwrap();
        assert_eq!(bank.available_parts_count, Some(12));
        assert_eq!(bank.product_types, Some(ProductType::PaymentInstallments));
        assert_eq!(
            bank.customer_pay_amount.as_ref().unwrap().money(),
            Some(uah(12_335))
        );
        assert_eq!(letter.expansion.sign.as_deref(), Some("12E0F76458C6D1E4"));
        assert_eq!(
            letter.signed_string(),
            "СідоренкоОлександрІгоровичAA12345612341901-01-29AA1234561234-1234-1234\
             2018-01-251234.5612345678any super company123456any bank1234567890123\
             2018-01-25T12:36:01123-123-12342020-01-251234.56123.3512345678any bank\
             Сідоренко Олександр Ігорович"
        );
        let debug = format!("{letter:?}");
        assert!(
            // The buyer is hidden; the bank's executive (the same name in the spec's
            // example) is the bank's officer, shown.
            debug.contains("first_name: Some(О***)") && !debug.contains("AA123456"),
            "{debug}"
        );
        let body = assert_call(&only_request(&server).await, route);
        assert_eq!(body, json!({"order_id": ORDER}));
    }
}

#[tokio::test]
async fn daily_report_decodes_the_orders() {
    let (server, client) = setup().await;
    mount(
        &server,
        "/api/store/report",
        200,
        r#"{"orders":[{
            "order_id": "fa4a8249-336e-4e6d-9b85-79bc8be62377",
            "invoice_number": "INV-001234",
            "order_date": "2024-01-15",
            "pay_parts": 10,
            "commission_percent": 2.5,
            "total_sum": 2499.99,
            "transferred_sum": 2437.49,
            "commission": 62.5,
            "operation_timestamp": "2024-01-15T14:30:00",
            "odb_contract_number": "КД-2024-001234"
        }]}"#,
    )
    .await;
    let rows = client.daily_report(date(2024, 1, 15)).await.unwrap();
    assert_eq!(rows.len(), 1);
    let row = &rows[0];
    assert_eq!(row.order_id, OrderId::new(ORDER));
    assert_eq!(row.order_date, Some(BankTime::Read(date(2024, 1, 15))));
    assert_eq!(row.pay_parts, Some(10));
    assert_eq!(row.commission_percent.as_ref().unwrap().as_str(), "2.5");
    assert_eq!(row.total_sum, Some(uah(249_999)));
    assert_eq!(row.transferred_sum, Some(uah(243_749)));
    assert_eq!(row.commission, Some(uah(6_250)));
    assert_eq!(
        row.operation_timestamp,
        Some(BankTime::Read(date(2024, 1, 15).at(14, 30, 0, 0)))
    );
    let body = assert_call(&only_request(&server).await, "/api/store/report");
    assert_eq!(body, json!({"date": "2024-01-15"}));

    // One odd row (a `Z` time, an empty date) does not fail the day's report.
    let (server, client) = setup().await;
    mount(
        &server,
        "/api/store/report",
        200,
        r#"{"orders":[{"order_id":"a","total_sum":1,"operation_timestamp":"2024-01-15T14:30:00Z","order_date":""},{"order_id":"b","total_sum":1,"operation_timestamp":"2024-01-15T14:30:00"}]}"#,
    )
    .await;
    let rows = client.daily_report(date(2024, 1, 15)).await.unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(
        rows[0].operation_timestamp,
        Some(BankTime::Unread("2024-01-15T14:30:00Z".into()))
    );
    assert_eq!(rows[0].order_date, None);
    assert_eq!(
        rows[1].operation_timestamp,
        Some(BankTime::Read(date(2024, 1, 15).at(14, 30, 0, 0)))
    );

    let (server, client) = setup().await;
    mount(&server, "/api/store/report", 200, r#"{"orders":null}"#).await;
    assert!(matches!(
        client.daily_report(date(2024, 1, 15)).await,
        Err(Error::Decode(_))
    ));
}

/// A report of one row in 9 MiB (JSON allows the whitespace).
fn big_report() -> String {
    format!(
        r#"{{"orders":[{{"order_id":"a","total_sum":1}}]{}}}"#,
        " ".repeat(9 << 20)
    )
}

/// A day past the default limit of 8 MiB (25 000 rows and more) is read.
#[tokio::test]
async fn daily_report_reads_up_to_32_mib() {
    let (server, client) = setup().await;
    mount(&server, "/api/store/report", 200, &big_report()).await;
    let rows = client.daily_report(date(2024, 1, 15)).await.unwrap();
    assert_eq!(rows.len(), 1);
}
