//! Calls to the real bank, run by hand. Without the variables a test fails rather than
//! passing without calling the bank.
//!
//! The tests on a test token (`live_merchant_details_and_pubkey` and
//! `live_invoice_create_status_remove`) read `MONO_ACQUIRING_TEST_TOKEN`, a token from
//! <https://api.monobank.ua/> that makes invoices which take no money, and build the
//! client in `Mode::Test`. They do `merchant_details` and one invoice, and never touch
//! split payments: one call can switch split mode on for the token for good (see `Mode`),
//! and the bank's docs list more than the split calls in their split section, among them
//! `statement`, so nothing else runs on a test token. Its split calls are tried by the
//! `acquiring_split_live` example of the `monobank` crate, on a token you can spare.
//!
//! ```sh
//! MONO_ACQUIRING_TEST_TOKEN=... cargo test -p monobank-acquiring --all-features \
//!     --test live -- --ignored live_merchant_details_and_pubkey live_invoice_create_status_remove
//! ```
//!
//! Two tests read the production token (`MONO_ACQUIRING_TOKEN`, client in
//! `Mode::Production`). `live_statement_and_qr_list` only reads. `live_receipt` needs the
//! production token because the receipt call does not work with a test token: it takes a
//! real payment of 1 UAH and refunds it, so it needs `MONO_ALLOW_REFUND` set to exactly
//! `yes-refund-real-money` on top of the token:
//!
//! ```sh
//! MONO_ACQUIRING_TOKEN=... cargo test -p monobank-acquiring --all-features \
//!     --test live -- --ignored live_statement_and_qr_list
//! MONO_ACQUIRING_TOKEN=... MONO_ALLOW_REFUND=yes-refund-real-money \
//!     cargo test -p monobank-acquiring --all-features \
//!     --test live -- --ignored live_receipt
//! ```

#![cfg(feature = "tokio")]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "helpers outside #[test] functions: clippy.toml allows them only inside them"
)]

use std::io::Write as _;
use std::time::Duration;

use monobank_acquiring::basket::Basket;
use monobank_acquiring::invoice::{CancelRequest, CancelStatus, InvoiceRequest, InvoiceStatus};
use monobank_acquiring::order::{BasketItem, MerchantPaymInfo};
use monobank_acquiring::poll::{PollOptions, PollOutcome};
use monobank_acquiring::{Client, Currency, Decimal, InvoiceId, Mode, Money};

const NO_PRODUCTION_TOKEN: &str = "set MONO_ACQUIRING_TOKEN to the merchant's production token";
const NO_TEST_TOKEN: &str = "set MONO_ACQUIRING_TEST_TOKEN to a test token from api.monobank.ua";

/// What `MONO_ALLOW_REFUND` must be, character for character, for a test that moves real
/// money. The same value as go-monobank-sdk's.
const REFUND_OPT_IN: &str = "yes-refund-real-money";

fn test_client() -> Result<Client, Box<dyn std::error::Error>> {
    let token = std::env::var("MONO_ACQUIRING_TEST_TOKEN")?;
    Ok(Client::builder(token).mode(Mode::Test).build()?)
}

/// A client for the production token. A test client would refuse the receipt call.
fn production_client() -> Client {
    let token = std::env::var("MONO_ACQUIRING_TOKEN").expect(NO_PRODUCTION_TOKEN);
    Client::builder(token)
        .mode(Mode::Production)
        .build()
        .unwrap()
}

/// One line of 1 UAH, with no split receiver. A test token that has ever used split
/// accepts only invoices with a basket.
fn live_basket() -> MerchantPaymInfo {
    Basket::new()
        .item(BasketItem::new(
            "monobank-rs test",
            Decimal::from(1),
            100,
            "sdk-test",
        ))
        .build(Money::new(100, Currency::UAH))
        .expect("a basket of one line of 1 UAH adds up to 1 UAH")
}

#[tokio::test]
#[ignore = "calls the real bank; reads MONO_ACQUIRING_TEST_TOKEN"]
async fn live_merchant_details_and_pubkey() {
    let client = test_client().expect(NO_TEST_TOKEN);
    let me = client.merchant_details().await.unwrap();
    assert!(!me.merchant_id.as_str().is_empty());
    let key = client.pubkey().await.unwrap();
    assert!(!key.key.is_empty());
}

#[tokio::test]
#[ignore = "calls the real bank; reads MONO_ACQUIRING_TEST_TOKEN"]
async fn live_invoice_create_status_remove() {
    let client = test_client().expect(NO_TEST_TOKEN);
    let created = client
        .create_invoice(
            &InvoiceRequest::new(Money::new(100, Currency::UAH))
                .merchant_paym_info(live_basket())
                .validity(Duration::from_secs(600)),
        )
        .await
        .unwrap();
    // Nobody pays it; it is read back and taken away.
    let invoice = client.invoice_status(&created.invoice_id).await;
    let removed = client.remove_invoice(&created.invoice_id).await;
    let invoice = invoice.unwrap();
    assert_eq!(invoice.status, InvoiceStatus::Created);
    assert_eq!(invoice.amount(), Money::new(100, Currency::UAH));
    removed.unwrap();
}

