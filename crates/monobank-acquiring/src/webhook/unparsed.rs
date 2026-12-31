//! What a [`Receiver`](super::Receiver) hands on: the invoice, or a signed event the SDK
//! cannot read.

use std::borrow::Cow;
use std::fmt;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use monobank_core::report::{self, Report};
use monobank_core::webhook::DedupKey;
use serde::{Deserialize, Serialize};

use super::event::{BodyDigest, read_invoice, unread_reason};
use crate::invoice::Invoice;

/// The key of the SDK's form of an unparsed event.
const UNPARSED: &str = "unparsed";

/// A verified acquiring webhook, from a [`Receiver`](super::Receiver).
///
/// The spec documents one event, the invoice as it is now. A body the bank signed and
/// this SDK cannot read as one is [`Unparsed`](Self::Unparsed), never a half-read
/// invoice: an event without its id, status, amount or currency must not look like a
/// payment. It is answered 200 once your handler succeeds; a 400 would lose it after the
/// bank's last attempt.
///
/// ```no_run
/// use monobank_acquiring::invoice::InvoiceStatus;
/// use monobank_acquiring::webhook::WebhookEvent;
///
/// async fn on_event(event: WebhookEvent) -> Result<(), std::io::Error> {
///     match event {
///         WebhookEvent::Invoice(invoice) if invoice.status == InvoiceStatus::Success => {
///             println!("{} paid", invoice.invoice_id);
///         }
///         // Store the body and alert someone, then send the report.
///         WebhookEvent::Unparsed(event) => eprintln!("{}", event.report()),
///         _ => {}
///     }
///     Ok(())
/// }
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
#[allow(
    clippy::large_enum_variant,
    reason = "one event per request, moved once into the handler; a Box would only make matching clumsier"
)]
pub enum WebhookEvent {
    /// The invoice as it is now.
    Invoice(Invoice),
    /// A signed body the SDK cannot read, with its raw bytes and the reason.
    Unparsed(UnparsedEvent),
}

impl WebhookEvent {
    /// Reads a body whose signature verified; the event's shape never fails.
    pub(super) fn from_verified(body: &[u8]) -> Self {
        read_invoice(body).map_or_else(
            |_| Self::Unparsed(UnparsedEvent::from_body(body)),
            Self::Invoice,
        )
    }

    /// The invoice, if the event could be read.
    #[must_use]
    pub fn as_invoice(&self) -> Option<&Invoice> {
        match self {
            Self::Invoice(invoice) => Some(invoice),
            Self::Unparsed(_) => None,
        }
    }

    /// The invoice, if the event could be read.
    #[must_use]
    pub fn into_invoice(self) -> Option<Invoice> {
        match self {
            Self::Invoice(invoice) => Some(invoice),
            Self::Unparsed(_) => None,
        }
    }
}

/// An invoice's key is [its own](Invoice#impl-DedupKey-for-Invoice). An
/// [`Unparsed`](WebhookEvent::Unparsed) event has `body|<hex SHA-256 of the body>`, as
/// nothing in it can be relied on; it waits for no other event.
impl DedupKey for WebhookEvent {
    fn dedup_key(&self) -> Option<Cow<'_, str>> {
        match self {
            Self::Invoice(invoice) => invoice.dedup_key(),
            Self::Unparsed(event) => {
                Some(Cow::Owned(format!("body|{}", BodyDigest::hex(&event.body))))
            }
        }
    }

    fn serial_key(&self) -> Option<Cow<'_, str>> {
        self.as_invoice().and_then(DedupKey::serial_key)
    }
}

/// The invoice in its own JSON form (with the saved card's token in clear, as
/// [`Invoice`] says), or `{"unparsed": "<base64 of the body>"}`, the SDK's own form for a
/// body that may not be JSON at all. So an event can go through a queue. The dedup key
/// belongs to the delivery and is not part of it: an invoice read back has none.
impl Serialize for WebhookEvent {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeStruct as _;
        match self {
            Self::Invoice(invoice) => invoice.serialize(serializer),
            Self::Unparsed(event) => {
                let mut out = serializer.serialize_struct("WebhookEvent", 1)?;
                out.serialize_field(UNPARSED, &STANDARD.encode(&event.body))?;
                out.end()
            }
        }
    }
}

