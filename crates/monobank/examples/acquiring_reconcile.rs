//! Compares the bank's statement of a period with the shop's own records of payments:
//! what only the bank has (a missed webhook, a lost write), what only the shop has, and
//! where amounts, statuses or refunds differ. The example of the documentation page
//! `guides/acquiring/reconcile`.
//!
//! ```sh
//! export MONO_ACQUIRING_TOKEN=...   # the shop's token (it only reads)
//! cargo run -p monobank --features acquiring --example acquiring_reconcile -- orders.csv 1
//! ```
//!
//! The arguments are a CSV export of your payments and the number of days back to
//! compare (default 1). The file has a header line and then one payment a line:
//!
//! ```text
//! invoice_id,amount,currency,status,refunded
//! p2_9ZgpZVsl3,1350.00,UAH,success,
//! p2_Kq7Pw2mZx1,420.00,UAH,reversed,420.00
//! ```
//!
//! `refunded` may be empty: nothing was refunded. `status` is needed: `success` for an order
//! you treat as paid. Export the same period the program asks the
//! bank for, or the edges show up as differences.

use std::collections::HashMap;
use std::error::Error;

use jiff::SignedDuration;
use monobank::acquiring::invoice::InvoiceStatus;
use monobank::acquiring::merchant::StatementQuery;
use monobank::acquiring::reconcile::{LocalPayment, MismatchKind, reconcile};
use monobank::acquiring::{Client, InvoiceId, Timestamp};
use monobank::{Currency, Money};

const TOKEN_VAR: &str = "MONO_ACQUIRING_TOKEN";

// region: parse
/// Your payments from the CSV text, keyed by invoice. An error names the line, and a
/// status the SDK does not know is refused rather than compared.
fn parse_records(text: &str) -> Result<HashMap<InvoiceId, LocalPayment>, String> {
    let mut lines = text.lines().enumerate();
    match lines.next() {
        Some((_, header)) if header.trim() == "invoice_id,amount,currency,status,refunded" => {}
        _ => {
            return Err(
                "the first line must be invoice_id,amount,currency,status,refunded".to_owned(),
            );
        }
    }
    let mut records = HashMap::new();
    for (index, line) in lines {
        if line.trim().is_empty() {
            continue;
        }
        let at = index + 1;
        let fields: Vec<&str> = line.split(',').map(str::trim).collect();
        let [id, amount, currency, status, refunded] = fields.as_slice() else {
            return Err(format!("line {at}: five columns are needed"));
        };
        if id.is_empty() {
            return Err(format!("line {at}: no invoice id"));
        }
        let currency: Currency = currency
            .parse()
            .map_err(|_| format!("line {at}: {currency} is not a currency code"))?;
        let money = |text: &str| {
            Money::parse_major(text, currency)
                .map_err(|error| format!("line {at}: {text}: {error}"))
        };
        let status = InvoiceStatus::from(*status);
        if matches!(status, InvoiceStatus::Unknown(_)) {
            return Err(format!("line {at}: {status:?} is not a status of the bank"));
        }
        let mut payment = LocalPayment::new(money(amount)?, status);
        if !refunded.is_empty() {
            payment = payment.refunded(money(refunded)?);
        }
        if records.insert(InvoiceId::new(*id), payment).is_some() {
            return Err(format!("line {at}: {id} again"));
        }
    }
    Ok(records)
}
// endregion

