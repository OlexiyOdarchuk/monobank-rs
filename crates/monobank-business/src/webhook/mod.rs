//! Receive payment events at the HTTPS URL registered with
//! [`save_webhook`](crate::Client::save_webhook).
//!
//! The [corp-api protocol](https://corp-api.monobank.ua/docs/#tag/webhooks)
//! and its HMAC example are the basis of this receiver. Live behaviour has
//! not been confirmed. Your application supplies the token endpoint, keeps
//! the current `access_token` and its expiry, and limits the request body
//! before buffering it. The optional `axum` router applies the limit for you.
//!
//! The handler gets a [`WebhookEvent`]: a [`Payment`](WebhookEvent::Payment), or
//! [`Unparsed`](WebhookEvent::Unparsed) when the bank signed a body this SDK cannot
//! read. Both are answered 200 once the handler succeeds and 500 when it fails.
//!
//! Every refusal is final for this bank: corp-api retries only a timeout or a
//! connection error, a 3xx, a 408, a 429 or a 5xx (the spec's table). A token your endpoint has not issued yet or no longer accepts, a clock
//! more than 300 s off the bank's, a wrong signature or a content type other than
//! `application/json` is answered 401 or 400, and the event never comes again.

use std::borrow::Cow;
use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use hmac::{Hmac, KeyInit as _, Mac as _};
pub use http::HeaderMap;
use jiff::Timestamp;
pub use monobank_core::SignatureError;
use monobank_core::serde_helpers::{unix_seconds, unix_seconds_option};
pub use monobank_core::webhook::{
    Claim, ClaimToken, DEFAULT_LEASE, DEFAULT_MAX_BODY_BYTES, DedupKey, Deduper, Delivery,
    InvalidBody, MAX_LEASE, MIN_LEASE, MemoryDeduper, Pending, WebhookError,
};
use monobank_core::webhook::{check_body_size, check_lease, claim, handle_with};
use serde::Deserialize;
use sha2::Sha256;
use subtle::ConstantTimeEq;

use crate::common::invalid;
use crate::salary::SalaryRegistryId;
use crate::statement::{OperationStatus, StatementUltimateDebit};
use crate::{DecimalAmount, ExternalReference, Iban, PaymentId, Secret};

#[cfg(test)]
mod tests;
pub(crate) mod unparsed;

pub use unparsed::UnparsedEvent;

monobank_core::id_type! {
    /// The bank's event identifier (`X-Bank-Event-Id`). It can change on retry.
    pub struct EventId;
}
monobank_core::id_type! {
    /// The bank's delivery attempt (`X-Bank-Delivery-Id`).
    pub struct DeliveryId;
}
monobank_core::id_type! {
    /// The payment's receipt (`receiptId`).
    pub struct ReceiptId;
}

monobank_core::string_enum! {
    /// The direction of a payment (`X-Bank-Event-Type`).
    ///
    /// A new signed `payment.<kind>` with a nonempty suffix made of ASCII
    /// letters, digits, underscores or hyphens is preserved as `Unknown`.
    /// Before crediting funds, check for `Incoming`, [`OperationStatus::Done`]
    /// and `payment.reverse == false`. Handle reversals separately.
    pub enum EventType {
        /// Funds received on the company's account.
        Incoming = "payment.incoming",
        /// Funds debited from the company's account.
        Outgoing = "payment.outgoing",
    }
}

/// A verified delivery, as the handler gets it.
///
/// A signed body the SDK cannot read is no error: it is [`Unparsed`](Self::Unparsed),
/// answered 200 once the handler succeeds, so the bank does not lose it.
#[derive(Clone, Debug)]
#[non_exhaustive]
#[allow(
    clippy::large_enum_variant,
    reason = "one event per request, moved once into the handler: a Box would only \
              make matching on it harder"
)]
pub enum WebhookEvent {
    /// A payment event (`WebhookPayload`).
    Payment(PaymentEvent),
    /// A signed body this SDK could not read: store its body and send its report.
    Unparsed(UnparsedEvent),
}

impl WebhookEvent {
    /// The direction from the signed `X-Bank-Event-Type`, for both variants.
    #[must_use]
    pub fn kind(&self) -> &EventType {
        match self {
            Self::Payment(event) => &event.kind,
            Self::Unparsed(event) => event.kind(),
        }
    }
}

