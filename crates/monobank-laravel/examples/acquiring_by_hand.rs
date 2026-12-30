//! The hand-written Laravel for Rust route of the acquiring webhook, for an app that does
//! not use `MonobankServiceProvider`: the code `monobank::acquiring::webhook` shows under "Laravel for
//! Rust". CI compiles it, and `tests/doc_examples.rs` checks that those docs show this
//! same text (the `routes` region).
//!
//! ```sh
//! cargo build -p monobank-laravel --example acquiring_by_hand --features acquiring
//! ```
//!
//! It is not run in CI: it would start a web server and a merchant token (`MONOBANK_ACQUIRING_TOKEN`).

#![allow(
    missing_docs,
    clippy::panic,
    clippy::missing_panics_doc,
    reason = "an example, not an API: it stops at boot when the secret is not set"
)]

use std::process::ExitCode;

use laravel::Application;

// region: routes
// src/routes/webhooks.rs, registered with `routing.routes(routes::webhooks::routes)`
use laravel::axum::body::Bytes;
use laravel::http::StatusCode;
use laravel::http::header::HeaderMap;
use laravel::http::middleware::LimitBody;
use laravel::prelude::*;
use monobank::acquiring::invoice::InvoiceStatus;
use monobank::acquiring::webhook::{Receiver, WebhookError, WebhookEvent};
use monobank::webhook::DEFAULT_MAX_BODY_BYTES;

pub fn routes(route: &mut Router) {
    // The secret segment from config (step 1 in `monobank::acquiring::webhook`). Stop at
    // boot without it: an empty segment would leave the webhook at a path anyone can
    // guess.
    let Some(secret) = std::env::var("MONOBANK_ACQUIRING_WEBHOOK_PATH_SECRET")
        .ok()
        .filter(|s| !s.is_empty())
    else {
        panic!("set MONOBANK_ACQUIRING_WEBHOOK_PATH_SECRET (32+ characters of A-Z a-z 0-9 - _)");
    };
    // The receiver's own limit, applied before the body is read.
    route
        .post(&format!("/webhooks/monobank/acquiring/{secret}"), monobank)
        .middleware(LimitBody::bytes(DEFAULT_MAX_BODY_BYTES));
}

async fn monobank(
    receiver: Inject<Receiver>,
    headers: HeaderMap,
    body: Bytes,
) -> laravel::Result<StatusCode> {
    let receiver = Receiver::clone(&receiver);
    // A task of its own: it finishes even if the bank hangs up and the request is
    // dropped.
    laravel::task::spawn(async move {
        receiver
            .handle(&headers, &body, |event| async move {
                match event {
                    WebhookEvent::Invoice(invoice) if invoice.status == InvoiceStatus::Success => {
                        tracing::info!(amount = invoice.amount, "monobank: invoice paid");
                    }
                    // Signed, and not readable by the SDK: never a payment.
                    WebhookEvent::Unparsed(event) => {
                        tracing::warn!("{}", event.report());
                    }
                    _ => {}
                }
                Ok::<_, std::convert::Infallible>(())
            })
            .await
    })
    .await
    // A panic in the handler is `WebhookError::Handler` too: its message stays out of
    // the Laravel log (Rust's panic hook still prints it to stderr, as for any panic).
    .unwrap_or_else(|panic| Err(WebhookError::handler(panic)))
    .map_err(|error| {
        if error.status().is_client_error() {
            // Laravel shows a client error's message to the sender: a fixed text.
            laravel::abort_with(error.status(), "invalid request")
        } else {
            // Laravel logs a 5xx with its whole cause chain: the variant alone.
            laravel::Error::new(error.status(), WebhookFailed(error.log_name()))
        }
    })?;
    Ok(StatusCode::OK)
}

/// A 5xx as Laravel reports it, without the source, which may name a host or a store.
#[derive(Debug)]
struct WebhookFailed(&'static str);

impl std::fmt::Display for WebhookFailed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "monobank webhook failed: {}", self.0)
    }
}

impl std::error::Error for WebhookFailed {}
// endregion

fn main() -> ExitCode {
    Application::configure()
        // Registered once; the handler takes it as `Inject<Receiver>`.
        .with_services(|app| {
            app.singleton(async |_| {
                Ok(Receiver::new(monobank::acquiring::Client::new(
                    std::env::var("MONOBANK_ACQUIRING_TOKEN").unwrap_or_default(),
                )))
            });
        })
        .with_routing(|routing, _| {
            routing.routes(routes);
        })
        .run()
}