/// The period to compare, from the number of days the user gives: a whole number from
/// 1 to 366, so that a typo neither asks for nothing nor for decades.
fn days_back(text: &str) -> Result<SignedDuration, String> {
    match text.parse::<i64>() {
        Ok(days @ 1..=366) => Ok(SignedDuration::from_hours(days * 24)),
        _ => Err(format!(
            "the days back are a whole number from 1 to 366, not {text:?}"
        )),
    }
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (file, days) = match args.as_slice() {
        [file] => (file, SignedDuration::from_hours(24)),
        [file, days] => (file, days_back(days)?),
        _ => return Err("usage: acquiring_reconcile <orders.csv> [days]".into()),
    };
    let local = parse_records(&std::fs::read_to_string(file)?)?;
    let token =
        std::env::var(TOKEN_VAR).map_err(|_| format!("set {TOKEN_VAR} to the shop's token"))?;
    let client = Client::new(token);

    // region: statement
    let to = Timestamp::now();
    let from = to - days;
    let statement = client
        .statement(&StatementQuery::since(from).to(to))
        .await?;
    let report = reconcile(&statement, &local);
    // endregion

    // region: report
    if report.is_clean() {
        println!("{} operations, all as in your records", statement.len());
        return Ok(());
    }
    for item in &report.only_remote {
        println!(
            "only at the bank: {} {} {}",
            item.invoice_id,
            item.status,
            item.amount()
        );
    }
    for id in &report.only_local {
        println!("only in your records: {id}");
    }
    for mismatch in &report.mismatches {
        let what = match &mismatch.kind {
            MismatchKind::Amount { local, remote } => format!("amount {local}, bank {remote}"),
            MismatchKind::Status { local, remote } => format!("status {local}, bank {remote}"),
            // The sums agree, but a refund stands only on a row the paid one replaced.
            MismatchKind::Refunded {
                local,
                remote: Some(remote),
            } if local == remote => {
                format!("refunded {local} on another row of the invoice: check it")
            }
            MismatchKind::Refunded {
                local,
                remote: Some(remote),
            } => {
                format!("refunded {local}, bank {remote}")
            }
            MismatchKind::Refunded {
                local,
                remote: None,
            } => {
                format!("refunded {local}, bank: refunds in another currency")
            }
            MismatchKind::Extra { remote } => format!("paid once more: {remote}"),
            other => format!("{other:?}"),
        };
        println!("differs: {} {what}", mismatch.invoice_id);
    }
    // endregion
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_period_is_a_whole_number_of_days_from_one_to_a_year() {
        assert_eq!(days_back("1"), Ok(SignedDuration::from_hours(24)));
        assert_eq!(days_back("31"), Ok(SignedDuration::from_hours(31 * 24)));
        assert_eq!(days_back("366"), Ok(SignedDuration::from_hours(366 * 24)));
        for wrong in ["0", "-1", "367", "1.5", "", "a", "99999999999999999999"] {
            assert!(days_back(wrong).is_err(), "{wrong:?}");
        }
    }

    const HEADER: &str = "invoice_id,amount,currency,status,refunded\n";

    fn statement_item(
        id: &str,
        status: &str,
        amount: i64,
        refunds: &[i64],
    ) -> monobank::acquiring::merchant::StatementItem {
        let refunds: Vec<_> = refunds
            .iter()
            .map(|amount| serde_json::json!({"amount": amount, "ccy": 980, "date": "2026-12-24T10:00:00Z"}))
            .collect();
        serde_json::from_value(serde_json::json!({
            "invoiceId": id, "status": status, "amount": amount, "ccy": 980,
            "date": "2026-12-24T09:00:00Z", "cancelList": refunds,
        }))
        .unwrap()
    }

    #[test]
    fn a_line_gives_amount_status_and_refunds() {
        let text = format!(
            "{HEADER}p2_9ZgpZVsl3,1350.00,UAH,success,\np2_Kq7Pw2mZx1,420.00,UAH,reversed,420.00\n"
        );
        let records = parse_records(&text).unwrap();
        assert_eq!(records.len(), 2);
        assert_eq!(
            records[&InvoiceId::new("p2_9ZgpZVsl3")],
            LocalPayment::new(Money::new(135000, Currency::UAH), InvoiceStatus::Success)
        );
        assert_eq!(
            records[&InvoiceId::new("p2_Kq7Pw2mZx1")],
            LocalPayment::new(Money::new(42000, Currency::UAH), InvoiceStatus::Reversed)
                .refunded(Money::new(42000, Currency::UAH))
        );
    }

    #[test]
    fn an_empty_refund_means_none() {
        let records = parse_records(&format!("{HEADER}p2_a,10.50,UAH,success,\n")).unwrap();
        assert_eq!(
            records[&InvoiceId::new("p2_a")],
            LocalPayment::new(Money::new(10_50, Currency::UAH), InvoiceStatus::Success)
        );
        // Blank lines and a file with only the header are fine.
        assert!(parse_records(&format!("{HEADER}\n")).unwrap().is_empty());
    }

    #[test]
    fn a_bad_line_is_named_and_nothing_is_guessed() {
        for bad in [
            "p2_a,10.50,UAH,success",   // a column missing
            "p2_a,10.50,UAH,,",         // no status
            "p2_a,10.505,UAH,success,", // more decimals than the currency has
            "p2_a,ten,UAH,success,",
            "p2_a,10.50,uah,success,",
            "p2_a,10.50,UAH,paid,",          // not a status of the bank
            ",10.50,UAH,success,",           // no invoice
            "p2_a,10.50,UAH,success,1.00,x", // a column too many
        ] {
            let text = format!("{HEADER}{bad}\n");
            let error = parse_records(&text).unwrap_err();
            assert!(error.contains("line 2"), "{bad}: {error}");
        }
        let twice = format!("{HEADER}p2_a,1.00,UAH,success,\np2_a,1.00,UAH,success,\n");
        assert!(parse_records(&twice).unwrap_err().contains("line 3"));
        assert!(
            parse_records("id,amount\n").is_err(),
            "the header is checked"
        );
    }

    #[test]
    fn the_records_find_what_the_statement_lacks_and_what_differs() {
        let text = format!(
            "{HEADER}p2_paid,100.00,UAH,success,\np2_refund,50.00,UAH,success,\np2_gone,10.00,UAH,success,\n"
        );
        let local = parse_records(&text).unwrap();
        let statement = [
            statement_item("p2_paid", "success", 10000, &[]),
            // Refunded in the web cabinet: your records do not know.
            statement_item("p2_refund", "success", 50_00, &[20_00]),
            statement_item("p2_missed", "success", 7_00, &[]),
        ];
        let report = reconcile(&statement, &local);
        assert_eq!(report.only_local, [InvoiceId::new("p2_gone")]);
        assert_eq!(report.only_remote.len(), 1);
        assert_eq!(
            report.only_remote[0].invoice_id,
            InvoiceId::new("p2_missed")
        );
        assert_eq!(report.mismatches.len(), 1);
        assert_eq!(report.mismatches[0].invoice_id, InvoiceId::new("p2_refund"));
        assert!(matches!(
            report.mismatches[0].kind,
            MismatchKind::Refunded { .. }
        ));
    }
}
