//! A QR cash desk: a printed code at the till. The shop puts the amount of a purchase
//! on the desk, the buyer scans the code and pays, and an amount nobody paid is taken
//! off again. The example of the documentation page `guides/acquiring/qr-desk`.
//!
//! ```sh
//! export MONO_ACQUIRING_TEST_TOKEN=...   # a test token from https://api.monobank.ua/
//! cargo run -p monobank --features acquiring --example acquiring_qr -- list
//! cargo run -p monobank --features acquiring --example acquiring_qr -- charge OBJE sale-7-1 4200
//! cargo run -p monobank --features acquiring --example acquiring_qr -- reset OBJE
//! ```
//!
//! `list` prints the desks of the merchant (they are registered in the web cabinet).
//! `charge` takes a desk by its short id (`shortQrId`, printed on the stand) or its
//! `qrId` and your reference (sale 7, attempt 1), puts the amount in kopiykas on it,
//! waits up to 3 minutes for the payment and takes the amount off if nobody paid. `reset`
//! takes the amount off by hand. The client is built with `Mode::Test` and the program reads no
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
    /// Found, in the statement or on the desk: it was made. Go on with this id, and do not
    /// charge again.
    Ours(InvoiceId),
    /// The desk holds somebody else's, or one whose `reference` the bank did not give:
    /// leave it alone, and do not charge again before you know how yours ended.
    Other,
    /// Neither has it. It may still appear: look again a little later before charging anew.
    NotSeen,
    /// A read failed and the other one did not find it: do not charge again.
    Unknown,
}

/// What the desk showed.
#[derive(Debug, Clone, Copy)]
enum Desk<'a> {
    Empty,
    Holds(&'a Invoice),
    /// It could not be read.
    Unread,
}

/// `reference` is the one you gave your invoice; `statement` is `None` if it could not be
/// read. A failed attempt (`failure`) with your reference is not the lost invoice: a shop
/// may use one reference for every attempt.
fn find_lost(reference: &str, desk: Desk<'_>, statement: Option<&[StatementItem]>) -> Lost {
    let ours = |status: fn(&InvoiceStatus) -> bool| {
        statement
            .unwrap_or_default()
            .iter()
            .find(|row| row.reference.as_deref() == Some(reference) && status(&row.status))
    };
    // A paid row first, then one that is not final yet (`hold`, `processing`).
    let row = ours(|status| *status == InvoiceStatus::Success)
        .or_else(|| ours(|status| *status != InvoiceStatus::Failure));
    if let Some(row) = row {
        return Lost::Ours(row.invoice_id.clone());
    }
    let desk = match desk {
        // The failed attempt, still on the desk.
        Desk::Holds(old)
            if old.reference.as_deref() == Some(reference)
                && old.status == InvoiceStatus::Failure =>
        {
            Desk::Empty
        }
        desk => desk,
    };
    match (desk, statement) {
        (Desk::Holds(invoice), _) if invoice.reference.as_deref() == Some(reference) => {
            Lost::Ours(invoice.invoice_id.clone())
        }
        // Yours may be paid and off the desk already.
        (Desk::Unread, _) | (_, None) => Lost::Unknown,
        (Desk::Holds(_), Some(_)) => Lost::Other,
        (Desk::Empty, Some(_)) => Lost::NotSeen,
    }
}

/// Looks for the invoice whose answer was lost. An amount on a printed code can be paid by
/// anyone who scans it, so look before you reset the desk or charge again.
async fn look_for_lost(client: &Client, desk: &QrCashDesk, reference: &str) -> Lost {
    // The desk first, then the statement. The other way round, a buyer who pays between the
    // two reads is in neither: no row yet in the statement, and the desk already empty.
    let on_desk = invoice_on(client, desk).await;
    let since = Timestamp::now() - SignedDuration::from_hours(24);
    let statement = client.statement(&StatementQuery::since(since)).await;
    let on_desk = match &on_desk {
        Ok(Some(invoice)) => Desk::Holds(invoice),
        Ok(None) => Desk::Empty,
        Err(error) => {
            println!("could not read the desk: {error}");
            Desk::Unread
        }
    };
    if let Err(error) = &statement {
        println!("could not read the statement: {error}");
    }
    find_lost(reference, on_desk, statement.as_deref().ok())
}

async fn invoice_on(client: &Client, desk: &QrCashDesk) -> monobank::Result<Option<Invoice>> {
    match client.qr_details(&desk.qr_id).await?.invoice_id {
        Some(id) => client.invoice_status(&id).await.map(Some),
        None => Ok(None),
    }
}

