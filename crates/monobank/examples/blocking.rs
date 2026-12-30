//! Run with `cargo run -p monobank --example blocking --no-default-features --features personal,blocking,rustls`.

// region: client
use monobank::{IntervalLimiter, personal::blocking::PublicClient};
use std::{sync::Arc, time::Duration};

fn main() -> monobank::Result<()> {
    let limiter = Arc::new(IntervalLimiter::new(Duration::from_secs(300)));
    let client = PublicClient::builder().rate_limiter(limiter).build()?;
    let rates = client.rates()?;
    println!("{} currency pairs", rates.len());
    Ok(())
}
// endregion

// region: handler
use monobank::personal::{ServerKey, webhook};

/// Authenticate a personal webhook before decoding it.
///
/// # Errors
/// Returns the signature or decoding error for a rejected body.
pub fn authenticated(
    key: &ServerKey,
    body: &[u8],
    signature: &str,
) -> Result<webhook::WebhookEvent, Box<dyn std::error::Error>> {
    webhook::verify(key, body, signature)?;
    Ok(webhook::parse(body)?)
}
// endregion
