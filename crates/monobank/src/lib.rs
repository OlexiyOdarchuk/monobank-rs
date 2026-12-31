//! Unofficial Rust SDK for the monobank APIs, async or blocking.
//!
//! This is the crate to add. Each monobank API is a module behind a feature:
//!
//! | Feature | Module | API |
//! |---|---|---|
//! | `personal` (default) | `monobank::personal` | Personal Open API: rates, jars, client info, statements, webhooks |
//! | `corporate` | `monobank::corporate` | Providers API: clients' data with their consent, signed with the company's key; monoКЕП |
//! | `acquiring` | `monobank::acquiring` | Internet acquiring: invoices, refunds, wallets, subscriptions, QR, POS, webhooks |
//! | `installment` | `monobank::installment` | Покупка частинами: installment orders, QR carts, guarantee letters, signed callbacks |
//! | `business` | `monobank::business` | corp-api for companies: accounts, statements, payments, salary, payslips |
//! | `openbanking` | `monobank::openbanking` | Open Banking (PSD2) over mTLS: consents, accounts, statements, payments |
//!
//! ```sh
//! cargo add monobank                        # personal
//! cargo add monobank --features acquiring   # personal and acquiring
//! cargo add monobank --no-default-features --features installment,tokio,rustls
//! ```
//!
//! How calls are made is a feature too, passed to every API that is on:
//!
//! - `tokio` (default): the async clients, on tokio and reqwest, and the webhook
//!   receivers.
//! - `blocking`: a `blocking::Client` in each API module, on ureq, which runs a call on
//!   the calling thread. With `default-features = false, features = ["personal",
//!   "blocking", "rustls"]` neither tokio nor reqwest is built.
//! - neither: the models and the `calls` of each API, which build requests and read
//!   answers without I/O. Without `std` too (it comes with both clients) the crate is
//!   `no_std` + `alloc`.
//!
//! TLS: `rustls` is on by default. For the platform's TLS use
//! `default-features = false, features = ["personal", "tokio", "native-tls"]`. The `axum`
//! feature adds ready webhook handlers (`into_router`), the `actix-web` feature the same
//! for actix-web 4 (`into_actix_resource`). `reqwest-0_13` adds `configure_reqwest_0_13`
//! to every client builder, to adjust the reqwest 0.13 client the SDK builds; without
//! it no reqwest type is part of the API, so a new reqwest is not a breaking change.
//! `k256-0_14` converts the secp256k1 `PublicKey` of `personal` and `corporate` to and
//! from `k256::PublicKey` (k256 0.14), in the same way.
//! `autoreport` sends the reports of undocumented API behaviour, which the SDK always
//! logs at `warn` with a prefilled issue link, to the issue tracker too: names and JSON
//! types only, never a value. Only the async client has `axum`, `actix-web`,
//! `reqwest-0_13` and `autoreport`, so each of them turns `tokio` on.
//!
// The examples below name modules that exist only with their feature. The hidden `# #[cfg(..)]`
// lines compile them to nothing without it, so `cargo test --doc` passes under every
// feature set (`scripts/facade-features.py`). `ignore` would hide a broken example.
//! A first call, with no token (feature `personal`):
//!
//! ```no_run
//! # #[cfg(all(feature = "personal", feature = "tokio"))]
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
//! Receiving the personal webhook (`cargo add monobank --features axum`): the bank
//! POSTs each new transaction, signed, to the URL set with
//! `monobank::personal::Client::set_webhook`; see `monobank::personal::webhook` for
//! other frameworks.
//!
//! ```no_run
//! # #[cfg(all(feature = "personal", feature = "axum"))]
//! # {
//! use monobank::personal::webhook::{Receiver, WebhookEvent};
//!
//! let webhook = Receiver::new().into_router(|event: WebhookEvent| async move {
//!     if let WebhookEvent::StatementItem(event) = event {
//!         println!("{} kopiyky", event.statement_item.amount);
//!     }
//!     Ok::<_, std::convert::Infallible>(())
//! });
//! // An `axum::Router`: GET answers 200 (the bank's check of the URL), POST checks
//! // the signature and runs the closure once per event. Mount it at a path with a
//! // secret segment from config, such as
//! // `Router::new().nest("/webhooks/monobank/personal/<secret>", webhook)`.
//! # let _ = webhook;
//! # }
//! ```
//!
//! Receiving acquiring webhooks (`cargo add monobank --features acquiring,axum`): the
//! bank POSTs the invoice, signed, to its `webHookUrl` at each change of status; see
//! `monobank::acquiring::webhook` for other frameworks.
//!
//! ```no_run
//! # #[cfg(all(feature = "acquiring", feature = "axum"))]
//! # {
//! use monobank::acquiring::Client;
//! use monobank::acquiring::invoice::InvoiceStatus;
//! use monobank::acquiring::webhook::{Receiver, WebhookEvent};
//!
//! let client = Client::new("merchant token");
//! let webhook = Receiver::new(client).into_router(|event: WebhookEvent| async move {
//!     match event {
//!         WebhookEvent::Invoice(invoice) if invoice.status == InvoiceStatus::Success => {
//!             println!("{} paid", invoice.invoice_id);
//!         }
//!         // Signed by the bank, and not readable by this SDK: store `event.body()`.
//!         WebhookEvent::Unparsed(event) => eprintln!("{}", event.report()),
//!         _ => {}
//!     }
//!     Ok::<_, std::convert::Infallible>(())
//! });
//! // An `axum::Router`: POST checks the signature and runs the closure once per state
//! // of an invoice. Mount it at a path with a secret segment from config, such as
//! // `Router::new().nest("/webhooks/monobank/acquiring/<secret>", webhook)`.
//! # let _ = webhook;
//! # }
//! ```
//!
//! # Rules that are easy to get wrong
//!
//! The same rules as the Agent Skill (`skills/monobank`) and `ARCHITECTURE.md`:
//!
//! 1. **Money is [`Money`]: whole minor units and a [`Currency`], never `f64`.** Parse
//!    amounts with `Money::parse_major`, add with `checked_add`, keep one total per
//!    currency; not every currency has 2 decimals.
//! 2. **Respect the bank's limits.** Personal `client_info` and `statement`: one call per
//!    60 s (the statement limit counts per token, says monobank's support). Give a
//!    client an `IntervalLimiter` rather than writing sleep loops. Rates change at most
//!    once in 5 minutes, so cache them. Too
//!    many calls from one IP get it blocked for about a day
//!    ([`ApiError::is_edge_block`]). The limits as measured are on the
//!    [rate limits](https://monobank.ishawyha.dev/rust/en/solutions/rate-limits/) page.
//! 3. **A statement call returns at most 500 rows and 31 days**, newest first. Use the
//!    `statement_stream` of a client for anything longer. In a personal statement row,
//!    `currency_code` is the operation's currency; `amount` and `balance` are in the
//!    account's.
//! 4. **Retries never do the work twice.** The SDK repeats only reads and calls with an
//!    [`IdempotencyKey`]. After a failed payment call, read its state before sending it
//!    again. A [`DecodeError`] on a call that changes something means it was done.
//! 5. **Verify every webhook** before acting on it (the receivers in each module do),
//!    answer fast (the personal API waits 5 s, then retries after 60 s and 600 s), and
//!    make handling idempotent.
//! 6. **Never log tokens or personal data.** Keep tokens in [`Secret`], read from the
//!    environment. Printing an [`Error`] is safe; printing `ApiError::body` is not.
//!    `Debug` of the models masks personal data, code that prints their fields does not.
//! 7. **Match with a wildcard.** [`Error`] and the bank's enums are `#[non_exhaustive]`;
//!    new values arrive as `Unknown(..)` and must not crash anything.
//! 8. **One client per token, built at start-up and shared.** `Client::new` does no I/O
//!    and cannot fail; clones share the connection pool and the limiter. Open Banking has
//!    no `new`: `Client::builder(environment).identity(..).build()` reads the certificate
//!    and fails on a bad one, so build it once at start-up and stop there on an error. The SDK starts
//!    no runtime: use the async clients from tokio, one client per runtime (each
//!    `#[tokio::test]` is one).
//!
//! # Dates and times
//!
//! The SDK's times are [`jiff`](https://docs.rs/jiff/1) types. Each API module
//! re-exports the ones its API uses, so their version always matches and a time to
//! pass in needs no `jiff` of your own: `Timestamp` in `personal`, `corporate`,
//! `acquiring`, `business` and `openbanking`; `Date` in `business` and `openbanking`;
//! `Date` and `DateTime` in `installment`. For spans (`ToSpan`) or a time zone
//! (`Europe/Kyiv`), add `jiff` 1 itself.
//!
//! # Documentation and examples
//!
//! The guides, in Ukrainian and English, are on the documentation site:
//! [quick start](https://monobank.ishawyha.dev/rust/en/start/quick-start/), [choosing an API](https://monobank.ishawyha.dev/rust/en/start/choosing-an-api/),
//! [errors and retries](https://monobank.ishawyha.dev/rust/en/solutions/errors-and-retries/),
//! [money and currencies](https://monobank.ishawyha.dev/rust/en/solutions/money-and-currencies/), the guides of each API, and
//! [testing](https://monobank.ishawyha.dev/rust/en/start/testkit/). For AI assistants:
//! <https://monobank.ishawyha.dev/rust/llms.txt> and the Agent Skill
//! ([use with AI](https://monobank.ishawyha.dev/rust/en/use-with-ai/)).
//!
//! One runnable program per API, in the repository's
//! [`crates/monobank/examples`](https://github.com/OlexiyOdarchuk/monobank-rs/blob/main/crates/monobank/examples) (credentials from environment variables, read-only
//! unless the file says otherwise):
//!
//! | Feature | Example | What it does |
//! |---|---|---|
//! | `personal` | [`quick_start`](https://github.com/OlexiyOdarchuk/monobank-rs/blob/main/crates/monobank/examples/quick_start.rs), [`rates`](https://github.com/OlexiyOdarchuk/monobank-rs/blob/main/crates/monobank/examples/rates.rs) | Exchange rates, no token |
//! | `personal` | [`client_info`](https://github.com/OlexiyOdarchuk/monobank-rs/blob/main/crates/monobank/examples/client_info.rs), [`statements`](https://github.com/OlexiyOdarchuk/monobank-rs/blob/main/crates/monobank/examples/statements.rs), [`statement_csv`](https://github.com/OlexiyOdarchuk/monobank-rs/blob/main/crates/monobank/examples/statement_csv.rs) | Your accounts and statements (`MONO_TOKEN`) |
//! | `personal` | [`jar_progress`](https://github.com/OlexiyOdarchuk/monobank-rs/blob/main/crates/monobank/examples/jar_progress.rs), [`jar_payments`](https://github.com/OlexiyOdarchuk/monobank-rs/blob/main/crates/monobank/examples/jar_payments.rs) | A public jar; payments into it confirmed by webhook |
//! | `acquiring` | [`acquiring_axum`](https://github.com/OlexiyOdarchuk/monobank-rs/blob/main/crates/monobank/examples/acquiring_axum.rs) | An invoice and its webhook in an axum server |
//! | `corporate` | [`corporate_access`](https://github.com/OlexiyOdarchuk/monobank-rs/blob/main/crates/monobank/examples/corporate_access.rs) | Ask a client for access, then read their accounts and statement |
//! | `business` | [`business_statement`](https://github.com/OlexiyOdarchuk/monobank-rs/blob/main/crates/monobank/examples/business_statement.rs), [`business_webhook`](https://github.com/OlexiyOdarchuk/monobank-rs/blob/main/crates/monobank/examples/business_webhook.rs) | The company's accounts and a 30-day statement; the payment webhook |
//! | `installment` | [`installment_order`](https://github.com/OlexiyOdarchuk/monobank-rs/blob/main/crates/monobank/examples/installment_order.rs) | An order through its whole flow in the sandbox |
//! | `openbanking` | [`openbanking_accounts`](https://github.com/OlexiyOdarchuk/monobank-rs/blob/main/crates/monobank/examples/openbanking_accounts.rs) | A customer's consent, then their balances |
//! | `personal` | [`errors`](https://github.com/OlexiyOdarchuk/monobank-rs/blob/main/crates/monobank/examples/errors.rs), [`webhook_relay`](https://github.com/OlexiyOdarchuk/monobank-rs/blob/main/crates/monobank/examples/webhook_relay.rs) | Handling each error; one webhook shared by several programs |
//! | none | [`money`](https://github.com/OlexiyOdarchuk/monobank-rs/blob/main/crates/monobank/examples/money.rs) | `Money`, currencies and MCC |
//! | `personal`, `blocking` | [`blocking`](https://github.com/OlexiyOdarchuk/monobank-rs/blob/main/crates/monobank/examples/blocking.rs) | Rates without tokio; checking a webhook in a synchronous handler |
//! | `personal`, `acquiring`, `installment` | [`offline`](https://github.com/OlexiyOdarchuk/monobank-rs/blob/main/crates/monobank/examples/offline.rs) | Building requests and reading answers without the network |
//!
//! Unofficial: this SDK is not made or endorsed by monobank.