/// Errors after which the invoice may exist although no answer with its id came.
fn outcome_open(error: &monobank::Error) -> bool {
    match error {
        monobank::Error::Transport(_)
        | monobank::Error::Decode(_)
        | monobank::Error::ResponseTooLarge(_) => true,
        monobank::Error::Api(api) => status_open(api.status().as_u16()),
        _ => false,
    }
}

/// The HTTP statuses that leave it open: 5xx, and 408 and 429, which say nothing about the
/// invoice. Any other 4xx is a refusal.
fn status_open(status: u16) -> bool {
    matches!(status, 408 | 429) || status >= 500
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
    // `reference` is new for every attempt (`sale-7-1`, then `sale-7-2`) and stored with
    // the sale before sending: a lost invoice is known by it. Check the sale's earlier
    // attempts before a new one.
    let request = InvoiceRequest::new(Money::new(amount, Currency::UAH))
        .qr_id(desk.qr_id.clone())
        .merchant_paym_info(MerchantPaymInfo::new().reference(reference));
    let invoice_id = match client.create_invoice(&request).await {
        Ok(created) => created.invoice_id,
        Err(error) if outcome_open(&error) => {
            println!("{reference}: no readable answer ({error}); looking at the desk");
            match look_for_lost(client, desk, reference).await {
                Lost::Ours(id) => id,
                Lost::Other => {
                    return Err("the desk holds another invoice: do not charge again yet".into());
                }
                Lost::NotSeen => {
                    return Err(
                        "not seen yet: look again a little later before charging anew".into(),
                    );
                }
                Lost::Unknown => {
                    return Err("could not find out: do not charge again, look later".into());
                }
            }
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

    fn row(id: &str, reference: &str, status: &str) -> StatementItem {
        serde_json::from_value(serde_json::json!({
            "invoiceId": id, "status": status, "amount": 4200, "ccy": 980,
            "date": "2026-12-24T10:00:00Z", "reference": reference,
        }))
        .unwrap()
    }

    fn ours(id: &str) -> Lost {
        Lost::Ours(InvoiceId::new(id))
    }

    #[test]
    fn a_lost_invoice_is_known_on_the_desk_by_its_reference() {
        let find = |reference| {
            let invoice = invoice(reference);
            find_lost("sale-7", Desk::Holds(&invoice), Some(&[]))
        };
        assert_eq!(find(Some("sale-7")), ours("p2_9ZgpZVsl3"));
        assert_eq!(find(Some("sale-70")), Lost::Other);
        assert_eq!(find(None), Lost::Other);
        assert_eq!(find_lost("sale-7", Desk::Empty, Some(&[])), Lost::NotSeen);
    }

    #[test]
    fn a_lost_invoice_already_paid_is_found_in_the_statement() {
        let next = invoice(Some("sale-8"));
        for status in ["success", "hold", "processing"] {
            let rows = [row("p2_paid", "sale-7", status)];
            // The desk is empty, has the next sale, or could not be read.
            for desk in [Desk::Empty, Desk::Holds(&next), Desk::Unread] {
                assert_eq!(find_lost("sale-7", desk, Some(&rows)), ours("p2_paid"));
            }
        }
        // Another sale's row says nothing about this one.
        let other = [row("p2_paid", "sale-6", "success")];
        assert_eq!(
            find_lost("sale-7", Desk::Empty, Some(&other)),
            Lost::NotSeen
        );
    }

    #[test]
    fn a_failed_earlier_attempt_is_not_the_lost_invoice() {
        // `sale-7` failed, was charged again, and that answer was lost.
        let failed = row("p2_failed", "sale-7", "failure");
        let rows = std::slice::from_ref(&failed);
        let new = invoice(Some("sale-7"));
        let next = invoice(Some("sale-8"));
        assert_eq!(
            find_lost("sale-7", Desk::Holds(&new), Some(rows)),
            ours("p2_9ZgpZVsl3")
        );
        assert_eq!(
            find_lost("sale-7", Desk::Holds(&next), Some(rows)),
            Lost::Other
        );
        assert_eq!(find_lost("sale-7", Desk::Empty, Some(rows)), Lost::NotSeen);
        // The failed one may still be on the desk.
        let mut old = invoice(Some("sale-7"));
        old.status = InvoiceStatus::Failure;
        assert_eq!(
            find_lost("sale-7", Desk::Holds(&old), Some(rows)),
            Lost::NotSeen
        );
        assert_eq!(find_lost("sale-7", Desk::Holds(&old), None), Lost::Unknown);
        // Every row counts, not only the first; a paid one before one not final yet.
        for later in ["success", "hold", "processing"] {
            let both = [failed.clone(), row("p2_new", "sale-7", later)];
            assert_eq!(
                find_lost("sale-7", Desk::Empty, Some(&both)),
                ours("p2_new")
            );
        }
        let rows = [
            row("p2_wait", "sale-7", "processing"),
            row("p2_paid", "sale-7", "success"),
        ];
        assert_eq!(
            find_lost("sale-7", Desk::Empty, Some(&rows)),
            ours("p2_paid")
        );
    }

    #[test]
    fn a_failed_read_is_not_taken_for_an_absent_invoice() {
        let mine = invoice(Some("sale-7"));
        let next = invoice(Some("sale-8"));
        let failed = [row("p2_failed", "sale-7", "failure")];
        assert_eq!(find_lost("sale-7", Desk::Unread, Some(&[])), Lost::Unknown);
        assert_eq!(
            find_lost("sale-7", Desk::Unread, Some(&failed)),
            Lost::Unknown
        );
        assert_eq!(find_lost("sale-7", Desk::Unread, None), Lost::Unknown);
        assert_eq!(find_lost("sale-7", Desk::Empty, None), Lost::Unknown);
        // The desk has moved on to the next sale: ours may have been paid before it.
        assert_eq!(find_lost("sale-7", Desk::Holds(&next), None), Lost::Unknown);
        assert_eq!(
            find_lost("sale-7", Desk::Holds(&mine), None),
            ours("p2_9ZgpZVsl3")
        );
    }

    #[test]
    fn only_a_definite_refusal_says_the_invoice_was_not_made() {
        for open in [408, 429, 500, 502, 503, 504] {
            assert!(status_open(open), "{open}");
        }
        for refusal in [400, 401, 403, 404, 405, 422] {
            assert!(!status_open(refusal), "{refusal}");
        }
    }

    /// A bank where the buyer pays `sale-7` right after the first of the two reads: the
    /// invoice leaves the desk and gets its row. `refused` is a path answered 403.
    async fn look(refused: &'static str) -> Lost {
        use axum::http::{StatusCode, Uri};
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, Ordering};

        let paid = Arc::new(AtomicBool::new(false));
        let app = axum::Router::new().fallback(move |uri: Uri| {
            let path = uri.path().to_owned();
            // `invoice/status` belongs to the desk's read; it does not pay.
            let was_paid = if path.ends_with("invoice/status") {
                paid.load(Ordering::SeqCst)
            } else {
                paid.swap(true, Ordering::SeqCst)
            };
            let status = if was_paid { "success" } else { "created" };
            let body = match path.as_str() {
                "/api/merchant/qr/details" if was_paid => {
                    serde_json::json!({ "shortQrId": "OBJE" })
                }
                "/api/merchant/qr/details" => {
                    serde_json::json!({ "shortQrId": "OBJE", "invoiceId": "p2_7" })
                }
                "/api/merchant/invoice/status" => serde_json::json!({
                    "invoiceId": "p2_7", "status": status, "amount": 4200, "ccy": 980,
                    "reference": "sale-7",
                }),
                "/api/merchant/statement" if was_paid => serde_json::json!({ "list": [{
                    "invoiceId": "p2_7", "status": "success", "amount": 4200, "ccy": 980,
                    "date": "2026-12-24T10:00:00Z", "reference": "sale-7",
                }]}),
                _ => serde_json::json!({ "list": [] }),
            };
            let code = if path == refused {
                StatusCode::FORBIDDEN
            } else {
                StatusCode::OK
            };
            async move { (code, body.to_string()) }
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, app).await });
        let client = Client::builder("fake").base_url(url).build().unwrap();
        let desk = desk("OBJE", "XJ_DiM4rTd5V", "merchant");
        let found = look_for_lost(&client, &desk, "sale-7").await;
        server.abort();
        found
    }

    #[tokio::test]
    async fn a_payment_between_the_two_reads_is_not_missed() {
        assert_eq!(look("").await, ours("p2_7"));
    }

    #[tokio::test]
    async fn one_failed_read_does_not_hide_what_the_other_shows() {
        // The desk could not be read, but the statement already has the payment.
        assert_eq!(look("/api/merchant/qr/details").await, ours("p2_7"));
        // The statement could not be read, but the desk held the invoice.
        assert_eq!(look("/api/merchant/statement").await, ours("p2_7"));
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
