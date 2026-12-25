//! Refunds a paid invoice, in full or in part, and follows the refund until the bank
//! says it is done; and starts a refund of a payment taken on a POS terminal. The
//! example of the documentation page `guides/acquiring/refunds`.
//!
//! ```sh
//! # An invoice paid on a test token: no real money moves.
//! export MONO_ACQUIRING_TEST_TOKEN=...
//! cargo run -p monobank --features acquiring --example acquiring_refund -- p2_9ZgpZVsl3
//! cargo run -p monobank --features acquiring --example acquiring_refund -- p2_9ZgpZVsl3 2500
//!
//! # A POS payment, found by its RRN: refund 25.00 UAH of it.
//! cargo run -p monobank --features acquiring --example acquiring_refund -- pos 060189181768 2500
//! ```
//!
//! The amount is in kopiykas; without it the whole payment is refunded. With the
//! shop's own token in `MONO_ACQUIRING_TOKEN` the refund is real money going back to a
//! card, so the program also needs `MONO_ALLOW_REFUND=yes-refund-real-money`; without it
//! it stops before reading the token.

use std::error::Error;
use std::time::Duration;

use monobank::acquiring::invoice::{
    CancelOperation, CancelRequest, CancelStatus, Invoice, InvoiceStatus,
};
use monobank::acquiring::pos::PosCancelRequest;
use monobank::acquiring::{Client, InvoiceId, Mode, Rrn};

// region: client
const TEST_TOKEN_VAR: &str = "MONO_ACQUIRING_TEST_TOKEN";
const TOKEN_VAR: &str = "MONO_ACQUIRING_TOKEN";
/// The variable that says real money may go back to a card, and the one value that does.
const CONSENT_VAR: &str = "MONO_ALLOW_REFUND";
const CONSENT: &str = "yes-refund-real-money";

/// A test token with `Mode::Test`, or the shop's token with the consent; never both,
/// so which one is used is never a guess.
fn client(var: impl Fn(&str) -> Option<String>) -> Result<Client, String> {
    match (var(TOKEN_VAR), var(TEST_TOKEN_VAR)) {
        (Some(_), Some(_)) => Err(format!("set {TOKEN_VAR} or {TEST_TOKEN_VAR}, not both")),
        (Some(token), None) => {
            if var(CONSENT_VAR).as_deref() != Some(CONSENT) {
                return Err(format!(
                    "a refund with the shop's token sends real money back to a card; \
                     to go on, set {CONSENT_VAR}={CONSENT}"
                ));
            }
            Ok(Client::new(token))
        }
        (None, Some(token)) => Client::builder(token)
            .mode(Mode::Test)
            .build()
            .map_err(|error| error.to_string()),
        (None, None) => Err(format!(
            "set {TEST_TOKEN_VAR} (or {TOKEN_VAR} for real money)"
        )),
    }
}
// endregion

// region: plan
/// The refund to ask for: the whole payment, or `asked` kopiykas of it. `ext_ref` is
/// your id of the refund, so that you find it in the invoice afterwards.
fn plan(invoice: &Invoice, asked: Option<i64>, ext_ref: &str) -> Result<CancelRequest, String> {
    if invoice.status != InvoiceStatus::Success {
        return Err(format!(
            "only a paid invoice is refunded; this one is {}",
            invoice.status
        ));
    }
    if invoice
        .cancel_list
        .iter()
        .any(|refund| refund.status == CancelStatus::Processing)
    {
        return Err("a refund of this invoice is still processing: wait for it".to_owned());
    }
    // What is left after earlier refunds.
    let left = invoice.final_amount.unwrap_or(invoice.amount);
    let amount = asked.unwrap_or(left);
    if amount <= 0 || amount > left {
        return Err(format!("{amount} cannot be refunded: {left} is left"));
    }
    let id = invoice.invoice_id.clone();
    // A whole refund goes without an amount; after a partial one, the rest goes by amount.
    let request = if invoice.cancel_list.is_empty() && amount == invoice.amount {
        CancelRequest::full(id)
    } else {
        CancelRequest::partial(id, amount)
    };
    Ok(request.ext_ref(ext_ref))
}
// endregion

