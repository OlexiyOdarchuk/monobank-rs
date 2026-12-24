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
//! Outgoing requests go through one [`Client`] with the company's token (from the business
//! cabinet, <https://web.monobank.ua/?modal=tokens>).
//!
//! | Task | Calls |
//! |---|---|
//! | Accounts and balances | [`accounts`](Client::accounts), [`account`](Client::account), [`account_balances`](Client::account_balances) |
//! | Statement | [`statement`](Client::statement), [`statement_stream`](Client::statement_stream), [`statement_payment`](Client::statement_payment) |
//! | Payments | [`prepare_payment`](Client::prepare_payment), [`payment_state`](Client::payment_state), [`payment_state_by_reference`](Client::payment_state_by_reference) |
//! | Salary contacts | [`salary_contacts`](Client::salary_contacts), [`salary_contacts_stream`](Client::salary_contacts_stream), [`search_salary_contacts`](Client::search_salary_contacts), [`search_salary_contacts_stream`](Client::search_salary_contacts_stream), [`salary_contact`](Client::salary_contact), [`create_salary_contact`](Client::create_salary_contact), [`delete_salary_contact`](Client::delete_salary_contact), [`delete_salary_contacts`](Client::delete_salary_contacts) |
//! | Salary registry in one call | [`salary_registry_types`](Client::salary_registry_types), [`create_salary_registry`](Client::create_salary_registry), [`salary_registry_status`](Client::salary_registry_status) |
//! | Salary registry in batches | [`submit_salary_registry_batch`](Client::submit_salary_registry_batch), [`finalize_salary_registry`](Client::finalize_salary_registry), [`search_salary_registry_recipients`](Client::search_salary_registry_recipients) |
//! | Payslips | [`upload_payslips`](Client::upload_payslips), [`delete_payslips`](Client::delete_payslips), [`payslip_import_status`](Client::payslip_import_status), [`delete_payslip_import`](Client::delete_payslip_import), [`send_payslips`](Client::send_payslips), [`payslip_pdf`](Client::payslip_pdf) |
//! | Payment webhook | [`save_webhook`](Client::save_webhook) |
//! | Any of the calls above without I/O, for a front-end of your own | [`calls`]: [`calls::accounts`], [`calls::StatementPager`], ... |
//!
//! [`webhook::Receiver`] verifies payment events using the published protocol.
//! The delivery details still need a live check.
//!
//! # First calls
//!
//! ```no_run
//! use jiff::{Timestamp, ToSpan};
//! use monobank_business::Client;
//! use monobank_business::statement::StatementQuery;
//!
//! # async fn run() -> Result<(), Box<dyn std::error::Error>> {
//! let client = Client::new(std::env::var("MONO_BUSINESS_TOKEN")?);
//!
//! for account in client.accounts().await? {
//!     println!("{:?}: {} {}", account.iban, account.balance, account.currency);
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
//! [`prepare_payment`](Client::prepare_payment),
//! [`create_salary_registry`](Client::create_salary_registry) and
//! [`submit_salary_registry_batch`](Client::submit_salary_registry_batch), the three
//! calls whose spec has `idempotency-key`, require an [`IdempotencyKey`]: with it they
//! are repeated too, and after an error you call again with the same key. Every other
//! call that changes something has no key and is sent once, never repeated, even
//! where the spec says a repeat is harmless; its docs say what to read before trying
//! again.
//!
//! # Private data
//!
//! IBANs, tax numbers, documents, people's names, card numbers, salaries and payment
//! purposes are personal data: `Debug` hides them (an IBAN shows its country and last
//! four characters). The token and the webhook secrets are [`Secret`]s. An error's
//! `Display` and `Debug` never show a body, a query string or a value from the URL's
//! path, so logging an error is safe: an IBAN in `/ext/v1/accounts/{iban}` or a tax
//! number in a search stays out. [`ApiError::path`] does return the path with its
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
//! - `axum`: mount a payment webhook with `webhook::Receiver::into_router`.
//! - `rustls` (default): TLS through rustls.
//! - `native-tls`: TLS through the platform's library. Turn off the default features to
//!   drop rustls.
//! - `reqwest-0_13`: `configure_reqwest_0_13` on the client builders, to adjust the
//!   reqwest 0.13 client the SDK builds. Without it no reqwest type is part of this
//!   crate's API.

// docs.rs labels each item with the features it needs (see `[package.metadata.docs.rs]`).
#![cfg_attr(docsrs, feature(doc_cfg))]

mod accounts;
pub mod calls;
mod client;
mod common;
pub mod error_code;
mod pages;
pub mod payments;
pub mod payslips;
mod redact;
pub mod salary;
pub mod statement;
pub mod webhook;
pub mod webhooks;

pub use accounts::{Account, DailyBalance};
pub use client::{Client, ClientBuilder};
pub use common::{
    AmountError, CardNumber, DecimalAmount, Document, DocumentType, ExternalReference, Iban, Inn,
    MaskedPan, Page, PaymentId, PersonId,
};

pub use monobank_core::{
    ApiError, BoxFuture, DecodeError, Error, IdempotencyKey, IntervalLimiter, InvalidRequest,
    PageOverflow, RateLimitContext, RateLimiter, ResponseTooLarge, Result, RetryPolicy, Secret,
    TransportError,
};
pub use monobank_types::{Currency, Money};

/// Dates and times in the API: from `jiff`, re-exported so the version always matches.
pub use jiff::Timestamp;
pub use jiff::civil::Date;

#[cfg(test)]
mod report_names_tests;
