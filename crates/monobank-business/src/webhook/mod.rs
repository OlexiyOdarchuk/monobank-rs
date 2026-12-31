//! Receive payment events at the HTTPS URL registered with
//! [`save_webhook`](crate::Client::save_webhook).
//!
//! The [corp-api protocol](https://corp-api.monobank.ua/docs/#tag/webhooks)
//! and its HMAC example are the basis of this receiver. Live behaviour has
//! not been confirmed. [`TokenEndpoint`] serves the token endpoint the bank asks for
//! an `access_token` (or bring your own and give the receiver its tokens). Limit the
//! request body before buffering it; the optional `axum` routers apply the limits for
//! you.
//!
//! The handler gets a [`WebhookEvent`]: a [`Payment`](WebhookEvent::Payment), or
//! [`Unparsed`](WebhookEvent::Unparsed) when the bank signed a body this SDK cannot
//! read or an event type it does not know. Both are answered 200 once the handler
//! succeeds and 500 when it fails.
//!
//! The bank waits 15 s for the answer and does not follow redirects (spec, tag
//! `webhooks`): serve the registered URL itself, keep the handler short, and hand
//! longer work to a queue.
//!
//! corp-api delivers an event again after a timeout or a connection error, a 3xx, a
//! 408, a 429 or a 5xx, and never after another 4xx. So the receiver answers 503 where
//! the same delivery can pass later: no access token to check it with, a valid
//! signature more than 300 s off this server's clock, a signature version this SDK
//! does not know. It answers 401 or 413 only where it never can: a token that is not
//! yours, a wrong signature, a body over the limit. [`Receiver`] has the full table.
//!
//! Per bank support (2026-12-24), the bank makes 5 delivery attempts, one every 4
//! minutes, ignores `Retry-After`, and stops sending once the receiver's token is
//! changed. The spec says the repeats come about every five minutes, and not to rely
//! on the exact interval or a fixed number of attempts.

use std::borrow::Cow;
use std::fmt;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use hmac::{Hmac, KeyInit as _, Mac as _};
pub use http::HeaderMap;
use jiff::Timestamp;
pub use monobank_core::SignatureError;
use monobank_core::report::Sighting;
pub use monobank_core::webhook::{
    Claim, ClaimToken, DEFAULT_LEASE, DEFAULT_MAX_BODY_BYTES, DedupKey, Deduper, Delivery,
    InvalidBody, MAX_LEASE, MIN_LEASE, MemoryDeduper, Pending, WebhookError, WebhookNotice,
};
use monobank_core::webhook::{
    Deliveries, NoticeHook, Origin, check_body_size, check_lease, has_repeated_key, within_limit,
};
use serde::Deserialize;
use serde::de::{self, Deserializer};
use serde_json::value::RawValue;
use sha2::{Digest as _, Sha256};
use subtle::ConstantTimeEq;
use tracing::Level;

use crate::common::invalid;
use crate::salary::SalaryRegistryId;
use crate::statement::{OperationStatus, StatementUltimateDebit};
use crate::{DecimalAmount, ExternalReference, Iban, PaymentId, Secret};

#[cfg(feature = "actix-web")]
mod with_actix;

#[cfg(test)]
mod tests;
mod token;
pub(crate) mod unparsed;

pub use token::{
    CredentialsProblem, IssuedToken, MAX_TOKEN_REQUEST_BYTES, MalformedTokenRequest,
    TOKEN_EXPIRES_IN, TokenCredentials, TokenEndpoint, TokenEndpointBuilder, TokenError,
};
pub use unparsed::UnparsedEvent;

monobank_core::id_type! {
    /// The bank's event identifier (`X-Bank-Event-Id`). It can change on retry.
    pub struct EventId;
}
monobank_core::id_type! {
    /// The bank's delivery attempt (`X-Bank-Delivery-Id`).
    ///
    /// Per bank support (2026-12-24), this id is new on every delivery attempt: tell
    /// repeats apart by the [`DedupKey`], never by the delivery id.
    pub struct DeliveryId;
}
monobank_core::id_type! {
    /// The payment's receipt (`receiptId`).
    pub struct ReceiptId;
}

monobank_core::string_enum! {
    /// The direction of a payment (`X-Bank-Event-Type`).
    ///
    /// A [`PaymentEvent`] is always `Incoming` or `Outgoing`. A signed
    /// `payment.<kind>` the spec does not list (a nonempty suffix of ASCII letters,
    /// digits, underscores or hyphens) comes as [`WebhookEvent::Unparsed`], its type
    /// kept in `Unknown`: what such a payment means for the company is not known, so
    /// it is not read as one. Before crediting funds, check for `Incoming`,
    /// [`OperationStatus::Done`] and `payment.reverse == false`. Handle reversals
    /// separately.
    pub enum EventType {
        /// Funds received on the company's account.
        Incoming = "payment.incoming",
        /// Funds debited from the company's account.
        Outgoing = "payment.outgoing",
    }
}

/// A verified delivery, as the handler gets it.
///
/// A signed body the SDK cannot read, or a signed event type it does not know, is no
/// error: it is [`Unparsed`](Self::Unparsed), answered 200 once the handler succeeds,
/// so the bank does not lose it.
#[derive(Clone, Debug)]
#[non_exhaustive]
#[allow(
    clippy::large_enum_variant,
    reason = "one event per request, moved once into the handler: a Box would only \
              make matching on it harder"
)]
pub enum WebhookEvent {
    /// A payment event (the spec's `WebhookEvent`).
    Payment(PaymentEvent),
    /// A signed event this SDK could not read: store its body and send its report.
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

/// The key under which the receiver's deduper remembers an event. The receiver puts
/// `business|` before it, so a store can also hold the events of other APIs:
///
/// - a [`Payment`](WebhookEvent::Payment):
///   `<payment.id>|<payment.status>|<payment.reverse>|<X-Bank-Event-Type>`, each part
///   with `%` and then `|` percent-encoded, such as
///   `payment_123|DONE|false|payment.incoming`. A redelivery repeats all four (its
///   event and delivery UUIDs and its time may be new), while a reversal with the same
///   id and status, or the incoming and the outgoing leg of a transfer between the
///   company's own accounts (which arrives as two events, per bank support,
///   2026-12-24), is another event;
/// - an [`Unparsed`](WebhookEvent::Unparsed) event:
///   `body|<X-Bank-Event-Type>|<hex SHA-256 of the body>`, the type escaped the same way.
impl DedupKey for WebhookEvent {
    fn dedup_key(&self) -> Option<Cow<'_, str>> {
        Some(Cow::Owned(match self {
            Self::Payment(event) => format!(
                "{}|{}|{}|{}",
                escape_key_part(event.payment.id.as_str()),
                escape_key_part(event.payment.status.as_str()),
                event.payment.reverse,
                escape_key_part(event.kind.as_str())
            ),
            Self::Unparsed(event) => event.dedup_key(),
        }))
    }

    /// The payment id: the states of one payment are handled in turn. `None` for an
    /// `Unparsed` event, whose payment is not known.
    fn serial_key(&self) -> Option<Cow<'_, str>> {
        match self {
            Self::Payment(event) => Some(Cow::Borrowed(event.payment.id.as_str())),
            Self::Unparsed(_) => None,
        }
    }
}