// region: find
/// The refund with your `ext_ref` among the invoice's refunds (`cancelList`).
fn find_refund<'a>(invoice: &'a Invoice, ext_ref: &str) -> Option<&'a CancelOperation> {
    invoice
        .cancel_list
        .iter()
        .find(|refund| refund.ext_ref.as_deref() == Some(ext_ref))
}
// endregion

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let client = client(|name| std::env::var(name).ok())?;
    match args.as_slice() {
        [pos, rrn, amount] if pos == "pos" => refund_pos(&client, rrn, amount.parse()?).await,
        [invoice] => refund(&client, InvoiceId::new(invoice.as_str()), None).await,
        [invoice, amount] => {
            refund(
                &client,
                InvoiceId::new(invoice.as_str()),
                Some(amount.parse()?),
            )
            .await
        }
        _ => Err("usage: acquiring_refund <invoice id> [kopiykas] | pos <rrn> <kopiykas>".into()),
    }
}

async fn refund(client: &Client, id: InvoiceId, asked: Option<i64>) -> Result<(), Box<dyn Error>> {
    // region: refund
    let invoice = client.invoice_status(&id).await?;
    // Your own id of this refund: the invoice's id and the refund's number.
    let ext_ref = format!("{id}-refund-{}", invoice.cancel_list.len() + 1);
    let request = plan(&invoice, asked, &ext_ref)?;
    // Sent once: after a transport error, read the invoice before trying again.
    let accepted = client.cancel_invoice(&request).await?;
    println!("refund {ext_ref}: {}", accepted.status);
    // endregion

    // region: follow
    // The answer says the refund was accepted; the invoice's refunds say how it ended.
    for _ in 0..24 {
        let invoice = client.invoice_status(&id).await?;
        match find_refund(&invoice, &ext_ref).map(|refund| &refund.status) {
            Some(CancelStatus::Success) => {
                println!("refunded; the invoice is now {}", invoice.status);
                return Ok(());
            }
            Some(CancelStatus::Failure) => return Err("the bank refused the refund".into()),
            _ => tokio::time::sleep(Duration::from_secs(5)).await,
        }
    }
    println!("still processing: the invoice's webhook or status will say how it ends");
    // endregion
    Ok(())
}

