//! The code of the "installments in Laravel for Rust" guide on the documentation
//! site: a handler that makes an order with the callback address of the package's route,
//! and a queued listener that asks the bank for the order's state and confirms it.
//!
//! ```sh
//! cargo build -p monobank-laravel --example installment_app --features installment
//! cargo test -p monobank-laravel --example installment_app --features installment
//! ```
//!
//! CI compiles it and runs its tests. It is not run as an app: that needs a `.env` with
//! the store's id and secret and a public `APP_URL` the bank can reach.

#![allow(
    missing_docs,
    clippy::missing_errors_doc,
    reason = "an example, not an API: the macros of #[listener] make items of their own"
)]

use std::process::ExitCode;

use laravel::Application;
use laravel::container::Inject;
use laravel::event::{Event, listener};
use monobank::installment::order::{CreateOrderRequest, OrderInvoice, Product, SalesChannel};
use monobank::installment::{Currency, Money, Phone, StoreOrderId};
use monobank_laravel::{InstallmentCallback, webhook};

// region: app
fn main() -> ExitCode {
    Application::configure()
        .with_providers(|providers| {
            providers.add(monobank_laravel::MonobankServiceProvider);
        })
        .with_routing(|routing, _| {
            // The callback route, outside the `web` group.
            routing.routes(monobank_laravel::webhooks);
            routing.web(|route| {
                route.post("/installments", order);
            });
        })
        .run()
}
// endregion

// region: request
/// The order of a TV in 3, 6 or 10 parts. `today` is the invoice's date as the bank counts
/// days, in Kyiv; `callback` the whole address of the callback route.
pub fn order_request(
    store_order: &StoreOrderId,
    phone: Phone,
    today: monobank::installment::Date,
    callback: String,
) -> CreateOrderRequest {
    let price = Money::new(249_999, Currency::UAH);
    CreateOrderRequest::new(
        store_order.clone(),
        phone,
        price,
        OrderInvoice::new(store_order.as_str(), today, SalesChannel::Internet),
        [3, 6, 10],
        [Product::new("TV set", 1, price)],
    )
    .result_callback(callback)
}
// endregion

// region: order
/// Makes the order; the buyer gets a push in the monobank app and accepts the terms there.
pub async fn order(mono: Inject<monobank::installment::Client>) -> laravel::Result<String> {
    // Your own id of the order, unique per store, and the buyer's phone from the form; fixed
    // ones here.
    let store_order = StoreOrderId::new("shop-order-1001");
    let phone = Phone::new("+380501234564");
    let kyiv = jiff::tz::TimeZone::get("Europe/Kyiv")
        .map_err(|error| laravel::Error::msg(error.to_string()))?;
    let today = jiff::Timestamp::now().to_zoned_datetime(kyiv).date();
    let callback = laravel::url::to(webhook::INSTALLMENT_PATH);
    let created = mono
        .create_order(&order_request(&store_order, phone, today, callback))
        .await?;
    // Store `created.order_id` with your order: the callback and `order_state` name it.
    Ok(format!("order {} created", created.order_id))
}
// endregion

// region: listener
/// The callback is signed over its body only, so a captured one can be posted again: take
/// it as a hint, and act on what the bank answers.
#[listener(queued)]
pub async fn installment(event: Event<InstallmentCallback>) -> laravel::Result<()> {
    let mono = laravel::resolve::<monobank::installment::Client>().await?;
    // Two workers can take the same callback. What the bank answers a second confirm is not
    // documented, so hold a lock per order (`laravel::cache::lock`) around the check and
    // the confirm when more than one worker runs.
    let mut state = mono.order_state(&event.state.order_id).await?;
    if state.is_waiting_for_store_confirm() {
        // The buyer accepted. The bank's docs have the goods handed over now and the order
        // confirmed after; here it is confirmed first.
        state = mono.confirm_order(&event.state.order_id).await?;
    }
    // Also true when an earlier confirmation went through and its answer was lost.
    if state.is_paid() {
        // Mark the order ready to ship, once: the callback can come again.
    }
    Ok(())
}
// endregion

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_order_carries_the_callback_the_parts_the_sum_and_the_date() {
        let request = order_request(
            &StoreOrderId::new("shop-order-1001"),
            Phone::new("+380501234564"),
            jiff::civil::date(2026, 12, 24),
            "https://shop.example/webhooks/monobank/installment".to_owned(),
        );
        let body = serde_json::to_value(&request).unwrap();
        assert_eq!(
            body["result_callback"],
            "https://shop.example/webhooks/monobank/installment"
        );
        assert_eq!(body["store_order_id"], "shop-order-1001");
        // The spec's fields: parts in `available_programs[0]`, the sum in hryvnias.
        assert_eq!(
            body["available_programs"][0]["available_parts_count"],
            serde_json::json!([3, 6, 10])
        );
        assert_eq!(body["total_sum"].to_string(), "2499.99");
        assert_eq!(body["invoice"]["date"], "2026-12-24");
    }
}