/// One part of a dedup key. `%` goes first: second, it would also escape the `%7C`
/// just written.
fn escape_key_part(part: &str) -> String {
    part.replace('%', "%25").replace('|', "%7C")
}

/// A verified payment event. The signed header identifiers are useful for auditing.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct PaymentEvent {
    /// Event identifier.
    pub event_id: EventId,
    /// Attempt identifier.
    pub delivery_id: DeliveryId,
    /// Direction from the company's point of view: [`EventType::Incoming`] or
    /// [`EventType::Outgoing`].
    pub kind: EventType,
    /// When the bank signed the event (`X-Bank-Timestamp`).
    pub timestamp: Timestamp,
    /// Payment at the reported processing stage.
    pub payment: Payment,
}

/// The body. `version` is not checked: the spec asks receivers to ignore unknown fields so
/// later compatible versions keep working, and a refused event would be lost. It is named
/// so a report does not call it new.
#[derive(Deserialize)]
pub(crate) struct Payload {
    payment: Payment,
    #[serde(default, rename = "version")]
    _version: Option<de::IgnoredAny>,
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
    #[serde(deserialize_with = "seconds")]
    pub time: Timestamp,
    /// When the payment completed.
    #[serde(default, deserialize_with = "seconds_option")]
    pub completed_time: Option<Timestamp>,
    /// Payment purpose.
    pub description: Option<String>,
    /// Exact amount in major currency units. The spec gives a JSON number; a number
    /// written as a JSON string is read too.
    #[serde(deserialize_with = "amount")]
    pub amount: DecimalAmount,
    /// The currency as the bank writes it, three uppercase ISO letters in the spec
    /// (`UAH`). Kept as sent, in any form, so a new form never loses the event; parse it
    /// as a [`Currency`](crate::Currency) to look it up. Never blank and never a number
    /// that is no code (`"0"`, `"1000"`): such an event is [`WebhookEvent::Unparsed`].
    /// Other odd text is not refused (`"980 "`, `"0.0"`, `"1e3"`, a name the SDK does not
    /// know), so before crediting money compare the text with the currency you expect.
    #[serde(deserialize_with = "currency_code")]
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

/// A currency that is not blank and, when it is a number, a code.
fn currency_code<'de, D: Deserializer<'de>>(deserializer: D) -> Result<String, D::Error> {
    let text: String = crate::common::not_blank(deserializer)?;
    if is_number_but_no_code(&text) {
        return Err(de::Error::custom("a number that is no currency code"));
    }
    Ok(text)
}

/// Whether `text` is a whole number, signed or not, that no currency has: 0, one above 999
/// or one with a sign. Letters are not looked at: the bank may send a name this version
/// does not know.
fn is_number_but_no_code(text: &str) -> bool {
    let digits = text.trim_start_matches(['+', '-']);
    !digits.is_empty()
        && digits.bytes().all(|b| b.is_ascii_digit())
        && text.parse::<crate::Currency>().is_err()
}

/// `payment.time`: an integer number of seconds, read from the number's text, because
/// `serde_json` reads `-0` as a float, and `-0` is the integer 0 (JSON's grammar allows
/// it).
fn seconds<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Timestamp, D::Error> {
    let raw = <Box<RawValue>>::deserialize(deserializer)?;
    seconds_of(raw.get()).ok_or_else(|| de::Error::custom("expected an integer time"))
}

/// `payment.completedTime`, as [`seconds`], or `null`.
fn seconds_option<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<Timestamp>, D::Error> {
    Option::<Box<RawValue>>::deserialize(deserializer)?
        .map(|raw| {
            seconds_of(raw.get()).ok_or_else(|| de::Error::custom("expected an integer time"))
        })
        .transpose()
}

/// The time of a JSON value's text, if it is an integer within `Timestamp`'s range.
/// A JSON number has no `+` and no leading zero, so `parse` takes exactly the integers.
fn seconds_of(text: &str) -> Option<Timestamp> {
    Timestamp::from_second(text.parse::<i64>().ok()?).ok()
}

/// `payment.amount`: a JSON number, or a JSON number written in a string. A string
/// that is not one by JSON's grammar (`"007"`, `" 12"`) is refused: the spec gives a
/// number, and an amount is not guessed.
fn amount<'de, D: Deserializer<'de>>(deserializer: D) -> Result<DecimalAmount, D::Error> {
    let raw = <Box<RawValue>>::deserialize(deserializer)?;
    let text = raw.get();
    if text.starts_with('"') {
        let inner = serde_json::from_str::<String>(text)
            .map_err(|_| de::Error::custom("expected a number"))?;
        if !is_json_number(&inner) {
            return Err(de::Error::custom("expected a number"));
        }
    }
    serde_json::from_str::<DecimalAmount>(text)
        .map_err(|_| de::Error::custom("expected a decimal number"))
}

/// Whether `text` is a JSON number by RFC 8259's grammar (section 6), with nothing
/// around it: `-? (0 | [1-9][0-9]*) (.[0-9]+)? ([eE][+-]?[0-9]+)?`.
fn is_json_number(text: &str) -> bool {
    let bytes = text.as_bytes();
    let mut at = 0;
    let digits = |at: &mut usize| {
        let start = *at;
        while bytes.get(*at).is_some_and(u8::is_ascii_digit) {
            *at += 1;
        }
        *at - start
    };
    if bytes.get(at) == Some(&b'-') {
        at += 1;
    }
    match bytes.get(at) {
        Some(b'0') => at += 1,
        Some(b'1'..=b'9') => {
            digits(&mut at);
        }
        _ => return false,
    }
    if bytes.get(at) == Some(&b'.') {
        at += 1;
        if digits(&mut at) == 0 {
            return false;
        }
    }
    if matches!(bytes.get(at), Some(b'e' | b'E')) {
        at += 1;
        if matches!(bytes.get(at), Some(b'+' | b'-')) {
            at += 1;
        }
        if digits(&mut at) == 0 {
            return false;
        }
    }
    at == bytes.len()
}

/// What `active_tokens` of [`Receiver::new`] returns: the `access_token` values your
/// token endpoint issued that have not expired, or an error when they cannot be read.
///
/// Implemented for `Option<Secret>`, `Vec<Secret>`, `[Secret; N]` and
/// `Result<T, E>` of any of them, `E` any error. Other collections and iterators
/// (`HashSet<Secret>`, `vec::IntoIter<Secret>`, a `map` over your records) are not:
/// end the closure with `.collect::<Vec<_>>()`. (One impl for every `IntoIterator`
/// would overlap with the one for `Result`, which is an iterator too.) An error, or no token that is not
/// blank, answers 503 ([`WebhookError::TokensUnavailable`]), so the bank delivers the
/// event again once a token is known; a token that is not among them answers 401.
pub trait ActiveTokens {
    /// The tokens, or why they could not be read.
    ///
    /// # Errors
    ///
    /// Whatever kept the tokens from being read. It goes to
    /// [`on_rejected`](ReceiverBuilder::on_rejected) as the source of
    /// [`WebhookError::TokensUnavailable`] (never to the logs), so keep tokens out of
    /// it.
    fn into_tokens(self) -> Result<Vec<Secret>, BoxError>;
}

impl ActiveTokens for Option<Secret> {
    fn into_tokens(self) -> Result<Vec<Secret>, BoxError> {
        Ok(self.into_iter().collect())
    }
}

impl ActiveTokens for Vec<Secret> {
    fn into_tokens(self) -> Result<Vec<Secret>, BoxError> {
        Ok(self)
    }
}

impl<const N: usize> ActiveTokens for [Secret; N] {
    fn into_tokens(self) -> Result<Vec<Secret>, BoxError> {
        Ok(self.into())
    }
}

impl<T: ActiveTokens, E: Into<BoxError>> ActiveTokens for Result<T, E> {
    fn into_tokens(self) -> Result<Vec<Secret>, BoxError> {
        self.map_err(Into::into)?.into_tokens()
    }
}

type BoxError = Box<dyn std::error::Error + Send + Sync + 'static>;

/// What [`ReceiverBuilder::on_rejected`] keeps.
type RejectionHook = Arc<dyn Fn(&WebhookError) + Send + Sync + 'static>;

/// What a lookup of the active tokens gives.
type Tokens = Result<Vec<Secret>, BoxError>;

/// What a receiver keeps of `active_tokens`, asynchronous or not.
type TokenSource =
    Arc<dyn Fn() -> Pin<Box<dyn Future<Output = Tokens> + Send>> + Send + Sync + 'static>;

/// How long a lookup of the active tokens may take, as in go-monobank-sdk: 3 s of the
/// bank's 15.
const TOKENS_TIMEOUT: Duration = Duration::from_secs(3);

/// What was checked of a delivery before its body: everything but the signature, which
/// covers the body too. Nothing is taken from it until the signature holds. Hidden: glue
/// for the hosts that read the body themselves (the Laravel package).
#[doc(hidden)]
pub struct CheckedHead {
    event: String,
    delivery: String,
    kind: String,
    time: String,
    signature: String,
    /// `time` as a number.
    seconds: i64,
    /// This server's clock when the delivery arrived.
    arrived: i64,
}

/// Verifies `POST` deliveries and suppresses redeliveries of each event (see
/// [`WebhookEvent`]'s dedup key).
///
/// **One run at a time.** A repeat of an event that comes while the first delivery is
/// handled waits for it, as long as its own request lives, and gets its result: 200 if
/// the handler succeeded, a run of its own if it failed.
/// A direct [`handle`](Self::handle) or [`receive`](Self::receive) does not see its request
/// end, so it waits 3 s at most from its start, then returns
/// [`WebhookError::InProgress`] (503); another state of the same object, too. Two states of one payment are
/// handled one after the other; this orders nothing. An event that was handled but that
/// the deduper could not record is remembered, the last 1024 of them, and not handled
/// again. All that holds inside one process, and for a [`Pending`] from `receive` only
/// until its lease ends; between processes and across a restart
/// there is the deduper's claim alone, and a delivery to another process while it holds
/// is answered 503 ([`WebhookError::InProgress`]).
///
/// Share one receiver (or its clones) per company. The
/// default in-memory deduper loses its history on restart. Persist the payment status
/// in the same transaction as any side effects and guard against out-of-order events.
///
/// A delivery is checked in this order, and the first check that fails gives the
/// answer. The ready routes (`into_router`, `into_actix_resource`) check the token and
/// the form of the headers before they read the body, so a stranger's body is not read at
/// all; `handle` and `receive` get a body that was read, and look at its size first.
/// corp-api delivers again after a 408 or a 5xx and never after another 4xx,
/// so a 401 or a 413 loses that event for good: keep the clock synced and accept each
/// token for its whole lifetime.
///
/// | Check | Fails with | Status |
/// |---|---|---|
/// | One `Authorization: Bearer <token>` header | [`WebhookError::Signature`] | 401 |
/// | One `X-Bank-Signature-Version` of letters, digits, `.`, `_` or `-` | [`WebhookError::Signature`] | 401 |
/// | The other `X-Bank-*` headers are there once and well formed, if that version is `1` | [`WebhookError::Signature`] | 401 |
/// | `active_tokens` answered (within 3 s, if asynchronous) and gave a token that is not blank | [`WebhookError::TokensUnavailable`] | 503 |
/// | The bearer token is one of them | [`WebhookError::Signature`] | 401 |
/// | That version is `1`, the only one this SDK knows | [`WebhookError::UnsupportedVersion`] | 503 |
/// | The body is at most [`max_body_bytes`](ReceiverBuilder::max_body_bytes) (first in `handle` and `receive`) | [`WebhookError::TooLarge`] | 413 |
/// | The body arrived whole (the ready routes, or [`Receiver::refuse_incomplete_body`]) | [`WebhookError::IncompleteBody`] | 408 |
/// | `X-Bank-Signature` is the HMAC under one of the signing secrets | [`WebhookError::Signature`] | 401 |
/// | `X-Bank-Timestamp`, which that HMAC covers, is within 300 s of this server's clock at the delivery's arrival | [`WebhookError::OutsideWindow`] | 503 |
/// | No other process is handling the event, and the request did not end, nor a direct call's 3 s, while it waited for this one ([`Deduper`]) | [`WebhookError::InProgress`] | 503 |
/// | The deduper's store answers | [`WebhookError::Deduper`] | 503 |
/// | Your handler (in `handle`) | [`WebhookError::Handler`] | 500 |
///
/// `Content-Type` refuses nothing: one other than `application/json` is logged at
/// `debug`, and the signature and the body decide. A signed body the SDK cannot read,
/// or a signed `X-Bank-Event-Type` it does not know, is
/// [`WebhookEvent::Unparsed`], answered like any event.
///
/// The ready routes answer a refusal with the JSON body the spec suggests,
/// `{"error":"invalid signature"}`: a fixed text per variant ([`refusal`] makes the same
/// answer for a server of your own).
///
/// Every failure of `handle`, `receive` and `into_router` is logged as a `tracing`
/// event with its variant and status only (no body, no token, no error text): `debug`
/// for what anyone can cause (401, 413, 408, a delivery in progress), `error` for an
/// unknown signature version, `warn` for the rest. To count or alert on them, give
/// [`on_rejected`](ReceiverBuilder::on_rejected).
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
    inner: Arc<Inner>,
}

