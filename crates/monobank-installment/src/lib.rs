//! monobank Покупка частинами (installments) for stores: the buyer pays for goods in 3
//! to 25 monthly parts without interest, and the store gets the whole price at once.
//!
//! An unofficial SDK; most programs use it through the `monobank` crate. The official
//! documentation is at <https://monobank.ua/api-docs/chast>.
//!
//! # What is here
//!
//! Everything goes through one [client](crate::LinkClient) with the store's id and
//! secret: the async `Client` (`tokio` feature, the default), the blocking
//! `blocking::Client` (`blocking`), or the pure [`calls`] run by a front-end of your
//! own with [`StoreAuth`].
//!
//! | Task | Calls |
//! |---|---|
//! | Sell in installments | [`create_order`](crate::LinkClient::create_order), [`order_state`](crate::LinkClient::order_state), [`confirm_order`](crate::LinkClient::confirm_order), [`reject_order`](crate::LinkClient::reject_order) |
//! | Hear from the bank | [`webhook::Receiver`], [`receive_callback`], [`verify_callback`], [`parse_callback`] |
//! | Returns and details | [`return_order`](crate::LinkClient::return_order), [`order_data`](crate::LinkClient::order_data), [`check_paid`](crate::LinkClient::check_paid) |
//! | Sell at a cash desk by QR code | [`create_qr_cart`](crate::LinkClient::create_qr_cart), [`cancel_qr_cart`](crate::LinkClient::cancel_qr_cart) |
//! | Check a buyer first | [`validate_client`](crate::LinkClient::validate_client) |
//! | Guarantee letters | [`guarantee_letter_pdf`](crate::LinkClient::guarantee_letter_pdf), [`guarantee_letter`](crate::LinkClient::guarantee_letter) |
//! | The day's operations | [`daily_report`](crate::LinkClient::daily_report), [`daily_report_rows`](crate::LinkClient::daily_report_rows) |
//!
//! The bank's deprecated calls are here too, marked `#[deprecated]` with their
//! replacement: [`order_info`](crate::LinkClient::order_info),
//! [`validate_client_v1`](crate::LinkClient::validate_client_v1),
//! [`guarantee_letter_v1`](crate::LinkClient::guarantee_letter_v1).
//!
//! # Credentials and environments
//!
//! The bank gives a store id and a secret when it connects the store. The sandbox and
//! the stage have public ones; [`Environment`] lists the hosts and what each is for.
//! Every request carries `store-id` and `signature`, the base64 HMAC-SHA256 of the
//! exact body bytes with the secret; the SDK computes it, and a repeated request
//! carries the same bytes and the same signature.
//!
//! # First order
//!
// It shows the async client, so it is compiled only with `tokio`.
#![cfg_attr(feature = "tokio", doc = "```no_run")]
#![cfg_attr(not(feature = "tokio"), doc = "```ignore")]
//! use jiff::civil::date;
//! use monobank_installment::order::{CreateOrderRequest, OrderInvoice, Product, SalesChannel};
//! use monobank_installment::{Client, Currency, Environment, Money, Phone, StoreOrderId};
//!
//! # async fn run() -> Result<(), Box<dyn std::error::Error>> {
//! let client = Client::builder("test_store_with_confirm", "secret_98765432--123-123")
//!     .environment(Environment::Sandbox)
//!     .build()?;
//!
//! let price = Money::parse_major("2499.99", Currency::UAH)?;
//! let order = CreateOrderRequest::new(
//!     StoreOrderId::new("ORD-1042"),
//!     Phone::new("+380501234564"),
//!     price,
//!     OrderInvoice::new("INV-1042", date(2024, 1, 15), SalesChannel::Internet),
//!     [3, 6, 10],
//!     [Product::new("Телевізор", 1, price)],
//! )
//! .result_callback("https://shop.example/installment/callback");
//! let created = client.create_order(&order).await?;
//!
//! // Later, woken by the callback or by polling. A callback is only a hint (a
//! // captured one can be posted again), so ask the bank. The docs have the goods handed
//! // over in this state and the order confirmed after; here it is confirmed first.
//! let state = client.order_state(&created.order_id).await?;
//! if state.is_waiting_for_store_confirm() {
//!     let confirmed = client.confirm_order(&created.order_id).await?;
//!     if confirmed.is_paid() {
//!         // Hand over the goods.
//!     }
//! }
//! # Ok(())
//! # }
//! ```
//!
//! The [`order`] module has the whole flow and what each state means; [`qr`] the flow
//! at a cash desk.
//!
//! # Callbacks
//!
//! With `result_callback` set, the bank posts `{"order_id", "state",
//! "order_sub_state"}` when the buyer accepts and when the order fails, signed like the
//! requests. [`receive_callback`] takes the headers and the body as your
//! framework gives them, refuses a missing, malformed or wrong signature, and returns
//! the state; its error's `status()` is
//! what to answer. The signature covers only the body, so a callback someone captured
//! can be posted again later: take a callback as a hint to look, and act on what
//! [`order_state`](crate::LinkClient::order_state) or
//! [`confirm_order`](crate::LinkClient::confirm_order) answer, not on the callback.
//!
//! To treat the same state twice as one, use the [`webhook::Receiver`]: it checks the
//! callback as above and runs your handler once per state ([`OrderStateInfo`] has a
//! `DedupKey`); with the `axum` feature `into_router` gives a
//! ready axum router.
//!
//! # Money
//!
//! The API writes hryvnias as JSON decimals (`"total_sum": 2499.99`). Here they are
//! [`Money`] in [`Currency::UAH`]: requests write exactly two decimals, answers are
//! read from the number's digits, never through a float, so `0.10` is ten kopecks. An
//! amount with a non-zero digit after the kopecks (`2.505`) is a decode error, not
//! rounded. Amounts must be in UAH and positive, and an order's total and a return's
//! sum at least 1 UAH; others are refused before sending.
//! A request with these amounts is serialized only by `serde_json` into JSON text,
//! which is what the SDK does.
//!
//! # Repeats
//!
//! Every call is a `POST`. The calls that only read (state, details, check paid,
//! client validation, guarantee letters, report) are repeated after a temporary
//! failure, per the client's [`RetryPolicy`]. The others are sent once:
//! [`create_order`](crate::LinkClient::create_order) is safe to send again yourself with the same
//! `store_order_id` (the bank answers with the order it has); for the rest read the
//! state before trying again.
//!
//! # Private data
//!
//! The store secret is a [`Secret`]: `Debug` prints `***`. Phones, the buyer's names,
//! tax number, passport, card and IBAN are personal data: `Debug` hides them, and so
//! the names of goods, the seller's and the payee's names, codes and accounts, and the
//! paths of callback URLs (a URL shows as its origin). Errors never carry a body or the
//! signature.
//!
//! # Errors
//!
//! Every call returns [`Error`], the one error type of the SDK. The bank's error
//! answers are `{"message": "..."}`, in [`ApiError::description`], with the `Trace-Id`
//! header in [`ApiError::trace_id`]: give it to the bank's support.
//!
//! # Features
//!
//! - `std` (default): the standard library. Without it the crate is `no_std` +
//!   `alloc`: the models, [`calls`] and the request signing ([`StoreAuth`]), for a
//!   device. A store secret on a device signs orders and returns for the whole store:
//!   keep it out of firmware that others can read.
//! - `tokio` (default): the async client on tokio and reqwest, the callback checks
//!   ([`receive_callback`], [`parse_callback`]) and the webhook receiver (`webhook`).
//! - `blocking`: the blocking client on ureq, `blocking::Client`. It needs a TLS feature
//!   too (`rustls` or `native-tls`), or it cannot reach the bank. The build has no tokio
//!   and no reqwest only with the default features off: `default-features = false,
//!   features = ["blocking", "rustls"]`.
//! - `rustls` (default): TLS through rustls.
//! - `native-tls`: TLS through the platform's library. To drop rustls, turn off the
//!   default features and name the client you use, since `tokio` goes with them:
//!   `default-features = false, features = ["tokio", "native-tls"]`, or
//!   `["blocking", "native-tls"]`. `native-tls` alone gives no client.
//! - `reqwest-0_13`: `configure_reqwest_0_13` on the client builders, to adjust the
//!   reqwest 0.13 client the SDK builds. Without it no reqwest type is part of this
//!   crate's API.
//! - `axum`: `Receiver::into_router`, a ready axum router for the callback URL, and
//!   `IntoResponse` for `WebhookError`.
//! - `actix-web`: `Receiver::into_actix_resource` and `ResponseError` for
//!   `WebhookError`.
//!
#![cfg_attr(
    feature = "tokio",
    doc = "[`webhook::Receiver`]: crate::webhook::Receiver"
)]
#![cfg_attr(
    not(feature = "tokio"),
    doc = concat!(
        "[`webhook::Receiver`]: https://docs.rs/monobank-installment/",
        env!("CARGO_PKG_VERSION"),
        "/monobank_installment/webhook/struct.Receiver.html"
    )
)]
#![cfg_attr(
    feature = "tokio",
    doc = "[`receive_callback`]: crate::Client::receive_callback"
)]
#![cfg_attr(
    not(feature = "tokio"),
    doc = concat!(
        "[`receive_callback`]: https://docs.rs/monobank-installment/",
        env!("CARGO_PKG_VERSION"),
        "/monobank_installment/struct.Client.html#method.receive_callback"
    )
)]
#![cfg_attr(feature = "tokio", doc = "[`parse_callback`]: crate::parse_callback")]
#![cfg_attr(
    not(feature = "tokio"),
    doc = concat!(
        "[`parse_callback`]: https://docs.rs/monobank-installment/",
        env!("CARGO_PKG_VERSION"),
        "/monobank_installment/fn.parse_callback.html"
    )
)]
#![cfg_attr(
    any(feature = "tokio", feature = "blocking"),
    doc = "[`verify_callback`]: crate::LinkClient::verify_callback"
)]
#![cfg_attr(
    not(any(feature = "tokio", feature = "blocking")),
    doc = "[`verify_callback`]: crate::StoreAuth::verify_callback"
)]
#![cfg_attr(docsrs, feature(doc_cfg))]
#![cfg_attr(not(feature = "std"), no_std)]