// docs.rs labels each item with the features it needs (see `[package.metadata.docs.rs]`).
#![cfg_attr(docsrs, feature(doc_cfg))]
#![cfg_attr(not(feature = "std"), no_std)]

/// Money, currencies and MCC codes, shared by every API.
pub use monobank_types as types;

pub use monobank_core::{
    ApiError, DecodeError, Error, IdempotencyKey, Method, PageOverflow, ResponseTooLarge, Result,
    RetryPolicy, Secret, SignatureError, StatusCode, TransportError,
};
pub use monobank_types::{Currency, Mcc, Money};

#[cfg(feature = "blocking")]
pub use monobank_core::BlockingRateLimiter;
#[cfg(feature = "std")]
pub use monobank_core::IntervalLimiter;
#[cfg(feature = "tokio")]
pub use monobank_core::RateLimiter;

/// What a webhook receiver is built from, for every API: the bank's key
/// ([`KeyCache`](webhook::KeyCache)), filtering of redelivered events
/// ([`Deduper`](webhook::Deduper), [`MemoryDeduper`](webhook::MemoryDeduper)), the body
/// limit ([`check_body_size`](webhook::check_body_size)) and the answer to give
/// ([`WebhookError`](webhook::WebhookError), which an axum or actix-web handler can return
/// as is with the `axum` or `actix-web` feature).
#[cfg(feature = "tokio")]
pub use monobank_core::webhook;
/// What parsing a webhook event returns, without I/O. With the `tokio` feature this
/// module also holds what a webhook receiver is built from.
#[cfg(not(feature = "tokio"))]
pub use monobank_core::webhook;

