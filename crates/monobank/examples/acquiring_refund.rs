//! Refunds a paid invoice, in full or in part, and follows the refund until the bank
//! says it is done; and starts a refund of a payment taken on a POS terminal. The
//! example of the documentation page `guides/acquiring/refunds`.
//!
//! ```sh
//! # An invoice paid on a test token: no real money moves.
//! export MONO_ACQUIRING_TEST_TOKEN=...
//! cargo run -p monobank --features acquiring --example acquiring_refund -- p2_9ZgpZVsl3 order-7-refund-1
//! cargo run -p monobank --features acquiring --example acquiring_refund -- p2_9ZgpZVsl3 order-7-refund-2 2500
//!
//! # A POS payment, found by its RRN: refund 25.00 UAH of it.
//! cargo run -p monobank --features acquiring --example acquiring_refund -- pos 060189181768 2500
//! ```
//!
//! The refund id is yours (keep it with the order): once the invoice lists it, a rerun
//! with the same id does not refund again. After a lost answer do not rerun until the
//! webhook or the invoice has shown what happened. The amount is in kopiykas; without it
//! the whole payment is refunded. With the shop's own token in `MONO_ACQUIRING_TOKEN` the
//! refund is real money going back to a card, so the program also needs
//! `MONO_ALLOW_REFUND=yes-refund-real-money`; without it it stops before reading the
//! token.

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
/// your id of the refund, kept in your records before sending. An id the invoice's
/// refunds list was taken by the bank, so it is not sent again. `sent` is every attempt
/// recorded for this invoice: nothing is sent while one of them is unexplained.
fn plan(
    invoice: &Invoice,
    asked: Option<i64>,
    ext_ref: &str,
    sent: &[Sent<'_>],
) -> Result<CancelRequest, String> {
    if ext_ref.trim().is_empty() {
        return Err("give the refund an id of your own".to_owned());
    }
    let mut listed = (invoice.cancel_list.iter())
        .filter(|entry| entry.ext_ref.as_deref() == Some(ext_ref))
        .map(|entry| &entry.status)
        .peekable();
    if listed.peek().is_some() {
        return Err(if listed.any(|status| *status == CancelStatus::Success) {
            format!("refund {ext_ref} is done: never send it again")
        } else {
            format!("refund {ext_ref} is already in the invoice: a new one needs a new id")
        });
    }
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
    if let Some(open) = unexplained(invoice, sent) {
        return Err(format!(
            "not known if refund {open} was made: send nothing, read the invoice later"
        ));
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

// region: resend
/// One sending of a refund, from your records: kept for every attempt, not for every
/// `ext_ref`, as two may have the same one.
struct Sent<'a> {
    ext_ref: &'a str,
    /// The HTTP status of its answer; `None` if none came.
    answer: Option<u16>,
}

/// A definite refusal of this very attempt: 408 and 429 say nothing about the refund.
fn refused(answer: Option<u16>) -> bool {
    answer.is_some_and(|status| (400..500).contains(&status) && ![408, 429].contains(&status))
}

/// The id of a refund with an attempt that nothing explains: neither its own refusal nor a
/// finished entry in the invoice's `cancel_list`. One entry explains one attempt.
fn unexplained<'a>(invoice: &Invoice, sent: &[Sent<'a>]) -> Option<&'a str> {
    sent.iter().map(|attempt| attempt.ext_ref).find(|ext_ref| {
        let open = sent
            .iter()
            .filter(|attempt| attempt.ext_ref == *ext_ref && !refused(attempt.answer))
            .count();
        let finished = invoice
            .cancel_list
            .iter()
            .filter(|entry| {
                entry.ext_ref.as_deref() == Some(*ext_ref)
                    && matches!(entry.status, CancelStatus::Failure | CancelStatus::Success)
            })
            .count();
        open > finished
    })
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
        [invoice, ext_ref] => {
            refund(&client, InvoiceId::new(invoice.as_str()), ext_ref, None).await
        }
        [invoice, ext_ref, amount] => {
            refund(
                &client,
                InvoiceId::new(invoice.as_str()),
                ext_ref,
                Some(amount.parse()?),
            )
            .await
        }
        _ => Err(
            "usage: acquiring_refund <invoice id> <refund id> [kopiykas] | pos <rrn> <kopiykas>"
                .into(),
        ),
    }
}

