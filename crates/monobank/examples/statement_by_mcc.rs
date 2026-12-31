//! One calendar month's spending by category, the month counted in Kyiv time. The example
//! of the documentation page `guides/personal/month-by-mcc`.
//!
//! ```sh
//! MONO_TOKEN=... cargo run -p monobank --example statement_by_mcc            # this month
//! MONO_TOKEN=... cargo run -p monobank --example statement_by_mcc -- 2026-11
//! ```
//!
//! Reads the statement of your first hryvnia account and prints what was spent per
//! merchant category. Money coming in is not counted, and not subtracted either.
//! Descriptions, comments and counterparties are never read: they hold names. A month
//! takes more than one request when it has more than 500 operations, a minute apart.

use std::collections::HashMap;
use std::time::Duration;

use futures_util::TryStreamExt;
use jiff::ToSpan as _;
use jiff::civil::Date;
use jiff::tz::TimeZone;
use monobank::personal::{Client, StatementItem, Timestamp};
use monobank::types::{Category, Mcc, MoneyError};
use monobank::{Currency, IntervalLimiter, Money};

// region: month
/// The first and the last second of the calendar month that starts on `first`, as
/// Kyiv counts it: `statement_stream` includes both.
fn month_bounds(first: Date, zone: &TimeZone) -> Result<(Timestamp, Timestamp), jiff::Error> {
    let start = first.to_zoned_datetime(zone.clone())?;
    let next = first
        .checked_add(1.month())?
        .to_zoned_datetime(zone.clone())?;
    let last = next.timestamp().checked_sub(1.second())?;
    Ok((start.timestamp(), last))
}

/// `2026-11` as the first day of that month.
fn parse_month(text: &str) -> Option<Date> {
    let (year, month) = text.split_once('-')?;
    if year.len() != 4 || month.len() != 2 {
        return None;
    }
    Date::new(year.parse().ok()?, month.parse().ok()?, 1).ok()
}
// endregion

// region: sum
/// Adds one row to the totals if it is money out. `amount` is in the account's
/// currency, which the row does not name, so it comes from the account.
fn add_spending(
    totals: &mut HashMap<Category, Money>,
    row: &StatementItem,
    currency: Currency,
) -> Result<(), MoneyError> {
    if row.amount < 0 {
        let total = totals
            .entry(row.mcc.map_or(Category::Unknown, Mcc::category))
            .or_insert_with(|| Money::new(0, currency));
        *total = total.checked_add(row.amount_in(currency))?;
    }
    Ok(())
}

/// The totals as positive sums, the largest first; equal ones by the category's name.
fn largest_first(totals: HashMap<Category, Money>) -> Result<Vec<(Category, Money)>, MoneyError> {
    let mut report = Vec::with_capacity(totals.len());
    for (category, total) in totals {
        report.push((category, total.abs()?));
    }
    report.sort_by_key(|(category, total)| (-i128::from(total.minor()), category.to_string()));
    Ok(report)
}
// endregion

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    // region: period
    let kyiv = TimeZone::get("Europe/Kyiv")?;
    let first = match std::env::args().nth(1) {
        Some(text) => parse_month(&text).ok_or("write the month as 2026-11")?,
        None => Timestamp::now()
            .to_zoned_datetime(kyiv.clone())
            .date()
            .first_of_month(),
    };
    let (from, to) = month_bounds(first, &kyiv)?;
    // endregion

    // region: stream
    let client = Client::builder(std::env::var("MONO_TOKEN")?)
        .rate_limiter(IntervalLimiter::per_key(Duration::from_secs(60)))
        .build()?;
    let info = client.client_info().await?;
    let account = info
        .accounts_by_currency(Currency::UAH)
        .next()
        .ok_or("no hryvnia account")?;

    let rows = client.statement_stream(&account.id, from, Some(to));
    let mut rows = std::pin::pin!(rows);
    let mut totals = HashMap::new();
    // An error ends the program: a total with rows missing would look like a real one.
    while let Some(row) = rows.try_next().await? {
        add_spending(&mut totals, &row, Currency::UAH)?;
    }
    // endregion

    // region: report
    for (category, total) in largest_first(totals)? {
        println!("{category}: {total}");
    }
    // endregion
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kyiv() -> TimeZone {
        TimeZone::get("Europe/Kyiv").unwrap()
    }

    fn bounds(month: &str) -> (String, String) {
        let (from, to) = month_bounds(parse_month(month).unwrap(), &kyiv()).unwrap();
        (from.to_string(), to.to_string())
    }

    /// Kyiv is UTC+2 in winter and UTC+3 from the last Sunday of March to the last
    /// Sunday of October.
    #[test]
    fn a_month_is_counted_in_kyiv_time() {
        assert_eq!(
            bounds("2026-03"),
            ("2026-02-28T22:00:00Z".into(), "2026-03-31T20:59:59Z".into())
        );
        assert_eq!(
            bounds("2026-10"),
            ("2026-09-30T21:00:00Z".into(), "2026-10-31T21:59:59Z".into())
        );
        assert_eq!(
            bounds("2026-12"),
            ("2026-11-30T22:00:00Z".into(), "2026-12-31T21:59:59Z".into())
        );
    }

    #[test]
    fn only_a_year_and_a_month_are_read() {
        assert_eq!(parse_month("2026-11"), Date::new(2026, 11, 1).ok());
        for bad in [
            "",
            "2026",
            "2026-13",
            "2026-00",
            "26-11",
            "2026-1",
            "2026-11-01",
        ] {
            assert_eq!(parse_month(bad), None, "{bad}");
        }
    }

    /// A synthetic statement row.
    fn row(mcc: u16, amount: i64) -> StatementItem {
        serde_json::from_value(serde_json::json!({
            "id": "row", "time": 1_780_000_000, "description": "x", "mcc": mcc,
            "originalMcc": mcc, "hold": false, "amount": amount, "operationAmount": amount,
            "currencyCode": 980, "commissionRate": 0, "cashbackAmount": 0, "balance": 0
        }))
        .unwrap()
    }

    #[test]
    fn spending_is_summed_by_category_and_income_is_left_out() {
        let mut totals = HashMap::new();
        // 5411 groceries, 5812 restaurants, 4829 money transfer.
        for (mcc, amount) in [(5411, -100), (5812, -500), (5411, -250), (4829, 900)] {
            add_spending(&mut totals, &row(mcc, amount), Currency::UAH).unwrap();
        }
        assert_eq!(
            largest_first(totals).unwrap(),
            [
                (Category::Restaurants, Money::new(500, Currency::UAH)),
                (Category::Groceries, Money::new(350, Currency::UAH)),
            ]
        );
    }
}