impl<'de> Deserialize<'de> for WebhookEvent {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        use serde::de::Error as _;

        let form = serde_json::Value::deserialize(deserializer)?;
        if let Some(body) = form.get(UNPARSED).and_then(serde_json::Value::as_str) {
            let body = STANDARD
                .decode(body)
                .map_err(|_| D::Error::custom("the unparsed event's body is not base64"))?;
            return Ok(Self::Unparsed(UnparsedEvent::from_body(&body)));
        }
        // Not the decoder's own message, which can quote a value.
        Invoice::deserialize(form)
            .map(Self::Invoice)
            .map_err(|_| D::Error::custom("not an acquiring webhook event"))
    }
}

/// A signed event this SDK could not read as an invoice: a field of another JSON type
/// (`amount: "PRIVATE"`), one missing, repeated or empty that the spec always gives
/// (`invoiceId`, `status`, `amount`, `ccy`), or a body that is not JSON. A `modifiedDate`
/// that is missing or cannot be read is not such a case: the invoice comes with
/// [`modified_date`](Invoice::modified_date) `None`.
///
/// Store [`body`](Self::body) and alert someone: it is the bank's request byte for byte,
/// and it may be a payment. Ask [`Client::invoice_status`](crate::Client::invoice_status)
/// about the invoice you expect it for. Expect such events after the bank changes its
/// format, and send the [`report`](Self::report) so the SDK learns the new one.
///
/// `Debug` shows the reason and the body's length, never the body.
#[derive(Clone, PartialEq, Eq)]
pub struct UnparsedEvent {
    body: Vec<u8>,
    reason: String,
}

impl UnparsedEvent {
    /// The event of a `body` that is not an invoice, with the reason found again: for
    /// tests of your handler. It does not check a signature.
    ///
    /// ```
    /// use monobank_acquiring::webhook::UnparsedEvent;
    ///
    /// let event = UnparsedEvent::from_body(br#"{"invoiceId":"i","status":"success"}"#);
    /// assert_eq!(event.reason(), "amount: missing");
    /// ```
    #[must_use]
    pub fn from_body(body: &[u8]) -> Self {
        Self {
            body: body.to_vec(),
            reason: unread_reason(body),
        }
    }

    /// The body of the request, byte for byte, as the bank sent and signed it. It holds
    /// payment data: amounts, a card's mask, your reference.
    #[must_use]
    pub fn body(&self) -> &[u8] {
        &self.body
    }

    /// Why the SDK could not read the event: the field's path, the JSON type expected and
    /// the one that came, such as `amount: expected an integer, got a string`, or
    /// `ccy: missing`, `the body is not JSON`. It never holds a value from the body.
    #[must_use]
    pub fn reason(&self) -> &str {
        &self.reason
    }

    /// A message for the developer asking to report the event, with a link that opens the
    /// issue form "Undocumented API behaviour" of the SDK's repository, filled in.
    /// Nothing is sent: the issue is created only if someone submits that form.
    ///
    /// The form gets (see [`monobank_core::report`]) `monobank-rs` and its version, the
    /// OS and architecture, the kind `unparsed`, the place `webhook:acquiring`, the
    /// [`reason`](Self::reason), and the shape: the body as JSON with every value
    /// replaced by its JSON type. Keys are kept only when they are field names of
    /// [`Invoice`]; other keys are `"?"`. A body that is not JSON is reported by its
    /// length only.
    #[must_use]
    pub fn report(&self) -> Report {
        report::unread_report::<Invoice>(
            "webhook:acquiring",
            "monobank sent an acquiring event this SDK could not read",
            &self.reason,
            &self.body,
        )
    }
}

