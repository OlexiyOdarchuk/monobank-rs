//! What the bank posts: the invoice, and how its redeliveries are recognised.

use alloc::borrow::Cow;
use core::fmt::Write as _;

use monobank_core::webhook::{DedupKey, InvalidBody};
use sha2::{Digest as _, Sha256};

use crate::invoice::Invoice;
use crate::prelude::*;

/// The SHA-256 of a webhook's body, kept in the [`Invoice`] that [`parse`] reads from
/// it: the dedup key of a webhook without `modifiedDate` needs the bytes as sent, and
/// only `parse` has them. `None` in an invoice read any other way.
#[derive(Clone, Copy, Default)]
pub(crate) struct BodyDigest(Option<[u8; 32]>);

impl BodyDigest {
    fn of(body: &[u8]) -> Self {
        Self(Some(Sha256::digest(body).into()))
    }
}

/// Always equal: the digest says which bytes an invoice came from, not what it is, so
/// an invoice from a webhook equals the same invoice from
/// [`Client::invoice_status`](crate::Client::invoice_status).
impl PartialEq for BodyDigest {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

impl Eq for BodyDigest {}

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
    let mut invoice: Invoice = serde_json::from_slice(body).map_err(InvalidBody::json)?;
    if invoice.invoice_id.as_str().trim().is_empty() {
        return Err(InvalidBody::new("invoiceId is empty"));
    }
    // Only when the state has no date to key on: hashing every body would cost a
    // SHA-256 per webhook for a key that is never used.
    if invoice.modified_date.is_none() {
        invoice.body_digest = BodyDigest::of(body);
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
/// A webhook without `modifiedDate` is keyed by `invoiceId|sha256:` and the
/// lowercase hex SHA-256 of its body as it came (the bytes whose signature verified):
/// a redelivery repeats the body byte for byte, so it repeats the key, and any other
/// state (another `status`, amount or refund) has another body. Taking `invoiceId`
/// alone, as go-monobank-sdk does, would drop every later state of the invoice. The
/// digest is made by [`parse`] (and so by the [`Receiver`](super::Receiver)); an
/// invoice without `modifiedDate` that did not come through `parse`, such as one from
/// [`Client::invoice_status`](crate::Client::invoice_status) or from your own JSON, has
/// no key: it is always new and is never recorded.
///
/// That a redelivery repeats the body byte for byte is an assumption: the bank does not
/// document it. A redelivery written in other bytes (other field order, spacing) gets
/// another key and is processed again, so a handler must tolerate a repeated state, as
/// it must for a deduper that lost its records.
impl DedupKey for Invoice {
    fn dedup_key(&self) -> Option<Cow<'_, str>> {
        let id = self.invoice_id.as_str();
        if id.is_empty() {
            return None;
        }
        let Some(modified) = self.modified_date else {
            let digest = self.body_digest.0?;
            let mut key = String::with_capacity(id.len() + 8 + 64);
            key.push_str(id);
            key.push_str("|sha256:");
            for byte in digest {
                // Writing to a `String` cannot fail.
                let _ = write!(key, "{byte:02x}");
            }
            return Some(Cow::Owned(key));
        };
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
            .map(|refund| {
                let modified = refund.modified_date.map(|at| at.to_string());
                format!("{}@{},", refund.status, modified.unwrap_or_default())
            })
            .collect();
        refunds.sort_unstable();
        for refund in refunds {
            key.push_str(&refund);
        }
        Some(Cow::Owned(key))
    }

    /// The invoice id: the states of one invoice are handled in turn.
    fn serial_key(&self) -> Option<Cow<'_, str>> {
        Some(Cow::Borrowed(self.invoice_id.as_str()))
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
    fn no_modified_date_keys_by_the_body() {
        let success = r#"{"invoiceId":"i","status":"success","amount":1,"ccy":980}"#;
        let key_of_success = key(success).unwrap();
        assert!(key_of_success.starts_with("i|sha256:"), "{key_of_success}");
        assert_eq!(key_of_success.len(), "i|sha256:".len() + 64);
        assert!(
            key_of_success["i|sha256:".len()..]
                .chars()
                .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
        );
        // A redelivery is the same bytes: the same key.
        assert_eq!(key(success), Some(key_of_success.clone()));
        // Another status is another state.
        let processing = r#"{"invoiceId":"i","status":"processing","amount":1,"ccy":980}"#;
        assert_ne!(key(processing).unwrap(), key_of_success);

        // The same invoice read without `parse` has no body to key on.
        let invoice: Invoice = serde_json::from_str(success).unwrap();
        assert_eq!(invoice.dedup_key(), None);
        // The digest is not part of the invoice's value or of its JSON.
        let parsed = parse(success.as_bytes()).unwrap();
        assert_eq!(parsed, invoice);
        assert!(!serde_json::to_string(&parsed).unwrap().contains("digest"));
        assert!(!format!("{parsed:?}").contains("digest"));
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
