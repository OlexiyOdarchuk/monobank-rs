//! Receive payment events at the HTTPS URL registered with
//! [`save_webhook`](crate::Client::save_webhook).
//!
//! The [corp-api protocol](https://corp-api.monobank.ua/docs/#tag/webhooks)
//! and its HMAC example are the basis of this receiver. Live behaviour has
//! not been confirmed. Your application supplies the token endpoint, keeps
//! the current `access_token` and its expiry, and limits the request body
//! before buffering it. The optional `axum` router applies the limit for you.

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

/// A verified event. The signed header identifiers are useful for auditing.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct Event {
    /// Event identifier.
    pub event_id: EventId,
    /// Attempt identifier.
    pub delivery_id: DeliveryId,
    /// Direction from the company's point of view.
    pub kind: EventType,
    /// When the bank signed the event, in Unix seconds.
    pub timestamp: i64,
    /// Payment at the reported processing stage.
    pub payment: Payment,
}

impl DedupKey for Event {
    fn dedup_key(&self) -> Option<Cow<'_, str>> {
        // Retries can have fresh UUIDs. Escape both components so a future
        // status containing '|' cannot collide with a different payment.
        let escape = |s: &str| s.replace('%', "%25").replace('|', "%7C");
        Some(Cow::Owned(format!(
            "{}|{}",
            escape(self.payment.id.as_str()),
            escape(self.payment.status.as_str())
        )))
    }
}

#[derive(Deserialize)]
struct Payload {
    version: u32,
    payment: Payment,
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
    /// Three uppercase ISO letters. Use [`Currency::from_alpha3`](crate::Currency::from_alpha3)
    /// to look up the currency if known.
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
        f.debug_struct("Payment")
            .field("reverse", &self.reverse)
            .finish_non_exhaustive()
    }
}

/// Verifies `POST` deliveries and suppresses retries of each payment status.
/// Share one receiver (or its clones) per company. The default in-memory
/// deduper loses its history on restart. Persist the payment status in the
/// same transaction as any side effects and guard against out-of-order events.
///
/// ```no_run
/// use monobank_business::{Secret, webhook::{Receiver, Event, HeaderMap, WebhookError}};
/// # async fn enqueue(_: Event) -> Result<(), std::io::Error> { Ok(()) }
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

/// Settings for [`Receiver::builder`].
#[must_use]
pub struct ReceiverBuilder(Receiver);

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

    /// Verify the exact body and run the handler once per payment and status.
    /// Return 2xx on success (including duplicates) and [`WebhookError::status`]
    /// on failure. Return handler success only after durable storage.
    ///
    /// # Errors
    /// Verification or claim errors as in [`Self::receive`]. Handler errors
    /// release the claim and return [`WebhookError::Handler`].
    pub async fn handle<F, Fut, E>(
        &self,
        headers: &HeaderMap,
        body: &[u8],
        handler: F,
    ) -> Result<(), WebhookError>
    where
        F: FnOnce(Event) -> Fut,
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
    /// Oversized request (413), authentication or timestamp failure (401),
    /// invalid payload (400), or busy or unavailable deduper (503).
    pub async fn receive(
        &self,
        headers: &HeaderMap,
        body: &[u8],
    ) -> Result<Delivery<Pending<Event>>, WebhookError> {
        let event = self.verify(headers, body, Timestamp::now().as_second())?;
        claim(Arc::clone(&self.dedup), event, self.lease).await
    }

    fn verify(&self, headers: &HeaderMap, body: &[u8], now: i64) -> Result<Event, WebhookError> {
        check_body_size(body, self.max_body)?;
        let header = |name: &'static str| {
            let mut values = headers.get_all(name).iter();
            let value = values.next().ok_or(SignatureError::Missing)?;
            if values.next().is_some() {
                return Err(SignatureError::Malformed);
            }
            value.to_str().map_err(|_| SignatureError::Malformed)
        };
        let token = header("authorization")?
            .strip_prefix("Bearer ")
            .filter(|value| !value.trim().is_empty())
            .ok_or(SignatureError::Malformed)?;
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
        let timestamp = time.parse::<i64>().map_err(|_| SignatureError::Malformed)?;
        if timestamp.abs_diff(now) > 300 {
            return Err(SignatureError::Mismatch.into());
        }
        verify_signature(
            &self.signing_secret,
            [time, event, delivery, kind],
            body,
            header("x-bank-signature")?,
        )?;
        let Payload { version, payment } =
            serde_json::from_slice(body).map_err(InvalidBody::json)?;
        if version != 1
            || payment.id.as_str().trim().is_empty()
            || payment.status.as_str().trim().is_empty()
            || payment.currency_code.len() != 3
            || !payment
                .currency_code
                .bytes()
                .all(|b| b.is_ascii_uppercase())
        {
            return Err(InvalidBody::new("invalid payment event").into());
        }
        Ok(Event {
            event_id: event.into(),
            delivery_id: delivery.into(),
            kind: kind.into(),
            timestamp,
            payment,
        })
    }

    /// Mount at the registered hook URL. The POST task survives a disconnect.
    /// A handler panic releases its claim for a retry.
    #[cfg(feature = "axum")]
    pub fn into_router<F, Fut, E>(self, handler: F) -> axum::Router
    where
        F: Fn(Event) -> Fut + Clone + Send + Sync + 'static,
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