extern crate alloc;

/// What the modules of this crate take from `alloc`, the same with and without `std`.
/// With `std` the standard prelude has some of these already, so a module may not use
/// every name.
#[allow(unused_imports)]
mod prelude {
    pub(crate) use alloc::borrow::{Cow, ToOwned};
    pub(crate) use alloc::boxed::Box;
    pub(crate) use alloc::format;
    pub(crate) use alloc::string::{String, ToString};
    pub(crate) use alloc::vec;
    pub(crate) use alloc::vec::Vec;
}

#[cfg(feature = "blocking")]
pub mod blocking;
#[cfg(feature = "tokio")]
mod callback;
pub mod calls;
#[cfg(feature = "tokio")]
mod client;
mod cms;
mod common;
mod environment;
pub mod guarantee;
mod money;
pub mod order;
pub mod qr;
pub mod report;
mod sign;
pub mod validate;
#[cfg(feature = "tokio")]
pub mod webhook;

// Where the docs shared by every build link a client method: the async client when it
// is built, else the blocking one, else the pure call of the same name, so that no link
// breaks with a feature off.
#[cfg(all(not(feature = "tokio"), feature = "blocking"))]
#[allow(unused_imports, reason = "only doc links use it")]
use blocking::Client as LinkClient;
#[cfg(not(any(feature = "tokio", feature = "blocking")))]
#[allow(unused_imports, reason = "only doc links use it")]
use calls as LinkClient;
#[cfg(feature = "tokio")]
#[allow(unused_imports, reason = "only doc links use it")]
use client::Client as LinkClient;

