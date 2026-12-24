//! monobank Покупка частинами (installments) for stores: the buyer pays for goods in 3
//! to 25 monthly parts without interest, and the store gets the whole price at once.
//!
//! An unofficial SDK; most programs use it through the `monobank` crate. The official
//! documentation is at <https://monobank.ua/api-docs/chast>.
//!
//! # What is here
//!
//! Everything goes through one [`Client`] with the store's id and secret.
//!
//! | Task | Calls |
//! |---|---|
//! | Sell in installments | [`create_order`](Client::create_order), [`order_state`](Client::order_state), [`confirm_order`](Client::confirm_order), [`reject_order`](Client::reject_order) |
//! | Hear from the bank | [`webhook::Receiver`], [`receive_callback`](Client::receive_callback), [`verify_callback`](Client::verify_callback), [`parse_callback`] |
//! | Returns and details | [`return_order`](Client::return_order), [`order_data`](Client::order_data), [`check_paid`](Client::check_paid) |
//! | Sell at a cash desk by QR code | [`create_qr_cart`](Client::create_qr_cart), [`cancel_qr_cart`](Client::cancel_qr_cart) |
//! | Check a buyer first | [`validate_client`](Client::validate_client) |
//! | Guarantee letters | [`guarantee_letter_pdf`](Client::guarantee_letter_pdf), [`guarantee_letter`](Client::guarantee_letter) |
//! | The day's operations | [`daily_report`](Client::daily_report) |
//!
//! The bank's deprecated calls are here too, marked `#[deprecated]` with their
//! replacement: [`order_info`](Client::order_info),
//! [`validate_client_v1`](Client::validate_client_v1),
//! [`guarantee_letter_v1`](Client::guarantee_letter_v1).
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
//! ```no_run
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
//! // captured one can be posted again), so ask the bank, then confirm, and hand over
//! // the goods only when the confirmation came back as SUCCESS.
//! let state = client.order_state(&created.order_id).await?;
//! if state.is_waiting_for_store_confirm() {
//!     let confirmed = client.confirm_order(&created.order_id).await?;
//!     if confirmed.state.is_success() {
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
//! requests. [`Client::receive_callback`] takes the headers and the body as your
//! framework gives them, refuses a missing, malformed or wrong signature, and returns
//! the state; its error's [`status`](monobank_core::webhook::WebhookError::status) is
//! what to answer. The signature covers only the body, so a callback someone captured
//! can be posted again later: take a callback as a hint to look, and act on what
//! [`Client::order_state`] or [`Client::confirm_order`] answer, not on the callback.
//!
//! To treat the same state twice as one, use the [`webhook::Receiver`]: it checks the
//! callback as above and runs your handler once per state ([`OrderStateInfo`] has a
//! [`DedupKey`](webhook::DedupKey)); with the `axum` feature `into_router` gives a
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
//! [`create_order`](Client::create_order) is safe to send again yourself with the same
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
//! - `rustls` (default): TLS through rustls.
//! - `native-tls`: TLS through the platform's library. Turn off the default features to
//!   drop rustls.
//! - `reqwest-0_13`: `configure_reqwest_0_13` on the client builders, to adjust the
//!   reqwest 0.13 client the SDK builds. Without it no reqwest type is part of this
//!   crate's API.
//! - `axum`: `Receiver::into_router`, a ready axum router for the callback URL, and
//!   `IntoResponse` for [`WebhookError`].

// docs.rs labels each item with the features it needs (see `[package.metadata.docs.rs]`).
#![cfg_attr(docsrs, feature(doc_cfg))]

mod callback;
mod client;
mod common;
pub mod guarantee;
mod money;
pub mod order;
pub mod qr;
pub mod report;
mod sign;
pub mod validate;
pub mod webhook;

pub use callback::parse_callback;
pub use client::{Client, ClientBuilder, Environment};
pub use common::{Iban, MaskedCard, OrderId, Phone, QrId, StoreOrderId, StoreReturnId};
pub use money::{LetterAmount, ParsePercentError, Percent};
pub use order::{OrderState, OrderStateInfo, OrderSubState};
pub use sign::{SIGNATURE_HEADER, STORE_ID_HEADER};

pub use monobank_core::webhook::WebhookError;
pub use monobank_core::{
    ApiError, BoxFuture, DecodeError, Error, IntervalLimiter, InvalidRequest, RateLimitContext,
    RateLimiter, ResponseTooLarge, Result, RetryPolicy, Secret, SignatureError, TransportError,
};
pub use monobank_types::{Currency, Money};

/// Dates and the bank's offset-free times in the API: from `jiff`, re-exported so the
/// version always matches.
pub use jiff::civil::{Date, DateTime};

#[cfg(test)]
mod redact_tests;
#[cfg(test)]
mod report_names_tests;
