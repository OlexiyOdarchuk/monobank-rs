//! monobank acquiring: take card payments on a site, in an app, by QR code or on a
//! phone, and manage them: invoices, holds, refunds, saved cards, subscriptions, split
//! payments, POS refunds.
//!
//! An unofficial SDK; most programs use it through the `monobank` crate. The official
//! documentation is at <https://monobank.ua/api-docs/acquiring> (the older `ReDoc` spec,
//! version `v2410`, at <https://api.monobank.ua/docs/acquiring.html>).
//!
//! # What is here
//!
//! Everything goes through one [`Client`] with the merchant's token.
//!
//! | Task | Calls |
//! |---|---|
//! | Take a payment on a page | [`create_invoice`](Client::create_invoice), [`invoice_status`](Client::invoice_status), [`remove_invoice`](Client::remove_invoice) |
//! | Refund, capture a hold | [`cancel_invoice`](Client::cancel_invoice), [`finalize_invoice`](Client::finalize_invoice) |
//! | Pay with card data (PCI DSS) | [`payment_direct`](Client::payment_direct), [`sync_payment`](Client::sync_payment) |
//! | Receipts and fiscal checks | [`receipt`](Client::receipt), [`send_receipt`](Client::send_receipt), [`fiscal_checks`](Client::fiscal_checks) |
//! | The merchant and its statement | [`merchant_details`](Client::merchant_details), [`statement`](Client::statement), [`submerchants`](Client::submerchants), [`employees`](Client::employees) (deprecated) |
//! | The bank's key for webhooks | [`pubkey`](Client::pubkey) |
//! | QR cash desks | [`qr_list`](Client::qr_list), [`qr_details`](Client::qr_details), [`qr_reset_amount`](Client::qr_reset_amount) |
//! | Saved cards, Apple Pay, Google Pay | [`wallet`](Client::wallet), [`delete_card`](Client::delete_card), [`wallet_payment`](Client::wallet_payment) |
//! | Subscriptions | [`create_subscription`](Client::create_subscription), [`subscription_status`](Client::subscription_status), [`subscription_payments`](Client::subscription_payments), [`subscriptions`](Client::subscriptions), all pages of both ([`subscriptions_stream`](Client::subscriptions_stream), [`subscription_payments_stream`](Client::subscription_payments_stream)), [`cancel_subscription`](Client::cancel_subscription), [`remove_subscription`](Client::remove_subscription) |
//! | monopay button keys | [`monopay_import_key`](Client::monopay_import_key), [`monopay_keys`](Client::monopay_keys), [`monopay_delete_key`](Client::monopay_delete_key) |
//! | Split payments | [`split_receivers`](Client::split_receivers), [`split_receiver`](Client::split_receiver) |
//! | Terminals in a smartphone | [`t2p_terminals`](Client::t2p_terminals), [`t2p_payment_status`](Client::t2p_payment_status) |
//! | POS refunds | [`pos_cancel`](Client::pos_cancel), [`pos_cancel_status`](Client::pos_cancel_status) |
//!
//! And around the calls:
//!
//! | Task | Items |
//! |---|---|
//! | Receive webhooks: signature, redeliveries, what to answer | [`webhook::Receiver`] (axum router with the `axum` feature), [`webhook::verify`] |
//! | Wait for an invoice to settle; see `expired` without a webhook | [`poll_invoice`](Client::poll_invoice) |
//! | A basket checked against the amount | [`basket::Basket`] |
//! | Compare the statement with your records | [`reconcile::reconcile`] |
//! | What a subscription or its charge means for access: first payment, failed renewal, lost card, cancelled | [`subscription::classify_charge`], [`subscription::classify_subscription`] |
//! | Sign the order of the monopay button | [`monopay::MonopaySigningKey`] |
//!
//! # First invoice
//!
#![cfg_attr(feature = "tokio", doc = "```no_run")]
#![cfg_attr(not(feature = "tokio"), doc = "```ignore")]
//! use monobank_acquiring::invoice::InvoiceRequest;
//! use monobank_acquiring::order::{BasketItem, MerchantPaymInfo};
//! use monobank_acquiring::{Client, Currency, Decimal, Money};
//!
//! # async fn run() -> Result<(), Box<dyn std::error::Error>> {
//! let client = Client::new(std::env::var("MONO_ACQUIRING_TOKEN")?);
//! // The webhook's path has a secret segment (see `webhook`).
//! let secret = std::env::var("MONOBANK_ACQUIRING_WEBHOOK_PATH_SECRET")?;
//!
//! let order = MerchantPaymInfo::new()
//!     .reference("order-1042")
//!     .destination("Табуретки")
//!     .basket_item(BasketItem::new("Табуретка", Decimal::from(2), 21_00, "stool-1"));
//! let invoice = client
//!     .create_invoice(
//!         &InvoiceRequest::new(Money::new(42_00, Currency::UAH))
//!             .merchant_paym_info(order)
//!             .redirect_url("https://shop.example/orders/1042")
//!             .webhook_url(format!("https://shop.example/webhooks/monobank/acquiring/{secret}")),
//!     )
//!     .await?;
//! println!("send the buyer to {}", invoice.page_url);
//!
//! // Later, if a webhook was missed:
//! let state = client.invoice_status(&invoice.invoice_id).await?;
//! println!("{} {}", state.status, state.amount());
//! # Ok(())
//! # }
//! ```
//!
//! # The flow of a payment
//!
//! 1. **Create** the invoice ([`create_invoice`](Client::create_invoice)) with a
//!    `webHookUrl`, and send the buyer to its `pageUrl`. A basket built with
//!    [`basket::Basket`] is checked against the amount first.
//! 2. **The buyer pays** on the bank's page and is sent back to `redirectUrl`. That
//!    return proves nothing: anyone can open the URL, and the buyer may never come
//!    back.
//! 3. **The webhook** says what happened: the bank POSTs the invoice, signed, at each
//!    change of status. [`webhook::Receiver`] checks the signature, filters the bank's
//!    redeliveries and runs your code once per state; webhooks may come out of order, so
//!    keep the state with the later `modifiedDate`. Not every **expired** invoice sends
//!    a webhook: the `invoice/create` docs promise one only for a hold not finalized in
//!    time and for an unpaid invoice created with `saveCardData`, and the
//!    `payment-direct` and `wallet/payment` docs promise none.
//!    [`poll_invoice`](Client::poll_invoice) shows `expired` for the rest, and fills in a
//!    webhook that was lost.
//! 4. **Refund** with [`cancel_invoice`](Client::cancel_invoice) (a hold is captured
//!    with [`finalize_invoice`](Client::finalize_invoice)); the refund's outcome comes
//!    by webhook too.
//! 5. **Reconcile** now and then: [`reconcile::reconcile`] compares the merchant's
//!    [`statement`](Client::statement) with your records and finds payments you
//!    missed, records the bank does not know, and refunds made elsewhere.
//!
#![cfg_attr(feature = "tokio", doc = "```no_run")]
#![cfg_attr(not(feature = "tokio"), doc = "```ignore")]
//! use monobank_acquiring::invoice::InvoiceStatus;
//! use monobank_acquiring::webhook::{HeaderMap, Receiver, WebhookEvent};
//! use monobank_acquiring::Client;
//!
//! # async fn mark_paid(_: &monobank_acquiring::InvoiceId) -> Result<(), std::io::Error> { Ok(()) }
//! // Made once, when the app starts; cheap to clone into each request.
//! let receiver = Receiver::new(Client::new("merchant token"));
//!
//! // In the handler of POST webHookUrl, with the body as it came, in a task of its own
//! // so it finishes even if the bank hangs up:
//! async fn on_webhook(receiver: Receiver, headers: HeaderMap, body: Vec<u8>) -> u16 {
//!     let result = tokio::spawn(async move {
//!         receiver
//!             .handle(&headers, &body, |event| async move {
//!                 match event {
//!                     WebhookEvent::Invoice(invoice) if invoice.status == InvoiceStatus::Success => {
//!                         // Find the order by the id `create_invoice` returned (never by
//!                         // `reference` alone), and compare the amount and the currency.
//!                         mark_paid(&invoice.invoice_id).await
//!                     }
//!                     // Another status; or `Unparsed`, a signed body this SDK cannot
//!                     // read: store its `body()`, it is never a payment.
//!                     _ => Ok(()),
//!                 }
//!             })
//!             .await
//!     })
//!     .await;
//!     match result {
//!         Ok(Ok(())) => 200,
//!         Ok(Err(error)) => error.status().as_u16(), // 401, 503, ...: the bank tries again
//!         Err(_panicked) => 500,
//!     }
//! }
//! # let _ = receiver;
//! ```
//!
//! # Money
//!
//! The bank counts in minor units (kopiyky) with a currency code. Requests take a
//! [`Money`], so an amount always goes with its currency; answers keep the raw `amount`
//! and `ccy` fields and add a method that returns [`Money`]. Quantities and percents
//! with decimals are [`Decimal`], exact to three digits, never a float.
//!
//! An amount never means "all" by being 0: a full refund is
//! [`CancelRequest::full`](invoice::CancelRequest::full), a partial one
//! [`CancelRequest::partial`](invoice::CancelRequest::partial), and a partial refund,
//! a capture, a POS refund or a subscription refund of 0 or less is refused before
//! anything is sent.
//!
//! # What an answer always has
//!
//! The answer to a call that changes something has its id and status, or it is
//! [`Error::Decode`]; so is a row of money without its status, amount or currency.
//! Everything else is an `Option`: dates, codes and descriptions are `None` when the bank
//! left them out or sent something unreadable, never a zero, `false` or an empty text made
//! up by the SDK. Before you act on money, look at what you need and treat `None` as "not
//! known".
//!
//! # Repeats
//!
//! Reading calls (`GET`) are repeated after a temporary failure, per the client's
//! [`RetryPolicy`]. Calls that move money or create something (`POST`) are sent once:
//! the bank documents no idempotency key. [`delete_card`](Client::delete_card)
//! (`DELETE`) and [`send_receipt`](Client::send_receipt) are sent once too: the last is a
//! `GET`, but each request e-mails the buyer.
//!
//! For a call that changes something, **these errors mean unknown, not failed**:
//! [`Error::Transport`], [`Error::Decode`], [`Error::ResponseTooLarge`], and
//! [`Error::Api`] with a 3xx, 408, a 5xx or a success status (the bank wrote an `errCode`
//! into it). Do not repeat it: each call's "Unknown outcome" says what to read first.
//! Give every payment attempt a new `reference` and every refund attempt a new `ext_ref`,
//! stored before sending, or there is nothing to look for. The
//! guides have the rules in full, for
//! [payments](https://monobank.ishawyha.dev/rust/en/guides/acquiring/accept-payment/#5-a-new-attempt)
//! and [refunds](https://monobank.ishawyha.dev/rust/en/guides/acquiring/refunds/).
//! [`DecodeError::id`] and [`ApiError::id`] name the invoice, subscription or key that was made
//! although the answer could not be read or has an `errCode`.
//!
//! # Private data
//!
//! Card tokens ([`CardToken`]), card data, Apple Pay and Google Pay tokens and the
//! merchant token are secrets: `Debug` prints `***`. Card masks, e-mails, IBANs,
//! people's names and tax numbers, free text and names of goods are personal data:
//! `Debug` hides them too, shows a card number as its last four digits and a URL as
//! its origin. Errors never carry the query string (where a card token or an e-mail
//! may be) or a body.
//!
//! # Clients
//!
//! - [`Client::new`] never fails and does no I/O. The HTTP client inside is built on
//!   the first call; if that fails (the TLS library could not start), the call returns
//!   [`Error::Transport`] and the next call tries again.
//! - [`Client::builder`]`(...).build()` changes the defaults: another HTTP client, a test
//!   server's address, retries, a client-side rate limiter, the `X-Cms` headers. Only
//!   `build` can fail.
//! - A client is cheap to clone and is `Send + Sync + 'static`.
//! - A test token (from <https://api.monobank.ua/>) is declared with
//!   [`Client::builder`]`(...).`[`mode`](ClientBuilder::mode)`(`[`Mode::Test`]`)`. The
//!   requests do not change, but the client refuses before sending the calls that go
//!   wrong on a test token: the split calls (one of them can switch split mode on for
//!   the token for good) and the receipt calls. [`Mode`] has the list and the opt-out.
//!
//! # Errors
//!
//! Every call returns [`Error`], the one error type of the SDK. [`Error::Api`] holds an
//! [`ApiError`] when the bank answered with an error status;
//! [`ApiError::code`] is the bank's `errCode`, listed in [`error_code`]. Logging an
//! error is safe: it never contains bodies, query strings or personal data.
//!
//! # Features
//!
//! - `std` (default): the standard library. Without it the crate is `no_std` + `alloc`,
//!   for devices: the models, [`calls`] (each call as a request and the step that reads
//!   its answer, sent by a front-end of your own), [`poll::InvoicePoll`] (the steps of
//!   an invoice poll) and webhook [`verify`](webhook::verify) and
//!   [`parse`](webhook::parse).
//! - `tokio` (default): the async client, [`Client`], on tokio and reqwest, with
//!   `poll_invoice` and the webhook `Receiver`.
//! - `blocking`: the blocking client, `blocking::Client`, on ureq: the same calls, made
//!   on the calling thread, with the same checks, retries, limits and test-mode
//!   refusals. It adds no tokio and no reqwest of its own, but `tokio` is a default
//!   feature: to be without them, turn the defaults off. It needs `rustls` or
//!   `native-tls`; without one every call to the bank fails.
//! - `rustls` (default): TLS through rustls.
//! - `native-tls`: TLS through the platform's library. Turn off the default features to
//!   drop rustls. Alone it brings no client: name `tokio` or `blocking` next to it.
//! - `axum`: `webhook::Receiver::into_router`, and `WebhookError` as an axum response.
//! - `actix-web`: `webhook::Receiver::into_actix_resource`, and `WebhookError` as an
//!   actix-web response.
//! - `autoreport`: sends reports of undocumented API behaviour to the SDK's report
//!   server (see the README). Off by default: turning it on is the consent.
//! - `reqwest-0_13`: `configure_reqwest_0_13` on the client builders, to adjust the
//!   reqwest 0.13 client the SDK builds. Without it no reqwest type is part of this
//!   crate's API.
//!
//! With the defaults off, name the client and its TLS (in `Cargo.toml`):
//!
//! ```toml
//! # The async client, TLS through the platform's library:
//! monobank-acquiring = { version = "1", default-features = false, features = ["tokio", "native-tls"] }
//! # The blocking client, no tokio:
//! monobank-acquiring = { version = "1", default-features = false, features = ["blocking", "rustls"] }
//! ```

