//! A hold: the money is blocked on the buyer's card when the order is placed and taken
//! only when it ships, in full, in part, or not at all. The example of the
//! documentation page `guides/acquiring/holds`.
//!
//! ```sh
//! export MONO_ACQUIRING_TEST_TOKEN=...   # a test token from https://api.monobank.ua/
//! cargo run -p monobank --features acquiring --example acquiring_hold
//! cargo run -p monobank --features acquiring --example acquiring_hold -- lamp-1
//! cargo run -p monobank --features acquiring --example acquiring_hold -- lamp-1 stool-1 delivery
//! ```
//!
//! It makes a hold invoice for an order of three lines, prints the payment page and
//! waits until it is paid (a test card from the testing guide). The arguments are the
//! codes of the lines that could not be shipped: without any it captures the whole
//! amount, with some it captures the rest, and with all three it releases the hold. The
//! client is built with `Mode::Test` and the program reads no other token, so it takes
//! no money.

use std::error::Error;
use std::time::Duration;

use monobank::acquiring::invoice::{
    CancelRequest, CancelStatus, FinalizeRequest, FinalizeStatus, InvoiceRequest, InvoiceStatus,
};
use monobank::acquiring::order::{BasketItem, MerchantPaymInfo};
use monobank::acquiring::poll::{PollOptions, PollOutcome, PollTimeout};
use monobank::acquiring::{Client, Decimal, Mode, PaymentType};
use monobank::{Currency, Money};

const TOKEN_VAR: &str = "MONO_ACQUIRING_TEST_TOKEN";

/// A line of the order: your code and its total in kopiykas.
struct Line {
    code: &'static str,
    name: &'static str,
    total: i64,
}

const ORDER: [Line; 3] = [
    Line {
        code: "stool-1",
        name: "Stool",
        total: 45000,
    },
    Line {
        code: "lamp-1",
        name: "Lamp",
        total: 82000,
    },
    Line {
        code: "delivery",
        name: "Delivery",
        total: 80_00,
    },
];

// region: settle
/// What to do with a hold once you know what ships.
#[derive(Debug, PartialEq, Eq)]
enum Settle {
    /// Take this many kopiykas (`finalize_invoice`); the rest is released.
    Capture(i64),
    /// Take nothing: release the whole hold (`cancel_invoice` before the capture).
    Release,
}

