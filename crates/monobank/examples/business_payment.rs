//! corp-api for companies (business): a payment from the company's account.
//!
//! Without arguments it only reads: the company's accounts, the first hryvnia account
//! that can pay 1 UAH, and that account's balance at the end of each of the last 7 days.
//!
//! `prepare` prepares a real payment of 1 UAH to the receiver in `MONO_RECEIVER_IBAN`,
//! `MONO_RECEIVER_EDRPOU` and `MONO_RECEIVER_NAME`. The bank keeps it as a draft until
//! someone with the right signs it in the business cabinet or the app; only then does
//! money move. It runs only with `MONO_ALLOW_PAYMENT=yes-prepare-a-real-payment`.
//! It prints the reference and the idempotency key before it sends; if the call fails,
//! `prepare <reference> <key>` sends the same payment again with them, so the bank
//! makes no second draft.
//!
//! `find <reference>` reads the state of a payment by your own reference, and its row
//! in the statement once it is there: what to do when the answer to `prepare` was lost.
//!
//! ```sh
//! MONO_BUSINESS_TOKEN=... cargo run -p monobank --example business_payment --features business
//! MONO_BUSINESS_TOKEN=... MONO_ALLOW_PAYMENT=yes-prepare-a-real-payment \
//!     MONO_RECEIVER_IBAN=UA... MONO_RECEIVER_EDRPOU=... MONO_RECEIVER_NAME="..." \
//!     cargo run -p monobank --example business_payment --features business -- prepare
//! # the same payment again, after a failed call: the printed reference and key
//!     cargo run -p monobank --example business_payment --features business -- \
//!     prepare <reference> <key>
//! MONO_BUSINESS_TOKEN=... \
//!     cargo run -p monobank --example business_payment --features business -- find <reference>
//! ```
//!
//! The pieces between `// region: name` and `// endregion` are shown on the
//! documentation site (the business payments guide).

use std::error::Error;
use std::time::Duration;

use jiff::ToSpan as _;
use monobank::business::payments::{PaymentReceiver, PaymentRequest, PaymentState};
use monobank::business::{
    Account, Client, Currency, Error as ApiCallError, ExternalReference, Iban, IdempotencyKey,
    Money, Timestamp,
};

/// The opt-in for `prepare`: it makes a real payment draft that one signature turns
/// into a real payment.
const ALLOW: &str = "yes-prepare-a-real-payment";

/// The purpose of the test payment (`destination`, 6 to 420 characters).
const PURPOSE: &str = "Перевірка платежу через API, без ПДВ";

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    let client = Client::new(std::env::var("MONO_BUSINESS_TOKEN")?);
    let mut args = std::env::args().skip(1);
    match args.next().as_deref() {
        None => balances(&client).await,
        Some("prepare") => {
            // Both or neither: a repeat needs the reference and the key of the first try.
            let again = match (args.next(), args.next()) {
                (Some(reference), Some(key)) => {
                    Some((ExternalReference::new(reference), key.parse()?))
                }
                (None, None) => None,
                _ => return Err("prepare takes no arguments, or `<reference> <key>`".into()),
            };
            prepare(&client, again).await
        }
        Some("find") => {
            let reference = args.next().ok_or("find needs the payment's reference")?;
            find(&client, &ExternalReference::new(reference)).await
        }
        Some(_) => {
            Err("arguments: none, `prepare [<reference> <key>]`, or `find <reference>`".into())
        }
    }
}

// region: sender
/// The first account in the amount's currency whose balance covers the amount. An
/// account whose balance does not read as money of its currency is skipped.
fn pick_sender(accounts: &[Account], amount: Money) -> Option<&Account> {
    accounts.iter().find(|account| {
        account.currency == Some(amount.currency())
            && account
                .balance_money()
                .is_ok_and(|balance| balance.minor() >= amount.minor())
    })
}
// endregion

async fn balances(client: &Client) -> Result<(), Box<dyn Error>> {
    // region: balances
    let amount = Money::new(1_00, Currency::UAH);
    let accounts = client.accounts().await?;
    let Some(sender) = pick_sender(&accounts, amount) else {
        println!("no hryvnia account has {amount}");
        return Ok(());
    };
    // One account by its IBAN: a fresh balance right before paying.
    let account = client.account(&sender.iban).await?;
    let currency = account.currency.ok_or("the account has no currency")?;
    println!("{:?}: {}", account.iban, account.balance_money()?);

    // The balance at the end of each day, both ends included, in Kyiv's calendar.
    let today = Timestamp::now().in_tz("Europe/Kyiv")?.date();
    let week_ago = today.checked_sub(6.days())?;
    for day in client
        .account_balances(&account.iban, week_ago, today)
        .await?
    {
        // `is_final`: every operation of that day is done; today's may still change.
        let balance = day.balance_in(currency)?;
        // `None` only if the bank wrote no readable date.
        let date = day.date.map(|date| date.to_string()).unwrap_or_default();
        println!("{date} {balance} final: {}", day.is_final);
    }
    // endregion
    Ok(())
}