struct Inner {
    signing_secrets: Vec<Secret>,
    active_tokens: TokenSource,
    deliveries: Deliveries,
    /// Zero for none.
    handler_timeout: Duration,
    max_body: usize,
    body_timeout: Duration,
    on_rejected: Option<RejectionHook>,
}

// The signing secrets and the tokens stay out: only the settings.
impl fmt::Debug for Receiver {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Receiver")
            .field("signing_secrets", &self.inner.signing_secrets.len())
            .field("dedup_lease", &self.inner.deliveries.lease())
            .field("handler_timeout", &self.inner.handler_timeout)
            .field("max_body_bytes", &self.inner.max_body)
            .field("body_timeout", &self.inner.body_timeout)
            .field("on_rejected", &self.inner.on_rejected.is_some())
            .field("on_notice", &self.inner.deliveries.hears_notices())
            .finish_non_exhaustive()
    }
}

/// Settings for [`Receiver::builder`].
#[must_use]
pub struct ReceiverBuilder {
    signing_secrets: Vec<Secret>,
    active_tokens: TokenSource,
    dedup: Option<Arc<dyn Deduper>>,
    lease: Duration,
    handler_timeout: Duration,
    max_body: usize,
    body_timeout: Duration,
    on_rejected: Option<RejectionHook>,
    on_notice: Option<NoticeHook>,
}

