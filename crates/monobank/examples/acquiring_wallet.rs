//! Saved cards: save a buyer's card without charging it, list the cards of a wallet,
//! charge one, delete them. The example of the documentation page
//! `guides/acquiring/saved-cards`.
//!
//! ```sh
//! export MONO_ACQUIRING_TEST_TOKEN=...   # a test token from https://api.monobank.ua/
//! cargo run -p monobank --features acquiring --example acquiring_wallet -- save buyer-1042
//! cargo run -p monobank --features acquiring --example acquiring_wallet -- list buyer-1042
//! cargo run -p monobank --features acquiring --example acquiring_wallet -- charge buyer-1042 order-1043 4200
//! cargo run -p monobank --features acquiring --example acquiring_wallet -- find order-1043
//! cargo run -p monobank --features acquiring --example acquiring_wallet -- delete buyer-1042
//! ```
//!
//! `save` makes a card verification invoice (amount 0) that saves the card into the
//! wallet you name, prints its page and waits until the buyer has entered the card; then
//! it prints the wallet id to keep, which the bank may change. The other commands take
//! that wallet id; `charge` also takes your order number, one per order, which goes to
//! the bank as the payment's `reference`. `find` looks an order up in the statement by
//! it, for a charge whose answer was lost. Saving cards is off until monobank's support
//! turns it on for a merchant. The client is built with `Mode::Test` and the program
//! reads no other token, so `charge` takes no money.

use std::error::Error;
use std::time::Duration;

use jiff::SignedDuration;
use monobank::acquiring::invoice::{
    InvoiceRequest, InvoiceStatus, PaymentResult, PaymentStatus, WalletData, WalletStatus,
};
use monobank::acquiring::merchant::{StatementItem, StatementQuery};
use monobank::acquiring::order::MerchantPaymInfo;
use monobank::acquiring::poll::{PollOptions, PollOutcome};
use monobank::acquiring::wallet::{WalletPaymentRequest, WalletPaymentSource};
use monobank::acquiring::{
    Client, InitiationKind, Mode, PaymentType, SaveCardData, Timestamp, WalletId,
};
use monobank::{Currency, Money};

const TOKEN_VAR: &str = "MONO_ACQUIRING_TEST_TOKEN";

// region: keep
/// Where saving the card stands, from the invoice's `walletData`.
#[derive(Debug, PartialEq, Eq)]
enum Saving {
    /// Saved: store this wallet id for the buyer. It is the bank's, which is not always
    /// the one you asked for (a card already saved keeps its first wallet).
    Keep(WalletId),
    /// Not done yet (`new`, or a status this SDK does not know): wait for the webhook
    /// or read the invoice again.
    NotYet,
    /// Not saved.
    Failed,
}

fn saving(data: &WalletData) -> Saving {
    match data.status {
        WalletStatus::Created => Saving::Keep(data.wallet_id.clone()),
        WalletStatus::Failed => Saving::Failed,
        _ => Saving::NotYet,
    }
}
// endregion

// region: found
/// What the statement says about an order whose charge got no readable answer.
#[derive(Debug, PartialEq, Eq)]
enum Found {
    /// The money was taken and no refund is listed.
    Paid,
    /// Taken, and some of it went back: read `cancel_list` before you ship.
    PartlyRefunded,
    /// Taken, and all of it went back: nothing to ship.
    Refunded,
    /// The money is blocked on the card (a hold): capture or release it.
    Held,
    /// Still in progress, or a status this SDK does not know: look again later.
    Wait,
    /// Every attempt listed failed: none of them took money.
    Failed,
    /// No row, which proves nothing: one may still come. Look again later.
    NotListed,
}

/// What one row means. Only `success` proves that the money was taken: the statement
/// also lists failed attempts. That it is still yours only `cancel_list` can say.
fn row_means(row: &StatementItem) -> Found {
    let mut back = 0_i64;
    let mut same_currency = true;
    for refund in &row.cancel_list {
        back = back.saturating_add(refund.amount);
        same_currency &= refund.ccy == row.ccy;
    }
    match row.status {
        InvoiceStatus::Success if row.cancel_list.is_empty() => Found::Paid,
        InvoiceStatus::Success if same_currency && back >= row.amount => Found::Refunded,
        InvoiceStatus::Success => Found::PartlyRefunded,
        InvoiceStatus::Hold => Found::Held,
        InvoiceStatus::Failure => Found::Failed,
        _ => Found::Wait,
    }
}

