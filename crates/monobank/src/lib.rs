//! Unofficial async Rust SDK for the monobank APIs.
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
//! cargo add monobank --no-default-features --features installment,rustls
//! ```
//!
//! TLS: `rustls` is on by default. For the platform's TLS use
//! `default-features = false, features = ["personal", "native-tls"]`. The `axum`
//! feature adds ready webhook handlers. `reqwest-0_13` adds `configure_reqwest_0_13`
//! to every client builder, to adjust the reqwest 0.13 client the SDK builds; without
//! it no reqwest type is part of the API, so a new reqwest is not a breaking change.
//! `k256-0_14` converts the secp256k1 `PublicKey` of `personal` and `corporate` to and
//! from `k256::PublicKey` (k256 0.14), in the same way.
//! `autoreport` sends the reports of undocumented API behaviour, which the SDK always
//! logs at `warn` with a prefilled issue link, to the issue tracker too: names and JSON
//! types only, never a value.
//!
// The examples below name modules that exist only with their feature. The hidden `# #[cfg(..)]`
// lines compile them to nothing without it, so `cargo test --doc` passes under every
// feature set (`scripts/facade-features.py`). `ignore` would hide a broken example.
//! A first call, with no token (feature `personal`):
//!
//! ```no_run
//! # #[cfg(feature = "personal")]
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
//! use monobank::acquiring::invoice::{Invoice, InvoiceStatus};
//! use monobank::acquiring::webhook::Receiver;
//!
//! let client = Client::new("merchant token");
//! let webhook = Receiver::new(client).into_router(|invoice: Invoice| async move {
//!     if invoice.status == InvoiceStatus::Success {
//!         println!("{} paid", invoice.invoice_id);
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
//! Unofficial: this SDK is not made or endorsed by monobank.

// docs.rs labels each item with the features it needs (see `[package.metadata.docs.rs]`).
#![cfg_attr(docsrs, feature(doc_cfg))]

/// Money, currencies and MCC codes, shared by every API.
pub use monobank_types as types;

pub use monobank_core::{
    ApiError, DecodeError, Error, IdempotencyKey, IntervalLimiter, Method, PageOverflow,
    RateLimiter, ResponseTooLarge, Result, RetryPolicy, Secret, SignatureError, StatusCode,
    TransportError,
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

/// Providers API (`api.monobank.ua`, corporate): with a client's consent, a company
/// reads the client's accounts and statements and asks them to sign documents with
/// monoКЕП. Every request is signed with the company's secp256k1 key.
///
/// ```no_run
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
/// ```
#[cfg(feature = "installment")]
pub use monobank_installment as installment;

/// corp-api for legal entities (`corp-api.monobank.ua`): accounts and balances,
/// statements, payments, salary contacts and registries, payslips, the payment webhook.
///
/// ```no_run
/// # async fn run() -> monobank::Result<()> {
/// let client = monobank::business::Client::new("company token");
/// for account in client.accounts().await? {
///     println!("{:?} {} {}", account.iban, account.balance, account.currency);
/// }
/// # Ok(())
/// # }
/// ```
#[cfg(feature = "business")]
pub use monobank_business as business;

/// Open Banking (`openbanking.mono.bank`, PSD2 on the Berlin Group model) for licensed
/// third parties: consents, accounts, balances, statements and payments, over mutual
/// TLS with a qualified certificate; and the desk that issues test certificates.
///
/// ```no_run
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
/// ```
#[cfg(feature = "openbanking")]
pub use monobank_openbanking as openbanking;
