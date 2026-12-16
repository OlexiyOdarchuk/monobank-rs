//! Calls to the real bank, run by hand: `cargo test -p monobank-acquiring --test live --
//! --ignored`. `MONO_ACQUIRING_TOKEN` is the merchant's token (a test token from
//! <https://api.monobank.ua/> makes invoices that take no money); a test passes without
//! calling the bank when it is not set.

use monobank_acquiring::invoice::{InvoiceRequest, InvoiceStatus};
use monobank_acquiring::{Client, Currency, Money};

fn client() -> Option<Client> {
    match std::env::var("MONO_ACQUIRING_TOKEN") {
        Ok(token) => Some(Client::new(token)),
        Err(_) => {
            eprintln!("MONO_ACQUIRING_TOKEN is not set");
            None
        }
    }
}

#[tokio::test]
#[ignore = "calls the real bank; reads MONO_ACQUIRING_TOKEN"]
async fn live_merchant_details_and_pubkey() {
    let Some(client) = client() else { return };
    let me = client.merchant_details().await.unwrap();
    assert!(!me.merchant_id.as_str().is_empty());
    let key = client.pubkey().await.unwrap();
    assert!(!key.key.is_empty());
}

#[tokio::test]
#[ignore = "calls the real bank; reads MONO_ACQUIRING_TOKEN"]
async fn live_invoice_create_status_remove() {
    let Some(client) = client() else { return };
    let created = client
        .create_invoice(&InvoiceRequest::new(Money::new(100, Currency::UAH)))
        .await
        .unwrap();
    let invoice = client.invoice_status(&created.invoice_id).await.unwrap();
    assert_eq!(invoice.status, InvoiceStatus::Created);
    assert_eq!(invoice.amount(), Money::new(100, Currency::UAH));
    client.remove_invoice(&created.invoice_id).await.unwrap();
}

#[tokio::test]
#[ignore = "calls the real bank; reads MONO_ACQUIRING_TOKEN"]
async fn live_lists() {
    let Some(client) = client() else { return };
    let since = jiff::Timestamp::now() - jiff::SignedDuration::from_hours(24);
    client
        .statement(&monobank_acquiring::merchant::StatementQuery::since(since))
        .await
        .unwrap();
    client.qr_list().await.unwrap();
}
