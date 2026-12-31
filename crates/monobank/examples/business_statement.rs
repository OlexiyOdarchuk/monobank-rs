//! corp-api for companies (business): the company's accounts and balances, then the
//! last 30 days of the first account's statement, and its first 10 rows in one call.
//! Read-only: it creates no payment.
//!
//! ```sh
//! MONO_BUSINESS_TOKEN=... cargo run -p monobank --example business_statement --features business
//! ```
//!
//! The times the API takes are `jiff`'s, re-exported (`monobank::business::Timestamp`);
//! for spans such as `30.days()`, add `jiff` itself next to `monobank`.

use futures_util::TryStreamExt as _;
use jiff::ToSpan as _;
use monobank::business::statement::StatementQuery;
use monobank::business::{Client, Timestamp};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    // region: accounts
    let client = Client::new(std::env::var("MONO_BUSINESS_TOKEN")?);
    let accounts = client.accounts().await?;
    for account in &accounts {
        // The balance is the bank's exact decimal, never a float.
        match account.currency {
            Some(currency) => println!("{:?} {} {currency}", account.iban, account.balance),
            None => println!("{:?} {} (unknown currency)", account.iban, account.balance),
        }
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
        // `amount()` is `None` when the row's currency code is missing or unreadable.
        println!("{} {:?}", row.time, row.amount());
    }
    // endregion

    // region: page
    // One call with your own filters: at most `limit` rows (1 to 500, the bank's default
    // is 10), and nothing says how many it left out.
    let query = StatementQuery::since(from).limit(10);
    for row in client.statement(&account.iban, &query).await? {
        println!("{} {:?}", row.time, row.amount());
    }
    // endregion
    Ok(())
}
