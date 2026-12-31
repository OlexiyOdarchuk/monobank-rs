//! monobank corp-api for legal entities and sole proprietors: accounts and balances,
//! statements, payments, salary contacts and registries, payslips, and the payment
//! webhook.
//!
//! An unofficial SDK; most programs use it through the `monobank` crate with the
//! `business` feature, as `monobank::business`. The official documentation is at
//! <https://corp-api.monobank.ua/docs/> (spec version `1.0.2`).
//!
//! # What is here
//!
//! Outgoing requests go through one [client](crate::LinkClient) with the company's token (from the business
//! cabinet, <https://web.monobank.ua/?modal=tokens>).
//!
//! | Task | Calls |
//! |---|---|
//! | Accounts and balances | [`accounts`](crate::LinkClient::accounts), [`account`](crate::LinkClient::account), [`account_balances`](crate::LinkClient::account_balances) |
//! | Statement | [`statement`](crate::LinkClient::statement), [`statement_stream`], [`statement_payment`](crate::LinkClient::statement_payment) |
//! | Payments | [`prepare_payment`](crate::LinkClient::prepare_payment), [`payment_state`](crate::LinkClient::payment_state), [`payment_state_by_reference`](crate::LinkClient::payment_state_by_reference) |
//! | Salary contacts | [`salary_contacts`](crate::LinkClient::salary_contacts), [`salary_contacts_stream`], [`search_salary_contacts`](crate::LinkClient::search_salary_contacts), [`search_salary_contacts_stream`], [`salary_contact`](crate::LinkClient::salary_contact), [`create_salary_contact`](crate::LinkClient::create_salary_contact), [`delete_salary_contact`](crate::LinkClient::delete_salary_contact), [`delete_salary_contacts`](crate::LinkClient::delete_salary_contacts) |
//! | Salary registry in one call | [`salary_registry_types`](crate::LinkClient::salary_registry_types), [`create_salary_registry`](crate::LinkClient::create_salary_registry), [`salary_registry_status`](crate::LinkClient::salary_registry_status) |
//! | Salary registry in batches | [`submit_salary_registry_batch`](crate::LinkClient::submit_salary_registry_batch), [`finalize_salary_registry`](crate::LinkClient::finalize_salary_registry), [`search_salary_registry_recipients`](crate::LinkClient::search_salary_registry_recipients) |
//! | Payslips | [`upload_payslips`](crate::LinkClient::upload_payslips), [`delete_payslips`](crate::LinkClient::delete_payslips), [`payslip_import_status`](crate::LinkClient::payslip_import_status), [`delete_payslip_import`](crate::LinkClient::delete_payslip_import), [`send_payslips`](crate::LinkClient::send_payslips), [`payslip_pdf`](crate::LinkClient::payslip_pdf) |
//! | Payment webhook | [`save_webhook`] |
//! | Any of the calls above without I/O, for a front-end of your own | [`calls`]: [`calls::accounts`], [`calls::StatementPager`], ... |
//!
//! [`webhook::Receiver`] verifies payment events using the published protocol.
//! The delivery details still need a live check.
//!
//! # First calls
//!
// It shows the async client, so it is compiled only with `tokio`.
#![cfg_attr(feature = "tokio", doc = "```no_run")]
#![cfg_attr(not(feature = "tokio"), doc = "```ignore")]
//! use jiff::{Timestamp, ToSpan};
//! use monobank_business::Client;
//! use monobank_business::statement::StatementQuery;
//!
//! # async fn run() -> Result<(), Box<dyn std::error::Error>> {
//! let client = Client::new(std::env::var("MONO_BUSINESS_TOKEN")?);
//!
//! for account in client.accounts().await? {
//!     match account.currency {
//!         Some(currency) => println!("{:?}: {} {currency}", account.iban, account.balance),
//!         None => println!("{:?}: {} (unknown currency)", account.iban, account.balance),
//!     }
//!     let day = StatementQuery::since(Timestamp::now() - 24.hours()).limit(500);
//!     for row in client.statement(&account.iban, &day).await? {
//!         println!("  {} {:?} {:?}", row.time, row.amount(), row.status);
//!     }
//! }
//! # Ok(())
//! # }
//! ```
//!
//! # Money
//!
//! Payments and salary rows take a [`Money`], so an amount goes with its currency; the
//! bank pays in hryvnias only, from 0.01 to 100 000 000.00, and an amount outside that
//! is refused before anything is sent. Statement rows keep the raw minor-unit `amount`
//! and add [`amount()`](statement::StatementItem::amount). Balances come from the bank
//! as decimal numbers (`1234.56`): they are kept as their exact text in
//! [`DecimalAmount`], never as a float, and turn into [`Money`] with
//! [`to_money`](DecimalAmount::to_money).
//!
//! # Repeats
//!
//! Reading calls are repeated after a temporary failure, per the client's
//! [`RetryPolicy`]; so is the recipient search, a `POST` that only reads.
//! [`prepare_payment`](crate::LinkClient::prepare_payment),
//! [`create_salary_registry`](crate::LinkClient::create_salary_registry) and
//! [`submit_salary_registry_batch`](crate::LinkClient::submit_salary_registry_batch), the three
//! calls whose spec has `idempotency-key`, require an [`IdempotencyKey`]: with it they
//! are repeated too, and after an error you call again with the same key. The deletes of
//! contacts, payslips and an import are repeated as well; for one contact or an import a
//! 404 on a repeat is success. Every other call that changes something has no key and is
//! sent once, never repeated, even where the spec says a repeat is harmless; its docs say
//! what to read before trying again.
//!
//! # Private data
//!
//! IBANs, tax numbers, documents, people's names, card numbers, salaries, payment
//! purposes and registry names are personal data: `Debug` hides them (an IBAN shows
//! its country and last four characters, the rest is `***`). The
//! token and the webhook secrets are [`Secret`]s. An error's `Display` and `Debug`
//! never show a body, a query string or a value from the URL's path, so logging an
//! error is safe: an IBAN in `/ext/v1/accounts/{iban}` or a tax number in a search
//! stays out. [`ApiError::path`] does return the path with its
//! values, for debugging: do not log it.
//!
//! # Errors
//!
//! Every call returns [`Error`], the one error type of the SDK. [`Error::Api`] holds an
//! [`ApiError`] when the bank answered with an error status; [`ApiError::code`] is the
//! bank's `errorCode`, listed in [`error_code`].
//!
//! # Features
//!
//! - `std` (default): the standard library. Without it the crate is `no_std` + `alloc`:
//!   the models, the pure calls ([`calls`]) and the statement walk
//!   ([`calls::StatementPager`]), for a device with a front-end of its own. A corp-api
//!   token on a device can pay from the company's accounts: it carries the same risk as
//!   a personal token, or worse, so keep it out of firmware that others can read.
//! - `tokio` (default): the async client on tokio and reqwest, its streams, and the
//!   payment webhook (`webhook`).
//! - `blocking`: the blocking client on ureq, `blocking::Client`. It needs a TLS feature
//!   too (`rustls` or `native-tls`), or it cannot reach the bank. The build has no tokio
//!   and no reqwest only with the default features off: `default-features = false,
//!   features = ["blocking", "rustls"]`.
//! - `axum`: mount a payment webhook with `webhook::Receiver::into_router` and the token
//!   endpoint with `webhook::TokenEndpoint::into_router`.
//! - `actix-web`: the same as actix-web resources, `into_actix_resource`.
//! - `autoreport`: sends reports of undocumented API behaviour to the SDK's report
//!   service, as described in the [crate root](https://docs.rs/monobank-core/latest/monobank_core/#features) of `monobank-core`.
//! - `rustls` (default): TLS through rustls.
//! - `native-tls`: TLS through the platform's library. To drop rustls, turn off the
//!   default features and name the client you use, since `tokio` goes with them:
//!   `default-features = false, features = ["tokio", "native-tls"]`, or
//!   `["blocking", "native-tls"]`. `native-tls` alone gives no client.
//! - `reqwest-0_13`: `configure_reqwest_0_13` on the client builders, to adjust the
//!   reqwest 0.13 client the SDK builds. Without it no reqwest type is part of this
//!   crate's API.
//!

