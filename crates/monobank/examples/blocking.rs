//! Blocking calls without tokio: the public rates, and a personal webhook checked in a
//! synchronous handler. The code of the "Blocking calls" guide.
//!
//! `cargo run -p monobank --example blocking --no-default-features --features personal,blocking,rustls`

// region: client
use monobank::{IntervalLimiter, RetryPolicy, personal::blocking::PublicClient};
use std::{sync::Arc, time::Duration};

fn main() -> monobank::Result<()> {
    let limiter = Arc::new(IntervalLimiter::new(Duration::from_secs(300)));
    // No repeats: they would wait for the limiter too, 5 minutes each.
    let client = PublicClient::builder()
        .retry(RetryPolicy::none())
        .rate_limiter(limiter)
        .build()?;
    let rates = client.rates()?;
    println!("{} currency pairs", rates.len());
    Ok(())
}
// endregion

// region: handler
use monobank::personal::{ServerKey, webhook};

/// The bank's key, to fetch at start-up and keep.
///
/// Ask for it with a client that does not have the limiter of the rates, such as
/// [`PublicClient::new`]: that limiter counts every call of its client, so the key
/// would wait up to 5 minutes after the rates.
///
/// # Errors
/// As [`PublicClient::server_key`].
pub fn bank_key(client: &PublicClient) -> monobank::Result<ServerKey> {
    client.server_key()
}

/// Checks the signature of a personal webhook, then reads the event.
///
/// `body` is the bytes as they came, `x_sign` the `X-Sign` header.
///
/// # Errors
/// The signature error (answer 401) or the decoding error of the body.
pub fn authenticated(
    key: &ServerKey,
    body: &[u8],
    x_sign: &str,
) -> Result<webhook::WebhookEvent, Box<dyn std::error::Error>> {
    webhook::verify(key, body, x_sign)?;
    Ok(webhook::parse(body)?)
}
// endregion