/// The key under which the receiver's deduper remembers an event:
///
/// - a [`Payment`](WebhookEvent::Payment):
///   `<payment.id>|<payment.status>|<payment.reverse>|<X-Bank-Event-Type>`, each part
///   with `%` and `|` percent-encoded. A redelivery repeats all four (its event and
///   delivery UUIDs and its time may be new), while a reversal with the same id and
///   status, or the incoming and the outgoing leg of a transfer between the company's
///   own accounts, is another event;
/// - an [`Unparsed`](WebhookEvent::Unparsed) event:
///   `body|<X-Bank-Event-Type>|<hex SHA-256 of the body>`, the type escaped the same way.
impl DedupKey for WebhookEvent {
    fn dedup_key(&self) -> Option<Cow<'_, str>> {
        let escape = |s: &str| s.replace('%', "%25").replace('|', "%7C");
        Some(Cow::Owned(match self {
            Self::Payment(event) => format!(
                "{}|{}|{}|{}",
                escape(event.payment.id.as_str()),
                escape(event.payment.status.as_str()),
                event.payment.reverse,
                escape(event.kind.as_str())
            ),
            Self::Unparsed(event) => event.dedup_key(),
        }))
    }
}

/// A verified payment event. The signed header identifiers are useful for auditing.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct PaymentEvent {
    /// Event identifier.
    pub event_id: EventId,
    /// Attempt identifier.
    pub delivery_id: DeliveryId,
    /// Direction from the company's point of view.
    pub kind: EventType,
    /// When the bank signed the event (`X-Bank-Timestamp`).
    pub timestamp: Timestamp,
    /// Payment at the reported processing stage.
    pub payment: Payment,
}

// `version` is not read: the spec asks receivers to ignore unknown fields so later
// compatible versions keep working, and a refused event would be lost.
#[derive(Deserialize)]
struct Payload {
    payment: Payment,
    // Named, though not read, so a report of undocumented behaviour does not call the
    // documented `version` a new field.
    #[serde(default, rename = "version")]
    _version: Option<serde::de::IgnoredAny>,
}

/// The payment as described by `WebhookPayment`. Unknown JSON fields are ignored.
#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
pub struct Payment {
    /// Stable business identifier across retries and status changes.
    pub id: PaymentId,
    /// Your own reference.
    pub external_reference: Option<ExternalReference>,
    /// When the payment was created.
    #[serde(with = "unix_seconds")]
    pub time: Timestamp,
    /// When the payment completed.
    #[serde(default, with = "unix_seconds_option")]
    pub completed_time: Option<Timestamp>,
    /// Payment purpose.
    pub description: Option<String>,
    /// Exact amount in major currency units.
    pub amount: DecimalAmount,
    /// The currency as the bank writes it, three uppercase ISO letters in the spec
    /// (`UAH`). Kept as sent, in any form, so a new form never loses the event. Use
    /// [`Currency::from_alpha3`](crate::Currency::from_alpha3) to look it up.
    pub currency_code: String,
    /// Receipt number.
    pub receipt_id: Option<ReceiptId>,
    /// Associated salary registry.
    pub salary_registry_id: Option<SalaryRegistryId>,
    /// Counterparty registration or tax number.
    pub counter_edrpou: Option<String>,
    /// Counterparty account.
    pub counter_iban: Option<Iban>,
    /// Company account.
    pub company_iban: Option<Iban>,
    /// Counterparty name.
    pub counter_name: Option<String>,
    /// Whether this is a reversal.
    pub reverse: bool,
    /// Current payment status.
    pub status: OperationStatus,
    /// Ultimate payer, when present.
    pub ultimate_debit: Option<StatementUltimateDebit>,
}

impl fmt::Debug for Payment {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // The id, status and amount are no personal data; names, IBANs, codes and the
        // description are.
        f.debug_struct("Payment")
            .field("id", &self.id)
            .field("status", &self.status)
            .field("amount", &self.amount)
            .field("reverse", &self.reverse)
            .finish_non_exhaustive()
    }
}

