//! What the bank posts: the invoice, and how its redeliveries are recognised.

use alloc::borrow::Cow;
use alloc::collections::BTreeSet;
use core::fmt::{self, Write as _};

use monobank_core::webhook::{DedupKey, InvalidBody};
use serde::de::{Error as _, MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer};
use sha2::{Digest as _, Sha256};

use crate::answer::Object;
use crate::invoice::Invoice;
use crate::prelude::*;

/// The SHA-256 of a webhook's body, kept in the [`Invoice`] that [`parse`] reads from
/// it: the dedup key needs the bytes as sent, and only `parse` has them. `None` in an
/// invoice read any other way.
#[derive(Clone, Copy, Default)]
pub(crate) struct BodyDigest(Option<[u8; 32]>);

impl BodyDigest {
    fn of(body: &[u8]) -> Self {
        Self(Some(Sha256::digest(body).into()))
    }

    /// The digest of `body` in lowercase hex.
    #[cfg(feature = "tokio")]
    pub(super) fn hex(body: &[u8]) -> String {
        hex(&Sha256::digest(body))
    }
}

fn hex(digest: &[u8]) -> String {
    let mut text = String::with_capacity(2 * digest.len());
    for byte in digest {
        // Writing to a `String` cannot fail.
        let _ = write!(text, "{byte:02x}");
    }
    text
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
/// A date, or a value in `paymentInfo` such as `fee`, that cannot be read is `None`: it does
/// not lose the invoice. A date in the year 1 is no date.
///
/// # Errors
///
/// [`InvalidBody`] if the body is not JSON of an invoice: an `invoiceId`, `status`,
/// `amount` or `ccy` that is missing, empty or of another type (a `ccy` of 0 too), another
/// amount that cannot be read, or a key that came twice at any depth. It never quotes the body. The bank signed it, so it may be a payment all the
/// same: keep the body and alert someone, as the [`Receiver`](super::Receiver)'s
/// `WebhookEvent::Unparsed` asks.
pub fn parse(body: &[u8]) -> Result<Invoice, InvalidBody> {
    read_invoice(body)
}

pub(super) fn read_invoice(body: &[u8]) -> Result<Invoice, InvalidBody> {
    let Object(mut invoice) =
        serde_json::from_slice::<Object<Invoice>>(body).map_err(InvalidBody::json)?;
    // `Invoice` takes the parts of the body that may be odd leniently, so it does not see
    // a key repeated in them.
    serde_json::from_slice::<NoRepeatedKeys>(body).map_err(InvalidBody::json)?;
    invoice.body_digest = BodyDigest::of(body);
    Ok(invoice)
}

/// Any JSON value in which no object, at any depth, has a key twice.
struct NoRepeatedKeys;

impl<'de> Deserialize<'de> for NoRepeatedKeys {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(Self)
    }
}