/// All the rows with your `reference` together: paid if any of them is.
fn find_order(statement: &[StatementItem], reference: &str) -> Found {
    let rows: Vec<Found> = statement
        .iter()
        .filter(|item| item.reference.as_deref() == Some(reference))
        .map(row_means)
        .collect();
    // The first of these that any row says; one failed attempt does not undo a paid one.
    let order = [
        Found::Paid,
        Found::PartlyRefunded,
        Found::Held,
        Found::Wait,
        Found::Refunded,
        Found::Failed,
    ];
    order
        .into_iter()
        .find(|means| rows.contains(means))
        .unwrap_or(Found::NotListed)
}
// endregion

// region: charged
/// What a charge's answer means for the order.
#[derive(Debug, PartialEq, Eq)]
enum Charge {
    /// The money is taken.
    Paid,
    /// The bank wants 3-D Secure: the buyer must open this address.
    Confirm(String),
    /// Refused, with the bank's reason if it gave one.
    Refused(String),
    /// Not settled yet: the webhook or the invoice's status will say.
    Pending,
}

fn charge_result(result: &PaymentResult) -> Charge {
    match (&result.status, &result.tds_url) {
        // A settled payment needs no confirmation, whatever else the answer has.
        (PaymentStatus::Success, _) => Charge::Paid,
        (PaymentStatus::Failure, _) => {
            Charge::Refused(result.failure_reason.clone().unwrap_or_default())
        }
        (_, Some(url)) => Charge::Confirm(url.clone()),
        _ => Charge::Pending,
    }
}
// endregion

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let token = std::env::var(TOKEN_VAR)
        .map_err(|_| format!("set {TOKEN_VAR} to a test token from api.monobank.ua"))?;
    let client = Client::builder(token).mode(Mode::Test).build()?;
    if args.iter().any(|arg| arg.trim().is_empty()) {
        return Err("a blank wallet id or order number".into());
    }
    match args.as_slice() {
        [command, wallet] if command == "save" => {
            save(&client, WalletId::new(wallet.as_str())).await
        }
        [command, wallet] if command == "list" => {
            list(&client, &WalletId::new(wallet.as_str())).await
        }
        [command, wallet, order, amount] if command == "charge" => {
            charge(
                &client,
                &WalletId::new(wallet.as_str()),
                order,
                amount.parse()?,
            )
            .await
        }
        [command, order] if command == "find" => find(&client, order).await,
        [command, wallet] if command == "delete" => {
            delete(&client, &WalletId::new(wallet.as_str())).await
        }
        _ => Err("usage: acquiring_wallet save|list|delete <wallet> \
                  | charge <wallet> <order number> <kopiykas> | find <order number>"
            .into()),
    }
}

async fn save(client: &Client, wallet: WalletId) -> Result<(), Box<dyn Error>> {
    // region: save
    // A verification checks the card and saves it without taking money: amount 0.
    let created = client
        .create_invoice(
            &InvoiceRequest::new(Money::new(0, Currency::UAH))
                .payment_type(PaymentType::Verification)
                .save_card(SaveCardData::new(wallet)),
        )
        .await?;
    println!("enter the card at {}", created.page_url);
    // endregion

    // region: saved
    let options = PollOptions::new(Duration::from_secs(10 * 60));
    let invoice = match client.poll_invoice(&created.invoice_id, options).await? {
        PollOutcome::Done(invoice) => invoice,
        // Removed only if last seen unpaid: in `processing` the card is being checked.
        PollOutcome::TimedOut(Some(last)) if last.status == InvoiceStatus::Created => {
            client.remove_invoice(&created.invoice_id).await?;
            return Err("no card entered in 10 minutes: the invoice is removed".into());
        }
        _ => return Err("not finished in 10 minutes: look at the invoice again later".into()),
    };
    match invoice.wallet_data.as_ref().map(saving) {
        Some(Saving::Keep(wallet)) => println!("card saved; keep the wallet id {wallet}"),
        Some(Saving::NotYet) | None => {
            println!("whether the card is saved is not known yet: wait for the webhook");
        }
        Some(Saving::Failed) => {
            println!("the card was not saved (invoice {})", invoice.status);
        }
    }
    // endregion
    Ok(())
}

async fn list(client: &Client, wallet: &WalletId) -> Result<(), Box<dyn Error>> {
    // region: list
    let cards = client.wallet(wallet).await?;
    // The token is a secret and the card mask personal data (`Debug` hides both):
    // store the token, show the mask to its owner only, log neither.
    for (number, card) in cards.iter().enumerate() {
        let country = card.country.as_deref().unwrap_or("unknown");
        println!("card {}: issued in country {country}", number + 1);
    }
    // endregion
    Ok(())
}

