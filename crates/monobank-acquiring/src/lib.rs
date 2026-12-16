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
//! | The merchant and its statement | [`merchant_details`](Client::merchant_details), [`statement`](Client::statement), [`submerchants`](Client::submerchants), [`employees`](Client::employees) |
//! | The bank's key for webhooks | [`pubkey`](Client::pubkey) |
//! | QR cash desks | [`qr_list`](Client::qr_list), [`qr_details`](Client::qr_details), [`qr_reset_amount`](Client::qr_reset_amount) |
//! | Saved cards, Apple Pay, Google Pay | [`wallet`](Client::wallet), [`delete_card`](Client::delete_card), [`wallet_payment`](Client::wallet_payment) |
//! | Subscriptions | [`create_subscription`](Client::create_subscription), [`subscription_status`](Client::subscription_status), [`subscription_payments`](Client::subscription_payments), [`subscriptions`](Client::subscriptions), [`cancel_subscription`](Client::cancel_subscription), [`remove_subscription`](Client::remove_subscription) |
//! | monopay button keys | [`monopay_import_key`](Client::monopay_import_key), [`monopay_keys`](Client::monopay_keys), [`monopay_delete_key`](Client::monopay_delete_key) |
//! | Split payments | [`split_receivers`](Client::split_receivers), [`split_receiver`](Client::split_receiver) |
//! | Terminals in a smartphone | [`t2p_terminals`](Client::t2p_terminals), [`t2p_payment_status`](Client::t2p_payment_status) |
//! | POS refunds | [`pos_cancel`](Client::pos_cancel), [`pos_cancel_status`](Client::pos_cancel_status) |
//!
//! Checking webhook signatures and helpers that wait for an invoice are not here yet.
//!
//! # First invoice
//!
//! ```no_run
//! use monobank_acquiring::invoice::InvoiceRequest;
//! use monobank_acquiring::order::{BasketItem, MerchantPaymInfo};
//! use monobank_acquiring::{Client, Currency, Decimal, Money};
//!
//! # async fn run() -> Result<(), Box<dyn std::error::Error>> {
//! let client = Client::new(std::env::var("MONO_ACQUIRING_TOKEN")?);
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
//!             .webhook_url("https://shop.example/mono/webhook"),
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
//! # Repeats
//!
//! Reading calls (`GET`) are repeated after a temporary failure, per the client's
//! [`RetryPolicy`]. Calls that move money or create something (`POST`) are sent once:
//! the bank documents no idempotency key, so after [`Error::Transport`] read the state
//! ([`invoice_status`](Client::invoice_status)) before trying again.
//! [`send_receipt`](Client::send_receipt) is a `GET` but is sent once too, as each
//! request e-mails the buyer. [`delete_card`](Client::delete_card) (`DELETE`) is sent
//! once; after [`Error::Transport`], list the wallet to see whether the card is gone.
//!
//! # Private data
//!
//! Card tokens ([`CardToken`]), card data, Apple Pay and Google Pay tokens and the
//! merchant token are secrets: `Debug` prints `***`. Card masks, e-mails, IBANs and
//! people's names and tax numbers are personal data: `Debug` hides them too. Errors
//! never carry the query string (where a card token or an e-mail may be) or a body.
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
//! - `rustls` (default): TLS through rustls.
//! - `native-tls`: TLS through the platform's library. Turn off the default features to
//!   drop rustls.

pub mod basket;
mod client;
mod common;
pub mod error_code;
pub mod invoice;
pub mod merchant;
pub mod monopay;
pub mod order;
pub mod poll;
pub mod pos;
pub mod qr;
pub mod reconcile;
mod redact;
pub mod split;
pub mod subscription;
pub mod t2p;
pub mod wallet;
pub mod webhook;

pub use client::{Client, ClientBuilder};
pub use common::{
    CardToken, Decimal, Email, EmployeeId, Iban, InitiationKind, InvoiceId, MaskedPan,
    ParseDecimalError, PaymentType, Rrn, SaveCardData, SplitReceiverId, SubmerchantCode, WalletId,
};

pub use monobank_core::{
    ApiError, BoxFuture, DecodeError, Error, IntervalLimiter, InvalidRequest, RateLimitContext,
    RateLimiter, ResponseTooLarge, Result, RetryPolicy, Secret,
};
pub use monobank_types::{Currency, Money};

/// The HTTP client library of the SDK. A client you pass to `http_client(...)` of a
/// client builder must come from this version.
pub use monobank_core::reqwest;
