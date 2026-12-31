//! Receives the personal API's webhook: one line for each new transaction. The example of
//! the documentation page `guides/personal/webhooks`.
//!
//! ```sh
//! export MONOBANK_PERSONAL_WEBHOOK_PATH_SECRET="$(openssl rand -base64 32 | tr '+/' '-_' | tr -d '=')"
//! MONO_TOKEN=... MONO_ALLOW_WEBHOOK=yes-replace-my-webhook \
//!     cargo run -p monobank --features axum --example personal_webhook -- \
//!     https://hooks.example.com
//! ```
//!
//! The address is a public `https` one that reaches port 8080 here. The program sets the
//! token's webhook to it, which **replaces** the address the token had, so it makes no call
//! until `MONO_ALLOW_WEBHOOK` has the value above. Descriptions, comments and counterparties are never printed: they hold names.

use std::convert::Infallible;

use monobank::personal::Client;
use monobank::personal::webhook::relay::Source;
use monobank::personal::webhook::{Receiver, WebhookEvent};

// region: consent
/// The variable that says the token's webhook may be replaced, and the one value that does.
const CONSENT_VAR: &str = "MONO_ALLOW_WEBHOOK";
const CONSENT: &str = "yes-replace-my-webhook";

/// The token, if the person running the program agreed to what it does. It is not read
/// before that. The error is what to tell them.
fn token_if_agreed(var: impl Fn(&str) -> Option<String>) -> Result<String, String> {
    if var(CONSENT_VAR).as_deref() != Some(CONSENT) {
        return Err(format!(
            "This program replaces the webhook address of MONO_TOKEN: whatever got the \
             token's events before gets them no more. To go on, set {CONSENT_VAR}={CONSENT} \
             and run it again."
        ));
    }
    var("MONO_TOKEN").ok_or_else(|| "set MONO_TOKEN".into())
}
// endregion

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
    let token = token_if_agreed(|name| std::env::var(name).ok())?;
    let address = std::env::args()
        .nth(1)
        .ok_or("usage: personal_webhook <public https address>")?;
    let path = webhook_path(&std::env::var("MONOBANK_PERSONAL_WEBHOOK_PATH_SECRET")?)?;

    // region: receiver
    let client = Client::new(token);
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

    /// A program's environment, which must not read the token before the agreement.
    fn token_with(consent: Option<&str>) -> Result<String, String> {
        token_if_agreed(|name| match name {
            CONSENT_VAR => consent.map(str::to_owned),
            "MONO_TOKEN" if consent == Some(CONSENT) => Some("t".into()),
            name => panic!("{name} was read"),
        })
    }

    #[test]
    fn the_token_is_read_only_with_the_exact_value() {
        assert_eq!(token_with(Some("yes-replace-my-webhook")).unwrap(), "t");
        for other in [
            None,
            Some(""),
            Some("yes"),
            Some("YES-REPLACE-MY-WEBHOOK"),
            Some("yes-replace-my-webhook "),
        ] {
            let told = token_with(other).unwrap_err();
            assert!(told.contains("replaces the webhook"), "{told}");
            assert!(
                told.contains("MONO_ALLOW_WEBHOOK=yes-replace-my-webhook"),
                "{told}"
            );
        }
    }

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
