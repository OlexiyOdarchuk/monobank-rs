//! Calls to the real bank, run by hand: `cargo test -p monobank-acquiring --test live --
//! --ignored`. `MONO_ACQUIRING_TOKEN` is the merchant's token (a test token from
//! <https://api.monobank.ua/> makes invoices that take no money); without it the tests
//! fail rather than pass without calling the bank.

use monobank_acquiring::invoice::{InvoiceRequest, InvoiceStatus};
use monobank_acquiring::{Client, Currency, Money};

const NO_TOKEN: &str = "set MONO_ACQUIRING_TOKEN to the merchant's (or a test) token";

fn client() -> Result<Client, std::env::VarError> {
    std::env::var("MONO_ACQUIRING_TOKEN").map(Client::new)
}

#[tokio::test]
#[ignore = "calls the real bank; reads MONO_ACQUIRING_TOKEN"]
async fn live_merchant_details_and_pubkey() {
    let client = client().expect(NO_TOKEN);
    let me = client.merchant_details().await.unwrap();
    assert!(!me.merchant_id.as_str().is_empty());
    let key = client.pubkey().await.unwrap();
    assert!(!key.key.is_empty());
}

#[tokio::test]
#[ignore = "calls the real bank; reads MONO_ACQUIRING_TOKEN"]
async fn live_invoice_create_status_remove() {
    let client = client().expect(NO_TOKEN);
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
    let client = client().expect(NO_TOKEN);
    let since = jiff::Timestamp::now() - jiff::SignedDuration::from_hours(24);
    client
        .statement(&monobank_acquiring::merchant::StatementQuery::since(since))
        .await
        .unwrap();
    client.qr_list().await.unwrap();
}
