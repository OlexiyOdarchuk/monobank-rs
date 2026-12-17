//! Split payments against the real bank, with a test token you can spare.
//!
//! ```sh
//! MONO_ACQUIRING_TEST_TOKEN=... cargo run -p monobank --features acquiring \
//!     --example acquiring_split_live
//! ```
//!
//! **This switches split mode on for the token, for good.** Developers report that it
//! cannot be switched off on a test token: after one split invoice, or one call of
//! `split-receiver/list`, every later invoice needs `basketOrder`, and a new test token
//! does not undo it. So a test client refuses these calls unless it says outright that
//! the token can be spared (`allow_split_on_test_token`). Use a token from
//! <https://api.monobank.ua/> that nothing else depends on.
//!
//! The program lists the split receivers of the token, makes one invoice of 1 UAH with
//! a basket line paid out to the first of them, prints the payment page and removes the
//! invoice unpaid. Nothing is charged. Names, tax numbers and IBANs of the receivers
//! are never read, let alone printed.

use std::time::Duration;

use monobank::acquiring::basket::Basket;
use monobank::acquiring::invoice::InvoiceRequest;
use monobank::acquiring::order::BasketItem;
use monobank::acquiring::{Client, Decimal, Mode};
use monobank::{Currency, Money};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    // region: client
    // The declared mode is what makes the SDK refuse the split calls on a test token.
    // The opt-out is the line that says this token may be spent.
    let client = Client::builder(std::env::var("MONO_ACQUIRING_TEST_TOKEN")?)
        .mode(Mode::Test)
        .allow_split_on_test_token()
        .build()?;
    // endregion
    println!("Split mode is switched on for this token for good; stop now if it cannot be spared.");

    // region: receivers
    let receivers = client.split_receivers().await?;
    println!("{} split receiver(s)", receivers.len());
    let Some(receiver) = receivers.first() else {
        println!("The token has no split receivers; nothing to pay out to.");
        return Ok(());
    };
    // endregion

    // region: invoice
    // One line paid out to the receiver. A basket is also what every later invoice of
    // this token needs.
    let amount = Money::new(100, Currency::UAH);
    let order = Basket::new()
        .item(
            BasketItem::new("Test line", Decimal::from(1), 100, "split-live-1")
                .split_receiver(receiver.id.clone()),
        )
        .build(amount)?
        .reference("split-live");
    let invoice = client
        .create_invoice(
            &InvoiceRequest::new(amount)
                .merchant_paym_info(order)
                .validity(Duration::from_secs(600)),
        )
        .await?;
    println!("payment page (do not pay it): {}", invoice.page_url);
    // endregion

    // Nobody pays it: take the invoice away again.
    client.remove_invoice(&invoice.invoice_id).await?;
    println!("invoice removed");
    Ok(())
}
