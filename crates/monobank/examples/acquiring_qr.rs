//! A QR cash desk: a printed code at the till. The shop puts the amount of a purchase
//! on the desk, the buyer scans the code and pays, and an amount nobody paid is taken
//! off again. The example of the documentation page `guides/acquiring/qr-desk`.
//!
//! ```sh
//! export MONO_ACQUIRING_TEST_TOKEN=...   # a test token from https://api.monobank.ua/
//! cargo run -p monobank --features acquiring --example acquiring_qr -- list
//! cargo run -p monobank --features acquiring --example acquiring_qr -- charge OBJE 4200
//! cargo run -p monobank --features acquiring --example acquiring_qr -- reset OBJE
//! ```
//!
//! `list` prints the desks of the merchant (they are registered in the web cabinet).
//! `charge` takes a desk by its short id (`shortQrId`, printed on the stand) or its
//! `qrId`, puts the amount in kopiykas on it, waits up to 3 minutes for the payment and
//! takes the amount off if nobody paid. `reset` takes the amount off by hand. The
//! client is built with `Mode::Test` and the program reads no other token, so it takes
//! no money.

use std::error::Error;
use std::time::Duration;

use monobank::acquiring::invoice::{InvoiceRequest, InvoiceStatus};
use monobank::acquiring::poll::{PollOptions, PollOutcome};
use monobank::acquiring::qr::{QrAmountType, QrCashDesk};
use monobank::acquiring::{Client, Mode, error_code};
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

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let token = std::env::var(TOKEN_VAR)
        .map_err(|_| format!("set {TOKEN_VAR} to a test token from api.monobank.ua"))?;
    let client = Client::builder(token).mode(Mode::Test).build()?;
    match args.as_slice() {
        [command] if command == "list" => list(&client).await,
        [command, desk, amount] if command == "charge" => {
            charge(&client, desk, amount.parse()?).await
        }
        [command, desk] if command == "reset" => {
            let desks = client.qr_list().await?;
            client
                .qr_reset_amount(&pick_desk(&desks, desk)?.qr_id)
                .await?;
            println!("the amount is off the desk");
            Ok(())
        }
        _ => Err("usage: acquiring_qr list | charge <desk> <kopiykas> | reset <desk>".into()),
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

async fn charge(client: &Client, wanted: &str, amount: i64) -> Result<(), Box<dyn Error>> {
    // region: charge
    let desks = client.qr_list().await?;
    let desk = pick_desk(&desks, wanted)?;
    // An invoice with `qrId` puts its amount on the desk; the buyer scans the code.
    let created = client
        .create_invoice(
            &InvoiceRequest::new(Money::new(amount, Currency::UAH)).qr_id(desk.qr_id.clone()),
        )
        .await?;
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
    match client.poll_invoice(&created.invoice_id, options).await? {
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
            if details.invoice_id.as_ref() != Some(&created.invoice_id) {
                println!("not paid in 3 minutes; the desk holds another invoice now");
                return Ok(());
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
