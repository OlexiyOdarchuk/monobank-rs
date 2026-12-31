//! Waits for an invoice to settle by reading its status: what to do when a webhook did
//! not come, and how to learn that an unpaid invoice expired, which most invoices get no
//! webhook for. The example of the documentation page `guides/acquiring/wait-for-status`.
//!
//! ```sh
//! export MONO_ACQUIRING_TEST_TOKEN=...   # a test token from https://api.monobank.ua/
//! cargo run -p monobank --features acquiring --example acquiring_poll
//! cargo run -p monobank --features acquiring --example acquiring_poll -- p2_9ZgpZVsl3
//! ```
//!
//! Without an argument it makes an invoice of 1 UAH that can be paid for 3 minutes,
//! prints its payment page and waits for it: pay it with a test card (the testing guide)
//! or let it expire, and it removes an unpaid one at the end. With an invoice id it waits
//! for that invoice and changes nothing. The client is built
//! with `Mode::Test` and the program reads no other token, so it takes no money.

use std::error::Error;
use std::time::Duration;

use monobank::acquiring::invoice::{InvoiceRequest, InvoiceStatus};
use monobank::acquiring::poll::{PollOptions, PollOutcome};
use monobank::acquiring::{Client, InvoiceId, Mode};
use monobank::{Currency, Money};

const TOKEN_VAR: &str = "MONO_ACQUIRING_TEST_TOKEN";
/// How long the example's own invoice can be paid.
const VALIDITY: Duration = Duration::from_secs(3 * 60);

// region: next
/// What the shop does with the order once the wait is over.
#[derive(Debug, PartialEq, Eq)]
enum Next {
    /// Paid: hand over the goods, once (a webhook may say the same later).
    Ship,
    /// The money is blocked on the card: capture it or release it (the holds guide).
    CaptureOrRelease,
    /// Not paid in time, or the payment failed: the order can be paid again. The bank does
    /// not say whether a failed invoice still can be paid too, so remove it first.
    Reopen,
    /// The payment went back after it succeeded; `cancel_list` says how much of it.
    Refunded,
    /// Still unpaid when the wait ended: take the invoice away, so that nobody pays an
    /// order the shop gave up on.
    Remove,
    /// Anything else (a payment under way, nothing read, a status this version does not
    /// know): leave the order as it is and look again later.
    LookAgain,
}

fn next_step(outcome: &PollOutcome) -> Next {
    match outcome {
        PollOutcome::Done(invoice) => match &invoice.status {
            InvoiceStatus::Success => Next::Ship,
            InvoiceStatus::Hold => Next::CaptureOrRelease,
            InvoiceStatus::Failure | InvoiceStatus::Expired => Next::Reopen,
            InvoiceStatus::Reversed => Next::Refunded,
            _ => Next::LookAgain,
        },
        // The time ran out: what the last read said decides.
        PollOutcome::TimedOut(seen) => match seen.last.as_ref().map(|invoice| &invoice.status) {
            Some(InvoiceStatus::Created) => Next::Remove,
            Some(InvoiceStatus::Hold) => Next::CaptureOrRelease,
            _ => Next::LookAgain,
        },
        _ => Next::LookAgain,
    }
}
// endregion

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    let token = std::env::var(TOKEN_VAR)
        .map_err(|_| format!("set {TOKEN_VAR} to a test token from api.monobank.ua"))?;
    let client = Client::builder(token).mode(Mode::Test).build()?;

    // Only an invoice this run made is removed: one given by id may be somebody's order.
    let (invoice, made_here) = match std::env::args().nth(1) {
        Some(id) => (InvoiceId::new(id), false),
        None => {
            let created = client
                .create_invoice(
                    &InvoiceRequest::new(Money::new(100, Currency::UAH)).validity(VALIDITY),
                )
                .await?;
            println!("pay at {} or let it expire", created.page_url);
            (created.invoice_id, true)
        }
    };

    // region: poll
    // Longer than the invoice can be paid: an unpaid invoice ends as `expired` here,
    // with no webhook needed.
    let options =
        PollOptions::new(VALIDITY + Duration::from_secs(2 * 60)).interval(Duration::from_secs(5));
    let outcome = client.poll_invoice(&invoice, options).await?;
    // endregion
    if let PollOutcome::TimedOut(seen) = &outcome
        && let Some(error) = &seen.error
    {
        println!("the last read failed: {error}");
    }

    // region: act
    match next_step(&outcome) {
        Next::Remove if made_here => {
            client.remove_invoice(&invoice).await?;
            // Read again: the buyer may have paid just before.
            let now = client.invoice_status(&invoice).await?;
            println!("{invoice}: removed; the bank says: {}", now.status);
        }
        Next::Remove => println!("{invoice}: not paid in time; not made here, so left as it is"),
        next => println!("{invoice}: {next:?}"),
    }
    // endregion
    Ok(())
}

#[cfg(test)]
mod tests {
    use monobank::acquiring::invoice::Invoice;
    use monobank::acquiring::poll::PollTimeout;

    use super::*;

    fn invoice(status: &str) -> Invoice {
        serde_json::from_value(serde_json::json!({
            "invoiceId": "p2_9ZgpZVsl3", "status": status, "amount": 100, "ccy": 980,
        }))
        .unwrap()
    }

    #[test]
    fn a_settled_invoice_says_what_to_do_with_the_order() {
        for (status, next) in [
            ("success", Next::Ship),
            ("hold", Next::CaptureOrRelease),
            ("failure", Next::Reopen),
            ("expired", Next::Reopen),
            ("reversed", Next::Refunded),
            ("a-status-from-the-future", Next::LookAgain),
        ] {
            assert_eq!(
                next_step(&PollOutcome::Done(invoice(status))),
                next,
                "{status}"
            );
        }
    }

    #[test]
    fn when_the_time_runs_out_only_an_unpaid_invoice_is_removed() {
        let timed_out = |status: Option<&str>| {
            let mut seen = PollTimeout::default();
            seen.last = status.map(invoice);
            PollOutcome::TimedOut(seen)
        };
        assert_eq!(next_step(&timed_out(Some("created"))), Next::Remove);
        assert_eq!(next_step(&timed_out(Some("hold"))), Next::CaptureOrRelease);
        // A payment under way, or no read at all: removing could hit a paid invoice.
        assert_eq!(next_step(&timed_out(Some("processing"))), Next::LookAgain);
        assert_eq!(next_step(&timed_out(None)), Next::LookAgain);
    }
}