/// Personal Open API (`api.monobank.ua`): public rates and jars without a token, and
/// with a personal token client info, statements and webhooks.
#[cfg(feature = "personal")]
pub use monobank_personal as personal;

/// Providers API (`api.monobank.ua`, corporate): with a client's consent, a company
/// reads the client's accounts and statements and asks them to sign documents with
/// monoКЕП. Every request is signed with the company's secp256k1 key.
///
/// ```no_run
/// # #[cfg(feature = "tokio")]
/// # {
/// use monobank::corporate::{AccessRequest, Client, CorporateKey, Permission};
///
/// # async fn run() -> Result<(), Box<dyn std::error::Error>> {
/// let client = Client::new(CorporateKey::from_pem_file("private.pem")?);
/// let access = client
///     .request_access(&AccessRequest::new().permissions([Permission::PersonalAccounts]))
///     .await?;
/// println!("show the client {}", access.accept_url);
/// # Ok(())
/// # }
/// # }
/// ```
#[cfg(feature = "corporate")]
pub use monobank_corporate as corporate;

/// Internet acquiring (`api.monobank.ua/api/merchant`): invoices, holds, refunds, saved
/// cards, subscriptions, QR and POS terminals.
#[cfg(feature = "acquiring")]
pub use monobank_acquiring as acquiring;