async fn refund(
    client: &Client,
    id: InvoiceId,
    ext_ref: &str,
    asked: Option<i64>,
) -> Result<(), Box<dyn Error>> {
    // region: refund
    let invoice = client.invoice_status(&id).await?;
    // `ext_ref` is your id of this refund (such as `order-7-refund-1`). Your shop reads
    // `sent`, every attempt for this invoice, from its records. This program keeps none, so
    // do not rerun it after a lost answer.
    let sent: &[Sent<'_>] = &[];
    let request = plan(&invoice, asked, ext_ref, sent)?;
    // Your shop records the attempt here, before sending, and its answer after.
    println!("asking for refund {ext_ref}");
    let accepted = match client.cancel_invoice(&request).await {
        Ok(accepted) => accepted,
        Err(error) => {
            let answer = match &error {
                monobank::Error::Api(api) => Some(api.status().as_u16()),
                _ => None,
            };
            println!(
                "refund {ext_ref}: {}",
                if refused(answer) {
                    "this attempt was refused"
                } else {
                    "not known if it was made: send nothing, read the invoice later"
                }
            );
            return Err(error.into());
        }
    };
    println!("refund {ext_ref}: {}", accepted.status);
    // endregion

    // region: follow
    // The answer says the refund was accepted; the invoice's refunds say how it ended.
    for _ in 0..24 {
        let invoice = client.invoice_status(&id).await?;
        match find_refund(&invoice, ext_ref).map(|refund| &refund.status) {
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
    // A POS sale has no invoice: it is found by the RRN on its slip. Sent once, and never
    // repeated blindly: after an error that leaves the outcome open, the refund may have
    // started, and no call looks a refund up by its RRN. Wait for the `pos_refund`
    // webhook before deciding by hand: a second request may be a second refund.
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
        let whole = body(&plan(&paid, None, "r1", &[]).unwrap());
        assert_eq!(whole["invoiceId"], "p2_9ZgpZVsl3");
        assert_eq!(whole["extRef"], "r1");
        assert!(whole.get("amount").is_none(), "{whole}");
        // Asking for all of it is the whole refund too.
        assert!(
            body(&plan(&paid, Some(10000), "r1", &[]).unwrap())
                .get("amount")
                .is_none()
        );
        assert_eq!(
            body(&plan(&paid, Some(2500), "r1", &[]).unwrap())["amount"],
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
        assert_eq!(
            body(&plan(&partly, None, "r2", &[]).unwrap())["amount"],
            7500
        );
        assert_eq!(
            body(&plan(&partly, Some(1000), "r2", &[]).unwrap())["amount"],
            1000
        );
        assert!(plan(&partly, Some(7501), "r2", &[]).is_err());
    }

    #[test]
    fn nothing_is_asked_while_a_refund_is_processing_or_for_an_unpaid_invoice() {
        let busy = invoice(
            "success",
            10000,
            &serde_json::json!([refund("processing", 2500, "r1")]),
        );
        assert!(plan(&busy, Some(100), "r2", &[]).is_err());
        for status in [
            "created",
            "processing",
            "hold",
            "failure",
            "expired",
            "reversed",
        ] {
            let other = invoice(status, 10000, &serde_json::json!([]));
            assert!(plan(&other, None, "r1", &[]).is_err(), "{status}");
        }
        let paid = invoice("success", 10000, &serde_json::json!([]));
        assert!(plan(&paid, Some(0), "r1", &[]).is_err());
        assert!(plan(&paid, Some(-5), "r1", &[]).is_err());
    }

    #[test]
    fn a_rerun_with_the_same_refund_id_is_refused() {
        // The first run's answer was lost, but the bank made the refund: a rerun with the
        // same id must not refund again.
        let refunded = invoice(
            "success",
            7500,
            &serde_json::json!([refund("success", 2500, "order-7-refund-1")]),
        );
        let done = "refund order-7-refund-1 is done";
        for sent in [None, Some(200), Some(400), Some(500)] {
            let sent = [Sent {
                ext_ref: "order-7-refund-1",
                answer: sent,
            }];
            let text = plan(&refunded, Some(2500), "order-7-refund-1", &sent).unwrap_err();
            assert!(text.contains(done), "{text}");
        }
        // Done even if another attempt with the same id failed first.
        let both = invoice(
            "success",
            7500,
            &serde_json::json!([
                refund("failure", 2500, "order-7-refund-1"),
                refund("success", 2500, "order-7-refund-1"),
            ]),
        );
        let text = plan(&both, Some(2500), "order-7-refund-1", &[]).unwrap_err();
        assert!(text.contains(done), "{text}");
        // Refused too after the bank refused it: read why, then choose a new id.
        let refused = invoice(
            "success",
            10000,
            &serde_json::json!([refund("failure", 2500, "order-7-refund-1")]),
        );
        let text = plan(&refused, Some(2500), "order-7-refund-1", &[]).unwrap_err();
        assert!(text.contains("new id"), "{text}");
        assert!(plan(&refused, Some(2500), "order-7-refund-2", &[]).is_ok());
        // A new id is a new refund.
        assert!(plan(&refunded, Some(2500), "order-7-refund-2", &[]).is_ok());
    }

    #[test]
    fn a_refund_is_sent_only_when_every_earlier_attempt_is_explained() {
        // Whether a refund `r3` may be sent after these attempts, with these entries.
        let may = |sent: &[(&'static str, Option<u16>)], listed: &[(&str, &str)]| {
            let sent: Vec<Sent<'_>> = sent
                .iter()
                .map(|(ext_ref, answer)| Sent {
                    ext_ref,
                    answer: *answer,
                })
                .collect();
            let listed: Vec<_> = listed
                .iter()
                .map(|(ext_ref, status)| refund(status, 100, ext_ref))
                .collect();
            let invoice = invoice("success", 5000, &serde_json::json!(listed));
            plan(&invoice, Some(100), "r3", &sent).is_ok()
        };
        assert!(may(&[], &[]));
        // Its own definite refusal, even with the same id.
        for refusal in [400, 401, 403, 404, 422, 499] {
            assert!(may(&[("r1", Some(refusal))], &[]), "{refusal}");
            assert!(may(&[("r3", Some(refusal))], &[]), "{refusal}");
        }
        // No answer, or one that does not say.
        for open in [None, Some(200), Some(408), Some(429), Some(500), Some(504)] {
            assert!(!may(&[("r1", open)], &[]), "{open:?}");
            assert!(!may(&[("r3", open)], &[]), "{open:?}");
            assert!(may(&[("r1", open)], &[("r1", "failure")]), "{open:?}");
            // Done; `r3` is another partial refund, of what is left.
            assert!(may(&[("r1", open)], &[("r1", "success")]), "{open:?}");
            assert!(!may(&[("r1", open)], &[("r1", "processing")]), "{open:?}");
            // Another refund's entry explains nothing.
            assert!(!may(&[("r1", open)], &[("r2", "failure")]), "{open:?}");
        }
        // Refused, then sent again with the same id, and that answer was lost.
        assert!(!may(&[("r3", Some(400)), ("r3", None)], &[]));
        assert!(!may(&[("r1", None), ("r1", Some(400))], &[]));
        // One entry explains one attempt.
        assert!(!may(&[("r1", None), ("r1", None)], &[("r1", "failure")]));
        let both = [("r1", "failure"), ("r1", "failure")];
        assert!(may(&[("r1", None), ("r1", None)], &both));
        // All the attempts count, not only the last.
        assert!(!may(&[("r1", None), ("r2", Some(400))], &[]));
    }

    #[test]
    fn a_blank_refund_id_is_refused() {
        let paid = invoice("success", 10000, &serde_json::json!([]));
        assert!(plan(&paid, None, "", &[]).is_err());
        assert!(plan(&paid, None, "  ", &[]).is_err());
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