// docs.rs labels each item with the features it needs (see `[package.metadata.docs.rs]`).
#![cfg_attr(docsrs, feature(doc_cfg))]
// The unit tests always have the standard library (their harness needs it); what the
// features gate stays gated in them.
#![cfg_attr(not(any(feature = "std", test)), no_std)]
// Without `tokio` there is no async `Client`, and the docs name it (and its methods)
// some 150 times as the main way in. Those links go nowhere only in such a build; the
// docs with every feature (docs.rs, CI's doc job with `--all-features`) check them all.
#![cfg_attr(not(feature = "tokio"), allow(rustdoc::broken_intra_doc_links))]

extern crate alloc;

/// What the modules of this crate take from `alloc`, the same with and without `std`.
/// With `std` the standard prelude has some of these already, so a module may not use
/// every name.
#[allow(unused_imports)]
mod prelude {
    pub(crate) use alloc::borrow::ToOwned;
    pub(crate) use alloc::format;
    pub(crate) use alloc::string::{String, ToString};
    pub(crate) use alloc::vec::Vec;
}

mod answer;
pub mod basket;
#[cfg(feature = "blocking")]
pub mod blocking;
#[cfg(feature = "tokio")]
mod client;
mod common;
pub mod error_code;
pub mod invoice;
pub mod merchant;
mod mode;
pub mod monopay;
pub mod order;
#[cfg(any(feature = "tokio", feature = "blocking"))]
mod pages;
pub mod poll;
pub mod pos;
pub mod qr;
#[cfg(feature = "std")]
pub mod reconcile;
mod redact;
#[cfg(any(feature = "tokio", feature = "blocking"))]
mod settings;
pub mod split;
pub mod subscription;
pub mod t2p;
pub mod wallet;
pub mod webhook;

