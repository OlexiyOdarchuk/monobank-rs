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
//! The refund id is yours (keep it with the order); the program adds the attempt's number
//! to it. It keeps no records, so after a lost answer do not rerun until the webhook or the
//! invoice has shown what happened. The amount is in kopiykas; without it
//! the whole payment is refunded. With the shop's own token in `MONO_ACQUIRING_TOKEN` the
//! refund is real money going back to a card, so the program also needs
//! `MONO_ALLOW_REFUND=yes-refund-real-money`; without it it stops before reading the
//! token.

use std::error::Error;
use std::time::Duration;

use monobank::acquiring::invoice::{
    CancelOperation, CancelRequest, CancelResult, CancelStatus, Invoice, InvoiceStatus,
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
/// The request for a new attempt of `refund` (your id of it): the whole payment, or `asked`
/// kopiykas of it. `ext_ref` is new for every attempt. `sent` is every attempt recorded for
/// this invoice, of this refund and of others. An entry in `cancel_list` with an id that is
/// not in your records may be a refund made by hand in the web cabinet.
fn plan(
    invoice: &Invoice,
    asked: Option<i64>,
    refund: &str,
    ext_ref: &str,
    sent: &[Sent<'_>],
) -> Result<CancelRequest, String> {
    if refund.trim().is_empty() || ext_ref.trim().is_empty() {
        return Err("give the refund and its attempt ids of your own".to_owned());
    }
    // Any attempt that went through is the whole refund, also one whose answer was lost.
    if sent
        .iter()
        .any(|attempt| attempt.refund == refund && attempt.went_through(invoice))
    {
        return Err(format!("refund {refund} is done: never send it again"));
    }
    if find_refund(invoice, ext_ref).is_some()
        || sent.iter().any(|attempt| attempt.ext_ref == ext_ref)
    {
        return Err(format!(
            "{ext_ref} was already sent: a new attempt needs a new id"
        ));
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
    // What is left is not known while the outcome of any attempt is not.
    if let Some(open) = sent.iter().find(|attempt| attempt.is_open(invoice, sent)) {
        return Err(format!(
            "not known how {} ended: send nothing, read the invoice later",
            open.ext_ref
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
/// One attempt of a refund, from your records: stored before sending, its outcome after.
struct Sent<'a> {
    /// Your id of the refund: all its attempts have the same one.
    refund: &'a str,
    /// The attempt's own id, new for each.
    ext_ref: &'a str,
    outcome: Outcome,
}

/// How an attempt ended: from its own answer (`outcome_of`), or from the bank's support,
/// written down by the person who asked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Outcome {
    /// What it is before the answer, and after one that does not say.
    Unknown,
    Made,
    Failed,
}

/// What the attempt's own answer says. An answer without an error is only an acceptance,
/// unless its status is `failure`; 408, 429 and 5xx say nothing about the refund.
fn outcome_of(answer: &monobank::Result<CancelResult>) -> Outcome {
    let failed = match answer {
        Ok(result) => result.status == CancelStatus::Failure,
        Err(monobank::Error::Api(api)) => {
            let status = api.status().as_u16();
            (400..500).contains(&status) && ![408, 429].contains(&status)
        }
        // Refused by the SDK: nothing was sent.
        Err(monobank::Error::InvalidRequest(_)) => true,
        Err(_) => false,
    };
    if failed {
        Outcome::Failed
    } else {
        Outcome::Unknown
    }
}

impl Sent<'_> {
    fn went_through(&self, invoice: &Invoice) -> bool {
        self.outcome == Outcome::Made
            || self
                .listed(invoice)
                .any(|status| *status == CancelStatus::Success)
    }

    /// Nothing says how it ended: neither its outcome nor a finished entry in
    /// `cancel_list`. If `sent` has its id more than once (older records), an entry does
    /// not say which of them it is.
    fn is_open(&self, invoice: &Invoice, sent: &[Sent<'_>]) -> bool {
        let same_id = sent.iter().filter(|other| other.ext_ref == self.ext_ref);
        let finished = same_id.count() == 1
            && self
                .listed(invoice)
                .any(|status| matches!(status, CancelStatus::Success | CancelStatus::Failure));
        self.outcome == Outcome::Unknown && !finished
    }

    fn listed<'i>(&self, invoice: &'i Invoice) -> impl Iterator<Item = &'i CancelStatus> {
        invoice
            .cancel_list
            .iter()
            .filter(|entry| entry.ext_ref.as_deref() == Some(self.ext_ref))
            .map(|entry| &entry.status)
    }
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
    refund: &str,
    asked: Option<i64>,
) -> Result<(), Box<dyn Error>> {
    // region: refund
    let invoice = client.invoice_status(&id).await?;
    // `refund` is your id of this refund (such as `order-7-refund-1`). Your shop reads
    // `sent`, every attempt for this invoice, from its records. This program keeps none, so
    // do not rerun it after a lost answer.
    let sent: &[Sent<'_>] = &[];
    let earlier = sent.iter().filter(|attempt| attempt.refund == refund);
    let ext_ref = format!("{refund}-{}", earlier.count() + 1);
    let request = plan(&invoice, asked, refund, &ext_ref, sent)?;
    // Your shop records the attempt here, before sending, and its outcome after.
    println!("asking for refund {refund}, attempt {ext_ref}");
    let answer = client.cancel_invoice(&request).await;
    let outcome = outcome_of(&answer);
    println!("{ext_ref}: {outcome:?}");
    let accepted = answer?;
    if outcome == Outcome::Failed {
        return Err("the bank refused the refund".into());
    }
    println!("{ext_ref}: {}", accepted.status);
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
        started.status.as_deref().unwrap_or("no status given"),
        started.tran_id.as_deref().unwrap_or("not given")
    );
    // endregion
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::Outcome::{Failed, Made, Unknown};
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
        let whole = body(&plan(&paid, None, "r1", "a1", &[]).unwrap());
        assert_eq!(whole["invoiceId"], "p2_9ZgpZVsl3");
        assert_eq!(whole["extRef"], "a1");
        assert!(whole.get("amount").is_none(), "{whole}");
        // Asking for all of it is the whole refund too.
        assert!(
            body(&plan(&paid, Some(10000), "r1", "a1", &[]).unwrap())
                .get("amount")
                .is_none()
        );
        assert_eq!(
            body(&plan(&paid, Some(2500), "r1", "a1", &[]).unwrap())["amount"],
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
            body(&plan(&partly, None, "r2", "a1", &[]).unwrap())["amount"],
            7500
        );
        assert_eq!(
            body(&plan(&partly, Some(1000), "r2", "a1", &[]).unwrap())["amount"],
            1000
        );
        assert!(plan(&partly, Some(7501), "r2", "a1", &[]).is_err());
    }

    #[test]
    fn nothing_is_asked_while_a_refund_is_processing_or_for_an_unpaid_invoice() {
        let busy = invoice(
            "success",
            10000,
            &serde_json::json!([refund("processing", 2500, "r1")]),
        );
        assert!(plan(&busy, Some(100), "r2", "a1", &[]).is_err());
        for status in [
            "created",
            "processing",
            "hold",
            "failure",
            "expired",
            "reversed",
        ] {
            let other = invoice(status, 10000, &serde_json::json!([]));
            assert!(plan(&other, None, "r1", "a1", &[]).is_err(), "{status}");
        }
        let paid = invoice("success", 10000, &serde_json::json!([]));
        assert!(plan(&paid, Some(0), "r1", "a1", &[]).is_err());
        assert!(plan(&paid, Some(-5), "r1", "a1", &[]).is_err());
    }

    /// What `plan` says to attempt `ext_ref` of `refund`, after the attempts `sent`
    /// (refund, its attempt, the outcome), with the entries `listed` (attempt, status).
    fn after(
        sent: &[(&str, &str, Outcome)],
        listed: &[(&str, &str)],
        refund_id: &str,
        ext_ref: &str,
    ) -> Result<CancelRequest, String> {
        let sent: Vec<Sent<'_>> = sent
            .iter()
            .map(|(refund, ext_ref, outcome)| Sent {
                refund,
                ext_ref,
                outcome: *outcome,
            })
            .collect();
        let listed: Vec<_> = listed
            .iter()
            .map(|(ext_ref, status)| refund(status, 100, ext_ref))
            .collect();
        let invoice = invoice("success", 5000, &serde_json::json!(listed));
        plan(&invoice, Some(100), refund_id, ext_ref, &sent)
    }

    /// Whether anything may be sent then: the next attempt of the refund `A` or another
    /// refund, which need the same unless `A` is done.
    fn may(sent: &[(&str, &str, Outcome)], listed: &[(&str, &str)]) -> bool {
        let same = after(sent, listed, "A", "a9").is_ok();
        assert_eq!(same, after(sent, listed, "B", "b1").is_ok());
        same
    }

    #[test]
    fn the_answer_to_an_attempt_says_when_it_failed() {
        let accepted = |status: &str| {
            serde_json::from_value::<CancelResult>(serde_json::json!({
                "status": status,
                "createdDate": "2026-12-24T10:00:00Z", "modifiedDate": "2026-12-24T10:00:00Z",
            }))
            .unwrap()
        };
        assert_eq!(outcome_of(&Ok(accepted("failure"))), Failed);
        // Only accepted: `cancel_list` says how it ends.
        for status in ["processing", "success", "a-status-from-the-future"] {
            assert_eq!(outcome_of(&Ok(accepted(status))), Unknown, "{status}");
        }
        let api = |status: u16| {
            outcome_of(&Err(monobank::Error::from(
                monobank::ApiError::from_response(
                    monobank::Method::POST,
                    "/api/merchant/invoice/cancel",
                    "/api/merchant/invoice/cancel",
                    http::StatusCode::from_u16(status).unwrap(),
                    &http::HeaderMap::new(),
                    b"{}",
                ),
            )))
        };
        for refusal in [400, 401, 403, 404, 405, 422] {
            assert_eq!(api(refusal), Failed, "{refusal}");
        }
        for open in [302, 408, 429, 500, 502, 504] {
            assert_eq!(api(open), Unknown, "{open}");
        }
    }

    #[test]
    fn a_refund_with_any_attempt_that_went_through_is_done() {
        // The answer to a1 was lost, then the invoice listed it as made.
        for outcome in [Unknown, Failed, Made] {
            let sent = [("A", "a1", outcome)];
            let listed = [("a1", "success")];
            for id in ["a2", "a1"] {
                let text = after(&sent, &listed, "A", id).unwrap_err();
                assert!(text.contains("refund A is done"), "{text}");
            }
            // Another partial refund, of what is left.
            assert!(after(&sent, &listed, "B", "b1").is_ok());
        }
        // Whichever attempt it was.
        for sent in [
            [("A", "a1", Failed), ("A", "a2", Unknown)],
            [("A", "a2", Unknown), ("A", "a1", Failed)],
        ] {
            let text = after(&sent, &[("a2", "success")], "A", "a3").unwrap_err();
            assert!(text.contains("refund A is done"), "{text}");
        }
    }

    #[test]
    fn a_refund_is_sent_only_when_every_earlier_attempt_failed() {
        assert!(may(&[], &[]));
        assert!(may(&[("A", "a1", Failed)], &[]));
        let sent = [("A", "a1", Unknown)];
        assert!(!may(&sent, &[]));
        assert!(may(&sent, &[("a1", "failure")]));
        assert!(!may(&sent, &[("a1", "a-status-from-the-future")]));
        // Another attempt's entry explains nothing.
        assert!(!may(&sent, &[("a2", "failure")]));
        // a1 was refused and is listed too; the answer to a2 was lost.
        let sent = [("A", "a1", Failed), ("A", "a2", Unknown)];
        assert!(!may(&sent, &[("a1", "failure")]));
        assert!(may(&sent, &[("a2", "failure")]));
        // Every attempt counts, not only the last.
        assert!(!may(&[("A", "a1", Unknown), ("A", "a2", Failed)], &[]));
    }

    #[test]
    fn a_failed_entry_closes_no_attempt_of_a_shared_id() {
        // Older records: two attempts with one id. The entry may be of either.
        let shared = [("A", "old", Unknown), ("A", "old", Unknown)];
        assert!(!may(&shared, &[("old", "failure")]));
        assert!(!may(&shared, &[("old", "failure"), ("old", "failure")]));
        assert!(!may(
            &[("A", "old", Failed), ("A", "old", Unknown)],
            &[("old", "failure")]
        ));
        // Their own outcomes do close them.
        assert!(may(&[("A", "old", Failed), ("A", "old", Failed)], &[]));
        // Made, whichever of the two it was, wherever it is in the list.
        let listed = [("old", "failure"), ("old", "success")];
        let text = after(&shared, &listed, "A", "a3").unwrap_err();
        assert!(text.contains("refund A is done"), "{text}");
        assert!(after(&shared, &listed, "B", "b1").is_err());
    }

    #[test]
    fn a_refund_still_processing_blocks_every_other_one() {
        for outcome in [Unknown, Failed] {
            assert!(!may(&[("A", "a1", outcome)], &[("a1", "processing")]));
        }
        // Also one that is not in the records.
        assert!(!may(&[], &[("by-hand", "processing")]));
    }

    #[test]
    fn what_a_person_learned_from_the_bank_unblocks_the_invoice() {
        let sent = |outcome| [("A", "a1", outcome)];
        assert!(!may(&sent(Unknown), &[]));
        assert!(may(&sent(Failed), &[]));
        let text = after(&sent(Made), &[], "A", "a2").unwrap_err();
        assert!(text.contains("refund A is done"), "{text}");
        assert!(after(&sent(Made), &[], "B", "b1").is_ok());
    }

    #[test]
    fn an_attempt_id_is_never_used_twice() {
        let failed = [("A", "a1", Failed)];
        let text = after(&failed, &[], "A", "a1").unwrap_err();
        assert!(text.contains("new id"), "{text}");
        assert!(after(&failed, &[], "B", "a1").is_err());
        assert!(after(&failed, &[], "A", "a2").is_ok());
        // Listed by the bank but missing in the records.
        assert!(after(&[], &[("a1", "failure")], "A", "a1").is_err());
        assert!(after(&[], &[("a1", "success")], "A", "a1").is_err());
    }

    #[test]
    fn a_blank_refund_id_is_refused() {
        let paid = invoice("success", 10000, &serde_json::json!([]));
        for blank in ["", "  "] {
            assert!(plan(&paid, None, blank, "a1", &[]).is_err());
            assert!(plan(&paid, None, "A", blank, &[]).is_err());
        }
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
