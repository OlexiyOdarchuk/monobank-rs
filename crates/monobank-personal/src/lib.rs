//! The monobank API for individuals: the public endpoints that need no token (exchange
//! rates, the bank's public key, jars) and the personal API with a token (accounts,
//! statements, payments, setting the webhook) with the receiver of its webhook events.
//!
//! An unofficial SDK; most programs use it through the `monobank` crate. The official
//! documentation of the API is at <https://api.monobank.ua/docs/index.html>.
//!
//! # What is here
//!
//! | Task | Client | Call |
//! |---|---|---|
//! | Exchange rates of the bank | [`PublicClient`] | [`rates`](PublicClient::rates), then [`Rates::convert`] |
//! | The bank's public key (to check webhook signatures) | [`PublicClient`] | [`server_key`](PublicClient::server_key) |
//! | A jar's balance and goal | [`jar::JarClient`] | [`by_long_id`](jar::JarClient::by_long_id), [`by_short_id`](jar::JarClient::by_short_id) |
//! | A link to a jar with the amount and a comment filled in | [`jar::JarPayLink`] | [`ShortJarId::pay_link`](jar::ShortJarId::pay_link), then [`to_url`](jar::JarPayLink::to_url) |
//! | Your name, accounts and jars | [`Client`] | [`client_info`](Client::client_info) |
//! | A statement of up to 31 days, one call | [`Client`] | [`statement`](Client::statement) |
//! | A statement over any period | [`Client`] | [`statement_stream`](Client::statement_stream) |
//! | Client [payments](payment) | [`Client`] | [`create_payment`](Client::create_payment), [`payment_status`](Client::payment_status), [`cancel_payment`](Client::cancel_payment) |
//! | Where the bank sends events | [`Client`] | [`set_webhook`](Client::set_webhook) |
//! | Receiving the events (a POST per transaction) | [`webhook::Receiver`] | [`handle`](webhook::Receiver::handle), `into_router` (feature `axum`), `into_actix_resource` (feature `actix-web`) |
//! | Passing the events on to other programs, each with a filter | [`webhook::Receiver`] | [`relay_to`](webhook::ReceiverBuilder::relay_to), [`webhook::relay`] |
//! | Any of the calls above without I/O, for a front-end of your own | [`calls`] | [`calls::client_info`], [`calls::StatementPager`], ... |
//! | The same calls on the calling thread, without tokio (feature `blocking`) | `blocking::Client`, `blocking::PublicClient`, `blocking::JarClient` | the async client's method names, and `statement_iter` |
//!
//! [`PublicClient`] and [`jar::JarClient`] need no token or account at monobank.
//! Use a personal token from <https://api.monobank.ua/> only for your own accounts.
//! The bank can block services that collect other people's tokens. For access with
//! a client's consent, use the [providers API](https://api.monobank.ua/docs/corporate.html)
//! (`monobank-corporate`).
//!
//! # First call
//!
//! ```no_run
//! use monobank_personal::{Currency, Money, PublicClient};
//!
//! # async fn run() -> Result<(), Box<dyn std::error::Error>> {
//! let client = PublicClient::new();
//! let rates = client.rates().await?;
//!
//! // 100 US dollars in hryvnias, at the rate the bank buys dollars.
//! let dollars = Money::new(100_00, Currency::USD);
//! let hryvnias = rates.convert(dollars, Currency::UAH)?;
//! println!("{dollars} = {hryvnias}");
//! # Ok(())
//! # }
//! ```
//!
//! With a token:
//!
//! ```no_run
//! use futures_util::TryStreamExt;
//! use jiff::SignedDuration;
//! use monobank_personal::{Client, Currency, Timestamp};
//!
//! # async fn run() -> Result<(), Box<dyn std::error::Error>> {
//! let client = Client::new(std::env::var("MONO_TOKEN")?);
//! let info = client.client_info().await?;
//! let Some(account) = info.accounts_by_currency(Currency::UAH).next() else {
//!     return Ok(());
//! };
//!
//! // A quarter of transactions, newest first: a few calls, one a minute.
//! let from = Timestamp::now() - SignedDuration::from_hours(90 * 24);
//! let rows = client.statement_stream(&account.id, from, None);
//! let mut rows = std::pin::pin!(rows);
//! while let Some(row) = rows.try_next().await? {
//!     println!("{} {}", row.time, row.amount_in(Currency::UAH));
//! }
//! # Ok(())
//! # }
//! ```
//!
//! # Limits
//!
//! The personal API allows one [`client_info`](Client::client_info) and one
//! [`statement`](Client::statement) call per 60 s and can answer more with HTTP 429;
//! the statement limit counts per token, monobank's support said on 2026-12-23 (a live
//! check on 2026-12-24 found it not enforced at all: one observation, not a
//! guarantee). Keep the [`ClientInfo`], and give the [`Client`] a rate limiter so it
//! waits instead: [`IntervalLimiter::per_key`] of 60 s allows one statement call per
//! 60 s, whatever the account, and [`client_info`](Client::client_info) does not wait
//! for it. Give each token a limiter of its own; clients of one token share one.
//! [`statement_stream`](Client::statement_stream) waits 60 s between its own calls.
//!
//! The bank updates the rate table at most once in 5 minutes and answers frequent calls
//! with HTTP 429, so keep the [`Rates`] you got for at least 5 minutes instead of asking
//! again. The bank's key changes rarely: fetch it once and again only when a webhook names
//! another key id. Too many requests from one IP address can get it blocked by the bank's
//! edge for about a day ([`ApiError::is_edge_block`]).
//!
//! # Clients
//!
//! Every client of the SDK is made the same way:
//!
//! - `new()` never fails and does no I/O. The HTTP client inside is built on the first
//!   call; if that fails (the TLS library could not start), the call returns
//!   [`Error::Transport`] and the next call tries again.
//! - `builder()...build()` changes the defaults: timeouts, a proxy, extra root
//!   certificates, a test server's address, retries, a client-side rate limiter. Only
//!   `build` can fail, for a base URL that is invalid or plain `http` to another
//!   machine, or a proxy or root certificate that does not parse.
//! - With the `reqwest-0_13` feature, `configure_reqwest_0_13` adjusts the reqwest
//!   client the SDK builds (a setting the builder does not offer); the client is then
//!   built by `build`, so a TLS start-up failure shows up there.
//! - A client is cheap to clone (clones share the connection pool and the rate
//!   limiter) and is `Send + Sync + 'static`: make one when the app starts and share it,
//!   or put it into your framework's state.
//!
//! ```no_run
//! use std::time::Duration;
//!
//! use monobank_personal::{IntervalLimiter, PublicClient, RetryPolicy};
//!
//! # fn run() -> Result<(), Box<dyn std::error::Error>> {
//! let client = PublicClient::builder()
//!     .retry(RetryPolicy::default().max_attempts(2))
//!     .rate_limiter(IntervalLimiter::new(Duration::from_secs(60)))
//!     .timeout(Duration::from_secs(20))
//!     .proxy("http://proxy.internal:3128")
//!     .build()?;
//! # let _ = client;
//! # Ok(())
//! # }
//! ```
//!
//! # Errors
//!
//! Every call returns [`Error`], the one error type of the SDK. [`Error::Api`] holds an
//! [`ApiError`] when the bank answered with an error status; its helpers say what kind
//! ([`is_rate_limited`](ApiError::is_rate_limited), ...). Logging an error is safe: it
//! never contains bodies or personal data.
//!
//! Any call can also return [`Error::ResponseTooLarge`]: the answer went past the limit
//! the SDK reads (8 MiB; 64 KiB for an error answer, which is still an [`Error::Api`]),
//! so it stopped and discarded the rest. The usual cause is a proxy, a captive portal or
//! a wrong base URL, not the bank. It is not repeated.
//!
//! # Features
//!
//! - `std` (default): the standard library. Without it the crate is `no_std` + `alloc`,
//!   for devices: the models, [`calls`] (each call as a request and the step that reads
//!   its answer, sent by a front-end of your own, with [`calls::StatementPager`] for a
//!   statement over any period) and webhook [`verify`](webhook::verify) and
//!   [`parse`](webhook::parse). There the webhook and callback URLs are checked as text,
//!   more strictly (a lower-case ASCII host; see `set_webhook`).
//! - `tokio` (default): the async clients on tokio and reqwest (`Client`,
//!   `PublicClient`, `jar::JarClient`), `Client::statement_stream`, the webhook
//!   `Receiver` and the relay.
//! - `blocking`: the blocking clients on ureq (`blocking::Client`,
//!   `blocking::PublicClient`, `blocking::JarClient`): the same calls, made on the
//!   calling thread, with the same checks, retries and limits, and
//!   `blocking::Client::statement_iter` for a statement over any period. No tokio and
//!   no reqwest: `default-features = false, features = ["blocking", "rustls"]`.
//! - `rustls` (default): TLS through rustls.
//! - `native-tls`: TLS through the platform's library. Turning off the default
//!   features to drop rustls also drops `std` and `tokio`, so turn on `tokio` or
//!   `blocking` with it: without one there is no client.
//! - `axum`: `webhook::Receiver::into_router`, and `WebhookError` implements
//!   `axum::response::IntoResponse`.
//! - `reqwest-0_13`: `configure_reqwest_0_13` on the client builders, to adjust the
//!   reqwest 0.13 client the SDK builds. Without it no reqwest type is part of this
//!   crate's API.
//! - `k256-0_14`: [`PublicKey`] converts to and from `k256::PublicKey` (k256 0.14).
//!   Without it no k256 type is part of this crate's API.

