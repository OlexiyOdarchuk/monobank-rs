//! corp-api for companies (business): the company's accounts and balances, then the
//! last 30 days of the first account's statement. Read-only: it creates no payment.
//!
//! ```sh
//! MONO_BUSINESS_TOKEN=... cargo run -p monobank --example business_statement --features business
//! ```
//!
//! Dates come from `jiff`, the time crate of the SDK's API: add it next to `monobank`.

use futures_util::TryStreamExt as _;
use jiff::{Timestamp, ToSpan as _};
use monobank::business::Client;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    // region: accounts
    let client = Client::new(std::env::var("MONO_BUSINESS_TOKEN")?);
    let accounts = client.accounts().await?;
    for account in &accounts {
        // The balance is the bank's exact decimal, never a float.
        println!(
            "{:?} {} {}",
            account.iban, account.balance, account.currency
        );
    }
    // endregion

    // region: statement
    let Some(account) = accounts.first() else {
        return Ok(());
    };
    // Any period: the stream asks in pages of 500 operations and never skips one.
    let from = Timestamp::now() - 720.hours();
    let rows = client.statement_stream(&account.iban, from, None);
    let mut rows = std::pin::pin!(rows);
    while let Some(row) = rows.try_next().await? {
        // `amount()` is `None` when the bank sends an amount `Money` cannot hold exactly.
        println!("{} {:?}", row.time, row.amount());
    }
    // endregion
    Ok(())
}
