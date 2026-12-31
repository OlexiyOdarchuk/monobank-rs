//! Spending by category for the last 30 days, from a statement.
//!
//! ```sh
//! MONO_TOKEN=... cargo run -p monobank --example statements
//! ```
//!
//! Reads the statement of your first hryvnia account and prints the total per merchant
//! category. Descriptions, comments and counterparties of the transactions are never
//! read, let alone printed: they hold names.

use std::collections::HashMap;
use std::time::Duration;

use futures_util::TryStreamExt;
use monobank::personal::{Client, Timestamp};
use monobank::types::{Category, Mcc};
use monobank::{Currency, Error, IntervalLimiter, Money};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    // region: client
    // The spec allows one statement call per minute (per token, says monobank's
    // support). With this limiter the client's statements, whatever the account, wait
    // their turn instead of failing with HTTP 429, and `client_info` has its own minute.
    // The statement stream also waits a minute between its own calls.
    let client = Client::builder(std::env::var("MONO_TOKEN")?)
        .rate_limiter(IntervalLimiter::per_key(Duration::from_secs(60)))
        .build()?;
    // endregion

    // region: account
    let info = client.client_info().await?;
    let account = info
        .accounts_by_currency(Currency::UAH)
        .next()
        .ok_or("no hryvnia account")?;
    // endregion

    // region: stream
    // Any period works: the stream cuts it into windows of at most 31 days, newest
    // first, and asks again when a window holds more than the 500 rows one answer has.
    let from = Timestamp::now() - Duration::from_secs(30 * 24 * 3600);
    let rows = client.statement_stream(&account.id, from, None);
    let mut rows = std::pin::pin!(rows);

    let mut spent: HashMap<_, Money> = HashMap::new();
    let mut complete = true;
    loop {
        match rows.try_next().await {
            Ok(Some(row)) => {
                // Negative is money out. `amount` is in the account's currency, which
                // the row does not name: a hryvnia one here.
                if row.amount < 0 {
                    let total = spent
                        .entry(row.mcc.map_or(Category::Unknown, Mcc::category))
                        .or_insert_with(|| Money::new(0, Currency::UAH));
                    *total = total.checked_add(row.amount_in(Currency::UAH))?;
                }
            }
            Ok(None) => break,
            // One row cannot be read; the others still come.
            Err(Error::Row(row)) => {
                println!("a row is missing: {row}");
                complete = false;
            }
            // 500 or more rows in one second: the bank has no way to page past them, so
            // some rows of that second may be missing. Everything before was fine.
            Err(Error::PageOverflow(overflow)) => {
                println!("some rows at {} may be missing", overflow.at());
                complete = false;
                break;
            }
            Err(error) => return Err(error.into()),
        }
    }
    // endregion

    // region: report
    if !complete {
        println!("The sums below are not of every transaction.");
    }
    let mut report: Vec<_> = spent.into_iter().collect();
    // The most negative total (the most spent) first.
    report.sort_by_key(|(_, total)| total.minor());
    for (category, total) in report {
        println!("{category}: {}", total.abs()?);
    }
    // endregion
    Ok(())
}