/// `held` is what the bank blocked; `missing` are the codes of the lines that do not
/// ship. An unknown code is an error, so that a typo never captures too much.
fn settle(held: i64, order: &[Line], missing: &[&str]) -> Result<Settle, String> {
    let mut left = Vec::with_capacity(missing.len());
    for code in missing {
        if !order.iter().any(|line| line.code == *code) {
            return Err(format!("the order has no line {code}"));
        }
        if left.contains(code) {
            return Err(format!("the line {code} is named twice"));
        }
        left.push(*code);
    }
    let shipped: i64 = order
        .iter()
        .filter(|line| !left.contains(&line.code))
        .map(|line| line.total)
        .sum();
    if shipped > held {
        return Err(format!("{shipped} to capture, but only {held} is held"));
    }
    // The bank refuses a capture of 0: nothing to take means releasing the hold.
    Ok(if shipped == 0 {
        Settle::Release
    } else {
        Settle::Capture(shipped)
    })
}
// endregion

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    let missing: Vec<String> = std::env::args().skip(1).collect();
    let missing: Vec<&str> = missing.iter().map(String::as_str).collect();
    // A typo in a line code stops the program before the buyer pays, not after.
    settle(ORDER.iter().map(|line| line.total).sum(), &ORDER, &missing)?;
    let token = std::env::var(TOKEN_VAR)
        .map_err(|_| format!("set {TOKEN_VAR} to a test token from api.monobank.ua"))?;
    let client = Client::builder(token).mode(Mode::Test).build()?;

    // region: create
    // For the demo only: a process id repeats. In a shop this is new for every attempt.
    let mut order = MerchantPaymInfo::new().reference(format!("hold-{}", std::process::id()));
    for line in &ORDER {
        order = order.basket_item(BasketItem::new(
            line.name,
            Decimal::from(1),
            line.total,
            line.code,
        ));
    }
    let total = ORDER.iter().map(|line| line.total).sum();
    let created = client
        .create_invoice(
            // A hold is in hryvnias only.
            &InvoiceRequest::new(Money::new(total, Currency::UAH))
                .payment_type(PaymentType::Hold)
                .merchant_paym_info(order),
        )
        .await?;
    println!("pay at {}", created.page_url);
    // endregion

    // region: wait
    // `hold` ends the wait: that is the status a paid hold invoice stays in.
    let options = PollOptions::new(Duration::from_secs(10 * 60)).stop_on_hold();
    let invoice = match client.poll_invoice(&created.invoice_id, options).await? {
        PollOutcome::Done(invoice) if invoice.status == InvoiceStatus::Hold => invoice,
        PollOutcome::Done(invoice) => {
            return Err(format!("the invoice ended as {}", invoice.status).into());
        }
        // Removed only if last seen unpaid: in `processing` a payment is under way.
        PollOutcome::TimedOut(PollTimeout {
            last: Some(last), ..
        }) if last.status == InvoiceStatus::Created => {
            client.remove_invoice(&created.invoice_id).await?;
            return Err("not paid in 10 minutes: the invoice is removed".into());
        }
        _ => return Err("not finished in 10 minutes: look at the invoice again later".into()),
    };
    // endregion

    // region: capture
    match settle(invoice.amount, &ORDER, &missing)? {
        Settle::Capture(amount) => {
            let request = FinalizeRequest::new(invoice.invoice_id.clone(), amount);
            let answer = client.finalize_invoice(&request).await?;
            if answer.status != FinalizeStatus::Success {
                return Err(format!("the capture is not known: {}", answer.status).into());
            }
            println!("capturing {}", Money::new(amount, Currency::UAH));
        }
        Settle::Release => {
            // Before the capture, a cancel releases the blocked money (a reversal).
            let request = CancelRequest::full(invoice.invoice_id.clone());
            let answer = client.cancel_invoice(&request).await?;
            // A refusal is an answer too, not an error.
            if answer.status == CancelStatus::Failure {
                return Err("the bank refused to release the hold".into());
            }
            println!("releasing the hold: {}", answer.status);
        }
    }
    // endregion

    // region: after
    // The answers only say the request was accepted: the status says when it is done. For a
    // while it may still be `hold`: do not send the capture again on it.
    let options = PollOptions::new(Duration::from_secs(2 * 60));
    match client.poll_invoice(&invoice.invoice_id, options).await? {
        PollOutcome::Done(done) => println!("{}: {}", done.invoice_id, done.status),
        _ => println!("not settled yet: read the status later, and do not capture again"),
    }
    // endregion
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const HELD: i64 = 135000;

    #[test]
    fn everything_ships_so_everything_is_captured() {
        assert_eq!(settle(HELD, &ORDER, &[]), Ok(Settle::Capture(HELD)));
    }

    #[test]
    fn a_missing_line_is_left_on_the_card() {
        assert_eq!(
            settle(HELD, &ORDER, &["lamp-1"]),
            Ok(Settle::Capture(53000))
        );
        assert_eq!(
            settle(HELD, &ORDER, &["lamp-1", "delivery"]),
            Ok(Settle::Capture(45000))
        );
    }

    #[test]
    fn nothing_ships_so_the_hold_is_released_not_captured_at_zero() {
        // The bank refuses a capture of 0, and so does the SDK before sending.
        assert_eq!(
            settle(HELD, &ORDER, &["stool-1", "lamp-1", "delivery"]),
            Ok(Settle::Release)
        );
    }

    #[test]
    fn an_unknown_code_or_a_line_named_twice_is_refused() {
        assert!(
            settle(HELD, &ORDER, &["lamp-2"])
                .unwrap_err()
                .contains("lamp-2")
        );
        assert!(settle(HELD, &ORDER, &["lamp-1", "lamp-1"]).is_err());
    }

    #[test]
    fn never_more_than_was_held() {
        // The bank held less than the order (the invoice was made for less).
        assert!(settle(100000, &ORDER, &[]).is_err());
    }
}
