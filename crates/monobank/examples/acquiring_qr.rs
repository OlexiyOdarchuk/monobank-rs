//! A QR cash desk: a printed code at the till. The shop puts the amount of a purchase
//! on the desk, the buyer scans the code and pays, and an amount nobody paid is taken
//! off again. The example of the documentation page `guides/acquiring/qr-desk`.
//!
//! ```sh
//! export MONO_ACQUIRING_TEST_TOKEN=...   # a test token from https://api.monobank.ua/
//! cargo run -p monobank --features acquiring --example acquiring_qr -- list
//! cargo run -p monobank --features acquiring --example acquiring_qr -- charge OBJE sale-7 4200
//! cargo run -p monobank --features acquiring --example acquiring_qr -- reset OBJE
//! ```
//!
//! `list` prints the desks of the merchant (they are registered in the web cabinet).
//! `charge` takes a desk by its short id (`shortQrId`, printed on the stand) or its
//! `qrId` and your number of the sale, puts the amount in kopiykas on it, waits up to 3
//! minutes for the payment and takes the amount off if nobody paid. `reset` takes the
//! amount off by hand. The client is built with `Mode::Test` and the program reads no
//! other token, so it takes no money.

use std::error::Error;
use std::time::Duration;

use jiff::SignedDuration;
use monobank::acquiring::invoice::{Invoice, InvoiceRequest, InvoiceStatus};
use monobank::acquiring::merchant::{StatementItem, StatementQuery};
use monobank::acquiring::order::MerchantPaymInfo;
use monobank::acquiring::poll::{PollOptions, PollOutcome};
use monobank::acquiring::qr::{QrAmountType, QrCashDesk};
use monobank::acquiring::{Client, InvoiceId, Mode, Timestamp, error_code};
use monobank::{Currency, Money};

const TOKEN_VAR: &str = "MONO_ACQUIRING_TEST_TOKEN";

// region: pick
/// The desk named `wanted`, by its short id or its `qrId`. Only a desk whose amount the
/// merchant sets takes an invoice's amount: on the others the buyer types it, or it is
/// fixed.
fn pick_desk<'a>(desks: &'a [QrCashDesk], wanted: &str) -> Result<&'a QrCashDesk, String> {
    let desk = desks
        .iter()
        .find(|desk| desk.short_qr_id.as_str() == wanted || desk.qr_id.as_str() == wanted)
        .ok_or_else(|| format!("no QR cash desk {wanted}"))?;
    if desk.amount_type != QrAmountType::Merchant {
        return Err(format!(
            "on desk {wanted} the amount is not the merchant's to set ({})",
            desk.amount_type
        ));
    }
    Ok(desk)
}
// endregion

// region: lost
/// What is known about your invoice when its answer was lost.
#[derive(Debug, PartialEq, Eq)]
enum Lost {
    /// Found, in the statement or on the desk: it was made. Go on with this id, and do not charge again.
    Ours(InvoiceId),
    /// The desk holds somebody else's, or one whose `reference` the bank did not give.
    Other,
    /// Neither has it. That proves nothing: it may still appear.
    NotSeen,
}

/// `reference` is the one you gave your invoice; `on_desk` is what the desk holds. The
/// statement comes first: a paid invoice may already be off the desk.
fn find_lost(reference: &str, statement: &[StatementItem], on_desk: Option<&Invoice>) -> Lost {
    let paid = statement
        .iter()
        .find(|row| row.reference.as_deref() == Some(reference));
    if let Some(row) = paid {
        return Lost::Ours(row.invoice_id.clone());
    }
    match on_desk {
        Some(invoice) if invoice.reference.as_deref() == Some(reference) => {
            Lost::Ours(invoice.invoice_id.clone())
        }
        Some(_) => Lost::Other,
        None => Lost::NotSeen,
    }
}

/// Errors after which the invoice may exist although no answer with its id came.
fn outcome_open(error: &monobank::Error) -> bool {
    match error {
        monobank::Error::Transport(_)
        | monobank::Error::Decode(_)
        | monobank::Error::ResponseTooLarge(_) => true,
        monobank::Error::Api(api) => api.status().is_server_error(),
        _ => false,
    }
}

