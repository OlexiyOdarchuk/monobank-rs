//! The code of the "Card payments in Laravel for Rust" guide on the documentation site:
//! a checkout handler that makes an invoice and sends the buyer to the payment page, and a
//! queued listener that checks each webhook against the order before marking it paid.
//!
//! ```sh
//! cargo build -p monobank-laravel --example acquiring_app --features acquiring
//! cargo test -p monobank-laravel --example acquiring_app --features acquiring
//! ```
//!
//! CI compiles it and runs its tests. It is not run as an app: that needs a `.env` with a
//! token and a public `APP_URL` the bank can reach.

#![allow(
    missing_docs,
    clippy::missing_errors_doc,
    reason = "an example, not an API: the macros of #[listener] make items of their own"
)]

use std::process::ExitCode;

use laravel::container::Inject;
use laravel::event::{Event, listener};
use laravel::http::Redirect;
use laravel::{Application, OrAbort as _};
use monobank::acquiring::invoice::{Invoice, InvoiceRequest, InvoiceStatus};
use monobank::acquiring::order::MerchantPaymInfo;
use monobank::{Currency, Money};
use monobank_laravel::{AcquiringWebhook, MonobankConfig, webhook};

// region: app
fn main() -> ExitCode {
    Application::configure()
        .with_providers(|providers| {
            providers.add(monobank_laravel::MonobankServiceProvider);
        })
        .with_routing(|routing, _| {
            // The webhook route, outside the `web` group: its CSRF check would answer the
            // bank 403.
            routing.routes(monobank_laravel::webhooks);
            routing.web(|route| {
                route.post("/checkout", checkout);
            });
        })
        .run()
}
// endregion

/// An order of the shop, as the app keeps it.
pub struct Order {
    /// The shop's own id, sent as the invoice's `reference`.
    pub id: String,
    pub total: Money,
}

// region: invoice
/// The invoice for an order. `webhook_url` is the whole address of the webhook route,
/// its secret segment included.
pub fn invoice_for(order: &Order, webhook_url: String) -> InvoiceRequest {
    InvoiceRequest::new(order.total)
        .merchant_paym_info(MerchantPaymInfo::new().reference(order.id.as_str()))
        .webhook_url(webhook_url)
}
// endregion

// region: checkout
/// Makes the invoice and sends the buyer to the bank's payment page.
pub async fn checkout(mono: Inject<monobank::acquiring::Client>) -> laravel::Result<Redirect> {
    // Load the order from your database; a fixed one here.
    let order = Order {
        id: "order-1001".to_owned(),
        total: Money::new(25_000, Currency::UAH),
    };
    let config = laravel::config();
    let secret = config
        .get::<MonobankConfig>()
        .and_then(|monobank| monobank.acquiring_webhook_path_secret.as_ref())
        .or_abort(500)?;
    // `url::to` puts `APP_URL` in front: the bank needs an https address it can reach.
    let webhook_url = laravel::url::to(webhook::acquiring_path(secret).expose_secret());
    let created = mono
        .create_invoice(&invoice_for(&order, webhook_url))
        .await?;
    // Store `created.invoice_id` with the order before the buyer can pay: the webhook
    // names the invoice by it.
    Ok(Redirect::to(created.page_url))
}
// endregion

// region: matches
/// Whether a webhook is about this order's invoice; `invoice_id` is the one your own
/// `create_invoice` returned. The signature shows only that the bank sent it, and a matching
/// `reference` alone is never enough.
#[must_use]
pub fn matches(order: &Order, invoice_id: &str, invoice: &Invoice) -> bool {
    invoice.invoice_id.as_str() == invoice_id
        && invoice.amount == order.total.minor()
        && invoice.ccy == order.total.currency()
        && invoice.reference.as_deref() == Some(order.id.as_str())
}
// endregion

// region: listener
/// Queued: the bank gets its 200 as soon as the job is on the queue.
#[listener(queued)]
pub async fn paid(event: Event<AcquiringWebhook>) -> laravel::Result<()> {
    // `None`: signed by the bank, and the SDK could not read it. Never a payment.
    let Some(invoice) = event.event.as_invoice() else {
        return Ok(());
    };
    if invoice.status != InvoiceStatus::Success {
        // `processing`, `hold`, `failure`, `reversed` and the rest: record them if the
        // shop shows them; only `success` means the money is taken.
        return Ok(());
    }
    // Find the order by `invoice.invoice_id` in your database. Then:
    // - check `matches`, and ignore the webhook if it fails;
    // - compare `invoice.modified_date` with the stored state's: states of one
    //   invoice can arrive out of order;
    // - mark the order paid only if it is not paid yet: the same webhook can come again.
    Ok(())
}
// endregion

#[cfg(test)]
mod tests {
    use super::*;

    fn order() -> Order {
        Order {
            id: "order-1001".to_owned(),
            total: Money::new(25_000, Currency::UAH),
        }
    }

    /// The bank's webhook body for an invoice, as the acquiring spec shows it.
    fn invoice(id: &str, amount: i64, ccy: u16, reference: &str) -> Invoice {
        serde_json::from_value(serde_json::json!({
            "invoiceId": id,
            "status": "success",
            "amount": amount,
            "ccy": ccy,
            "reference": reference,
            "createdDate": "2026-12-24T10:00:00Z",
            "modifiedDate": "2026-12-24T10:01:00Z"
        }))
        .unwrap()
    }

    #[test]
    fn the_invoice_carries_the_total_the_reference_and_the_address() {
        let request = invoice_for(&order(), "https://shop.example/webhooks/x".to_owned());
        let body = serde_json::to_value(&request).unwrap();
        assert_eq!(body["amount"], 25_000);
        assert_eq!(body["ccy"], 980);
        assert_eq!(body["merchantPaymInfo"]["reference"], "order-1001");
        assert_eq!(body["webHookUrl"], "https://shop.example/webhooks/x");
    }

    #[test]
    fn only_the_orders_own_invoice_matches() {
        let order = order();
        assert!(matches(
            &order,
            "inv-1",
            &invoice("inv-1", 25_000, 980, "order-1001")
        ));
        // Another invoice, amount, currency or order.
        assert!(!matches(
            &order,
            "inv-1",
            &invoice("inv-2", 25_000, 980, "order-1001")
        ));
        assert!(!matches(
            &order,
            "inv-1",
            &invoice("inv-1", 100, 980, "order-1001")
        ));
        assert!(!matches(
            &order,
            "inv-1",
            &invoice("inv-1", 25_000, 840, "order-1001")
        ));
        assert!(!matches(
            &order,
            "inv-1",
            &invoice("inv-1", 25_000, 980, "order-1002")
        ));
    }
}
