//! No call takes the bank's refusal sent with a success status for an answer, whatever
//! stands beside its `errCode`: every pure call, which both clients run, is given one.

#![cfg(feature = "tokio")]
#![allow(deprecated, reason = "the deprecated calls are tested too")]

use jiff::civil::date;
use monobank_installment::guarantee::GuaranteeLetterRequest;
use monobank_installment::order::{
    CreateOrderRequest, OrderInvoice, Product, RefundMethod, ReturnRequest, SalesChannel,
};
use monobank_installment::qr::QrCartRequest;
use monobank_installment::{
    Currency, Money, OrderId, Phone, QrId, Result, StoreOrderId, StoreReturnId,
};

/// The calls; the one that gives rows fails here with its first row that can't be read.
mod calls {
    use monobank_core::Call;
    use monobank_installment::report::ReportOrder;

    pub(super) use monobank_installment::calls::*;

    pub(super) fn daily_report_rows(
        day: jiff::civil::Date,
    ) -> super::Result<Call<Vec<ReportOrder>>> {
        let call = monobank_installment::calls::daily_report_rows(day)?;
        Ok(call.and_then(|rows| rows.into_iter().collect()))
    }
}

#[test]
fn every_call_tells_a_refusal_from_an_answer() {
    let price = Money::new(10_000, Currency::UAH);
    let day = date(2024, 1, 15);
    let phone = Phone::new("+380501234567");
    let id = OrderId::new("fa4a8249-336e-4e6d-9b85-79bc8be62377");
    let order = CreateOrderRequest::new(
        StoreOrderId::new("ORD-1"),
        phone.clone(),
        price,
        OrderInvoice::new("INV-1", day, SalesChannel::Internet),
        [3],
        [Product::new("a", 1, price)],
    );
    let refund = ReturnRequest::new(
        id.clone(),
        price,
        StoreReturnId::new("RET-1"),
        RefundMethod::Cash,
    );
    let cart = QrCartRequest::new(
        QrId::new("P42U3Z"),
        StoreOrderId::new(id.as_str()),
        [Product::new("a", 1, price)],
        "https://shop.example/cb",
    );
    let letter = GuaranteeLetterRequest::new(id.clone());
    monobank_core::__every_call_refuses!(calls;
        create_order(&order),
        order_state(&id) => r#"{"order_id":"fa4a8249-336e-4e6d-9b85-79bc8be62377"}"#,
        confirm_order(&id) => r#"{"order_id":"fa4a8249-336e-4e6d-9b85-79bc8be62377"}"#,
        reject_order(&id) => r#"{"order_id":"fa4a8249-336e-4e6d-9b85-79bc8be62377"}"#,
        return_order(&refund) => r#"{"status":"OK"}"#,
        order_data(&id),
        order_info(&id),
        check_paid(&id),
        create_qr_cart(&cart),
        cancel_qr_cart(&QrId::new("P42U3Z")),
        daily_report(day),
        daily_report_rows(day),
        validate_client(&phone),
        validate_client_v1(&phone),
        guarantee_letter(&letter),
        guarantee_letter_v1(&letter),
        guarantee_letter_pdf(&letter),
    );
}