// docs.rs labels each item with the features it needs (see `[package.metadata.docs.rs]`).
#![cfg_attr(
    any(feature = "tokio", feature = "blocking"),
    doc = "[`statement_stream`]: crate::LinkClient::statement_stream"
)]
#![cfg_attr(
    not(any(feature = "tokio", feature = "blocking")),
    doc = concat!(
        "[`statement_stream`]: https://docs.rs/monobank-business/",
        env!("CARGO_PKG_VERSION"),
        "/monobank_business/struct.Client.html#method.statement_stream"
    )
)]
#![cfg_attr(
    any(feature = "tokio", feature = "blocking"),
    doc = "[`salary_contacts_stream`]: crate::LinkClient::salary_contacts_stream"
)]
#![cfg_attr(
    not(any(feature = "tokio", feature = "blocking")),
    doc = concat!(
        "[`salary_contacts_stream`]: https://docs.rs/monobank-business/",
        env!("CARGO_PKG_VERSION"),
        "/monobank_business/struct.Client.html#method.salary_contacts_stream"
    )
)]
#![cfg_attr(
    any(feature = "tokio", feature = "blocking"),
    doc = "[`search_salary_contacts_stream`]: crate::LinkClient::search_salary_contacts_stream"
)]
#![cfg_attr(
    not(any(feature = "tokio", feature = "blocking")),
    doc = concat!(
        "[`search_salary_contacts_stream`]: https://docs.rs/monobank-business/",
        env!("CARGO_PKG_VERSION"),
        "/monobank_business/struct.Client.html#method.search_salary_contacts_stream"
    )
)]
#![cfg_attr(
    any(feature = "tokio", feature = "blocking"),
    doc = "[`save_webhook`]: crate::LinkClient::save_webhook"
)]
#![cfg_attr(
    not(any(feature = "tokio", feature = "blocking")),
    doc = concat!(
        "[`save_webhook`]: https://docs.rs/monobank-business/",
        env!("CARGO_PKG_VERSION"),
        "/monobank_business/struct.Client.html#method.save_webhook"
    )
)]
#![cfg_attr(
    feature = "tokio",
    doc = "[`webhook::Receiver`]: crate::webhook::Receiver"
)]
#![cfg_attr(
    not(feature = "tokio"),
    doc = concat!(
        "[`webhook::Receiver`]: https://docs.rs/monobank-business/",
        env!("CARGO_PKG_VERSION"),
        "/monobank_business/webhook/struct.Receiver.html"
    )
)]
#![cfg_attr(docsrs, feature(doc_cfg))]
#![cfg_attr(not(feature = "std"), no_std)]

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