impl fmt::Debug for ReceiverBuilder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ReceiverBuilder")
            .field("signing_secrets", &self.signing_secrets.len())
            .field("dedup_lease", &self.lease)
            .field("handler_timeout", &self.handler_timeout)
            .field("max_body_bytes", &self.max_body)
            .field("body_timeout", &self.body_timeout)
            .field("on_rejected", &self.on_rejected.is_some())
            .field("on_notice", &self.on_notice.is_some())
            .finish_non_exhaustive()
    }
}

impl ReceiverBuilder {
    /// Replace the in-memory deduper. Give each company its own key space.
    pub fn deduper(mut self, deduper: impl Deduper + 'static) -> Self {
        self.dedup = Some(Arc::new(deduper));
        self
    }

    /// How long a claim survives a dropped handler. Default [`DEFAULT_LEASE`]. A
    /// handler that outlives it (logged as a `warn`) still runs once in this process, but
    /// another process may run the event too.
    pub fn dedup_lease(mut self, lease: Duration) -> Self {
        self.lease = lease;
        self
    }

    /// How long the handler may run. Default: [`Duration::ZERO`], no limit.
    ///
    /// Past the limit the handler's future is dropped where it waits, the event is
    /// released and the answer is 500, so a redelivery runs it again. Set it only if
    /// the handler can stop at any `await` without leaving work half done; what it
    /// spawned goes on. Without a limit, one that never ends holds the event (and
    /// [`wait_for_handlers`](Receiver::wait_for_handlers)) for as long as the process
    /// lives. [`receive`](Receiver::receive) has no handler, so no limit either.
    pub fn handler_timeout(mut self, timeout: Duration) -> Self {
        self.handler_timeout = timeout;
        self
    }

    /// Limit the raw JSON body. Default [`DEFAULT_MAX_BODY_BYTES`].
    ///
    /// A body over the limit is logged at `debug` only (anyone can send one), so a
    /// limit set too small shows up only through [`on_rejected`](Self::on_rejected) or
    /// `debug` logs.
    pub fn max_body_bytes(mut self, max: usize) -> Self {
        self.max_body = max;
        self
    }

    /// Time to read the whole body in the ready axum and actix-web routes.
    /// The default is 10 seconds from the first read. [`Duration::ZERO`] disables
    /// this limit. Expiry is logged and reported to [`on_rejected`](Self::on_rejected)
    /// as an incomplete body (408). The limit excludes processing and does not
    /// apply when your server reads the body itself.
    pub fn body_timeout(mut self, timeout: Duration) -> Self {
        self.body_timeout = timeout;
        self
    }

    /// Accept deliveries signed with this `signingSecret` too. While
    /// [`save_webhook`](crate::Client::save_webhook) replaces the secret, the bank and
    /// your service do not switch at the same moment, and a delivery refused for its
    /// signature never comes again: give the old and the new secret, and drop the old
    /// one once the new one is registered. Each secret must not be blank.
    #[doc(alias = "signingSecret")]
    pub fn add_signing_secret(mut self, secret: Secret) -> Self {
        self.signing_secrets.push(secret);
        self
    }

    /// Calls `hook` with every failure of [`handle`](Receiver::handle),
    /// [`receive`](Receiver::receive), `into_router` (feature `axum`) and
    /// `into_actix_resource` (feature `actix-web`; a body over the limit or one that did
    /// not arrive whole, refused while it is read, and a
    /// panic outside your handler included), before it is answered: to count them in
    /// your metrics or to alert on them. Unset by default; the failures are logged
    /// either way (see [`Receiver`]).
    ///
    /// [`WebhookError::status`] gives the answer, and matching the variant tells what
    /// went wrong. Its `Display` is safe to log as long as the errors of your handler,
    /// your deduper and your `active_tokens` are; the body is never in it.
    ///
    /// The hook runs inside the request, once per failure: keep it quick and do not
    /// block in it. A panic in it is caught and logged as a `warn` (without its
    /// message), and the answer stays what it was.
    ///
    /// ```
    /// use std::sync::Arc;
    /// use std::sync::atomic::{AtomicU64, Ordering};
    ///
    /// use monobank_business::Secret;
    /// use monobank_business::webhook::{Receiver, WebhookError};
    ///
    /// # fn run() -> monobank_business::Result<()> {
    /// let stuck = Arc::new(AtomicU64::new(0));
    /// let counter = Arc::clone(&stuck);
    /// let receiver = Receiver::builder(Secret::new("signing secret"), || {
    ///     vec![Secret::new("access token")]
    /// })
    /// .on_rejected(move |error: &WebhookError| {
    ///     // The bank will deliver these again: alert before it gives up.
    ///     if error.status() == 503 {
    ///         counter.fetch_add(1, Ordering::Relaxed);
    ///     }
    /// })
    /// .build()?;
    /// # let _ = receiver;
    /// # Ok(())
    /// # }
    /// ```
    pub fn on_rejected(mut self, hook: impl Fn(&WebhookError) + Send + Sync + 'static) -> Self {
        self.on_rejected = Some(Arc::new(hook));
        self
    }

    /// Calls `hook` with what the receiver did not refuse a delivery for and that still
    /// asks for a look: a handled event the deduper could not record
    /// ([`WebhookNotice::NotRecorded`]), a claim it could not free
    /// ([`WebhookNotice::NotReleased`]). Unset by default; they are logged either way.
    ///
    /// It runs inside the delivery, as [`on_rejected`](Self::on_rejected): keep it quick
    /// and do not block in it. A panic in it is caught and logged.
    pub fn on_notice(mut self, hook: impl Fn(&WebhookNotice) + Send + Sync + 'static) -> Self {
        self.on_notice = Some(Arc::new(hook));
        self
    }

    /// Finish configuration.
    ///
    /// # Errors
    /// A blank signing secret or a lease outside [`MIN_LEASE`] through [`MAX_LEASE`].
    pub fn build(self) -> crate::Result<Receiver> {
        check_lease(self.lease)?;
        if self
            .signing_secrets
            .iter()
            .any(|secret| secret.expose_secret().trim().is_empty())
        {
            return Err(invalid("a webhook signing secret is empty"));
        }
        Ok(Receiver {
            inner: Arc::new(Inner {
                signing_secrets: self.signing_secrets,
                active_tokens: self.active_tokens,
                deliveries: Deliveries::new(
                    self.dedup.unwrap_or_else(|| Arc::new(MemoryDeduper::new())),
                    self.lease,
                    "business",
                    self.on_notice,
                ),
                handler_timeout: self.handler_timeout,
                max_body: self.max_body,
                body_timeout: self.body_timeout,
                on_rejected: self.on_rejected,
            }),
        })
    }
}

