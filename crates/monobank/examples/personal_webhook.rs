//! Receives the personal API's webhook: one line for each new transaction. The example of
//! the documentation page `guides/personal/webhooks`.
//!
//! ```sh
//! export MONOBANK_PERSONAL_WEBHOOK_PATH_SECRET="$(openssl rand -base64 32 | tr '+/' '-_' | tr -d '=')"
//! MONO_TOKEN=... cargo run -p monobank --features axum --example personal_webhook -- \
//!     https://hooks.example.com
//! ```
//!
//! The address is a public `https` one that reaches port 8080 here. The program sets the
//! token's webhook to it, which **replaces** the address the token had. Descriptions,
//! comments and counterparties are never printed: they hold names.

use std::convert::Infallible;

use monobank::personal::Client;
use monobank::personal::webhook::relay::Source;
use monobank::personal::webhook::{Receiver, WebhookEvent};

// region: path
/// The path of the webhook, with a secret segment from config, so that only the bank
/// knows the full address: at least 32 characters of `A-Z a-z 0-9 - _`.
fn webhook_path(secret: &str) -> Result<String, &'static str> {
    let allowed = |c: char| c.is_ascii_alphanumeric() || c == '-' || c == '_';
    if secret.len() < 32 || !secret.chars().all(allowed) {
        return Err("MONOBANK_PERSONAL_WEBHOOK_PATH_SECRET: 32 or more of A-Z a-z 0-9 - _");
    }
    Ok(format!("/webhooks/monobank/personal/{secret}"))
}
// endregion

// region: handler
/// Runs once for each new event. A failure here (not possible in this one) answers 500
/// and releases the event for a later delivery.
async fn on_event(event: WebhookEvent) -> Result<(), Infallible> {
    match event {
        WebhookEvent::StatementItem(event) => {
            println!("{} minor units", event.statement_item.amount);
        }
        // Signed by the bank, but not readable by this SDK: keep `event.body()` and
        // look into it.
        WebhookEvent::Unparsed(event) => eprintln!("unreadable event: {}", event.reason()),
        _ => {}
    }
    Ok(())
}
// endregion

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let address = std::env::args()
        .nth(1)
        .ok_or("usage: personal_webhook <public https address>")?;
    let path = webhook_path(&std::env::var("MONOBANK_PERSONAL_WEBHOOK_PATH_SECRET")?)?;

    // region: receiver
    let client = Client::new(std::env::var("MONO_TOKEN")?);
    let receiver = Receiver::builder()
        // Where `register` sets the URL: the bank itself.
        .source(Source::Bank(client))
        .on_rejected(|error| eprintln!("rejected: {}", error.log_name()))
        .build()?;
    // endregion

    // region: serve
    // The router answers the bank's GET, checks the signature of every POST and runs the
    // handler once for each event.
    let app = axum::Router::new().nest(&path, receiver.clone().into_router(on_event));
    // Listen first: events may start as soon as the address is set.
    let listener = tokio::net::TcpListener::bind("0.0.0.0:8080").await?;
    let server = tokio::spawn(async move { axum::serve(listener, app).await });
    // endregion

    // region: register
    receiver
        .register(&format!("{}{path}", address.trim_end_matches('/')))
        .await?;
    println!("the webhook is set; waiting for events");
    // endregion

    server.await??;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_short_or_odd_secret_is_refused() {
        let good = "kV2x9Qm4Tz7Lp0Rs8Wn3Yb6Hc1Jd5Fg-";
        assert_eq!(
            webhook_path(good),
            Ok(format!("/webhooks/monobank/personal/{good}"))
        );
        for bad in [
            "",
            "short",
            &good[1..],
            &format!("{good}/x"),
            &format!("{good} "),
        ] {
            assert!(webhook_path(bad).is_err(), "{bad:?}");
        }
    }
}