async fn refund_pos(client: &Client, rrn: &str, amount: i64) -> Result<(), Box<dyn Error>> {
    // region: pos
    // A POS sale has no invoice: it is found by the RRN on its slip.
    let started = client
        .pos_cancel(&PosCancelRequest::new(Rrn::new(rrn), amount))
        .await?;
    // Started, not done: the outcome comes in a `pos_refund` webhook, or from
    // `pos_cancel_status` with the refund's `cancelRef`.
    println!(
        "POS refund started: {} (transaction {})",
        started.status,
        started.tran_id.as_deref().unwrap_or("not given")
    );
    // endregion
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;

    fn vars<'a>(pairs: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<String> + 'a {
        let map: HashMap<_, _> = pairs.iter().copied().collect();
        move |name| map.get(name).map(|value| (*value).to_owned())
    }

    fn invoice(status: &str, final_amount: i64, refunds: &serde_json::Value) -> Invoice {
        serde_json::from_value(serde_json::json!({
            "invoiceId": "p2_9ZgpZVsl3", "status": status, "amount": 10000, "ccy": 980,
            "finalAmount": final_amount, "cancelList": refunds,
        }))
        .unwrap()
    }

    fn refund(status: &str, amount: i64, ext_ref: &str) -> serde_json::Value {
        serde_json::json!({
            "status": status, "amount": amount, "ccy": 980, "extRef": ext_ref,
            "createdDate": "2026-12-24T10:00:00Z", "modifiedDate": "2026-12-24T10:00:00Z",
        })
    }

    /// What `cancel_invoice` would send: the request's JSON.
    fn body(request: &CancelRequest) -> serde_json::Value {
        serde_json::to_value(request).unwrap()
    }

    #[test]
    fn a_test_token_gets_test_mode_and_the_shops_token_needs_the_consent() {
        let test = client(vars(&[(TEST_TOKEN_VAR, "t")])).unwrap();
        assert_eq!(test.mode(), Mode::Test);
        let real = client(vars(&[(TOKEN_VAR, "t"), (CONSENT_VAR, CONSENT)])).unwrap();
        assert_eq!(real.mode(), Mode::Production);

        for pairs in [
            &[(TOKEN_VAR, "t")][..],
            &[(TOKEN_VAR, "t"), (CONSENT_VAR, "yes")][..],
        ] {
            let text = client(vars(pairs)).err().unwrap();
            assert!(
                text.contains(CONSENT_VAR) && text.contains(CONSENT),
                "{text}"
            );
        }
        assert!(client(vars(&[])).is_err());
        let both = [
            (TOKEN_VAR, "t"),
            (TEST_TOKEN_VAR, "t"),
            (CONSENT_VAR, CONSENT),
        ];
        assert!(client(vars(&both)).is_err());
    }

    #[test]
    fn a_paid_invoice_without_refunds_is_refunded_whole_or_in_part() {
        let paid = invoice("success", 10000, &serde_json::json!([]));
        let whole = body(&plan(&paid, None, "r1").unwrap());
        assert_eq!(whole["invoiceId"], "p2_9ZgpZVsl3");
        assert_eq!(whole["extRef"], "r1");
        assert!(whole.get("amount").is_none(), "{whole}");
        // Asking for all of it is the whole refund too.
        assert!(
            body(&plan(&paid, Some(10000), "r1").unwrap())
                .get("amount")
                .is_none()
        );
        assert_eq!(
            body(&plan(&paid, Some(2500), "r1").unwrap())["amount"],
            2500
        );
    }

    #[test]
    fn after_a_partial_refund_only_the_rest_can_go_back_and_by_amount() {
        let partly = invoice(
            "success",
            7500,
            &serde_json::json!([refund("success", 2500, "r1")]),
        );
        assert_eq!(body(&plan(&partly, None, "r2").unwrap())["amount"], 7500);
        assert_eq!(
            body(&plan(&partly, Some(1000), "r2").unwrap())["amount"],
            1000
        );
        assert!(plan(&partly, Some(7501), "r2").is_err());
    }

    #[test]
    fn nothing_is_asked_while_a_refund_is_processing_or_for_an_unpaid_invoice() {
        let busy = invoice(
            "success",
            10000,
            &serde_json::json!([refund("processing", 2500, "r1")]),
        );
        assert!(plan(&busy, Some(100), "r2").is_err());
        for status in [
            "created",
            "processing",
            "hold",
            "failure",
            "expired",
            "reversed",
        ] {
            let other = invoice(status, 10000, &serde_json::json!([]));
            assert!(plan(&other, None, "r1").is_err(), "{status}");
        }
        let paid = invoice("success", 10000, &serde_json::json!([]));
        assert!(plan(&paid, Some(0), "r1").is_err());
        assert!(plan(&paid, Some(-5), "r1").is_err());
    }

    #[test]
    fn the_refund_is_found_by_its_own_reference() {
        let refunds =
            serde_json::json!([refund("success", 100, "a"), refund("processing", 200, "b")]);
        let invoice = invoice("success", 9700, &refunds);
        assert_eq!(find_refund(&invoice, "b").unwrap().amount, Some(200));
        assert!(find_refund(&invoice, "c").is_none());
    }
}