impl Receiver {
    /// Use the registered `signingSecret` (more of them with
    /// [`add_signing_secret`](ReceiverBuilder::add_signing_secret)). On each delivery
    /// `active_tokens` returns all unexpired `access_token` values from your token
    /// endpoint ([`TokenEndpoint::active_tokens`] for the SDK's own;
    /// `Option<Secret>`, `Vec<Secret>`, or a `Result` of either when the
    /// lookup can fail; see [`ActiveTokens`]). Accept each token for its full
    /// `expires_in` lifetime, even when another has been issued. A failed lookup or
    /// no token answers 503, so the bank delivers again. Keep this lookup local and
    /// nonblocking; for one that asks a store, use
    /// [`builder_async`](Self::builder_async). Keep `tokenSecret` and the bank API token separate from both
    /// values.
    ///
    /// # Errors
    /// Returns an invalid request error for a blank signing key.
    pub fn new<T: ActiveTokens>(
        signing_secret: Secret,
        active_tokens: impl Fn() -> T + Send + Sync + 'static,
    ) -> crate::Result<Self> {
        Self::builder(signing_secret, active_tokens).build()
    }

    /// Configure more signing secrets, the deduper, the lease, the body limit or a
    /// hook for rejected deliveries. Credentials as in [`Self::new`].
    pub fn builder<T: ActiveTokens>(
        signing_secret: Secret,
        active_tokens: impl Fn() -> T + Send + Sync + 'static,
    ) -> ReceiverBuilder {
        Self::builder_async(signing_secret, move || {
            std::future::ready(active_tokens().into_tokens())
        })
    }

    /// [`builder`](Self::builder) with an asynchronous `active_tokens`, for tokens kept in
    /// a database or another service. It runs for every delivery that carries a bearer
    /// token and well-formed `X-Bank-*` headers, before its body and signature are
    /// checked, so keep it cheap. It has 3 s:
    /// after that the delivery is answered 503 ([`WebhookError::TokensUnavailable`]) and
    /// the bank sends it again.
    ///
    /// ```
    /// use monobank_business::Secret;
    /// use monobank_business::webhook::Receiver;
    ///
    /// /// The tokens that have not expired, from your store.
    /// async fn tokens_in_force() -> Result<Vec<Secret>, std::io::Error> {
    ///     Ok(vec![Secret::new("access token")])
    /// }
    ///
    /// # fn run() -> monobank_business::Result<()> {
    /// let receiver =
    ///     Receiver::builder_async(Secret::new("signing secret"), tokens_in_force).build()?;
    /// # let _ = receiver;
    /// # Ok(())
    /// # }
    /// # run().unwrap();
    /// ```
    pub fn builder_async<T, Fut>(
        signing_secret: Secret,
        active_tokens: impl Fn() -> Fut + Send + Sync + 'static,
    ) -> ReceiverBuilder
    where
        T: ActiveTokens,
        Fut: Future<Output = T> + Send + 'static,
    {
        ReceiverBuilder {
            signing_secrets: vec![signing_secret],
            active_tokens: Arc::new(move || {
                let tokens = active_tokens();
                Box::pin(async move { tokens.await.into_tokens() })
            }),
            dedup: None,
            lease: DEFAULT_LEASE,
            handler_timeout: Duration::ZERO,
            max_body: DEFAULT_MAX_BODY_BYTES,
            body_timeout: monobank_core::webhook::DEFAULT_BODY_TIMEOUT,
            on_rejected: None,
            on_notice: None,
        }
    }