/// Every call of the API as a pure function: it checks the arguments and returns a
/// [`Call`](monobank_core::Call), the request and the step that reads its answer, and
/// sends nothing.
///
/// For a front-end of your own (a device, another HTTP client): send
/// [`Call::request`](monobank_core::Call::request), then give the answer to
/// [`Call::finish`](monobank_core::Call::finish), or to
/// [`Call::finish_repeated`](monobank_core::Call::finish_repeated) if it answers a repeat
/// and an earlier attempt may have reached the bank. The clients run the same functions,
/// so a call made here is the call they make. What the clients add is theirs alone: the
/// `X-Token` header (put the merchant's token there), the CMS headers
/// (`ClientBuilder::cms`) and the test-mode refusals ([`Mode`]).
///
/// ```
/// use monobank_acquiring::{InvoiceId, calls};
///
/// # fn main() -> monobank_acquiring::Result<()> {
/// let call = calls::invoice_status(&InvoiceId::new("p2_9ZgpZVsl3"))?;
/// let request = call.request();
/// assert_eq!(request.method().as_str(), "GET");
/// assert_eq!(request.path()?, "/api/merchant/invoice/status");
/// assert!(calls::invoice_status(&InvoiceId::new(" ")).is_err());
/// # Ok(())
/// # }
/// ```
pub mod calls {
    pub use crate::invoice::calls::*;
    pub use crate::merchant::calls::*;
    pub use crate::monopay::calls::*;
    pub use crate::pos::calls::*;
    pub use crate::qr::calls::*;
    pub use crate::split::calls::*;
    pub use crate::subscription::calls::*;
    pub use crate::t2p::calls::*;
    pub use crate::wallet::calls::*;
}

#[cfg(feature = "tokio")]
pub use client::{Client, ClientBuilder};
pub use common::{
    CardToken, Decimal, Email, Iban, InitiationKind, InvoiceId, MaskedPan, ParseDecimalError,
    PaymentType, Rrn, SaveCardData, SplitReceiverId, SubmerchantCode, WalletId,
};
pub use mode::Mode;

// Deprecated, and still public until a major release removes it.
#[allow(deprecated)]
pub use common::EmployeeId;

#[cfg(feature = "blocking")]
pub use monobank_core::BlockingRateLimiter;
#[cfg(feature = "std")]
pub use monobank_core::IntervalLimiter;
#[cfg(feature = "tokio")]
pub use monobank_core::RateLimiter;
pub use monobank_core::{
    ApiError, BoxFuture, DecodeError, Error, InvalidRequest, RateLimitContext, ResponseTooLarge,
    Result, RetryPolicy, Secret, TransportError,
};
pub use monobank_types::{Currency, Money};

/// Times in the API: from `jiff`, re-exported so the version always matches.
pub use jiff::Timestamp;

#[cfg(test)]
mod report_names_tests;
