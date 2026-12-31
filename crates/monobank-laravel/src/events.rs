//! The events the webhook routes dispatch, one type per API.
//!
//! A route dispatches its event after the delivery's signature checked out and the
//! deduper claimed it, so a listener sees each event once. When a listener fails, the
//! claim is released and the bank is answered 500: its redelivery runs the listeners
//! again, all of them. The bank waits 5 s for the answer, so slow work belongs in a
//! queued listener (`#[listener(queued)]`) where the event allows it; see
//! [When a listener fails](crate::webhook#when-a-listener-fails) for what a queued
//! listener changes.

#[cfg(any(
    feature = "personal",
    feature = "acquiring",
    feature = "installment",
    feature = "business"
))]
use laravel::event::Event;
#[cfg(any(feature = "personal", feature = "acquiring", feature = "installment"))]
use laravel::queue::Queueable;

/// A verified event of the personal API's webhook, from
/// [`webhook::personal`](crate::webhook::personal).
///
/// ```no_run
/// use laravel::event::{Event, listener};
/// use monobank::personal::webhook::WebhookEvent;
/// use monobank_laravel::PersonalWebhook;
///
/// #[listener]
/// pub async fn transaction(event: Event<PersonalWebhook>) -> laravel::Result<()> {
///     match &event.event {
///         WebhookEvent::StatementItem(item) => {
///             println!("{} kopiyky", item.statement_item.amount);
///         }
///         // A signed event the SDK could not read: store `unparsed.body()`, then
///         // ask for the report (a listener that ignores it gets it logged).
///         WebhookEvent::Unparsed(unparsed) => eprintln!("{}", unparsed.report()),
///         _ => {}
///     }
///     Ok(())
/// }
/// ```
///
/// [`Queueable`](laravel::queue::Queueable): a queued listener
/// (`#[listener(queued)]`) gets the event through the queue, in the serde form of
/// [`WebhookEvent`](monobank::personal::webhook::WebhookEvent) (the bank's envelope; an
/// unparsed body as base64). Its dedup key was used before the event was queued.
/// Queuing an unparsed event counts as seeing it (the queue stores its body), so the
/// receiver logs no warning that a listener ignored it.
#[cfg(feature = "personal")]
#[derive(Debug, Clone, Event, Queueable)]
#[non_exhaustive]
pub struct PersonalWebhook {
    /// The event as the bank sent it.
    pub event: monobank::personal::webhook::WebhookEvent,
}

#[cfg(feature = "personal")]
impl PersonalWebhook {
    /// Wraps an event, for tests of your listeners.
    #[must_use]
    pub fn new(event: monobank::personal::webhook::WebhookEvent) -> Self {
        Self { event }
    }
}

/// A verified acquiring webhook, the invoice as it is now or a body the SDK could not
/// read, from
/// [`webhook::acquiring`](crate::webhook::acquiring).
///
/// Before acting on a webhook, match its `invoiceId`, amount, currency and `reference`
/// to an invoice your app created. The bank may deliver the states of one invoice out of
/// order; compare the invoice's `modified_date` with what you stored before acting on one.
///
/// ```no_run
/// use laravel::event::{Event, listener};
/// use monobank::acquiring::invoice::InvoiceStatus;
/// use monobank::acquiring::webhook::WebhookEvent;
/// use monobank_laravel::AcquiringWebhook;
///
/// // Queued: the bank gets its answer as soon as the job is on the queue.
/// #[listener(queued)]
/// pub async fn paid(event: Event<AcquiringWebhook>) -> laravel::Result<()> {
///     match &event.event {
///         WebhookEvent::Invoice(invoice) if invoice.status == InvoiceStatus::Success => {
///             // Find the order by `invoice_id`, check the amount and currency, then mark
///             // it paid.
///         }
///         // A signed event the SDK could not read, never a payment: store
///         // `unparsed.body()`.
///         WebhookEvent::Unparsed(unparsed) => eprintln!("{}", unparsed.report()),
///         _ => {}
///     }
///     Ok(())
/// }
/// ```
#[cfg(feature = "acquiring")]
#[derive(Debug, Clone, Event, Queueable)]
#[non_exhaustive]
pub struct AcquiringWebhook {
    /// The event as the bank sent it.
    pub event: monobank::acquiring::webhook::WebhookEvent,
}

#[cfg(feature = "acquiring")]
impl AcquiringWebhook {
    /// Wraps an event, for tests of your listeners.
    #[must_use]
    pub fn new(event: monobank::acquiring::webhook::WebhookEvent) -> Self {
        Self { event }
    }
}

/// A verified callback of Покупка частинами, the order's state, from
/// [`webhook::installment`](crate::webhook::installment).
///
/// The signature covers only the body, so a captured callback can be posted again: take
/// it as a hint, and act on what `order_state` or `confirm_order` answer.
///
/// ```no_run
/// use laravel::event::{Event, listener};
/// use monobank_laravel::InstallmentCallback;
///
/// #[listener(queued)]
/// pub async fn accepted(event: Event<InstallmentCallback>) -> laravel::Result<()> {
///     if event.state.is_waiting_for_store_confirm() {
///         // Ask the bank for the order's state, then confirm it.
///     }
///     Ok(())
/// }
/// ```
#[cfg(feature = "installment")]
#[derive(Debug, Clone, Event, Queueable)]
#[non_exhaustive]
pub struct InstallmentCallback {
    /// The order's state the bank sent.
    pub state: monobank::installment::OrderStateInfo,
}

#[cfg(feature = "installment")]
impl InstallmentCallback {
    /// Wraps a state, for tests of your listeners.
    #[must_use]
    pub fn new(state: monobank::installment::OrderStateInfo) -> Self {
        Self { state }
    }
}

/// A verified payment webhook of corp-api, from
/// [`webhook::business`](crate::webhook::business).
///
/// Before crediting funds, check that the payment is incoming, done and not a reversal.
///
/// ```no_run
/// use laravel::event::{Event, listener};
/// use monobank::business::webhook::WebhookEvent;
/// use monobank_laravel::BusinessWebhook;
///
/// #[listener]
/// pub async fn payment(event: Event<BusinessWebhook>) -> laravel::Result<()> {
///     match &event.event {
///         WebhookEvent::Payment(payment) if !payment.payment.reverse => {
///             // Store the payment.
///         }
///         // A signed event the SDK could not read: store `unparsed.body()`.
///         WebhookEvent::Unparsed(unparsed) => eprintln!("{}", unparsed.report()),
///         _ => {}
///     }
///     Ok(())
/// }
/// ```
///
/// Not [`Queueable`](laravel::queue::Queueable): the SDK's `WebhookEvent` has no serde
/// form. A listener that has slow work queues a job of its own.
#[cfg(feature = "business")]
#[derive(Debug, Clone, Event)]
#[non_exhaustive]
pub struct BusinessWebhook {
    /// The event as the bank sent it.
    pub event: monobank::business::webhook::WebhookEvent,
}

#[cfg(feature = "business")]
impl BusinessWebhook {
    /// Wraps an event, for tests of your listeners.
    #[must_use]
    pub fn new(event: monobank::business::webhook::WebhookEvent) -> Self {
        Self { event }
    }
}