    /// Verify the exact body and run the handler once per event (see
    /// [`WebhookEvent`]'s dedup key), [`Unparsed`](WebhookEvent::Unparsed) ones too.
    /// Return 2xx on success (including duplicates) and [`WebhookError::status`]
    /// on failure. Return handler success only after durable storage, within the
    /// bank's 15 s.
    ///
    /// # Panics
    ///
    /// Outside a tokio runtime with time enabled.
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
        let origin = self.inner.deliveries.direct();
        let head = async {
            check_body_size(body, self.inner.max_body)?;
            self.head(headers).await
        }
        .await
        .inspect_err(|error| self.rejected(error))?;
        let limit = self.inner.handler_timeout;
        let handler = |event| within_limit(limit, handler, event);
        self.run(&head, headers, body, origin, handler).await
    }

    /// The checks before the body, reported as the failures of [`handle`](Self::handle).
    /// Hidden: for a host that reads the body itself and wants it unread until these
    /// pass, as the ready routes do. Then [`__handle_checked`](Self::__handle_checked).
    ///
    /// # Errors
    /// The rows of [`Receiver`]'s table above the body's.
    #[doc(hidden)]
    pub async fn __check_head(&self, headers: &HeaderMap) -> Result<CheckedHead, WebhookError> {
        self.head(headers)
            .await
            .inspect_err(|error| self.rejected(error))
    }

    /// The rest of [`handle`](Self::handle) after [`__check_head`](Self::__check_head).
    ///
    /// # Errors
    /// As `handle`.
    #[doc(hidden)]
    pub async fn __handle_checked<F, Fut, E>(
        &self,
        head: &CheckedHead,
        headers: &HeaderMap,
        body: &[u8],
        handler: F,
    ) -> Result<(), WebhookError>
    where
        F: FnOnce(WebhookEvent) -> Fut,
        Fut: Future<Output = Result<(), E>>,
        E: Into<BoxError>,
    {
        let limit = self.inner.handler_timeout;
        let handler = |event| within_limit(limit, handler, event);
        let origin = self.inner.deliveries.direct();
        self.run(head, headers, body, origin, handler).await
    }

    /// [`handle`](Self::handle) after the checks of the headers, for a delivery from
    /// `origin`, with a handler that keeps the time limit itself.
    async fn run<F, Fut, E>(
        &self,
        head: &CheckedHead,
        headers: &HeaderMap,
        body: &[u8],
        origin: Origin,
        handler: F,
    ) -> Result<(), WebhookError>
    where
        F: FnOnce(WebhookEvent) -> Fut,
        Fut: Future<Output = Result<(), E>>,
        E: Into<BoxError>,
    {
        let result = async {
            let (event, seen) = self.signed_event(head, headers, body)?;
            let origin = origin.with_sighting(seen);
            self.inner.deliveries.handle(event, origin, handler).await
        }
        .await;
        result.inspect_err(|error| self.rejected(error))
    }

    /// Verify and claim. Call [`Pending::confirm`] after durable storage or
    /// [`Pending::release`] on failure. A dropped claim expires after the lease. What the SDK
    /// could not read, or did not know, is reported by `confirm` ([`monobank_core::report`]),
    /// so an unreadable event you always release is never reported.
    ///
    /// While a [`Pending`] lives, other deliveries of the event, and other states of the payment,
    /// wait for it, a direct call 3 s at most, and are then answered 503:
    /// put slow work on a queue and confirm the event at once. It holds them until it is confirmed,
    /// released or dropped, and no longer than the
    /// [lease](ReceiverBuilder::dedup_lease), so one that got lost does not block them for
    /// ever. After the lease the event can be processed a second time, in this process too, so
    /// confirm it before, or begin [`Pending::handle`] before: that one holds them for as long
    /// as its handler runs.
    ///
    /// # Panics
    ///
    /// Outside a tokio runtime with time enabled.
    ///
    /// # Errors
    /// The checks of [`Receiver`]'s table, and a busy or unavailable deduper (503). A
    /// signed body that cannot be read is no error: it is [`WebhookEvent::Unparsed`].
    pub async fn receive(
        &self,
        headers: &HeaderMap,
        body: &[u8],
    ) -> Result<Delivery<Pending<WebhookEvent>>, WebhookError> {
        let origin = self.inner.deliveries.direct();
        let result = async {
            check_body_size(body, self.inner.max_body)?;
            let head = self.head(headers).await?;
            let (event, seen) = self.signed_event(&head, headers, body)?;
            let origin = origin.with_sighting(seen);
            self.inner.deliveries.receive(event, origin).await
        }
        .await;
        result.inspect_err(|error| self.rejected(error))
    }

    /// Waits until no delivery is being handled, for `timeout` at most, and returns how
    /// many did not finish: those that still run, and those that were cut since the
    /// receiver was built. 0 when every one came to its end.
    ///
    /// The ready routes run each delivery in a task of its own, which goes on when the
    /// bank hung up. Keep a clone of the receiver and call this before the runtime ends:
    ///
    /// - axum: once the server has stopped (`with_graceful_shutdown` returned). It does
    ///   not wait for a handler whose sender is gone.
    /// - actix-web: before the server stops: `handle.pause()`, this, `handle.stop(true)`.
    ///   A worker without connections ends at once, and the handlers of senders whose
    ///   connection was reset are cut with it.
    ///
    /// A handler that was cut leaves its claim until the lease runs out. Only the ready
    /// routes can tell that: a direct [`handle`](Self::handle) whose future was dropped is
    /// not counted. A [`Pending`] from [`receive`](Self::receive) counts until it is
    /// confirmed, released or dropped.
    ///
    /// It stops nothing: deliveries that come meanwhile are handled, and waited for.
    ///
    /// ```no_run
    /// # use std::time::Duration;
    /// # use monobank_business::webhook::Receiver;
    /// # async fn stop(receiver: Receiver) {
    /// let left = receiver.wait_for_handlers(Duration::from_secs(20)).await;
    /// if left > 0 {
    ///     tracing::warn!(left, "stopping with webhook handlers that did not finish");
    /// }
    /// # }
    /// ```
    pub async fn wait_for_handlers(&self, timeout: Duration) -> usize {
        self.inner.deliveries.wait(timeout).await
    }

    /// Reports a body over [`max_body_bytes`](ReceiverBuilder::max_body_bytes) that your
    /// server refused while reading it, before `handle` or `receive` could see it, and
    /// returns what to answer with: [`WebhookError::TooLarge`] with this receiver's
    /// limit, 413.
    ///
    /// For a host that reads the body itself (the Laravel routes, a framework of your
    /// own): the refusal is logged and goes to
    /// [`on_rejected`](ReceiverBuilder::on_rejected), as the failures of `handle` do (a
    /// panicking hook changes nothing). Call it only when your server stopped reading at
    /// the limit: `handle` refuses a longer body itself. `into_router` (feature `axum`)
    /// and `into_actix_resource` (feature `actix-web`) call this themselves.
    ///
    /// ```
    /// use monobank_business::{Secret, webhook::Receiver};
    ///
    /// let receiver = Receiver::new(Secret::new("signing secret"), || Some(Secret::new("token")))?;
    /// // Your server stopped reading the body at the receiver's limit:
    /// let refusal = receiver.refuse_too_large();
    /// assert_eq!(refusal.status(), 413);
    /// # Ok::<_, monobank_business::Error>(())
    /// ```
    #[must_use = "the error is the answer to send"]
    pub fn refuse_too_large(&self) -> WebhookError {
        let error = WebhookError::TooLarge {
            limit: self.inner.max_body,
        };
        self.rejected(&error);
        error
    }

    /// Reports a body that did not arrive whole (the connection broke or stalled while
    /// your server read it) and returns what to answer with:
    /// [`WebhookError::IncompleteBody`], 408. corp-api delivers the event again after a
    /// 408, and never after a 400.
    ///
    /// For a host that reads the body itself, as
    /// [`refuse_too_large`](Self::refuse_too_large): logged and given to
    /// [`on_rejected`](ReceiverBuilder::on_rejected). `into_router` (feature `axum`) and
    /// `into_actix_resource` (feature `actix-web`) call this themselves.
    ///
    /// ```
    /// use monobank_business::{Secret, webhook::Receiver};
    ///
    /// let receiver = Receiver::new(Secret::new("signing secret"), || Some(Secret::new("token")))?;
    /// // The connection broke while your server read the body:
    /// let refusal = receiver.refuse_incomplete_body();
    /// assert_eq!(refusal.status(), 408);
    /// # Ok::<_, monobank_business::Error>(())
    /// ```
    #[must_use = "the error is the answer to send"]
    pub fn refuse_incomplete_body(&self) -> WebhookError {
        let error = WebhookError::IncompleteBody;
        self.rejected(&error);
        error
    }

    /// Logs a failure by its variant and status, and gives it to the `on_rejected`
    /// hook. Never the error's text: a handler's, a deduper's or a token store's error
    /// may quote data.
    fn rejected(&self, error: &WebhookError) {
        let (variant, status) = (error.log_name(), error.status().as_u16());
        let level = error.log_level();
        if level == Level::ERROR {
            tracing::error!(variant, status, "monobank: a business webhook was rejected");
        } else if level == Level::WARN {
            tracing::warn!(variant, status, "monobank: a business webhook was rejected");
        } else {
            tracing::debug!(variant, status, "monobank: a business webhook was rejected");
        }
        if !error.notify(self.inner.on_rejected.as_deref()) {
            tracing::warn!(
                variant,
                status,
                "monobank: the on_rejected hook panicked; the answer is unchanged"
            );
        }
    }

    /// The check of a delivery for the fuzz targets (`fuzz/`, plans/fuzz.md), without
    /// I/O, `now` in unix seconds.
    ///
    /// # Errors
    ///
    /// As [`receive`](Self::receive), without the deduper's.
    #[cfg(fuzzing)]
    #[doc(hidden)]
    pub fn __fuzz_verify(
        &self,
        headers: &HeaderMap,
        body: &[u8],
        now: i64,
    ) -> Result<WebhookEvent, WebhookError> {
        self.verify(headers, body, now)
    }

    /// Everything but the deduper, at `now`, for a token source that does no I/O: the
    /// fuzz targets and the unit tests.
    #[cfg(any(test, fuzzing))]
    fn verify(
        &self,
        headers: &HeaderMap,
        body: &[u8],
        now: i64,
    ) -> Result<WebhookEvent, WebhookError> {
        check_body_size(body, self.inner.max_body)?;
        let form = check_form(headers, now)?;
        let mut lookup = (self.inner.active_tokens)();
        let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
        let tokens = match lookup.as_mut().poll(&mut cx) {
            std::task::Poll::Ready(tokens) => tokens,
            std::task::Poll::Pending => return Err(WebhookError::TokensUnavailable(None)),
        };
        let head = check_head(headers, form, tokens)?;
        let (event, _not_answered) = self.signed_event(&head, headers, body)?;
        Ok(event)
    }

    /// The checks that need no body, in the order of [`Receiver`]'s table. The arrival is
    /// noted here for the check of the time, so a body that comes slowly does not make a
    /// delivery late.
    async fn head(&self, headers: &HeaderMap) -> Result<CheckedHead, WebhookError> {
        let now = Timestamp::now().as_second();
        let form = check_form(headers, now)?;
        let lookup = (self.inner.active_tokens)();
        let tokens = monobank_core::webhook::__body::within_timeout(TOKENS_TIMEOUT, lookup)
            .await
            .unwrap_or_else(|_| Err("the token lookup did not answer within 3 seconds".into()));
        check_head(headers, form, tokens)
    }

    /// The event of a delivery whose headers were checked: the signature first, then the
    /// time it covers, then what the body holds. And what in it is to be reported once the
    /// bank is answered (`monobank_core::report`: names and JSON types only): that the SDK
    /// cannot read it, or a value it does not know.
    fn signed_event(
        &self,
        head: &CheckedHead,
        headers: &HeaderMap,
        body: &[u8],
    ) -> Result<(WebhookEvent, Option<Sighting>), WebhookError> {
        check_body_size(body, self.inner.max_body)?;
        let CheckedHead {
            event,
            delivery,
            kind,
            time,
            signature,
            seconds,
            arrived,
        } = head;
        verify_signature(
            &self.inner.signing_secrets,
            [time, event, delivery, kind],
            body,
            signature,
        )?;
        // Not earlier: an unsigned time proves nothing, and 503 asks for a repeat, which
        // only makes sense for the bank's own delivery.
        let timestamp = check_time(*seconds, *arrived)?;
        // Signed by the bank from here on: whatever the body holds, it is delivered.
        // An event type the spec does not list is not read as a payment: what it means
        // for the company is not known. An empty id or status would make a dedup key
        // that every such payment shares.
        let kind = EventType::from(kind.as_str());
        let (payment, seen) = match kind {
            EventType::Unknown(_) => (None, None),
            _ => {
                let watch = monobank_core::report::DecodeWatch::start();
                let parsed = serde_json::from_slice::<Payload>(body);
                let unknown = watch.saw_unknown();
                drop(watch);
                let payment = parsed
                    .ok()
                    .filter(|_| !has_repeated_key(body))
                    .map(|body| body.payment)
                    .filter(|payment| {
                        !payment.id.as_str().trim().is_empty()
                            && !payment.status.as_str().trim().is_empty()
                    });
                const WHERE: &str = "webhook:business";
                let via = &report_via();
                let seen = if payment.is_some() {
                    Sighting::read::<Payload>(WHERE, via, headers, body, unknown)
                } else {
                    Some(Sighting::unread::<Payload>(WHERE, via, headers, body))
                };
                (payment, seen)
            }
        };
        let event = match payment {
            Some(payment) => WebhookEvent::Payment(PaymentEvent {
                event_id: event.as_str().into(),
                delivery_id: delivery.as_str().into(),
                kind,
                timestamp,
                payment,
            }),
            None => WebhookEvent::Unparsed(UnparsedEvent::new(
                body,
                event.as_str().into(),
                delivery.as_str().into(),
                kind,
                timestamp,
            )),
        };
        Ok((event, seen))
    }

    /// [`__check_head`](Self::__check_head) in a task of its own: a panic in
    /// `active_tokens` is answered 500 and reported, as one in a deduper is.
    #[cfg(any(feature = "axum", feature = "actix-web"))]
    async fn check_head_detached(&self, headers: &HeaderMap) -> Result<CheckedHead, WebhookError> {
        let receiver = self.clone();
        let headers = headers.clone();
        tokio::spawn(async move { receiver.head(&headers).await })
            .await
            .unwrap_or_else(|error| Err(WebhookError::handler(error)))
            .inspect_err(|error| self.rejected(error))
    }

    /// Runs the rest of [`handle`](Self::handle) on a delivery whose headers were checked
    /// and whose body was read, detached from the request (see `run_detached`): for the axum router and the actix-web
    /// resource. `handle` reports its own failures; a panic outside the handler is
    /// reported here, and its claim runs out with the lease.
    #[cfg(any(feature = "axum", feature = "actix-web"))]
    async fn deliver<B, F, Fut, E>(
        self,
        head: CheckedHead,
        headers: HeaderMap,
        body: B,
        handler: F,
    ) -> Result<(), WebhookError>
    where
        B: AsRef<[u8]> + Send + 'static,
        F: FnOnce(WebhookEvent) -> Fut + Send + 'static,
        Fut: Future<Output = Result<(), E>> + Send + 'static,
        E: Into<BoxError> + Send + 'static,
    {
        let reporter = self.clone();
        let limit = self.inner.handler_timeout;
        let handler = move |event| within_limit(limit, handler, event);
        let run = move |handler, origin| async move {
            self.run(&head, &headers, body.as_ref(), origin, handler)
                .await
        };
        let outcome =
            monobank_core::webhook::run_detached(&reporter.inner.deliveries, handler, run).await;
        outcome.unwrap_or_else(|error| {
            reporter.rejected(&error);
            Err(error)
        })
    }

    /// Mount at the registered hook URL: POST runs [`handle`](Self::handle) with
    /// `handler`; other methods get 405 with `Allow: POST`. A refusal has a JSON body,
    /// `{"error":"..."}`. The token and the form of the headers are checked before the body
    /// is read. Bodies over [`max_body_bytes`](ReceiverBuilder::max_body_bytes) are
    /// refused with 413 while they are read (by their `Content-Length` before any of it),
    /// and a body that does not arrive whole is answered 408, which the
    /// bank retries (axum's own answer, 400, it would not). Both are logged and given
    /// to [`on_rejected`](ReceiverBuilder::on_rejected) like any failure.
    ///
    /// [`body_timeout`](ReceiverBuilder::body_timeout) gives the whole body
    /// 10 seconds by default. A timeout is reported as an incomplete body (408).
    /// The handler runs outside this limit.
    /// The route sees a request only after its headers, so limit the time to read them
    /// in the server in front of it.
    ///
    /// Before the process ends, wait for the handlers with
    /// [`wait_for_handlers`](Self::wait_for_handlers) on a clone of the receiver.
    ///
    /// Each POST runs in a task of its own (`tokio::spawn`), so the handler finishes
    /// even when the bank stops waiting and axum drops the request. If the handler
    /// panics, the answer is 500 and its claim is released for a retry; a panic
    /// elsewhere (a deduper's) is answered 500 and reported too, and its claim runs out
    /// with the lease.
    #[cfg(feature = "axum")]
    pub fn into_router<F, Fut, E>(self, handler: F) -> axum::Router
    where
        F: Fn(WebhookEvent) -> Fut + Clone + Send + Sync + 'static,
        Fut: Future<Output = Result<(), E>> + Send + 'static,
        E: Into<BoxError> + Send + 'static,
    {
        use axum::body::Body;
        use axum::extract::DefaultBodyLimit;
        use axum::routing::post;
        use monobank_core::webhook::__body::{BodyError, read_axum};

        let limit = self.inner.max_body;
        let endpoint = move |headers: HeaderMap, request: axum::extract::Request| {
            let receiver = self.clone();
            let handler = handler.clone();
            async move {
                let done = async {
                    let head = receiver.check_head_detached(&headers).await?;
                    let timeout = receiver.inner.body_timeout;
                    let body = match read_axum(request, limit, timeout).await {
                        Ok(body) => body,
                        // Refused before the rest of `handle` sees it, so reported here.
                        Err(BodyError::TooLarge) => return Err(receiver.refuse_too_large()),
                        Err(BodyError::Incomplete) => {
                            return Err(receiver.refuse_incomplete_body());
                        }
                    };
                    receiver.deliver(head, headers, body, handler).await
                }
                .await;
                token::answered(done).map(Body::from)
            }
        };
        let not_allowed = || async { token::method_not_allowed().map(Body::from) };
        axum::Router::new()
            .route("/", post(endpoint).fallback(not_allowed))
            .layer(DefaultBodyLimit::max(limit))
    }
}

