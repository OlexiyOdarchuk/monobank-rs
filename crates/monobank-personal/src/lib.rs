//! The monobank API for individuals: the public endpoints that need no token (exchange
//! rates, the bank's public key, jars), and later the personal Open API and its
//! webhooks.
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
//!
//! None of these needs a token or an account at monobank. The personal API with a token
//! (accounts, statements) and its webhooks are not implemented yet.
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
//! # Limits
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
//! - `builder()...build()` changes the defaults: another HTTP client, a test server's
//!   address, retries, a client-side rate limiter. Only `build` can fail, for a base
//!   URL that is invalid or plain `http` to another machine.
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
//!     .build()?;
//!
//! // To get a TLS start-up failure when the app starts rather than on the first call,
//! // build the HTTP client yourself. Keep redirects off.
//! let http = monobank_personal::reqwest::Client::builder()
//!     .redirect(monobank_personal::reqwest::redirect::Policy::none())
//!     .build()?;
//! let eager = PublicClient::builder().http_client(http).build()?;
//! # let _ = (client, eager);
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
//! - `rustls` (default): TLS through rustls.
//! - `native-tls`: TLS through the platform's library. Turn off the default features to
//!   drop rustls.

mod client;
mod client_info;
pub mod jar;
mod pages;
mod public;
mod rates;
mod redact;
mod server_key;
mod statement;

pub use client::{Client, ClientBuilder, DEFAULT_STATEMENT_PACING};
pub use client_info::{
    Account, AccountId, AccountType, CashbackType, ClientId, ClientInfo, Iban, Jar, JarId,
    ManagedClient, MaskedPan, SendId, Tin,
};
pub use public::{PublicClient, PublicClientBuilder};
pub use rates::{ConvertError, Rate, Rates};
pub use server_key::{ServerKey, ServerKeyId};
pub use statement::{StatementItem, StatementItemId};

pub use jiff::Timestamp;
pub use monobank_core::{
    ApiError, BoxFuture, DecodeError, Error, IntervalLimiter, InvalidRequest, PageOverflow,
    RateLimitContext, RateLimiter, ResponseTooLarge, Result, RetryPolicy, Secret,
};
pub use monobank_types::{Currency, Mcc, Money};

/// The HTTP client library of the SDK. A client you pass to `http_client(...)` of a
/// client builder must come from this version.
pub use monobank_core::reqwest;
