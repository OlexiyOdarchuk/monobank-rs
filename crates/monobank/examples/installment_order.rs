//! Покупка частинами (installment): an order through its whole flow in the bank's
//! sandbox, which moves no money and needs no credentials. The sandbox answers by the
//! last digit of the phone; `…4` waits for the store's confirmation.
//!
//! ```sh
//! cargo run -p monobank --example installment_order --features installment
//! ```
//!
//! With your store's id and secret it only reads the state of one of your orders (it
//! never creates or confirms a real one):
//!
//! ```sh
//! MONO_INSTALLMENT_STORE_ID=... MONO_INSTALLMENT_SECRET=... MONO_INSTALLMENT_ORDER_ID=... \
//!   cargo run -p monobank --example installment_order --features installment
//! ```

use std::time::Duration;

use monobank::installment::order::{CreateOrderRequest, OrderInvoice, Product, SalesChannel};
use monobank::installment::{Client, Currency, Environment, Money, OrderId, Phone, StoreOrderId};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    // region: production
    if let Ok(store_id) = std::env::var("MONO_INSTALLMENT_STORE_ID") {
        let client = Client::new(store_id, std::env::var("MONO_INSTALLMENT_SECRET")?);
        let order = OrderId::new(std::env::var("MONO_INSTALLMENT_ORDER_ID")?);
        let state = client.order_state(&order).await?;
        println!("{}", state.state);
        return Ok(());
    }
    // endregion

    // region: sandbox
    // The sandbox's public test store.
    let client = Client::builder("test_store_with_confirm", "secret_98765432--123-123")
        .environment(Environment::Sandbox)
        .build()?;
    let price = Money::parse_major("2499.99", Currency::UAH)?;
    // The invoice's date as the bank counts days: in Kyiv.
    let today = jiff::Timestamp::now()
        .to_zoned_datetime(jiff::tz::TimeZone::get("Europe/Kyiv")?)
        .date();
    // Your own id of the order, unique per store.
    let store_order = StoreOrderId::new(format!("example-{}", jiff::Timestamp::now().as_second()));
    let order = CreateOrderRequest::new(
        store_order.clone(),
        Phone::new("+380501234564"),
        price,
        OrderInvoice::new(store_order.as_str(), today, SalesChannel::Internet),
        [3, 6, 10],
        [Product::new("Телевізор", 1, price)],
    );
    let created = client.create_order(&order).await?;
    // endregion

    // region: confirm
    // A callback would wake you up; here the state is asked a few times.
    for _ in 0..10 {
        let state = client.order_state(&created.order_id).await?;
        println!("{}", state.state);
        if state.is_waiting_for_store_confirm() {
            // The bank's docs have the goods handed over now and the order confirmed after;
            // here it is confirmed first. If the answer is lost, read the state again.
            let confirmed = client.confirm_order(&created.order_id).await?;
            println!("confirmed: {}", confirmed.state);
            if confirmed.is_paid() {
                println!("Hand over the goods.");
            }
            return Ok(());
        }
        tokio::time::sleep(Duration::from_secs(2)).await;
    }
    println!("The order is still not waiting for the store; try again later.");
    // endregion
    Ok(())
}