/// The answer to a refused delivery: [`WebhookError::status`] and the JSON body the spec
/// suggests, `{"error":"..."}` and a line feed, with a fixed text per variant, so nothing
/// from the request goes back. The ready routes send it; use it in a server of your own.
///
/// ```
/// use monobank_business::webhook::{WebhookError, refusal};
///
/// let answer = refusal(&WebhookError::IncompleteBody);
/// assert_eq!(answer.status(), 408);
/// assert_eq!(answer.headers()["content-type"], "application/json");
/// ```
#[must_use = "it is the answer to send"]
pub fn refusal(error: &WebhookError) -> http::Response<Vec<u8>> {
    token::json_refusal(error.status(), error.public_text())
}

/// How the reports of deliveries leave: held back, since the signing secret is the
/// application's and not a key of the bank's.
fn report_via() -> monobank_core::report::Via {
    monobank_core::report::Via::DIRECT.with_key_of_the_app()
}

/// The bearer token of a delivery.
fn bearer_of(headers: &HeaderMap) -> Result<&str, SignatureError> {
    bearer(single(headers, "authorization")?).ok_or(SignatureError::Malformed)
}

/// The headers of a delivery by their form alone, before the tokens are asked for.
struct Form<'h> {
    bearer: &'h str,
    /// `None`: a signature version the SDK does not know, which may change the form of the
    /// other headers, so nothing is said of them.
    head: Option<CheckedHead>,
}

