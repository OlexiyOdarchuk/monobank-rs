//! What every call that changes something tells its caller for each kind of answer, through
//! both clients (`monobank_core::write_answers` has the kinds and the rules).

#![cfg(all(feature = "tokio", feature = "blocking"))]

use std::path::Path;

use jiff::civil::date;
use monobank_core::write_answers::{Bank, Repeat::Never, Reply, Table, names_what_was_made};
use monobank_installment::order::{
    CreateOrderRequest, OrderInvoice, Product, RefundMethod, ReturnRequest, SalesChannel,
};
use monobank_installment::qr::QrCartRequest;
use monobank_installment::{
    Client, Currency, Money, OrderId, Phone, QrId, StoreOrderId, StoreReturnId, blocking,
};

#[tokio::test]
async fn every_write_says_whether_it_may_have_been_done() {
    let bank = Bank::default();
    let client = monobank_core::__client_of!(bank, Client::builder("store", "secret"));
    let blocking = monobank_core::__client_of!(bank, blocking::Client::builder("store", "secret"));
    let price = Money::new(10_000, Currency::UAH);
    let id = OrderId::new("fa4a8249-336e-4e6d-9b85-79bc8be62377");
    let order = CreateOrderRequest::new(
        StoreOrderId::new("ORD-1"),
        Phone::new("+380501234567"),
        price,
        OrderInvoice::new("INV-1", date(2024, 1, 15), SalesChannel::Internet),
        [3],
        [Product::new("a", 1, price)],
    );
    let refund = ReturnRequest::new(
        id.clone(),
        price,
        StoreReturnId::new("RET-1"),
        RefundMethod::Cash,
    );
    let qr = QrId::new("P42U3Z");
    let cart = QrCartRequest::new(
        qr.clone(),
        StoreOrderId::new(id.as_str()),
        [Product::new("a", 1, price)],
        "https://shop.example/cb",
    );
    let mut table = Table::default();
    monobank_core::__every_write_answers!(table, bank, client, blocking;
        create_order(&order) => Never, 201, r#"{"order_id":"o"}"#;
        confirm_order(&id) => Never, 200, r#"{"order_id":"fa4a8249-336e-4e6d-9b85-79bc8be62377","state":"SUCCESS"}"#;
        reject_order(&id) => Never, 200, r#"{"order_id":"fa4a8249-336e-4e6d-9b85-79bc8be62377","state":"FAIL"}"#;
        return_order(&refund) => Never, 200, r#"{"status":"OK"}"#;
        create_qr_cart(&cart) => Never, 201, r#"{"id":"o"}"#;
        cancel_qr_cart(&qr) => Never, 200;
    );
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    table.finish(
        &src,
        &[],
        &[
            "order_state",
            "order_data",
            "order_info",
            "check_paid",
            "daily_report",
            "validate_client",
            "validate_client_v1",
            "guarantee_letter",
            "guarantee_letter_v1",
            "guarantee_letter_pdf",
        ],
    );

    // The bank refuses, but sends the id of what it made.
    let made = |field| {
        let body = format!(r#"{{"errCode":"X","errText":"no","{field}":"made-1"}}"#);
        [Reply::new(201, body)]
    };
    for (_, result, _) in monobank_core::__with_both!(bank, &made("order_id"), client, blocking;
        create_order(&order))
    {
        names_what_was_made(&result, "order_id");
    }
    for (_, result, _) in monobank_core::__with_both!(bank, &made("id"), client, blocking;
        create_qr_cart(&cart))
    {
        names_what_was_made(&result, "id");
    }
}
