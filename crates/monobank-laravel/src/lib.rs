//! monobank for [Laravel for Rust](https://laravel.com/rust/docs):
//! one service provider gives the app its monobank clients, configured from `.env`.
//!
//! An unofficial package, part of monobank-rs. Its version follows `laravel-rust`'s
//! minor.
//!
//! # Setup
//!
//! ```toml
//! [dependencies]
//! monobank-laravel = { version = "0.7", features = ["personal", "acquiring"] }
//! ```
//!
//! No API is on by default: list the ones the app uses (see [Features](#features)).
//!
//! Register the provider in `src/app.rs`:
//!
//! ```no_run
//! use laravel::Application;
//!
//! fn main() -> std::process::ExitCode {
//!     Application::configure()
//!         .with_providers(|providers| {
//!             providers.add(monobank_laravel::MonobankServiceProvider);
//!         })
//!         .run()
//! }
//! ```
//!
//! and put the credentials of the APIs you use into `.env`, one variable each:
//!
//! ```sh
//! MONOBANK_PERSONAL_TOKEN=...
//! MONOBANK_ACQUIRING_TOKEN=...      # or MONOBANK_ACQUIRING_TEST_TOKEN, not both
//! MONOBANK_BUSINESS_TOKEN=...
//! MONOBANK_INSTALLMENT_STORE_ID=...
//! MONOBANK_INSTALLMENT_SECRET=...
//! # The files: absolute, or relative to the app's base path (APP_BASE_PATH)
//! MONOBANK_CORPORATE_KEY_FILE=storage/monobank/corporate.pem
//! MONOBANK_OPENBANKING_CERT_FILE=storage/monobank/qwac.pem
//! MONOBANK_OPENBANKING_KEY_FILE=storage/monobank/qwac.key
//! MONOBANK_OPENBANKING_ENVIRONMENT=production   # or stage; optional
//! MONOBANK_OPENBANKING_ROOT_CERT_FILE=...       # a test host's CA, instead of the system's; optional
//! # Your app's name in the User-Agent of every client; the bank sees it; optional
//! MONOBANK_USER_AGENT=shop/2.0
//! ```
//!
//! The corporate key and the Open Banking certificate are files: the variables hold
//! paths, absolute or relative to the app's base path (the directory it starts from, or
//! `APP_BASE_PATH`, as laravel-rust reads its own files), and the app reads the files when
//! it starts (no call to the bank). A file that
//! is missing, unreadable or not a usable key or certificate stops the start with a
//! message that names the variable and the path, never the file's content. The Open
//! Banking client needs both the certificate and its key.
//!
//! Protect the private key files: `chmod 600`, keep them outside `public/`, and never
//! commit them. On Unix, a key file that the group or others can read logs a warning at
//! startup that names the variable and the mode; the app still starts.
//!
//! No variable falls back to another. The acquiring test token from
//! <https://api.monobank.ua/> is your personal token, and it has its own variable,
//! `MONOBANK_ACQUIRING_TEST_TOKEN`: the acquiring client it gives is built with
//! `monobank::acquiring::Mode::Test`, so it refuses, before sending, the
//! calls that go wrong on a test token. The mode travels with the credential, so there
//! is no flag to leave on in production. The app does not start when both
//! `MONOBANK_ACQUIRING_TOKEN` and `MONOBANK_ACQUIRING_TEST_TOKEN` are set, nor when
//! `MONOBANK_ACQUIRING_TOKEN` equals `MONOBANK_PERSONAL_TOKEN` (a test token in the
//! production slot takes no money). `MONOBANK_ACQUIRING_TEST_TOKEN` set while `APP_ENV`
//! is `production` logs a warning at startup; the app still starts.
//!
//! A handler then takes a client by its type. A [`monobank::Error`] that reaches `?`
//! answers [`502`](BANK_ERROR_STATUS):
//!
#![cfg_attr(feature = "personal", doc = "```no_run")]
#![cfg_attr(not(feature = "personal"), doc = "```ignore")]
//! use laravel::container::Inject;
//!
//! pub async fn balance(mono: Inject<monobank::personal::Client>) -> laravel::Result<String> {
//!     let info = mono.client_info().await?;
//!     Ok(format!("{} accounts", info.accounts.len()))
//! }
//! ```
//!
//! # Webhooks
//!
//! `webhook::acquiring_routes` and its siblings (one per API) mount the bank's webhook
//! routes, outside the `web` and `api` groups; [`webhooks`] mounts those of every API
//! feature that is on. The personal and acquiring routes end in a secret segment, so
//! their address is one outsiders cannot guess:
//!
//! ```sh
//! # at least 32 characters of A-Z a-z 0-9 - _
//! MONOBANK_PERSONAL_WEBHOOK_PATH_SECRET=...
//! MONOBANK_ACQUIRING_WEBHOOK_PATH_SECRET=...
//! ```
//!
//! The corp-api route (feature `business`) needs `MONOBANK_BUSINESS_WEBHOOK_SIGNING_SECRET`
//! and the access tokens the bank got from a token endpoint: the package's own, from
//! `MONOBANK_BUSINESS_WEBHOOK_LOGIN` and `MONOBANK_BUSINESS_WEBHOOK_TOKEN_SECRET`
//! (`POST /webhooks/monobank/business/token`), or the app's, registered as
//! `BusinessWebhookTokens`. While the signing secret is replaced, the old one goes into
//! `MONOBANK_BUSINESS_WEBHOOK_PREVIOUS_SIGNING_SECRET`. Without the secret and the tokens,
//! [`webhooks`] leaves that route off; see [`webhook`](crate::webhook#the-token-endpoint).
//!
//! Each new, signed delivery becomes an event: `PersonalWebhook`, `AcquiringWebhook`,
//! `InstallmentCallback` or `BusinessWebhook`. The app handles them in a
//! `#[listener]`; see [`webhook`] for the routes, the path secret, the answers and the
//! startup checks.
//!
//! # Command
//!
//! With the `personal` feature the package adds `monobank:webhook [url]`, which registers
//! the personal webhook with monobank (`set_webhook`) from the app itself. Without a
//! `url` it builds the address from `APP_URL` and the personal webhook route the app
//! mounted, with its path secret. It fails, sending nothing, when there is no personal
//! client or the route is not mounted, and says what is missing. It prints only the
//! address's origin, never the path, which holds the secret. The built address must be
//! `https` (the bank takes only those), so set `APP_URL` to the app's public `https`
//! address; otherwise the command names `APP_URL` and sends nothing.
//!
//! ```sh
//! laravel monobank:webhook
//! laravel monobank:webhook https://shop.example.com/hooks/monobank
//! ```
//!
//! Prefer the first form: a URL that holds the secret, given as an argument, ends up in
//! the shell's history and in the process list.
//!
//! # Features
//!
//! | Feature | Gives |
//! |---|---|
//! | `personal` | `monobank::personal::Client`, `monobank::personal::PublicClient` (no token: exchange rates and the bank's webhook key), the personal webhook route |
//! | `acquiring` | `monobank::acquiring::Client`, the acquiring webhook route |
//! | `business` | `monobank::business::Client`, the corp-api payment webhook route |
//! | `installment` | `monobank::installment::Client`, the installment callback route |
//! | `corporate` | `monobank::corporate::Client` |
//! | `openbanking` | `monobank::openbanking::Client` |
//! | `rustls` (the only default), `native-tls` | The TLS backend of the clients, as in `monobank` |
//! | `autoreport` | Sends reports of undocumented API behaviour, names and JSON types only, as in `monobank` |
//!
//! The types are the `monobank` crate's, re-exported here as [`monobank`]: an app may
//! depend on `monobank` itself too, as long as both resolve to the same version.

