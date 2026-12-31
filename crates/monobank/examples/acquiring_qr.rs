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
use monobank::acquiring::poll::{PollOptions, PollOutcome, PollTimeout};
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
    match &desk.amount_type {
        Some(QrAmountType::Merchant) => Ok(desk),
        other => Err(format!(
            "on desk {wanted} the amount is not known to be the merchant's to set ({other:?})"
        )),
    }
}
// endregion

// region: lost
/// What the desk showed.
#[derive(Debug, Clone, Copy)]
enum Desk<'a> {
    Empty,
    Holds(&'a Invoice),
    /// It could not be read.
    Unread,
}

/// The invoice whose answer was lost, by its `reference`: follow it by this id, as its
/// status says how it ended. `None` is "unknown": do not charge again.
///
/// `sent_once` comes from your records: a failed row closes the attempt only if this
/// `reference` was sent exactly once, as otherwise it may be an earlier attempt's.
/// `statement` is `None` if it could not be read.
fn find_lost(
    reference: &str,
    sent_once: bool,
    desk: Desk<'_>,
    statement: Option<&[StatementItem]>,
) -> Option<InvoiceId> {
    let row = |wanted: fn(&InvoiceStatus) -> bool| {
        let mut rows = statement.unwrap_or_default().iter();
        rows.find(|row| row.reference.as_deref() == Some(reference) && wanted(&row.status))
            .map(|row| row.invoice_id.clone())
    };
    // Paid, or on its way (`hold`, `processing`): enough even if the desk was not read.
    if let Some(id) = row(|status| *status == InvoiceStatus::Success)
        .or_else(|| row(|status| *status != InvoiceStatus::Failure))
    {
        return Some(id);
    }
    // Anything else needs both reads.
    statement?;
    match desk {
        Desk::Unread => return None,
        Desk::Holds(invoice)
            if invoice.reference.as_deref() == Some(reference)
                && (sent_once || !is_over(&invoice.status)) =>
        {
            return Some(invoice.invoice_id.clone());
        }
        Desk::Holds(_) | Desk::Empty => {}
    }
    if sent_once {
        row(|status| *status == InvoiceStatus::Failure)
    } else {
        None
    }
}

/// Not to be paid any more: of a reference sent twice, it may be the earlier attempt.
fn is_over(status: &InvoiceStatus) -> bool {
    matches!(
        status,
        InvoiceStatus::Failure | InvoiceStatus::Expired | InvoiceStatus::Reversed
    )
}

/// `since` is before the first attempt with this `reference`. If the invoice had a
/// submerchant's `code`, give it to the query too (`StatementQuery::submerchant`).
async fn look_for_lost(
    client: &Client,
    desk: &QrCashDesk,
    reference: &str,
    sent_once: bool,
    since: Timestamp,
) -> Option<InvoiceId> {
    // The desk first, then the statement. The other way round, a buyer who pays between the
    // two reads is in neither: no row yet in the statement, and the desk already empty.
    let on_desk = invoice_on(client, desk).await;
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
    find_lost(reference, sent_once, on_desk, statement.as_deref().ok())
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

/// The HTTP statuses that leave it open: all but a 4xx, a 429 too, which is a refusal. A
/// 408 says nothing about the invoice, and neither does an `errCode` in a 200.
fn status_open(status: u16) -> bool {
    status == 408 || !(400..500).contains(&status)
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
                return Err("the reference is blank".into());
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
            "usage: acquiring_qr list | charge <desk> <reference> <kopiykas> | reset <desk>".into(),
        ),
    }
}