/// Checks that the headers are there once and well formed; `now` is the arrival.
fn check_form(headers: &HeaderMap, now: i64) -> Result<Form<'_>, SignatureError> {
    let header = |name: &'static str| single(headers, name);
    let bearer = bearer_of(headers)?;
    // The version first: another version may change the form of the other headers.
    let version = header("x-bank-signature-version")?;
    if !is_version(version) {
        return Err(SignatureError::Malformed);
    }
    if version != "1" {
        return Ok(Form { bearer, head: None });
    }
    let event = header("x-bank-event-id")?;
    let delivery = header("x-bank-delivery-id")?;
    let kind = header("x-bank-event-type")?;
    let time = header("x-bank-timestamp")?;
    let signature = header("x-bank-signature")?;
    if [event, delivery]
        .iter()
        .any(|id| id.len() != 36 || uuid::Uuid::try_parse(id).is_err())
        || !valid_payment_type(kind)
        || !time.bytes().all(|b| b.is_ascii_digit())
    {
        return Err(SignatureError::Malformed);
    }
    signature_tag(signature)?;
    let seconds = time.parse::<i64>().map_err(|_| SignatureError::Malformed)?;
    Ok(Form {
        bearer,
        head: Some(CheckedHead {
            event: event.to_owned(),
            delivery: delivery.to_owned(),
            kind: kind.to_owned(),
            time: time.to_owned(),
            signature: signature.to_owned(),
            seconds,
            arrived: now,
        }),
    })
}

/// Checks the token of a delivery whose headers are well formed, then its version.
fn check_head(
    headers: &HeaderMap,
    form: Form<'_>,
    tokens: Tokens,
) -> Result<CheckedHead, WebhookError> {
    check_token(tokens, form.bearer)?;
    if !is_json_media(headers) {
        tracing::debug!(
            "monobank: a business webhook came without one Content-Type: application/json; \
             it is not refused for it"
        );
    }
    form.head.ok_or(WebhookError::UnsupportedVersion)
}

/// The signed time of a delivery that arrived at `arrived`, if it is within 300 s of it.
fn check_time(seconds: i64, arrived: i64) -> Result<Timestamp, WebhookError> {
    let behind = i128::from(arrived) - i128::from(seconds);
    if behind.unsigned_abs() > 300 {
        let seconds_behind =
            i64::try_from(behind).unwrap_or(if behind < 0 { i64::MIN } else { i64::MAX });
        return Err(WebhookError::OutsideWindow { seconds_behind });
    }
    Timestamp::from_second(seconds).map_err(|_| SignatureError::Malformed.into())
}

/// Whether the request has one `Content-Type` of `application/json`, with any
/// parameters.
fn is_json_media(headers: &HeaderMap) -> bool {
    single(headers, "content-type").is_ok_and(|value| {
        value
            .split(';')
            .next()
            .is_some_and(|media| media.trim().eq_ignore_ascii_case("application/json"))
    })
}

/// Whether `version` has the form of a signature version: wider than the published
/// `1`, since the form of a later one is not known and taking it for a malformed
/// header would lose the delivery for good.
fn is_version(version: &str) -> bool {
    !version.is_empty()
        && version
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

/// The only value of a header, as text.
fn single<'h>(headers: &'h HeaderMap, name: &'static str) -> Result<&'h str, SignatureError> {
    let mut values = headers.get_all(name).iter();
    let value = values.next().ok_or(SignatureError::Missing)?;
    if values.next().is_some() {
        return Err(SignatureError::Malformed);
    }
    value.to_str().map_err(|_| SignatureError::Malformed)
}

/// Whether `bearer` is one of `tokens`: [`WebhookError::TokensUnavailable`] when the
/// lookup failed or gave no token that is not blank, a signature error when the
/// token is not among them. Every token is compared, by its SHA-256 digest, so the
/// time taken does not depend on which one matched or on their lengths.
fn check_token(tokens: Tokens, bearer: &str) -> Result<(), WebhookError> {
    let tokens = tokens.map_err(|error| WebhookError::TokensUnavailable(Some(error)))?;
    let digest = Sha256::digest(bearer.as_bytes());
    let mut any = false;
    let mut matched = subtle::Choice::from(0);
    for token in &tokens {
        let token = token.expose_secret();
        if token.trim().is_empty() {
            continue;
        }
        any = true;
        matched |= Sha256::digest(token.as_bytes()).ct_eq(&digest);
    }
    if !any {
        return Err(WebhookError::TokensUnavailable(None));
    }
    if bool::from(matched) {
        Ok(())
    } else {
        Err(SignatureError::Mismatch.into())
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

/// Checks `signature` against the HMAC of the signed fields and the body under each of
/// `keys`. Every key is tried, so the time taken does not tell which one matched.
fn verify_signature(
    keys: &[Secret],
    fields: [&str; 4],
    body: &[u8],
    signature: &str,
) -> Result<(), SignatureError> {
    let tag = signature_tag(signature)?;
    let mut matched = subtle::Choice::from(0);
    for key in keys {
        let mut mac = Hmac::<Sha256>::new_from_slice(key.expose_secret().as_bytes())
            .map_err(|_| SignatureError::Malformed)?;
        for field in fields {
            mac.update(field.as_bytes());
            mac.update(b".");
        }
        mac.update(body);
        matched |= mac.finalize().into_bytes().as_slice().ct_eq(&tag);
    }
    if bool::from(matched) {
        Ok(())
    } else {
        Err(SignatureError::Mismatch)
    }
}

/// `X-Bank-Signature`: 64 lowercase hexadecimal digits.
fn signature_tag(signature: &str) -> Result<[u8; 32], SignatureError> {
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
    Ok(tag)
}