async fn prepare(
    client: &Client,
    again: Option<(ExternalReference, IdempotencyKey)>,
) -> Result<(), Box<dyn Error>> {
    if std::env::var("MONO_ALLOW_PAYMENT").as_deref() != Ok(ALLOW) {
        return Err(format!(
            "`prepare` makes a real payment draft: set MONO_ALLOW_PAYMENT={ALLOW}"
        )
        .into());
    }
    // region: prepare
    let amount = Money::new(1_00, Currency::UAH);
    let accounts = client.accounts().await?;
    let sender = pick_sender(&accounts, amount).ok_or("no hryvnia account has 1 UAH")?;
    let receiver = PaymentReceiver::new(
        Iban::new(std::env::var("MONO_RECEIVER_IBAN")?),
        std::env::var("MONO_RECEIVER_EDRPOU")?,
        std::env::var("MONO_RECEIVER_NAME")?,
    );
    // Your own id of the payment, which finds it again if the answer is lost, and one
    // key per payment: a new key would be a second payment. A repeat brings both back.
    let (reference, key) = match again {
        Some(pair) => pair,
        None => (
            ExternalReference::new(format!("example-{}", Timestamp::now().as_second())),
            IdempotencyKey::new()?,
        ),
    };
    // Keep both before sending (a program stores them with its order): after an
    // error, send again with the same key, or `find` the payment by its reference.
    println!("reference {reference}, idempotency key {key}");
    let payment = PaymentRequest::new(sender.iban.clone(), receiver, PURPOSE, amount)
        .external_reference(reference.clone());
    let prepared = client.prepare_payment(&payment, &key).await?;
    println!("prepared {}", prepared.id);
    // endregion

    // region: state
    // A draft waits for a signature in the business cabinet or the app.
    for _ in 0..10 {
        let status = client.payment_state(&prepared.id).await?;
        match status.state {
            PaymentState::Draft => println!("waiting for a signature"),
            PaymentState::Declined => {
                println!("declined: it will not be carried out");
                return Ok(());
            }
            PaymentState::InStatement => return find(client, &reference).await,
            other => println!("a state this program does not know: {other}"),
        }
        tokio::time::sleep(Duration::from_secs(60)).await;
    }
    println!("still a draft: run `find {reference}` once it is signed");
    // endregion
    Ok(())
}

// region: find
async fn find(client: &Client, reference: &ExternalReference) -> Result<(), Box<dyn Error>> {
    // Did the bank get the payment? This works when the answer to `prepare` was lost.
    let status = client.payment_state_by_reference(reference).await?;
    println!("state {}", status.state);
    if status.state != PaymentState::InStatement {
        return Ok(());
    }
    // Being carried out: its row in the statement says how it ended.
    match client.statement_payment(&reference.clone().into()).await {
        Ok(row) => println!("{} {:?} {:?}", row.time, row.status, row.amount()),
        Err(ApiCallError::Api(api)) if api.status().as_u16() == 404 => {
            println!("not in the statement yet");
        }
        Err(err) => return Err(err.into()),
    }
    Ok(())
}
// endregion

#[cfg(test)]
mod tests {
    use monobank::business::{Account, Currency, Money};

    use super::pick_sender;

    fn accounts() -> Vec<Account> {
        serde_json::from_value(serde_json::json!([
            {"iban": "UA000000000000000000000000001", "currency": 840, "balance": 1000.00},
            {"iban": "UA000000000000000000000000002", "currency": 980, "balance": 5.00},
            {"iban": "UA000000000000000000000000003", "currency": 980, "balance": 100.00},
            {"iban": "UA000000000000000000000000004", "currency": 980, "balance": 500.00}
        ]))
        .unwrap()
    }

    fn iban(account: Option<&Account>) -> Option<&str> {
        account.map(|account| account.iban.as_str())
    }

    #[test]
    fn the_first_account_in_the_currency_with_enough_money_pays() {
        let accounts = accounts();
        let ten = Money::new(10_00, Currency::UAH);
        assert_eq!(
            iban(pick_sender(&accounts, ten)),
            Some("UA000000000000000000000000003")
        );
    }

    #[test]
    fn a_balance_equal_to_the_amount_is_enough() {
        let accounts = accounts();
        let five = Money::new(5_00, Currency::UAH);
        assert_eq!(
            iban(pick_sender(&accounts, five)),
            Some("UA000000000000000000000000002")
        );
    }

    #[test]
    fn no_account_with_enough_money_is_none() {
        let accounts = accounts();
        assert_eq!(
            iban(pick_sender(&accounts, Money::new(50_001, Currency::UAH))),
            None
        );
        assert_eq!(
            iban(pick_sender(&accounts, Money::new(1, Currency::EUR))),
            None
        );
        assert_eq!(iban(pick_sender(&[], Money::new(1, Currency::UAH))), None);
    }

    #[test]
    fn an_account_whose_balance_cannot_be_read_is_skipped() {
        let accounts: Vec<Account> = serde_json::from_value(serde_json::json!([
            {"iban": "UA000000000000000000000000001", "currency": 980, "balance": 1000.005},
            {"iban": "UA000000000000000000000000002", "currency": 980, "balance": 20}
        ]))
        .unwrap();
        assert_eq!(
            iban(pick_sender(&accounts, Money::new(10_00, Currency::UAH))),
            Some("UA000000000000000000000000002")
        );
    }
}