/// Reads only, but on the production token: the docs list `statement` in the split
/// section, and a test token must not be put at risk by it.
#[tokio::test]
#[ignore = "calls the real bank; reads MONO_ACQUIRING_TOKEN"]
async fn live_statement_and_qr_list() {
    let client = production_client();
    let since = jiff::Timestamp::now() - jiff::SignedDuration::from_hours(24);
    client
        .statement(&monobank_acquiring::merchant::StatementQuery::since(since))
        .await
        .unwrap();
    client.qr_list().await.unwrap();
}

/// Says something to the person running the test while it waits. `eprintln!` is held
/// back by the test harness until the test ends; a write to the stderr handle is not.
fn say(line: &str) {
    // A failed write to a terminal is not worth failing the test for.
    let _ = writeln!(std::io::stderr(), "{line}");
}

/// TAKES A REAL PAYMENT of 1 UAH and refunds it: the receipt call does not work with a
/// test token. The test prints a payment page and waits up to 5 minutes for you to pay
/// it, then asks for the receipt and refunds the payment. An invoice nobody paid is
/// removed. Whether the bank keeps its fee on the refund has not been checked.
#[tokio::test]
#[ignore = "TAKES A REAL PAYMENT of 1 UAH and refunds it; reads MONO_ACQUIRING_TOKEN and MONO_ALLOW_REFUND"]
async fn live_receipt() {
    let opt_in = std::env::var("MONO_ALLOW_REFUND").unwrap_or_default();
    assert_eq!(
        opt_in, REFUND_OPT_IN,
        "this test takes a real payment and refunds it; set MONO_ALLOW_REFUND={REFUND_OPT_IN} to run it"
    );
    let client = production_client();

    let wait = Duration::from_secs(5 * 60);
    let created = client
        .create_invoice(
            &InvoiceRequest::new(Money::new(100, Currency::UAH))
                .merchant_paym_info(live_basket())
                .validity(wait),
        )
        .await
        .expect("the invoice must be created");
    let id = created.invoice_id;
    say(&format!(
        "pay 1 UAH within {} minutes, the test refunds it: {}",
        wait.as_secs() / 60,
        created.page_url
    ));

    // Nothing between here and `settle` may panic: the payment must be refunded (or the
    // unpaid invoice removed) whatever happened.
    let read = pay_and_read_receipt(&client, &id, wait).await;
    let settled = settle(&client, &id).await;
    match &settled {
        Ok(done) => say(done),
        Err(problem) => say(problem),
    }
    settled.unwrap();
    read.unwrap();
}

/// Waits for the payment, then asks for the receipt.
async fn pay_and_read_receipt(
    client: &Client,
    id: &InvoiceId,
    wait: Duration,
) -> Result<(), String> {
    let options = PollOptions::new(wait).interval(Duration::from_secs(5));
    match client.poll_invoice(id, options).await {
        Ok(PollOutcome::Done(invoice)) if invoice.status == InvoiceStatus::Success => {}
        Ok(PollOutcome::Done(invoice)) => {
            return Err(format!("the invoice ended as {}, not paid", invoice.status));
        }
        Ok(_) => return Err("the invoice was not paid in time".to_owned()),
        Err(err) => return Err(format!("reading the invoice failed: {err}")),
    }
    let receipt = client
        .receipt(id)
        .await
        .map_err(|err| format!("the receipt call failed: {err}"))?;
    if receipt.file.is_empty() {
        return Err("the receipt came back empty".to_owned());
    }
    Ok(())
}

/// Runs after the test body, passed or failed: a paid invoice is refunded and an unpaid
/// one is removed. Anything else is reported with the invoice id, for you to look at.
async fn settle(client: &Client, id: &InvoiceId) -> Result<String, String> {
    let invoice = client.invoice_status(id).await.map_err(|err| {
        format!("check invoice {id} by hand and refund it if it is paid: status unknown: {err}")
    })?;
    match invoice.status {
        InvoiceStatus::Success => {
            let refund = CancelRequest::full(id.clone()).ext_ref(format!("sdk-receipt-test-{id}"));
            match client.cancel_invoice(&refund).await {
                Err(err) => Err(format!(
                    "check invoice {id} by hand: it is paid and the outcome of the refund is unknown: {err}"
                )),
                Ok(done) if done.status == CancelStatus::Failure => Err(format!(
                    "refund invoice {id} by hand: the bank answered {}",
                    done.status
                )),
                Ok(done) => Ok(format!("refund of invoice {id}: {}", done.status)),
            }
        }
        InvoiceStatus::Created => client
            .remove_invoice(id)
            .await
            .map(|()| format!("invoice {id} was not paid and is removed"))
            .map_err(|err| {
                format!(
                    "check invoice {id} by hand: it was not removed and may still be paid: {err}"
                )
            }),
        // Nothing was taken, or it is already back.
        InvoiceStatus::Failure | InvoiceStatus::Expired | InvoiceStatus::Reversed => Ok(format!(
            "invoice {id} is {}: nothing to refund",
            invoice.status
        )),
        other => Err(format!(
            "check invoice {id} by hand and refund it if it is paid: its status is {other}"
        )),
    }
}