impl<'de> Visitor<'de> for NoRepeatedKeys {
    type Value = Self;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("JSON without repeated keys")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self, A::Error> {
        let mut keys = BTreeSet::new();
        while let Some(key) = map.next_key::<String>()? {
            if !keys.insert(key) {
                return Err(A::Error::custom("a repeated key"));
            }
            map.next_value::<Self>()?;
        }
        Ok(self)
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self, A::Error> {
        while seq.next_element::<Self>()?.is_some() {}
        Ok(self)
    }

    fn visit_bool<E>(self, _: bool) -> Result<Self, E> {
        Ok(self)
    }

    fn visit_i64<E>(self, _: i64) -> Result<Self, E> {
        Ok(self)
    }

    fn visit_u64<E>(self, _: u64) -> Result<Self, E> {
        Ok(self)
    }

    fn visit_f64<E>(self, _: f64) -> Result<Self, E> {
        Ok(self)
    }

    fn visit_str<E>(self, _: &str) -> Result<Self, E> {
        Ok(self)
    }

    fn visit_unit<E>(self) -> Result<Self, E> {
        Ok(self)
    }
}

/// Why `body` is not an invoice, without a value from it. The report's probe knows JSON
/// types only; what an [`Invoice`] refuses by its own rules (a blank id or status, the
/// currency 0) is named here.
#[cfg(feature = "tokio")]
pub(super) fn unread_reason(body: &[u8]) -> String {
    let reason = monobank_core::report::unread_reason::<Invoice>(body);
    let named = !reason.starts_with("body: a value") && reason.contains(": ");
    // The probe has a blank id or status, and a currency of 0, as fields that did not
    // come; what they were is said here.
    if named && !reason.ends_with(": missing") {
        return reason;
    }
    own_reason(body).unwrap_or(reason)
}

#[cfg(feature = "tokio")]
fn own_reason(body: &[u8]) -> Option<String> {
    use serde_json::Value;

    let fields: serde_json::Map<String, Value> = serde_json::from_slice(body).ok()?;
    for name in ["invoiceId", "status"] {
        let got = match fields.get(name)? {
            Value::String(text) if monobank_core::is_blank(text) => {
                return Some(format!("{name}: empty"));
            }
            Value::String(_) => continue,
            // An id may be a whole number.
            Value::Number(n) if n.is_i64() || n.is_u64() => continue,
            Value::Number(_) => "a number",
            Value::Null => "null",
            Value::Bool(_) => "a boolean",
            Value::Array(_) => "an array",
            Value::Object(_) => "an object",
        };
        return Some(format!("{name}: expected a string, got {got}"));
    }
    (fields.get("ccy")?.as_u64() == Some(0))
        .then(|| "ccy: a value of the right type that could not be read".to_owned())
}

/// The key that tells one state of an invoice from another, so a redelivery of the
/// same state is filtered and a new state is not: `<invoiceId>|<lowercase hex SHA-256 of
/// the body as it came>`, the bytes whose signature verified, as in go-monobank-sdk.
///
/// The bank's own advice is to tell webhooks apart by `invoiceId` and `modifiedDate`, but
/// `modifiedDate` has whole seconds: `processing` and `success`, or a payment and the
/// saved card's new status, can share one. Any other state has another body, whatever
/// field it differs in; a redelivery repeats the body byte for byte.
///
/// The digest is made by [`parse`] (and so by the [`Receiver`](super::Receiver)). An
/// invoice that did not come through `parse`, such as one from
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
        let digest = self.body_digest.0?;
        if id.is_empty() {
            return None;
        }
        Some(Cow::Owned(format!("{id}|{}", hex(&digest))))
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
        parse(GO_BODY.as_bytes()).unwrap();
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
        // A redelivery is the same bytes: the same key.
        assert_eq!(success, at("success", ""));
        // A field the SDK does not know, or one outside the date and the status, makes
        // another state all the same.
        assert_ne!(success, at("success", r#","newField":1"#));
        assert_ne!(success, at("success", r#","failureReason":"x""#));
    }

    #[test]
    fn the_key_is_the_id_and_the_digest_of_the_body() {
        let body = r#"{"invoiceId":"i","status":"success","amount":1,"ccy":980}"#;
        // The digest is `sha256sum`'s.
        assert_eq!(
            key(body).as_deref(),
            Some("i|341b992bda59d2be4c159aca96765ee26e19718c195c09c2bf5cd8457fd13498")
        );
        // The same invoice read without `parse` has no body to key on.
        let invoice: Invoice = serde_json::from_str(body).unwrap();
        assert_eq!(invoice.dedup_key(), None);
        // The digest is not part of the invoice's value or of its JSON.
        let parsed = parse(body.as_bytes()).unwrap();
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
            r#"{"invoiceId":"i","status":" ","amount":1,"ccy":980}"#,
            r#"{"invoiceId":"i","status":"success","amount":"x","ccy":980}"#,
            r#"["i","success",null,null,1,980]"#,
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