/// Verifies `POST` deliveries and suppresses redeliveries of each event (see
/// [`WebhookEvent`]'s dedup key). Share one receiver (or its clones) per company. The
/// default in-memory deduper loses its history on restart. Persist the payment status
/// in the same transaction as any side effects and guard against out-of-order events.
///
/// Every refusal is final: corp-api retries only a timeout or a connection error, a
/// 3xx, a 408, a 429 or a 5xx. A token you do not know yet (or no longer accept), a clock more than 300 s off the
/// bank's, a wrong signature or a content type other than `application/json` is
/// answered 401 or 400, and that event never comes again. Keep the clock synced and
/// accept each token for its whole lifetime.
///
/// ```no_run
/// use monobank_business::{Secret, webhook::{Receiver, WebhookEvent, HeaderMap, WebhookError}};
/// # async fn enqueue(_: WebhookEvent) -> Result<(), std::io::Error> { Ok(()) }
/// # fn setup(signing_secret: Secret, active_token: fn() -> Option<Secret>) -> monobank_business::Result<()> {
/// let receiver = Receiver::new(signing_secret, active_token)?;
/// # let _ = receiver;
/// # Ok(()) }
/// async fn post(receiver: &Receiver, headers: &HeaderMap, raw: &[u8])
///     -> Result<(), WebhookError>
/// {
///     receiver.handle(headers, raw, enqueue).await
/// }
/// ```
#[derive(Clone)]
pub struct Receiver {
    signing_secret: Secret,
    accepts_token: Arc<dyn Fn(&str) -> bool + Send + Sync>,
    dedup: Arc<dyn Deduper>,
    lease: Duration,
    max_body: usize,
}

// The signing secret and the tokens stay out: only the settings.
impl fmt::Debug for Receiver {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Receiver")
            .field("dedup_lease", &self.lease)
            .field("max_body_bytes", &self.max_body)
            .finish_non_exhaustive()
    }
}

/// Settings for [`Receiver::builder`].
#[must_use]
pub struct ReceiverBuilder(Receiver);

impl fmt::Debug for ReceiverBuilder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ReceiverBuilder")
            .field("dedup_lease", &self.0.lease)
            .field("max_body_bytes", &self.0.max_body)
            .finish_non_exhaustive()
    }
}

impl ReceiverBuilder {
    /// Replace the in-memory deduper. Give each company its own key space.
    pub fn deduper(mut self, deduper: impl Deduper + 'static) -> Self {
        self.0.dedup = Arc::new(deduper);
        self
    }

    /// How long a claim survives a dropped handler. Default [`DEFAULT_LEASE`].
    pub fn dedup_lease(mut self, lease: Duration) -> Self {
        self.0.lease = lease;
        self
    }

    /// Limit the raw JSON body. Default [`DEFAULT_MAX_BODY_BYTES`].
    pub fn max_body_bytes(mut self, max: usize) -> Self {
        self.0.max_body = max;
        self
    }

    /// Finish configuration.
    ///
    /// # Errors
    /// An empty signing key or lease outside [`MIN_LEASE`] through [`MAX_LEASE`].
    pub fn build(self) -> crate::Result<Receiver> {
        check_lease(self.0.lease)?;
        if self.0.signing_secret.expose_secret().trim().is_empty() {
            return Err(invalid("the webhook signing secret is empty"));
        }
        Ok(self.0)
    }
}

type BoxError = Box<dyn std::error::Error + Send + Sync + 'static>;

impl Receiver {
    /// Use the registered `signingSecret`. On each delivery `active_tokens`
    /// returns all unexpired `access_token` values from your token endpoint
    /// (e.g. `Option<Secret>` or `Vec<Secret>`). Accept each token for its
    /// full `expires_in` lifetime, even when another has been issued.
    /// An empty collection refuses access. Keep this lookup local and nonblocking.
    /// Keep `tokenSecret` and the bank API token separate from both values.
    ///
    /// # Errors
    /// Returns an invalid request error for a blank signing key.
    pub fn new<T: IntoIterator<Item = Secret>>(
        signing_secret: Secret,
        active_tokens: impl Fn() -> T + Send + Sync + 'static,
    ) -> crate::Result<Self> {
        Self::builder(signing_secret, active_tokens).build()
    }

    /// Configure the deduper, lease or body limit. Credentials as in [`Self::new`].
    pub fn builder<T: IntoIterator<Item = Secret>>(
        signing_secret: Secret,
        active_tokens: impl Fn() -> T + Send + Sync + 'static,
    ) -> ReceiverBuilder {
        ReceiverBuilder(Self {
            signing_secret,
            accepts_token: Arc::new(move |token| {
                // Check every active token during rotation.
                let mut matched = subtle::Choice::from(0);
                for expected in active_tokens() {
                    matched |= expected.expose_secret().as_bytes().ct_eq(token.as_bytes());
                }
                bool::from(matched)
            }),
            dedup: Arc::new(MemoryDeduper::new()),
            lease: DEFAULT_LEASE,
            max_body: DEFAULT_MAX_BODY_BYTES,
        })
    }

