//! What the bank posts: the invoice, and how its redeliveries are recognised.

use std::borrow::Cow;
use std::fmt::Write as _;

use monobank_core::webhook::{DedupKey, InvalidBody};

use crate::invoice::Invoice;

/// Reads a webhook's body: the invoice, in the same form as
/// [`Client::invoice_status`](crate::Client::invoice_status) returns it.
///
/// Call it only on a body whose signature verified ([`verify`](super::verify)), and on
/// those same bytes. A status or other value this SDK does not know yet is kept
/// (`Unknown`), not an error.
///
/// ```
/// use monobank_acquiring::invoice::InvoiceStatus;
///
/// let body = br#"{"invoiceId":"p2_9ZgpZVsl3","status":"success","amount":4200,"ccy":980,
///     "modifiedDate":"2026-12-16T10:01:00Z"}"#;
/// let invoice = monobank_acquiring::webhook::parse(body)?;
/// assert_eq!(invoice.status, InvoiceStatus::Success);
/// # Ok::<(), monobank_acquiring::webhook::InvalidBody>(())
/// ```
///
/// # Errors
///
/// [`InvalidBody`] if the body is not JSON of an invoice, or its `invoiceId` is empty.
/// It never quotes the body.
pub fn parse(body: &[u8]) -> Result<Invoice, InvalidBody> {
    let invoice: Invoice = serde_json::from_slice(body).map_err(InvalidBody::json)?;
    if invoice.invoice_id.as_str().trim().is_empty() {
        return Err(InvalidBody::new("invoiceId is empty"));
    }
    Ok(invoice)
}

/// The key that tells one state of an invoice from another, so a redelivery of the
/// same state is filtered and a new state is not.
///
/// `invoiceId|modifiedDate|status|walletData.status|finalAmount|` and then, for each
/// refund in `cancelList`, `status@modifiedDate,`, sorted. The bank's own advice is to tell
/// webhooks apart by `invoiceId` and `modifiedDate`, but `modifiedDate` has whole
/// seconds: `processing` and `success`, or a payment and the saved card's new status,
/// can share one, and a refund changes `cancelList` and `finalAmount` while the date of
/// the invoice may stay. A redelivery repeats the whole state, so it repeats the key.
///
/// An invoice without `modifiedDate` has no key: it is always new and is never
/// recorded. Taking `invoiceId` alone, as go-monobank-sdk does, would drop every later
/// state of the invoice; a repeat is harmless when your handler orders states by
/// `modifiedDate`, a lost `success` is not.
impl DedupKey for Invoice {
    fn dedup_key(&self) -> Option<Cow<'_, str>> {
        let modified = self.modified_date?;
        let id = self.invoice_id.as_str();
        if id.is_empty() {
            return None;
        }
        let mut key = String::with_capacity(id.len() + 64);
        // Writing to a `String` cannot fail.
        let _ = write!(key, "{id}|{modified}|{}|", self.status);
        if let Some(wallet) = &self.wallet_data {
            let _ = write!(key, "{}", wallet.status);
        }
        key.push('|');
        if let Some(final_amount) = self.final_amount {
            let _ = write!(key, "{final_amount}");
        }
        key.push('|');
        // Sorted: the same refunds listed in another order are the same state.
        let mut refunds: Vec<String> = self
            .cancel_list
            .iter()
            .map(|refund| format!("{}@{},", refund.status, refund.modified_date))
            .collect();
        refunds.sort_unstable();
        for refund in refunds {
            key.push_str(&refund);
        }
        Some(Cow::Owned(key))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::invoice::InvoiceStatus;
    use crate::webhook::verify::tests::{GO_BODY, PORTAL_BODY};

    fn key(json: &str) -> Option<String> {
        parse(json.as_bytes())
            .unwrap()
            .dedup_key()
            .map(Cow::into_owned)
    }

    #[test]
    fn parses_the_examples() {
        let invoice = parse(PORTAL_BODY.as_bytes()).unwrap();
        assert_eq!(invoice.invoice_id.as_str(), "p2_9ZgpZVsl3");
        assert_eq!(invoice.status, InvoiceStatus::Created);
        assert_eq!(invoice.cancel_list.len(), 1);
        assert_eq!(
            key(PORTAL_BODY).unwrap(),
            "p2_9ZgpZVsl3|2019-08-24T14:15:22Z|created||4200|processing@2019-08-24T14:15:22Z,"
        );
        assert_eq!(
            key(GO_BODY).unwrap(),
            "p2_9ZgpZVsl3|2026-12-16T10:01:00Z|success||4200|"
        );
    }

    #[test]
    fn states_within_one_second_have_their_own_keys() {
        let at = |status: &str, extra: &str| {
            key(&format!(
                r#"{{"invoiceId":"i","status":"{status}","amount":1,"ccy":980,"modifiedDate":"2026-12-16T10:00:00Z"{extra}}}"#
            ))
            .unwrap()
        };
        let processing = at("processing", "");
        let success = at("success", "");
        let wallet = at(
            "success",
            r#","walletData":{"walletId":"w","status":"created","cardToken":"t"}"#,
        );
        let refund = at(
            "success",
            r#","finalAmount":0,"cancelList":[{"status":"success","amount":1,"ccy":980,"createdDate":"2026-12-16T10:00:00Z","modifiedDate":"2026-12-16T10:00:00Z"}]"#,
        );
        let keys = [&processing, &success, &wallet, &refund];
        for (i, a) in keys.iter().enumerate() {
            for b in keys.iter().skip(i + 1) {
                assert_ne!(a, b);
            }
        }
        // A redelivery is the same state: the same key.
        assert_eq!(success, at("success", ""));

        // The same refunds in another order are the same state.
        let one = r#"{"status":"success","amount":1,"ccy":980,"createdDate":"2026-12-16T10:00:00Z","modifiedDate":"2026-12-16T10:00:00Z"}"#;
        let two = r#"{"status":"processing","amount":2,"ccy":980,"createdDate":"2026-12-16T10:00:00Z","modifiedDate":"2026-12-16T10:00:01Z"}"#;
        assert_eq!(
            at("success", &format!(r#","cancelList":[{one},{two}]"#)),
            at("success", &format!(r#","cancelList":[{two},{one}]"#)),
        );
    }

    #[test]
    fn no_modified_date_no_key() {
        assert_eq!(
            key(r#"{"invoiceId":"i","status":"success","amount":1,"ccy":980}"#),
            None
        );
    }

    #[test]
    fn bad_bodies() {
        for body in [
            "",
            "not json",
            "[]",
            r#"{"status":"success","amount":1,"ccy":980}"#,
            r#"{"invoiceId":" ","status":"success","amount":1,"ccy":980}"#,
            r#"{"invoiceId":"i","status":"success","amount":"x","ccy":980}"#,
        ] {
            let err = parse(body.as_bytes()).unwrap_err();
            assert!(!format!("{err} {err:?}").contains("\"x\""), "{err:?}");
        }
        // An unknown status is kept, not an error.
        let invoice =
            parse(br#"{"invoiceId":"i","status":"teleported","amount":1,"ccy":980}"#).unwrap();
        assert_eq!(
            invoice.status,
            InvoiceStatus::Unknown("teleported".to_owned())
        );
    }
}
