//! The code of the "corp-api webhooks in Laravel for Rust" guide on the documentation
//! site: the package's token endpoint and webhook route, a handler that saves the
//! company's webhook settings, and a listener that credits incoming payments.
//!
//! ```sh
//! cargo build -p monobank-laravel --example business_app --features business
//! ```
//!
//! CI compiles it. It is not run: it would start a web server that needs a `.env` with
//! the company's token and the webhook's secrets.

#![allow(
    missing_docs,
    clippy::missing_errors_doc,
    reason = "an example, not an API: the macros of #[listener] make items of their own"
)]

use std::process::ExitCode;

use laravel::container::Inject;
use laravel::event::{Event, listener};
use laravel::{Application, OrAbort as _};
use monobank::business::statement::OperationStatus;
use monobank::business::webhook::{EventType, Payment, WebhookEvent};
use monobank::business::webhooks::WebhookSettings;
use monobank_laravel::{BusinessWebhook, MonobankConfig, webhook};

// region: app
fn main() -> ExitCode {
    Application::configure()
        .with_providers(|providers| {
            providers.add(monobank_laravel::MonobankServiceProvider);
        })
        .with_routing(|routing, _| {
            // The token endpoint and the events, outside the `web` group.
            routing.routes(webhook::business_routes);
            routing.routes(webhook::business_token_routes);
            // An action for the company's admin: protect it with your own auth.
            routing.web(|route| {
                route.post("/admin/monobank/webhook", save_webhook);
            });
        })
        .run()
}
// endregion

// region: save
/// Gives the bank both addresses with the webhook's secrets. The bank asks the token route
/// for a token while this call runs, and saves the settings only when it gets one, so the
/// app must already serve both routes at `APP_URL`.
pub async fn save_webhook(mono: Inject<monobank::business::Client>) -> laravel::Result<String> {
    let config = laravel::config();
    let monobank = config.get::<MonobankConfig>().or_abort(500)?;
    let login = monobank.business_webhook_login.as_ref().or_abort(500)?;
    let token_secret = monobank
        .business_webhook_token_secret
        .clone()
        .or_abort(500)?;
    let signing_secret = monobank
        .business_webhook_signing_secret
        .clone()
        .or_abort(500)?;
    let settings = WebhookSettings::new(login.expose_secret())
        .token_secret(token_secret)
        .signing_secret(signing_secret)
        .token_url(laravel::url::to(webhook::BUSINESS_TOKEN_PATH))
        .hook_url(laravel::url::to(webhook::BUSINESS_PATH));
    mono.save_webhook(&settings).await?;
    Ok("saved".to_owned())
}
// endregion

// region: listener
/// Whether a payment event is money that arrived: incoming, done, and not a reversal.
#[must_use]
pub fn credits(kind: &EventType, payment: &Payment) -> bool {
    *kind == EventType::Incoming && payment.status == OperationStatus::Done && !payment.reverse
}

/// Runs inside the request: `BusinessWebhook` cannot go to the queue, so a listener with
/// slow work queues a job of its own.
#[listener]
pub async fn payment(event: Event<BusinessWebhook>) -> laravel::Result<()> {
    match &event.event {
        WebhookEvent::Payment(payment) if credits(&payment.kind, &payment.payment) => {
            // Credit `payment.payment.amount` in `payment.payment.currency_code` once, keyed
            // by `payment.payment.id`: the same payment can come again.
        }
        WebhookEvent::Payment(_) => {}
        // A body or event type the SDK could not read: store it and look into it.
        WebhookEvent::Unparsed(_) => {}
        // A later SDK may know more kinds of event.
        _ => {}
    }
    Ok(())
}
// endregion

#[cfg(test)]
mod tests {
    use super::*;

    /// A `WebhookPayment` with the spec's required fields.
    fn payment(status: &str, reverse: bool) -> Payment {
        serde_json::from_value(serde_json::json!({
            "id": "pay-1",
            "time": 1_789_043_696,
            "amount": 10.00,
            "currencyCode": "UAH",
            "reverse": reverse,
            "status": status,
        }))
        .unwrap()
    }

    #[test]
    fn only_a_done_incoming_payment_that_is_not_a_reversal_credits() {
        assert!(credits(&EventType::Incoming, &payment("DONE", false)));
        // Each condition broken on its own.
        assert!(!credits(&EventType::Outgoing, &payment("DONE", false)));
        assert!(!credits(&EventType::Incoming, &payment("PENDING", false)));
        assert!(!credits(&EventType::Incoming, &payment("DONE", true)));
    }
}