async fn charge(
    client: &Client,
    wallet: &WalletId,
    reference: &str,
    amount: i64,
) -> Result<(), Box<dyn Error>> {
    // region: charge
    let cards = client.wallet(wallet).await?;
    let card = cards.first().ok_or("the wallet has no cards")?;
    // `reference` is your order number, saved with the order before sending: after a
    // lost answer there is no invoice id, only this.
    let request = WalletPaymentRequest::new(
        WalletPaymentSource::Card(card.card_token.clone()),
        Money::new(amount, Currency::UAH),
        // The shop charges without the buyer at hand, as for a regular payment.
        InitiationKind::Merchant,
    )
    .merchant_paym_info(MerchantPaymInfo::new().reference(reference))
    // Your webhook receiver (its path has a secret segment): after a lost answer the
    // webhook still says how the payment ended.
    .webhook_url("https://shop.example/webhooks/monobank/acquiring/your-secret-segment");
    println!("charging order {reference}");
    // Sent once, never repeated by the program: a repeat could charge twice. After an
    // error that leaves the outcome open (`Error::Transport`, `Error::Decode`,
    // `Error::ResponseTooLarge`, a 5xx `Error::Api`), wait for the webhook and look for
    // `reference` in the statement (`find_order`): only a `success` row proves that
    // the money was taken (its `cancel_list`, whether it went back), and a missing row
    // proves nothing.
    let result = client.wallet_payment(&request).await?;
    match charge_result(&result) {
        Charge::Confirm(url) => {
            println!("invoice {}: send the buyer to {url}", result.invoice_id);
        }
        other => println!("invoice {}: {other:?}", result.invoice_id),
    }
    // endregion
    Ok(())
}

async fn find(client: &Client, reference: &str) -> Result<(), Box<dyn Error>> {
    // region: find
    // The last three days: enough for a charge whose answer was just lost.
    let since = Timestamp::now() - SignedDuration::from_hours(3 * 24);
    let statement = client.statement(&StatementQuery::since(since)).await?;
    println!("order {reference}: {:?}", find_order(&statement, reference));
    // endregion
    Ok(())
}

