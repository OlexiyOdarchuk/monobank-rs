//! Open Banking (PSD2, mutual TLS): a credit transfer from a customer's account, which
//! they confirm in the bank. Create it, send the customer to confirm, follow its state,
//! or cancel it.
//!
//! ```sh
//! export MONO_OPENBANKING_CERT_FILE=qwac.pem MONO_OPENBANKING_KEY_FILE=qwac.key
//! export MONO_OPENBANKING_PSU_IP=203.0.113.7          # the customer's own IPv4 address
//! export MONO_OPENBANKING_IBAN=UA973220010000026204373247216   # the stage's test account
//! export MONO_OPENBANKING_CREDITOR_IBAN=UA...  MONO_OPENBANKING_CREDITOR_NAME=...
//! export MONO_OPENBANKING_CREDITOR_EDRPOU=...         # the payee company's 8 digits
//! cargo run -p monobank --example openbanking_payment --features openbanking -- create
//! cargo run -p monobank --example openbanking_payment --features openbanking -- wait <payment id>
//! cargo run -p monobank --example openbanking_payment --features openbanking -- cancel <payment id>
//! ```
//!
//! It pays 1 UAH. The stage is used unless `MONO_OPENBANKING_ENVIRONMENT=production`;
//! there a payment moves real money once the customer confirms, so `create` also needs
//! `MONO_ALLOW_PAYMENT=yes-send-real-money`.

use std::time::Duration;

use monobank::openbanking::consent::AccountReference;
use monobank::openbanking::payment::{
    CreatePaymentRequest, Creditor, CreditorIdType, Payee, PaymentProduct,
};
use monobank::openbanking::{Client, Currency, Environment, Iban, Money, PaymentId, Psu};

fn var(name: &str) -> Result<String, Box<dyn std::error::Error>> {
    std::env::var(name).map_err(|_| format!("set {name}").into())
}

/// Only this kind of payment: a credit transfer in hryvnias.
const PRODUCT: PaymentProduct = PaymentProduct::CreditTransfers;

// region: create
async fn create(client: &Client) -> Result<(), Box<dyn std::error::Error>> {
    let request = CreatePaymentRequest::new(
        // The customer's own IP address, as the spec requires for a request they started.
        Psu::new(var("MONO_OPENBANKING_PSU_IP")?.parse()?),
        // From: the customer's account.
        AccountReference::new(Iban::new(var("MONO_OPENBANKING_IBAN")?)),
        // To: the payee's account, name and EDRPOU code.
        Payee::new(
            AccountReference::new(Iban::new(var("MONO_OPENBANKING_CREDITOR_IBAN")?)),
            Creditor::new(
                var("MONO_OPENBANKING_CREDITOR_NAME")?,
                CreditorIdType::Usrc,
                var("MONO_OPENBANKING_CREDITOR_EDRPOU")?,
            ),
        ),
        Money::new(100, Currency::UAH),
    )
    .remittance_information("Order 1042")
    // Where the bank sends the customer back after they confirm.
    .redirect_uri("https://tpp.example/payment/done");
    // Sent once: the API has no idempotency key, so a repeat would be a second payment.
    // After a transport error, the payment may exist: do not send it again blindly.
    let created = client.create_payment(PRODUCT, &request).await?;
    println!(
        "The payment {} is {}.",
        created.payment_id, created.transaction_status
    );
    // endregion

    // region: confirm
    // No money moves until the customer confirms.
    let authorisation = client
        .start_payment_authorisation(PRODUCT, &created.payment_id, None)
        .await?;
    match &authorisation.links.sca_redirect {
        // People and sole proprietors confirm by redirect.
        Some(link) => println!("Send the customer to {}", link.href),
        // Legal entities confirm in their own app: there is no link.
        None => println!("The customer confirms in their app."),
    }
    println!(
        "Then run: wait {} (authorisation {})",
        created.payment_id, authorisation.authorisation_id
    );
    Ok(())
}
// endregion

// region: wait
/// Asks until the payment's state is final, for 30 minutes at most: then `wait` can be
/// run again.
async fn wait(client: &Client, payment: &PaymentId) -> Result<(), Box<dyn std::error::Error>> {
    let give_up = tokio::time::Instant::now() + Duration::from_secs(30 * 60);
    let status = loop {
        let status = client.payment_status(PRODUCT, payment).await?;
        if status.is_final() {
            break status;
        }
        if tokio::time::Instant::now() >= give_up {
            return Err(format!("the payment is still {status} after 30 minutes").into());
        }
        tokio::time::sleep(Duration::from_secs(10)).await;
    };
    if status.is_debited() {
        // ACSC: debited from the payer (for a payee at another bank possibly the last
        // state reported); ACCC: credited to the payee.
        println!("Paid ({status}).");
    } else {
        println!("Not paid: {status}.");
    }
    // The whole payment, as the bank has it.
    let details = client.payment(PRODUCT, payment).await?;
    if let Some(amount) = &details.instructed_amount {
        println!("{} {}", amount.amount, amount.currency);
    }
    Ok(())
}
// endregion

// region: cancel
async fn cancel(client: &Client, payment: &PaymentId) -> Result<(), Box<dyn std::error::Error>> {
    // Only while the bank still can; after any error, read the state.
    let cancelled = client.cancel_payment(PRODUCT, payment).await;
    let status = client.payment_status(PRODUCT, payment).await?;
    println!("The payment is {status}.");
    cancelled.map_err(Into::into)
}
// endregion

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let environment = match std::env::var("MONO_OPENBANKING_ENVIRONMENT").as_deref() {
        Ok("production") => Environment::Production,
        _ => Environment::Stage,
    };
    let client = Client::builder(environment)
        .identity(
            std::fs::read_to_string(var("MONO_OPENBANKING_CERT_FILE")?)?,
            std::fs::read_to_string(var("MONO_OPENBANKING_KEY_FILE")?)?,
        )
        .build()?;
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    match args.as_slice() {
        ["create"] => {
            let allowed =
                std::env::var("MONO_ALLOW_PAYMENT").as_deref() == Ok("yes-send-real-money");
            if environment == Environment::Production && !allowed {
                return Err(
                    "a production payment needs MONO_ALLOW_PAYMENT=yes-send-real-money".into(),
                );
            }
            create(&client).await
        }
        ["wait", id] => wait(&client, &PaymentId::new(*id)).await,
        ["cancel", id] => cancel(&client, &PaymentId::new(*id)).await,
        _ => Err("unknown command; see the top of this file".into()),
    }
}