mod accounts;
#[cfg(feature = "blocking")]
pub mod blocking;
pub mod calls;
#[cfg(feature = "tokio")]
mod client;
mod common;
pub mod error_code;
mod pages;
pub mod payments;
pub mod payslips;
mod redact;
pub mod salary;
pub mod statement;
#[cfg(feature = "tokio")]
pub mod webhook;
#[cfg(feature = "std")]
pub mod webhooks;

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

pub use accounts::{Account, DailyBalance};
#[cfg(feature = "tokio")]
pub use client::{Client, ClientBuilder};
pub use common::{
    AmountError, CardNumber, DecimalAmount, Document, DocumentType, ExternalReference, Iban, Inn,
    MaskedPan, Page, PaymentId, PersonId,
};

#[cfg(feature = "blocking")]
pub use monobank_core::BlockingRateLimiter;
#[cfg(feature = "std")]
pub use monobank_core::IntervalLimiter;
#[cfg(feature = "tokio")]
pub use monobank_core::RateLimiter;
pub use monobank_core::{
    ApiError, BoxFuture, DecodeError, Error, IdempotencyKey, InvalidRequest, PageOverflow,
    RateLimitContext, ResponseTooLarge, Result, RetryPolicy, RowError, RowErrorKind, Rows, Secret,
    TransportError,
};
pub use monobank_types::{Currency, Money};

/// Dates and times in the API: from `jiff`, re-exported so the version always matches.
pub use jiff::Timestamp;
pub use jiff::civil::Date;

#[cfg(test)]
mod redact_tests;
#[cfg(test)]
#[cfg(feature = "tokio")]
mod report_names_tests;
