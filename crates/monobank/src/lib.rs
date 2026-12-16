//! Unofficial async Rust SDK for the monobank APIs.
//!
//! This is the crate to add. Each monobank API is a module behind a feature:
//!
//! | Feature | Module | API |
//! |---|---|---|
//! | `personal` (default) | [`personal`] | Personal Open API: rates, jars, client info, statements, webhooks |
//! | `acquiring` | [`acquiring`] | Internet acquiring: invoices, refunds, wallets, subscriptions, QR, POS |
//!
//! ```sh
//! cargo add monobank                        # personal
//! cargo add monobank --features acquiring   # personal and acquiring
//! ```
//!
//! TLS: `rustls` is on by default. For the platform's TLS use
//! `default-features = false, features = ["personal", "native-tls"]`. The `axum`
//! feature adds ready webhook handlers.
//!
//! A first call, with no token:
//!
//! ```no_run
//! # async fn run() -> monobank::Result<()> {
//! let rates = monobank::personal::PublicClient::new().rates().await?;
//! println!("{} currency pairs", rates.len());
//! # Ok(())
//! # }
//! ```
//!
//! Every module re-exports what its calls need, so `monobank::personal::...` is enough;
//! the items shared by all APIs are also here at the root.
//!
//! Unofficial: this SDK is not made or endorsed by monobank.

/// Money, currencies and MCC codes, shared by every API.
pub use monobank_types as types;

pub use monobank_core::{
    ApiError, DecodeError, Error, IdempotencyKey, IntervalLimiter, PageOverflow, RateLimiter,
    ResponseTooLarge, Result, RetryPolicy, Secret, SignatureError,
};
pub use monobank_types::{Currency, Mcc, Money};

/// What a webhook receiver is built from, for every API: the bank's key
/// ([`KeyCache`](webhook::KeyCache)), filtering of redelivered events
/// ([`Deduper`](webhook::Deduper), [`MemoryDeduper`](webhook::MemoryDeduper)), the body
/// limit ([`check_body_size`](webhook::check_body_size)) and the answer to give
/// ([`WebhookError`](webhook::WebhookError), which an axum handler can return as is with the
/// `axum` feature).
pub use monobank_core::webhook;

/// Personal Open API (`api.monobank.ua`): public rates and jars without a token, and
/// with a personal token client info, statements and webhooks.
#[cfg(feature = "personal")]
pub use monobank_personal as personal;

/// Internet acquiring (`api.monobank.ua/api/merchant`): invoices, holds, refunds, saved
/// cards, subscriptions, QR and POS terminals.
#[cfg(feature = "acquiring")]
pub use monobank_acquiring as acquiring;