impl fmt::Debug for UnparsedEvent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("UnparsedEvent")
            .field("reason", &self.reason)
            .field("body_bytes", &self.body.len())
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PAID: &str = r#"{"invoiceId":"i","status":"success","amount":4200,"ccy":980}"#;

    /// `PAID` with `from` replaced by `to`.
    fn paid_but(from: &str, to: &str) -> String {
        assert!(PAID.contains(from));
        PAID.replace(from, to)
    }

    #[test]
    fn what_is_not_a_whole_invoice_is_unparsed_with_the_reason() {
        // The spec gives these four always.
        for (body, reason) in [
            (paid_but(r#""invoiceId":"i","#, ""), "invoiceId: missing"),
            (paid_but(r#""i""#, r#""  ""#), "invoiceId: empty"),
            (
                paid_but(r#""i""#, "null"),
                "invoiceId: expected a string, got null",
            ),
            (paid_but(r#""status":"success","#, ""), "status: missing"),
            (paid_but(r#""success""#, r#""""#), "status: empty"),
            (
                paid_but(r#""success""#, "null"),
                "status: expected a string, got null",
            ),
            (paid_but(r#""amount":4200,"#, ""), "amount: missing"),
            (
                paid_but("4200", "null"),
                "amount: expected an integer, got null",
            ),
            (
                paid_but("4200", r#""4200""#),
                "amount: expected an integer, got a string",
            ),
            (
                paid_but("4200", "42.5"),
                "amount: expected an integer, got a number",
            ),
            (paid_but(r#","ccy":980"#, ""), "ccy: missing"),
            (
                paid_but("980", "0"),
                "ccy: a value of the right type that could not be read",
            ),
            (
                paid_but("980", "1000"),
                "ccy: a value of the right type that could not be read",
            ),
            (
                paid_but("980", r#""000""#),
                "ccy: expected an integer, got a string",
            ),
            (
                paid_but("980", r#""1000""#),
                "ccy: expected an integer, got a string",
            ),
            (
                paid_but(r#""i""#, "[]"),
                "invoiceId: expected a string, got an array",
            ),
            // Two values for one key: neither is taken, also in a part that may be odd.
            (
                paid_but("980", r#"980,"paymentInfo":{"fee":1,"fee":2}"#),
                "paymentInfo.fee: repeated",
            ),
            (
                paid_but("980", r#"980,"new":{"x":1,"x":2}"#),
                "the body has a key twice",
            ),
            (paid_but("4200", r#"4200,"amount":1"#), "amount: repeated"),
            (
                paid_but(r#""success""#, r#""failure","status":"success""#),
                "status: repeated",
            ),
            (
                paid_but(r#""i""#, r#""i","invoiceId":"j""#),
                "invoiceId: repeated",
            ),
            ("[]".to_owned(), "body: expected an object, got an array"),
            ("paid".to_owned(), "the body is not JSON"),
        ] {
            let event = WebhookEvent::from_verified(body.as_bytes());
            assert_eq!(event.as_invoice(), None, "{body}");
            let WebhookEvent::Unparsed(event) = event else {
                panic!("{body}")
            };
            assert_eq!(event.reason(), reason, "{body}");
            assert_eq!(event.body(), body.as_bytes());
        }
    }

    #[test]
    fn only_what_is_no_json_is_said_to_be_none() {
        let deep = format!("{}{}", "[".repeat(1000), "]".repeat(1000));
        for (body, reason) in [
            (
                paid_but("980", &format!(r#"980,"new":{deep},"x":1,"x":2"#)),
                "the body has a key twice",
            ),
            (
                paid_but("980", &format!(r#"980,"paymentInfo":{{"new":{deep}}}"#)),
                "the body could not be decoded",
            ),
            (PAID.replace('}', r#","x":1,"x":2"#), "the body is not JSON"),
        ] {
            let WebhookEvent::Unparsed(event) = WebhookEvent::from_verified(body.as_bytes()) else {
                panic!("{reason}")
            };
            assert_eq!(event.reason(), reason);
        }
    }

    #[test]
    fn an_odd_date_does_not_lose_the_invoice() {
        for date in [
            "",
            r#","modifiedDate":null"#,
            r#","modifiedDate":"soon""#,
            r#","modifiedDate":7"#,
            r#","createdDate":"soon""#,
        ] {
            let body = paid_but("980", &format!("980{date}"));
            let event = WebhookEvent::from_verified(body.as_bytes());
            let invoice = event.as_invoice().unwrap_or_else(|| panic!("{body}"));
            assert_eq!(invoice.modified_date, None);
            assert_eq!(invoice.created_date, None);
        }
        // Two dates are two dates, not an odd one.
        let body = paid_but("980", r#"980,"modifiedDate":"a","modifiedDate":"b""#);
        assert_eq!(
            WebhookEvent::from_verified(body.as_bytes()).as_invoice(),
            None
        );
    }

    #[test]
    fn a_refund_with_a_currency_that_cannot_be_is_no_whole_invoice() {
        let read = |ccy: &str| {
            let refund = format!(r#"{{"status":"success","amount":4200,"ccy":{ccy}}}"#);
            let body = paid_but("980", &format!(r#"980,"cancelList":[{refund}]"#));
            WebhookEvent::from_verified(body.as_bytes())
                .as_invoice()
                .is_some()
        };
        assert!(read("980"));
        assert!(!read("1000"));
        assert!(!read("-5"));
        assert!(!read("3000000000"));
    }

    #[test]
    fn what_nobody_reads_does_not_lose_the_invoice() {
        let deep = format!("{}{}", "[".repeat(1000), "]".repeat(1000));
        for value in ["1e400", r#""\ud800""#, &deep, r#"[{"a":1},{"a":1}]"#] {
            let body = paid_but("980", &format!(r#"980,"new":{value}"#));
            let event = WebhookEvent::from_verified(body.as_bytes());
            assert!(event.as_invoice().is_some(), "{value}");
        }
    }

    #[test]
    fn nothing_from_the_body_is_shown() {
        let body = br#"{"invoiceId":"SECRET","status":"SECRET","amount":"SECRET","SECRET":1}"#;
        let event = WebhookEvent::from_verified(body);
        let WebhookEvent::Unparsed(unparsed) = &event else {
            panic!("{event:?}")
        };
        let report = unparsed.report();
        for text in [
            format!("{event:?}"),
            unparsed.reason().to_owned(),
            report.message().to_owned(),
            report.issue_url().to_owned(),
        ] {
            assert!(!text.contains("SECRET"), "{text}");
        }
        assert!(report.issue_url().contains("webhook%3Aacquiring"));
    }

    #[test]
    fn events_go_through_a_queue() {
        for body in [PAID, r#"{"amount":"x"}"#, "not json"] {
            let event = WebhookEvent::from_verified(body.as_bytes());
            let form = serde_json::to_string(&event).unwrap();
            assert_eq!(serde_json::from_str::<WebhookEvent>(&form).unwrap(), event);
            let value = serde_json::to_value(&event).unwrap();
            assert_eq!(
                serde_json::from_value::<WebhookEvent>(value).unwrap(),
                event
            );
        }
        for form in [
            r#"{"unparsed":"%"}"#,
            r#"{"invoiceId":"SECRET"}"#,
            "[]",
            "1",
        ] {
            let error = serde_json::from_str::<WebhookEvent>(form).unwrap_err();
            assert!(!error.to_string().contains("SECRET"), "{error}");
        }
    }

    #[test]
    fn keys() {
        // `printf 'not json' | sha256sum`
        let unparsed = WebhookEvent::from_verified(b"not json");
        assert_eq!(
            unparsed.dedup_key().as_deref(),
            Some("body|7ccfa1fbf3940e6f0c0375d87c0f9235a50514e14cb427bdfaf5077987b26ccf")
        );
        assert_eq!(unparsed.serial_key(), None);
        let invoice = WebhookEvent::from_verified(PAID.as_bytes());
        assert_eq!(invoice.serial_key().as_deref(), Some("i"));
    }
}