async fn list(client: &Client) -> Result<(), Box<dyn Error>> {
    // region: list
    for desk in client.qr_list().await? {
        let sets = desk.amount_type.as_ref().map_or("?", QrAmountType::as_str);
        let page = desk.page_url.as_deref().unwrap_or("no page");
        println!("{} ({}): {sets} {page}", desk.short_qr_id, desk.qr_id);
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
    // the sale before sending: a lost invoice is known by it.
    let request = InvoiceRequest::new(Money::new(amount, Currency::UAH))
        .qr_id(desk.qr_id.clone())
        .merchant_paym_info(MerchantPaymInfo::new().reference(reference));
    let invoice_id = match client.create_invoice(&request).await {
        Ok(created) => created.invoice_id,
        Err(error) if outcome_open(&error) => {
            println!("{reference}: no readable answer ({error}); looking at the desk");
            // This program keeps no records, so it cannot tell that the reference was sent
            // only once, or when first; your shop can.
            let since = Timestamp::now() - SignedDuration::from_hours(24);
            look_for_lost(client, desk, reference, false, since)
                .await
                .ok_or("unknown: look again later, and do not charge again")?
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
        PollOutcome::TimedOut(PollTimeout {
            last: Some(last), ..
        }) if last.status == InvoiceStatus::Created => {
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

    #[expect(
        clippy::unnecessary_wraps,
        reason = "compared with what `find_lost` gives"
    )]
    fn found(id: &str) -> Option<InvoiceId> {
        Some(InvoiceId::new(id))
    }

    #[test]
    fn a_lost_invoice_is_known_on_the_desk_by_its_reference() {
        let find = |reference, statement| {
            let invoice = invoice(reference);
            find_lost("sale-7", true, Desk::Holds(&invoice), statement)
        };
        assert_eq!(find(Some("sale-7"), Some(&[])), found("p2_9ZgpZVsl3"));
        assert_eq!(find(Some("sale-70"), Some(&[])), None);
        assert_eq!(find(None, Some(&[])), None);
        // One read is not enough for an unpaid invoice.
        assert_eq!(find(Some("sale-7"), None), None);
    }

    #[test]
    fn a_paid_or_pending_row_is_the_lost_invoice_whatever_the_desk_shows() {
        let next = invoice(Some("sale-8"));
        for status in ["success", "hold", "processing"] {
            let rows = [
                row("p2_failed", "sale-7", "failure"),
                row("p2_paid", "sale-7", status),
            ];
            for desk in [Desk::Empty, Desk::Holds(&next), Desk::Unread] {
                for sent_once in [true, false] {
                    let id = find_lost("sale-7", sent_once, desk, Some(&rows));
                    assert_eq!(id, found("p2_paid"), "{status}");
                }
            }
        }
        // A paid row before one still on its way.
        let rows = [
            row("p2_wait", "sale-7", "processing"),
            row("p2_paid", "sale-7", "success"),
        ];
        let id = find_lost("sale-7", false, Desk::Empty, Some(&rows));
        assert_eq!(id, found("p2_paid"));
        // Another sale's row says nothing about this one.
        let other = [row("p2_paid", "sale-6", "success")];
        assert_eq!(find_lost("sale-7", true, Desk::Empty, Some(&other)), None);
    }

    #[test]
    fn a_failed_row_counts_only_if_the_reference_was_sent_once() {
        let failed = [row("p2_failed", "sale-7", "failure")];
        let find = |sent_once, desk| find_lost("sale-7", sent_once, desk, Some(&failed));
        let next = invoice(Some("sale-8"));
        for desk in [Desk::Empty, Desk::Holds(&next)] {
            assert_eq!(find(true, desk), found("p2_failed"));
            // Sent twice: it may be the first attempt's, and the second is still unknown.
            assert_eq!(find(false, desk), None);
        }
        // The second attempt is on the desk.
        let new = invoice(Some("sale-7"));
        assert_eq!(find(false, Desk::Holds(&new)), found("p2_9ZgpZVsl3"));
        // The first one still is.
        for over in [
            InvoiceStatus::Failure,
            InvoiceStatus::Expired,
            InvoiceStatus::Reversed,
        ] {
            let mut old = invoice(Some("sale-7"));
            old.status = over;
            let find = |sent_once| find_lost("sale-7", sent_once, Desk::Holds(&old), Some(&failed));
            assert_eq!(find(false), None);
            assert_eq!(find(true), found("p2_9ZgpZVsl3"));
        }
    }

    #[test]
    fn a_failed_read_leaves_it_unknown() {
        let failed = [row("p2_failed", "sale-7", "failure")];
        for sent_once in [true, false] {
            let find = |desk, statement| find_lost("sale-7", sent_once, desk, statement);
            assert_eq!(find(Desk::Unread, Some(&[])), None);
            assert_eq!(find(Desk::Unread, Some(&failed)), None);
            assert_eq!(find(Desk::Unread, None), None);
            assert_eq!(find(Desk::Empty, None), None);
            // Both read, and in neither.
            assert_eq!(find(Desk::Empty, Some(&[])), None);
        }
    }

    #[test]
    fn only_a_definite_refusal_says_the_invoice_was_not_made() {
        for open in [200, 302, 408, 500, 502, 503, 504] {
            assert!(status_open(open), "{open}");
        }
        for refusal in [400, 401, 403, 404, 405, 422, 429] {
            assert!(!status_open(refusal), "{refusal}");
        }
    }

    /// A bank where the buyer pays `sale-7` right after the first of the two reads: the
    /// invoice leaves the desk and gets its row. `refused` is a path answered 403.
    async fn look(refused: &'static str) -> Option<InvoiceId> {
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
        let since = Timestamp::now() - SignedDuration::from_hours(24);
        let found = look_for_lost(&client, &desk, "sale-7", true, since).await;
        server.abort();
        found
    }

    #[tokio::test]
    async fn a_payment_between_the_two_reads_is_not_missed() {
        assert_eq!(look("").await, found("p2_7"));
    }

    #[tokio::test]
    async fn a_paid_row_is_enough_without_the_desk_but_not_the_other_way_round() {
        assert_eq!(look("/api/merchant/qr/details").await, found("p2_7"));
        assert_eq!(look("/api/merchant/statement").await, None);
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
            Some(QrAmountType::Merchant)
        );
    }
}