    /// Verify the exact body and run the handler once per event (see
    /// [`WebhookEvent`]'s dedup key), [`Unparsed`](WebhookEvent::Unparsed) ones too.
    /// Return 2xx on success (including duplicates) and [`WebhookError::status`]
    /// on failure. Return handler success only after durable storage.
    ///
    /// # Errors
    /// Verification or claim errors as in [`Self::receive`]. Handler errors
    /// release the claim and return [`WebhookError::Handler`] (500), so the bank
    /// delivers the event again.
    pub async fn handle<F, Fut, E>(
        &self,
        headers: &HeaderMap,
        body: &[u8],
        handler: F,
    ) -> Result<(), WebhookError>
    where
        F: FnOnce(WebhookEvent) -> Fut,
        Fut: Future<Output = Result<(), E>>,
        E: Into<BoxError>,
    {
        let event = self.verify(headers, body, Timestamp::now().as_second())?;
        handle_with(&*self.dedup, event, self.lease, handler).await
    }

    /// Verify and claim. Call [`Pending::confirm`] after durable storage or
    /// [`Pending::release`] on failure. A dropped claim expires after the lease.
    ///
    /// # Errors
    /// Oversized request (413), authentication, signature or timestamp failure
    /// (401), a content type other than `application/json` (400), or busy or
    /// unavailable deduper (503). The bank does not retry 401, 400 or 413. A signed
    /// body that cannot be read is no error: it is [`WebhookEvent::Unparsed`].
    pub async fn receive(
        &self,
        headers: &HeaderMap,
        body: &[u8],
    ) -> Result<Delivery<Pending<WebhookEvent>>, WebhookError> {
        let event = self.verify(headers, body, Timestamp::now().as_second())?;
        claim(Arc::clone(&self.dedup), event, self.lease).await
    }