async fn delete(client: &Client, wallet: &WalletId) -> Result<(), Box<dyn Error>> {
    // region: delete
    for card in client.wallet(wallet).await? {
        // Sent once: after an error that leaves the outcome open, list the wallet to see if
        // the card is gone.
        client.delete_card(&card.card_token).await?;
    }
    println!("the wallet is empty");
    // endregion
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wallet_data(wallet: &str, status: &str) -> WalletData {
        serde_json::from_value(serde_json::json!({
            "cardToken": "67XZtXdR4NpKU3", "walletId": wallet, "status": status,
        }))
        .unwrap()
    }

    fn result(status: &str, tds_url: Option<&str>, reason: Option<&str>) -> PaymentResult {
        serde_json::from_value(serde_json::json!({
            "invoiceId": "2210012MPLYwJjVUzchj", "status": status, "amount": 4200,
            "ccy": 980, "tdsUrl": tds_url, "failureReason": reason,
            "createdDate": "2026-12-24T10:00:00Z", "modifiedDate": "2026-12-24T10:00:00Z",
        }))
        .unwrap()
    }

    #[test]
    fn the_wallet_to_keep_is_the_banks_once_the_card_is_saved() {
        assert_eq!(
            saving(&wallet_data("buyer-1042", "created")),
            Saving::Keep(WalletId::new("buyer-1042"))
        );
        // Still saving: neither kept nor failed.
        assert_eq!(saving(&wallet_data("buyer-1042", "new")), Saving::NotYet);
        assert_eq!(saving(&wallet_data("buyer-1042", "failed")), Saving::Failed);
        // A status this SDK does not know is not taken for a failure.
        assert_eq!(saving(&wallet_data("buyer-1042", "later")), Saving::NotYet);
    }

    fn row(reference: Option<&str>, status: &str) -> StatementItem {
        serde_json::from_value(serde_json::json!({
            "invoiceId": "2210012MPLYwJjVUzchj", "status": status, "amount": 4200,
            "ccy": 980, "date": "2026-12-24T10:00:00Z", "reference": reference,
        }))
        .unwrap()
    }

    #[test]
    fn only_a_success_row_proves_the_payment() {
        // The four statuses of the bank's `MerchantStatementItem`, and a new one.
        for (status, means) in [
            ("success", Found::Paid),
            ("hold", Found::Held),
            ("processing", Found::Wait),
            ("failure", Found::Failed),
            ("a-status-from-the-future", Found::Wait),
        ] {
            assert_eq!(row_means(&row(None, status)), means, "{status}");
            assert_eq!(
                find_order(&[row(Some("order-1"), status)], "order-1"),
                means
            );
        }
    }

    #[test]
    fn a_missing_row_is_not_a_failure_and_other_orders_do_not_count() {
        assert_eq!(find_order(&[], "order-1"), Found::NotListed);
        let others = [row(Some("order-10"), "success"), row(None, "success")];
        assert_eq!(find_order(&others, "order-1"), Found::NotListed);
    }

    #[test]
    fn of_several_attempts_the_one_that_took_money_decides() {
        let rows = |statuses: &[&str]| -> Vec<StatementItem> {
            statuses.iter().map(|s| row(Some("order-1"), s)).collect()
        };
        for (statuses, means) in [
            (&["failure", "success"][..], Found::Paid),
            (&["success", "failure"][..], Found::Paid),
            (&["hold", "success"][..], Found::Paid),
            (&["processing", "hold"][..], Found::Held),
            (&["failure", "processing"][..], Found::Wait),
            (&["processing", "failure"][..], Found::Wait),
            (&["failure", "failure"][..], Found::Failed),
        ] {
            assert_eq!(
                find_order(&rows(statuses), "order-1"),
                means,
                "{statuses:?}"
            );
        }
    }

    fn refunded(amounts: &[(i64, u16)]) -> StatementItem {
        let list: Vec<_> = amounts
            .iter()
            .map(|(amount, ccy)| {
                serde_json::json!({
                    "amount": amount, "ccy": ccy, "date": "2026-12-25T10:00:00Z",
                    "maskedPan": "444403******1902",
                })
            })
            .collect();
        let mut paid = serde_json::to_value(row(Some("order-1"), "success")).unwrap();
        paid["cancelList"] = list.into();
        serde_json::from_value(paid).unwrap()
    }

    #[test]
    fn a_paid_row_says_how_much_went_back() {
        // The row is 4200 kopiykas.
        for (refunds, means) in [
            (&[][..], Found::Paid),
            (&[(1, 980)][..], Found::PartlyRefunded),
            (&[(4199, 980)][..], Found::PartlyRefunded),
            (&[(4200, 980)][..], Found::Refunded),
            (&[(2000, 980), (2200, 980)][..], Found::Refunded),
            (&[(2000, 980), (2199, 980)][..], Found::PartlyRefunded),
            // Another currency cannot be compared: a person has to look.
            (&[(4200, 840)][..], Found::PartlyRefunded),
        ] {
            assert_eq!(row_means(&refunded(refunds)), means, "{refunds:?}");
        }
    }

    #[test]
    fn a_new_attempt_after_a_full_refund_decides() {
        let back = refunded(&[(4200, 980)]);
        for (other, means) in [
            ("success", Found::Paid),
            ("processing", Found::Wait),
            ("hold", Found::Held),
            ("failure", Found::Refunded),
        ] {
            let rows = [back.clone(), row(Some("order-1"), other)];
            assert_eq!(find_order(&rows, "order-1"), means, "{other}");
        }
    }

    #[test]
    fn a_settled_answer_wins_over_a_3_d_secure_address() {
        let url = Some("https://example.com/tds");
        assert_eq!(charge_result(&result("success", url, None)), Charge::Paid);
        assert_eq!(
            charge_result(&result("failure", url, Some("declined"))),
            Charge::Refused("declined".to_owned())
        );
    }

    #[test]
    fn a_charge_answer_says_paid_confirm_refused_or_pending() {
        assert_eq!(charge_result(&result("success", None, None)), Charge::Paid);
        assert_eq!(
            charge_result(&result("processing", Some("https://example.com/tds"), None)),
            Charge::Confirm("https://example.com/tds".to_owned())
        );
        assert_eq!(
            charge_result(&result("failure", None, Some("Неправильний CVV код"))),
            Charge::Refused("Неправильний CVV код".to_owned())
        );
        assert_eq!(
            charge_result(&result("failure", None, None)),
            Charge::Refused(String::new())
        );
        assert_eq!(
            charge_result(&result("processing", None, None)),
            Charge::Pending
        );
        assert_eq!(
            charge_result(&result("a-status-from-the-future", None, None)),
            Charge::Pending
        );
    }

    #[test]
    fn the_wallet_status_names_are_the_banks() {
        assert_eq!(wallet_data("w", "created").status, WalletStatus::Created);
        assert_eq!(result("success", None, None).status, PaymentStatus::Success);
    }
}
