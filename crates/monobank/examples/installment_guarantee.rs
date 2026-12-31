//! The papers after a sale: an order's guarantee letter and the store's daily report.
//! The example of the documentation page `guides/installment/guarantee`.
//!
//! ```sh
//! cargo run -p monobank --features installment --example installment_guarantee -- \
//!     letter <order id>
//! cargo run -p monobank --features installment --example installment_guarantee -- \
//!     report 2026-12-01
//! ```
//!
//! With `MONO_INSTALLMENT_STORE_ID` and `MONO_INSTALLMENT_SECRET` it reads from your real
//! store, without them from the sandbox's public test store. Both calls only read. The
//! letter holds the buyer's name, tax number and passport: it is written to new files
//! (as received, and the PDF alone), and nothing from it is printed.

use std::io::Write as _;

use monobank::installment::guarantee::{GuaranteeLetterRequest, extract_pdf};
use monobank::installment::report::ReportOrder;
use monobank::installment::{Client, Currency, Environment, Money, OrderId};
use monobank::types::MoneyError;

// region: totals
/// What a day's report adds up to. A missing amount adds nothing, so the
/// rows that lack one are counted.
#[derive(Debug, PartialEq)]
struct Totals {
    rows: usize,
    incomplete: usize,
    transferred: Money,
    commission: Money,
}

fn totals(rows: &[ReportOrder]) -> Result<Totals, MoneyError> {
    let zero = Money::new(0, Currency::UAH);
    let mut transferred = zero;
    let mut commission = zero;
    let mut incomplete = 0;
    for row in rows {
        if row.transferred_sum.is_none() || row.commission.is_none() {
            incomplete += 1;
        }
        transferred = transferred.checked_add(row.transferred_sum.unwrap_or(zero))?;
        commission = commission.checked_add(row.commission.unwrap_or(zero))?;
    }
    Ok(Totals {
        rows: rows.len(),
        incomplete,
        transferred,
        commission,
    })
}
// endregion

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let client = match std::env::var("MONO_INSTALLMENT_STORE_ID") {
        Ok(store_id) => Client::new(store_id, std::env::var("MONO_INSTALLMENT_SECRET")?),
        Err(_) => Client::builder("test_store_with_confirm", "secret_98765432--123-123")
            .environment(Environment::Sandbox)
            .build()?,
    };
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.as_slice() {
        [what, order] if what == "letter" => letter(&client, OrderId::new(order.as_str())).await,
        [what, date] if what == "report" => report(&client, date.parse()?).await,
        _ => Err("usage: letter <order id> | report <yyyy-mm-dd>".into()),
    }
}

async fn letter(client: &Client, order: OrderId) -> Result<(), Box<dyn std::error::Error>> {
    // region: pdf
    let request = GuaranteeLetterRequest::new(order);
    let letter = client.guarantee_letter_pdf(&request).await?;
    // Never over an existing file; the letter is personal data, so keep it private.
    // The original may be a signed envelope: keep it, it holds the signature.
    std::fs::File::create_new("guarantee-letter.original")?.write_all(&letter)?;
    // The PDF alone, out of either form (the signature is not verified).
    let pdf = extract_pdf(&letter)?;
    std::fs::File::create_new("guarantee.pdf")?.write_all(&pdf)?;
    println!("guarantee.pdf: {} bytes", pdf.len());
    // endregion

    // region: data
    // The same letter as data, to make your own document, with the bank's signature.
    let letter = client.guarantee_letter(&request).await?;
    // What the signature covers. Checking it needs a DSTU 4145 library, which this SDK
    // does not have. The string holds personal data: never log it.
    let signed = letter.signed_string();
    println!(
        "signed: {}, over {} bytes",
        letter.expansion.sign.is_some(),
        signed.len()
    );
    // endregion
    Ok(())
}

async fn report(
    client: &Client,
    date: monobank::installment::Date,
) -> Result<(), Box<dyn std::error::Error>> {
    // region: report
    let rows = client.daily_report(date).await?;
    for row in &rows {
        match row.transferred_sum {
            Some(sum) => println!("{}: {sum}", row.order_id),
            None => println!("{}: no amount", row.order_id),
        }
    }
    let totals = totals(&rows)?;
    println!(
        "{} operations ({} without an amount), transferred {}, commission {}",
        totals.rows, totals.incomplete, totals.transferred, totals.commission
    );
    // endregion
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rows(json: serde_json::Value) -> Vec<ReportOrder> {
        serde_json::from_value(json).unwrap()
    }

    #[test]
    fn a_day_is_added_up_to_the_kopiyka() {
        let day = rows(serde_json::json!([
            {"order_id": "a", "transferred_sum": 2437.49, "commission": 62.50},
            {"order_id": "b", "transferred_sum": 0.10, "commission": 0.20},
            {"order_id": "c", "total_sum": 5}
        ]));
        assert_eq!(
            totals(&day),
            Ok(Totals {
                rows: 3,
                incomplete: 1,
                transferred: Money::new(243_759, Currency::UAH),
                commission: Money::new(6270, Currency::UAH),
            })
        );
    }

    #[test]
    fn an_empty_day_is_zero() {
        assert_eq!(
            totals(&[]),
            Ok(Totals {
                rows: 0,
                incomplete: 0,
                transferred: Money::new(0, Currency::UAH),
                commission: Money::new(0, Currency::UAH),
            })
        );
    }
}
