//! The code of the Laravel for Rust guide on the documentation site: an app's
//! `src/app.rs`, a handler and the listeners.
//!
//! ```sh
//! cargo build -p monobank-laravel --example guide --features personal,acquiring,installment
//! ```
//!
//! CI compiles it, so the guide cannot show code that does not build. It is not run: it
//! would start a web server that needs a `.env` with the credentials.

#![allow(
    missing_docs,
    clippy::missing_errors_doc,
    reason = "an example, not an API: the macros of #[listener] make items of their own"
)]

use std::process::ExitCode;

use laravel::Application;
use laravel::container::Inject;
use laravel::event::{Event, listener};
use monobank::acquiring::invoice::InvoiceStatus;
use monobank::personal::webhook::WebhookEvent;
use monobank_laravel::{AcquiringWebhook, InstallmentCallback, PersonalWebhook};

// region: app
fn main() -> ExitCode {
    Application::configure()
        // region: provider
        .with_providers(|providers| {
            providers.add(monobank_laravel::MonobankServiceProvider);
        })
        // endregion
        // region: routes
        .with_routing(|routing, _| {
            // The webhook routes of every API whose feature is on.
            routing.routes(monobank_laravel::webhooks);
        })
        // endregion
        // region: errors
        // A bank failure that reaches `?` answers 502 by default; to answer another
        // status, map the error type here.
        .with_errors(|errors, _| {
            errors.status::<monobank::Error>(503);
        })
        // endregion
        .run()
}
// endregion

// region: handler
/// A client comes from the container by its type.
pub async fn balance(mono: Inject<monobank::personal::Client>) -> laravel::Result<String> {
    let info = mono.client_info().await?;
    Ok(format!("{} accounts", info.accounts.len()))
}
// endregion

// region: listener_quick
/// A listener that finishes at once runs inside the request: the bank waits 5 s for it.
#[listener]
pub async fn transaction(event: Event<PersonalWebhook>) -> laravel::Result<()> {
    if let WebhookEvent::StatementItem(_) = &event.event {
        // The event holds the transaction (amount, description, balance): update what
        // the app shows, and do not log them, they are personal data.
        tracing::info!("a new transaction");
    }
    Ok(())
}
// endregion

// region: listener_queued
/// Slow work goes to the queue: the bank is answered as soon as the job is queued.
#[listener(queued)]
pub async fn paid(event: Event<AcquiringWebhook>) -> laravel::Result<()> {
    if let Some(invoice) = event.event.as_invoice()
        && invoice.status == InvoiceStatus::Success
    {
        // Find the order by `invoice_id`, check the amount and currency, then mark it
        // paid. The same event can arrive again, so do nothing if it is already paid.
    }
    Ok(())
}
// endregion

#[listener(queued)]
pub async fn installment(event: Event<InstallmentCallback>) -> laravel::Result<()> {
    if event.state.is_waiting_for_store_confirm() {
        // Ask the bank for the order's state, then confirm it.
    }
    Ok(())
}