// docs.rs labels each item with the features it needs (see `[package.metadata.docs.rs]`).
#![cfg_attr(docsrs, feature(doc_cfg))]
#![cfg_attr(not(feature = "std"), no_std)]
// Without `tokio` there are no async clients (`Client`, `PublicClient`, `JarClient`),
// and the docs name them and their methods as the main way in. Those links go nowhere
// only in such a build; the docs with every feature (docs.rs, CI's doc job with
// `--all-features`) check them all. The same as acquiring.
#![cfg_attr(not(feature = "tokio"), allow(rustdoc::broken_intra_doc_links))]

extern crate alloc;

/// What the modules of this crate take from `alloc`, the same with and without `std`.
/// With `std` the standard prelude has some of these already, so a module may not use
/// every name.
#[allow(unused_imports)]
mod prelude {
    pub(crate) use alloc::borrow::ToOwned;
    pub(crate) use alloc::boxed::Box;
    pub(crate) use alloc::format;
    pub(crate) use alloc::string::{String, ToString};
    pub(crate) use alloc::vec;
    pub(crate) use alloc::vec::Vec;
}

#[cfg(feature = "blocking")]
pub mod blocking;
pub mod calls;
mod client;
mod client_info;
pub mod jar;
mod jar_link;
mod pages;
mod payee_check;
pub mod payment;
mod public;
mod public_key;
mod rates;
mod redact;
mod server_key;
mod statement;
mod url_check;
pub mod webhook;
mod wire;

