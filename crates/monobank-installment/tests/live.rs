//! Calls to the bank's sandbox, run by hand: `cargo test -p monobank-installment --test
//! live -- --ignored`. `MONO_INSTALLMENT_STORE_ID` and `MONO_INSTALLMENT_SECRET` are
//! the sandbox store's credentials (the docs publish `test_store_with_confirm` and its
//! secret); a test passes without calling the bank when they are not set. Nothing
//! personal is printed.
//!
//! To run only the read-only checks for #270, filter with `--test live live_read_ -- --ignored`.
//! Set `MONO_INSTALLMENT_ORDER_ID` to an existing sandbox order and
//! `MONO_INSTALLMENT_REPORT_DATE` to a known quiet day (YYYY-MM-DD).
//!
//! The sandbox answers by the phone's last digit: 1 approved, 2 waiting for the
//! buyer, 3 not enough limit, 4 waiting for the store's confirmation.

#![cfg(feature = "tokio")]
#![allow(
    clippy::unwrap_used,
    reason = "helpers outside #[test] functions: clippy.toml allows unwrap only inside them"
)]

use jiff::civil::date;
use monobank_installment::order::{CreateOrderRequest, OrderInvoice, Product, SalesChannel};
use monobank_installment::{Client, Currency, Environment, Money, OrderId, Phone, StoreOrderId};

fn client() -> Option<Client> {
    let (Ok(store), Ok(secret)) = (
        std::env::var("MONO_INSTALLMENT_STORE_ID"),
        std::env::var("MONO_INSTALLMENT_SECRET"),
    ) else {
        eprintln!("MONO_INSTALLMENT_STORE_ID or MONO_INSTALLMENT_SECRET is not set");
        return None;
    };
    Some(
        Client::builder(store, secret)
            .environment(Environment::Sandbox)
            .build()
            .unwrap(),
    )
}

#[tokio::test]
#[ignore = "calls the bank's sandbox; reads MONO_INSTALLMENT_STORE_ID and MONO_INSTALLMENT_SECRET"]
async fn live_validate_client() {
    let Some(client) = client() else { return };
    client
        .validate_client(&Phone::new("+380501234561"))
        .await
        .unwrap();
}

#[tokio::test]
#[ignore = "calls the bank's sandbox; reads MONO_INSTALLMENT_STORE_ID and MONO_INSTALLMENT_SECRET"]
async fn live_order_waiting_for_the_store() {
    let Some(client) = client() else { return };
    let price = Money::new(150_000, Currency::UAH);
    let store_order = format!("live-{}", jiff::Timestamp::now().as_millisecond());
    let request = CreateOrderRequest::new(
        StoreOrderId::new(store_order),
        Phone::new("+380501234564"),
        price,
        OrderInvoice::new("INV-LIVE", date(2024, 1, 15), SalesChannel::Internet),
        [3],
        [Product::new("Товар", 1, price)],
    );
    let created = client.create_order(&request).await.unwrap();
    let state = client.order_state(&created.order_id).await.unwrap();
    assert!(!state.order_id.as_str().is_empty());
    client.reject_order(&created.order_id).await.unwrap();
}

#[tokio::test]
#[ignore = "reads the payment status of an existing sandbox order"]
async fn live_read_paid_status() {
    let Some(client) = client() else { return };
    let Ok(order) = std::env::var("MONO_INSTALLMENT_ORDER_ID") else {
        eprintln!("MONO_INSTALLMENT_ORDER_ID is not set");
        return;
    };
    // Decoding succeeds for either boolean value, but requires fully_paid.
    client.check_paid(&OrderId::new(order)).await.unwrap();
}

#[tokio::test]
#[ignore = "reads the sandbox report for a day with no operations"]
async fn live_read_empty_daily_report() {
    let Some(client) = client() else { return };
    let Ok(day) = std::env::var("MONO_INSTALLMENT_REPORT_DATE") else {
        eprintln!("MONO_INSTALLMENT_REPORT_DATE is not set");
        return;
    };
    let orders = client.daily_report(day.parse().unwrap()).await.unwrap();
    assert!(orders.is_empty(), "expected a day without operations");
}