#[cfg(feature = "tokio")]
pub use callback::parse_callback;
#[cfg(feature = "tokio")]
pub use client::{Client, ClientBuilder};
pub use common::{BankTime, Iban, MaskedCard, OrderId, Phone, QrId, StoreOrderId, StoreReturnId};
pub use environment::Environment;
pub use money::{LetterAmount, ParsePercentError, Percent};
pub use order::{OrderState, OrderStateInfo, OrderSubState};
pub use sign::{SIGNATURE_HEADER, STORE_ID_HEADER, StoreAuth};

#[cfg(feature = "blocking")]
pub use monobank_core::BlockingRateLimiter;
#[cfg(feature = "std")]
pub use monobank_core::IntervalLimiter;
#[cfg(feature = "tokio")]
pub use monobank_core::RateLimiter;
#[cfg(feature = "tokio")]
pub use monobank_core::webhook::WebhookError;
pub use monobank_core::{
    ApiError, BoxFuture, DecodeError, Error, InvalidRequest, RateLimitContext, ResponseTooLarge,
    Result, RetryPolicy, RowError, RowErrorKind, Secret, SignatureError, TransportError,
};
pub use monobank_types::{Currency, Money};

/// Dates and the bank's offset-free times in the API: from `jiff`, re-exported so the
/// version always matches.
pub use jiff::civil::{Date, DateTime};

#[cfg(test)]
mod redact_tests;
#[cfg(test)]
#[cfg(feature = "tokio")]
mod report_names_tests;