#[cfg(any(feature = "tokio", feature = "blocking"))]
pub use client::DEFAULT_STATEMENT_PACING;
#[cfg(feature = "tokio")]
pub use client::{Client, ClientBuilder};
pub use client_info::{
    Account, AccountId, AccountType, CashbackType, ClientId, ClientInfo, Iban, Jar, JarId,
    ManagedClient, MaskedPan, SendId, Tin,
};
#[cfg(feature = "tokio")]
pub use public::{PublicClient, PublicClientBuilder};
pub use public_key::{InvalidPublicKey, PublicKey};
pub use rates::{ConvertError, Rate, Rates};
pub use server_key::{ServerKey, ServerKeyId};
pub use statement::{StatementItem, StatementItemId};

pub use jiff::Timestamp;
#[cfg(feature = "blocking")]
pub use monobank_core::BlockingRateLimiter;
#[cfg(feature = "std")]
pub use monobank_core::IntervalLimiter;
#[cfg(feature = "tokio")]
pub use monobank_core::RateLimiter;
pub use monobank_core::{
    ApiError, BoxFuture, DecodeError, Error, InvalidRequest, PageOverflow, RateLimitContext,
    ResponseTooLarge, Result, RetryPolicy, RowError, RowErrorKind, Rows, Secret, TransportError,
};
pub use monobank_types::{Category, Currency, Mcc, Money};

/// Hooks for the fuzz targets (`fuzz/`, plans/fuzz.md), in no build but cargo-fuzz's.
#[cfg(all(fuzzing, feature = "tokio"))]
#[doc(hidden)]
pub mod __fuzz {
    /// See the relay's `fuzz_read_bodies`.
    #[must_use]
    pub fn relay_bodies(body: &[u8]) -> [Option<String>; 4] {
        crate::webhook::relay::fuzz_read_bodies(body)
    }

    /// The query of `GET /relay/v1/events/next`: the cursor written back and the wait,
    /// or the refusal's text.
    ///
    /// # Errors
    ///
    /// The refusal's text.
    pub fn relay_pull_query(query: Option<&str>) -> Result<(Option<String>, u64), String> {
        crate::webhook::relay::fuzz_read_pull_query(query)
    }

    /// A pull cursor read and written back, or `None` if it is not one.
    #[must_use]
    pub fn relay_cursor(text: &str) -> Option<String> {
        crate::webhook::relay::fuzz_cursor(text)
    }
}

/// What `monobank-corporate` and `monobank-laravel` share with this crate; not part of
/// the API.
#[doc(hidden)]
pub mod __private {
    pub use monobank_core::ensure_explicit_host;

    #[cfg(feature = "tokio")]
    pub use crate::pages::statement_rows;
    #[cfg(feature = "blocking")]
    pub use crate::pages::statement_rows_blocking;
    pub use crate::pages::{Walk as StatementWalk, check_window};
    pub use crate::statement::STATEMENT_ROWS;
}

#[cfg(test)]
mod report_names_tests;