    fn verify(
        &self,
        headers: &HeaderMap,
        body: &[u8],
        now: i64,
    ) -> Result<WebhookEvent, WebhookError> {
        check_body_size(body, self.max_body)?;
        let header = |name: &'static str| {
            let mut values = headers.get_all(name).iter();
            let value = values.next().ok_or(SignatureError::Missing)?;
            if values.next().is_some() {
                return Err(SignatureError::Malformed);
            }
            value.to_str().map_err(|_| SignatureError::Malformed)
        };
        let token = bearer(header("authorization")?).ok_or(SignatureError::Malformed)?;
        if !(self.accepts_token)(token) {
            return Err(SignatureError::Mismatch.into());
        }
        let media = header("content-type")?
            .split(';')
            .next()
            .unwrap_or_default();
        if !media.trim().eq_ignore_ascii_case("application/json") {
            return Err(InvalidBody::new("expected application/json").into());
        }
        let event = header("x-bank-event-id")?;
        let delivery = header("x-bank-delivery-id")?;
        let kind = header("x-bank-event-type")?;
        let time = header("x-bank-timestamp")?;
        if header("x-bank-signature-version")? != "1"
            || [event, delivery]
                .iter()
                .any(|id| id.len() != 36 || uuid::Uuid::try_parse(id).is_err())
            || !valid_payment_type(kind)
            || !time.bytes().all(|b| b.is_ascii_digit())
        {
            return Err(SignatureError::Malformed.into());
        }
        let seconds = time.parse::<i64>().map_err(|_| SignatureError::Malformed)?;
        if seconds.abs_diff(now) > 300 {
            return Err(SignatureError::Mismatch.into());
        }
        let timestamp = Timestamp::from_second(seconds).map_err(|_| SignatureError::Malformed)?;
        verify_signature(
            &self.signing_secret,
            [time, event, delivery, kind],
            body,
            header("x-bank-signature")?,
        )?;
        // Signed by the bank from here on: whatever the body holds, it is delivered.
        // What the SDK cannot read, or reads with a value it does not know, is reported
        // (`monobank_core::report`: names and JSON types only).
        let watch = monobank_core::report::DecodeWatch::start();
        let parsed = serde_json::from_slice::<Payload>(body);
        let unknown = watch.saw_unknown();
        drop(watch);
        let failed = (!matches!(&parsed, Ok(Payload { payment, .. })
            if !payment.id.as_str().trim().is_empty() && !payment.status.as_str().trim().is_empty()))
        .then_some(monobank_core::report::Action::Answered200ToOnUnparsed);
        // No client of its own: a receiver checks a token, so reports go direct.
        monobank_core::report::webhook::<Payload>(
            "webhook:business",
            &monobank_core::report::Via::DIRECT,
            headers,
            body,
            200,
            failed,
            unknown,
        );
        // An empty id or status would make a dedup key that every such payment shares.
        match parsed {
            Ok(Payload { payment, .. })
                if !payment.id.as_str().trim().is_empty()
                    && !payment.status.as_str().trim().is_empty() =>
            {
                Ok(WebhookEvent::Payment(PaymentEvent {
                    event_id: event.into(),
                    delivery_id: delivery.into(),
                    kind: kind.into(),
                    timestamp,
                    payment,
                }))
            }
            _ => Ok(WebhookEvent::Unparsed(UnparsedEvent::new(
                body,
                event.into(),
                delivery.into(),
                kind.into(),
                timestamp,
            ))),
        }
    }

    /// Mount at the registered hook URL. The POST task survives a disconnect.
    /// A handler panic releases its claim for a retry.
    #[cfg(feature = "axum")]
    pub fn into_router<F, Fut, E>(self, handler: F) -> axum::Router
    where
        F: Fn(WebhookEvent) -> Fut + Clone + Send + Sync + 'static,
        Fut: Future<Output = Result<(), E>> + Send + 'static,
        E: Into<BoxError> + Send + 'static,
    {
        use axum::{body::Bytes, extract::DefaultBodyLimit, routing::post};
        let limit = self.max_body;
        let endpoint = move |headers: HeaderMap, body: Bytes| {
            let receiver = self.clone();
            let handler = handler.clone();
            async move {
                // The outer task owns the claim even when the client disconnects.
                // The inner task turns handler panics into ordinary failures.
                tokio::spawn(async move {
                    receiver
                        .handle(&headers, &body, move |event| async move {
                            tokio::spawn(async move { handler(event).await })
                                .await
                                .map_err(BoxError::from)?
                                .map_err(Into::into)
                        })
                        .await
                })
                .await
                .map_err(WebhookError::handler)?
            }
        };
        axum::Router::new()
            .route("/", post(endpoint))
            .layer(DefaultBodyLimit::max(limit))
    }
}

/// The token of an `Authorization: Bearer <token>` header. The scheme is
/// case-insensitive (RFC 9110, section 11.1), and one or more spaces may follow it
/// (`1*SP`, section 11.4); the token must not be blank.
fn bearer(value: &str) -> Option<&str> {
    let (scheme, token) = value.split_once(' ')?;
    let token = token.trim_start_matches(' ');
    (scheme.eq_ignore_ascii_case("bearer") && !token.trim().is_empty()).then_some(token)
}

// The signed fields are dot-separated. Require exactly one namespace
// separator so a new event name cannot shift the boundary with the body.
fn valid_payment_type(kind: &str) -> bool {
    kind.strip_prefix("payment.").is_some_and(|suffix| {
        !suffix.is_empty()
            && suffix
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
    })
}

fn verify_signature(
    key: &Secret,
    fields: [&str; 4],
    body: &[u8],
    signature: &str,
) -> Result<(), SignatureError> {
    if signature.len() != 64
        || !signature
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    {
        return Err(SignatureError::Malformed);
    }
    let mut tag = [0u8; 32];
    for (byte, pair) in tag.iter_mut().zip(signature.as_bytes().as_chunks::<2>().0) {
        let hex = std::str::from_utf8(pair).map_err(|_| SignatureError::Malformed)?;
        *byte = u8::from_str_radix(hex, 16).map_err(|_| SignatureError::Malformed)?;
    }
    let mut mac = Hmac::<Sha256>::new_from_slice(key.expose_secret().as_bytes())
        .map_err(|_| SignatureError::Malformed)?;
    for field in fields {
        mac.update(field.as_bytes());
        mac.update(b".");
    }
    mac.update(body);
    mac.verify_slice(&tag).map_err(|_| SignatureError::Mismatch)
}