/// The id of the invoice whose answer was lost, if the desk holds it. An amount on a
/// printed code can be paid by anyone who scans it, so it is not left there unknown, and
/// a second invoice is not made before looking.
async fn look_for_lost(
    client: &Client,
    desk: &QrCashDesk,
    reference: &str,
) -> Result<InvoiceId, Box<dyn Error>> {
    let since = Timestamp::now() - SignedDuration::from_hours(24);
    let statement = client.statement(&StatementQuery::since(since)).await?;
    let invoice = match client.qr_details(&desk.qr_id).await?.invoice_id {
        Some(id) => Some(client.invoice_status(&id).await?),
        None => None,
    };
    match find_lost(reference, &statement, invoice.as_ref()) {
        Lost::Ours(id) => Ok(id),
        Lost::Other => Err("the desk holds another invoice: leave it alone".into()),
        Lost::NotSeen => {
            Err("not seen yet: look again later, do not charge once more blindly".into())
        }
    }
}
// endregion

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let token = std::env::var(TOKEN_VAR)
        .map_err(|_| format!("set {TOKEN_VAR} to a test token from api.monobank.ua"))?;
    let client = Client::builder(token).mode(Mode::Test).build()?;
    match args.as_slice() {
        [command] if command == "list" => list(&client).await,
        [command, desk, order, amount] if command == "charge" => {
            if order.trim().is_empty() {
                return Err("the order number is blank".into());
            }
            charge(&client, desk, order, amount.parse()?).await
        }
        [command, desk] if command == "reset" => {
            let desks = client.qr_list().await?;
            client
                .qr_reset_amount(&pick_desk(&desks, desk)?.qr_id)
                .await?;
            println!("the amount is off the desk");
            Ok(())
        }
        _ => Err(
            "usage: acquiring_qr list | charge <desk> <order number> <kopiykas> | reset <desk>"
                .into(),
        ),
    }
}

async fn list(client: &Client) -> Result<(), Box<dyn Error>> {
    // region: list
    for desk in client.qr_list().await? {
        println!(
            "{} ({}): {} {}",
            desk.short_qr_id, desk.qr_id, desk.amount_type, desk.page_url
        );
    }
    // endregion
    Ok(())
}