// docs.rs labels each item with the features it needs (see `[package.metadata.docs.rs]`).
#![cfg_attr(docsrs, feature(doc_cfg))]

#[cfg(feature = "business")]
mod business;
#[cfg(feature = "personal")]
mod command;
mod config;
#[cfg(any(
    feature = "personal",
    feature = "acquiring",
    feature = "installment",
    feature = "business"
))]
mod dedup;
mod events;
mod files;
mod provider;
pub mod webhook;

#[cfg(feature = "business")]
pub use business::BusinessWebhookTokens;
pub use config::MonobankConfig;
#[cfg(any(
    feature = "personal",
    feature = "acquiring",
    feature = "installment",
    feature = "business"
))]
pub use dedup::CacheDeduper;
#[cfg(feature = "acquiring")]
pub use events::AcquiringWebhook;
#[cfg(feature = "business")]
pub use events::BusinessWebhook;
#[cfg(feature = "installment")]
pub use events::InstallmentCallback;
#[cfg(feature = "personal")]
pub use events::PersonalWebhook;
pub use monobank;
/// The installment callback receiver the provider registers as a singleton: checks the
/// callback with the store's secret and runs the handler once per state. The type is
/// `monobank::installment::webhook::Receiver`, exported here under a name that says which
/// API it is for. The provider's one shares its deduper between instances when the cache store
/// is shared ([`CacheDeduper`]); for another deduper register
/// `Receiver::builder(client).deduper(..).build()?` in `with_services`.
#[cfg(feature = "installment")]
pub use monobank::installment::webhook::Receiver as InstallmentReceiver;
pub use provider::{BANK_ERROR_STATUS, MonobankServiceProvider};
pub use webhook::routes as webhooks;