/// Покупка частинами (`u2.monobank.com.ua`): installment orders for stores, QR carts at
/// a cash desk, client checks, guarantee letters, the daily report and signed callbacks.
///
/// ```no_run
/// # #[cfg(feature = "tokio")]
/// # {
/// use monobank::installment::{Client, Environment, OrderId};
///
/// # async fn run() -> monobank::Result<()> {
/// let client = Client::builder("test_store_with_confirm", "secret_98765432--123-123")
///     .environment(Environment::Sandbox)
///     .build()?;
/// let state = client
///     .order_state(&OrderId::new("fa4a8249-336e-4e6d-9b85-79bc8be62377"))
///     .await?;
/// println!("{}", state.state);
/// # Ok(())
/// # }
/// # }
/// ```
#[cfg(feature = "installment")]
pub use monobank_installment as installment;

/// corp-api for legal entities (`corp-api.monobank.ua`): accounts and balances,
/// statements, payments, salary contacts and registries, payslips, the payment webhook.
///
/// ```no_run
/// # #[cfg(feature = "tokio")]
/// # {
/// # async fn run() -> monobank::Result<()> {
/// let client = monobank::business::Client::new("company token");
/// for account in client.accounts().await? {
///     match account.currency {
///         Some(currency) => println!("{:?} {} {currency}", account.iban, account.balance),
///         None => println!("{:?} {} (unknown currency)", account.iban, account.balance),
///     }
/// }
/// # Ok(())
/// # }
/// # }
/// ```
#[cfg(feature = "business")]
pub use monobank_business as business;

/// Open Banking (`openbanking.mono.bank`, PSD2 on the Berlin Group model) for licensed
/// third parties: consents, accounts, balances, statements and payments, over mutual
/// TLS with a qualified certificate; and the desk that issues test certificates.
///
/// ```no_run
/// # #[cfg(feature = "tokio")]
/// # {
/// use monobank::openbanking::{Client, ConsentId, Environment};
///
/// # async fn run() -> Result<(), Box<dyn std::error::Error>> {
/// let client = Client::builder(Environment::Stage)
///     .identity(
///         std::fs::read_to_string("qwac.pem")?,
///         std::fs::read_to_string("qwac.key")?,
///     )
///     .build()?;
/// let status = client
///     .consent_status(&ConsentId::new("2409105jHHToBoHe3Lqw"))
///     .await?;
/// println!("{status}");
/// # Ok(())
/// # }
/// # }
/// ```
#[cfg(feature = "openbanking")]
pub use monobank_openbanking as openbanking;