async fn charge(
    client: &Client,
    wanted: &str,
    reference: &str,
    amount: i64,
) -> Result<(), Box<dyn Error>> {
    // region: charge
    let desks = client.qr_list().await?;
    let desk = pick_desk(&desks, wanted)?;
    // An invoice with `qrId` puts its amount on the desk; the buyer scans the code.
    // `reference` is your number of this sale, by which a lost invoice is known.
    let request = InvoiceRequest::new(Money::new(amount, Currency::UAH))
        .qr_id(desk.qr_id.clone())
        .merchant_paym_info(MerchantPaymInfo::new().reference(reference));
    let invoice_id = match client.create_invoice(&request).await {
        Ok(created) => created.invoice_id,
        Err(error) if outcome_open(&error) => {
            println!("sale {reference}: no readable answer ({error}); looking at the desk");
            look_for_lost(client, desk, reference).await?
        }
        Err(error) => return Err(error.into()),
    };
    // Only a check: a failed read must not skip the wait below, which frees the desk.
    match client
        .qr_details(&desk.qr_id)
        .await
        .map(|details| details.amount())
    {
        Ok(Some(on_desk)) => println!(
            "{on_desk} on desk {}: ask the buyer to scan it",
            desk.short_qr_id
        ),
        Ok(None) => println!("no amount on desk {} yet", desk.short_qr_id),
        Err(error) => println!("could not read desk {}: {error}", desk.short_qr_id),
    }
    // endregion

    // region: wait
    let options = PollOptions::new(Duration::from_secs(3 * 60));
    match client.poll_invoice(&invoice_id, options).await? {
        PollOutcome::Done(invoice) => {
            println!("invoice {}: {}", invoice.invoice_id, invoice.status);
        }
        // Nobody started paying: free the desk for the next purchase, unless another
        // invoice has taken it in the meantime (reset clears whatever is on it).
        PollOutcome::TimedOut(Some(last)) if last.status == InvoiceStatus::Created => {
            let details = client.qr_details(&desk.qr_id).await.inspect_err(|_| {
                println!(
                    "the amount may still be on the desk: run `reset {}`",
                    desk.short_qr_id
                );
            })?;
            match details.invoice_id {
                Some(id) if id == invoice_id => {}
                Some(_) => {
                    println!("not paid in 3 minutes; the desk holds another invoice now");
                    return Ok(());
                }
                None => {
                    println!("not paid in 3 minutes; the desk is already empty");
                    return Ok(());
                }
            }
            match client.qr_reset_amount(&desk.qr_id).await {
                Ok(()) => println!("not paid in 3 minutes: the amount is off the desk"),
                // The buyer scanned it in the meantime.
                Err(monobank::Error::Api(api))
                    if api.code() == Some(error_code::ORDER_IN_PROGRESS) =>
                {
                    println!("a payment is under way: wait for its webhook");
                }
                Err(error) => return Err(error.into()),
            }
        }
        _ => println!("not finished in 3 minutes: look at the invoice again later"),
    }
    // endregion
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn invoice(reference: Option<&str>) -> Invoice {
        serde_json::from_value(serde_json::json!({
            "invoiceId": "p2_9ZgpZVsl3", "status": "created", "amount": 4200, "ccy": 980,
            "reference": reference,
        }))
        .unwrap()
    }

    #[test]
    fn a_lost_invoice_is_known_on_the_desk_by_its_reference() {
        assert_eq!(
            find_lost("sale-7", &[], Some(&invoice(Some("sale-7")))),
            Lost::Ours(InvoiceId::new("p2_9ZgpZVsl3"))
        );
        assert_eq!(
            find_lost("sale-7", &[], Some(&invoice(Some("sale-70")))),
            Lost::Other
        );
        assert_eq!(find_lost("sale-7", &[], Some(&invoice(None))), Lost::Other);
        assert_eq!(find_lost("sale-7", &[], None), Lost::NotSeen);
    }

    #[test]
    fn a_lost_invoice_already_paid_is_found_in_the_statement() {
        let row = |reference: &str| -> StatementItem {
            serde_json::from_value(serde_json::json!({
                "invoiceId": "p2_paid", "status": "success", "amount": 4200, "ccy": 980,
                "date": "2026-12-24T10:00:00Z", "reference": reference,
            }))
            .unwrap()
        };
        let ours = Lost::Ours(InvoiceId::new("p2_paid"));
        // The buyer paid and the desk is empty, or already has the next sale.
        assert_eq!(find_lost("sale-7", &[row("sale-7")], None), ours);
        let next = invoice(Some("sale-8"));
        assert_eq!(find_lost("sale-7", &[row("sale-7")], Some(&next)), ours);
        // Another sale's row says nothing about this one.
        assert_eq!(find_lost("sale-7", &[row("sale-6")], None), Lost::NotSeen);
    }

    fn desk(short: &str, qr: &str, amount_type: &str) -> QrCashDesk {
        serde_json::from_value(serde_json::json!({
            "shortQrId": short, "qrId": qr, "amountType": amount_type,
            "pageUrl": format!("https://pay.mbnk.biz/{qr}"),
        }))
        .unwrap()
    }

    fn desks() -> Vec<QrCashDesk> {
        vec![
            desk("OBJE", "XJ_DiM4rTd5V", "merchant"),
            desk("TIPS", "Kq7_Pw2mZx1A", "client"),
            desk("CAFE", "Lr8_Qx3nAy2B", "fix"),
        ]
    }

    #[test]
    fn a_desk_is_found_by_its_short_id_or_its_qr_id() {
        let desks = desks();
        assert_eq!(
            pick_desk(&desks, "OBJE").unwrap().qr_id.as_str(),
            "XJ_DiM4rTd5V"
        );
        assert_eq!(
            pick_desk(&desks, "XJ_DiM4rTd5V")
                .unwrap()
                .short_qr_id
                .as_str(),
            "OBJE"
        );
    }

    #[test]
    fn an_unknown_desk_is_named_in_the_error() {
        assert!(pick_desk(&desks(), "NOPE").unwrap_err().contains("NOPE"));
        assert!(pick_desk(&[], "OBJE").is_err());
    }

    #[test]
    fn only_a_desk_whose_amount_the_merchant_sets_takes_an_invoice() {
        let desks = desks();
        for short in ["TIPS", "CAFE"] {
            let text = pick_desk(&desks, short).unwrap_err();
            assert!(text.contains(short), "{text}");
        }
        assert_eq!(
            pick_desk(&desks, "OBJE").unwrap().amount_type,
            QrAmountType::Merchant
        );
    }
}
