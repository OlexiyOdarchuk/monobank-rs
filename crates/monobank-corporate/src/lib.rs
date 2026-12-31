//! monobank's API for providers: companies that read monobank clients' accounts and
//! statements with the clients' consent, and ask them to sign documents with monoКЕП.
//!
//! An unofficial SDK; most programs use it through the `monobank` crate (feature
//! `corporate`). The official documentation is at
//! <https://api.monobank.ua/docs/corporate.html> (spec `v261113`). To read only your own
//! accounts you need none of this: use the personal API with a personal token
//! (`monobank-personal`).
//!
//! # What is here
//!
//! Everything goes through one [`Client`] made from the company's [`CorporateKey`]:
//! the async one, or [`blocking::Client`] with the same methods (`blocking` feature).
//! Both run the pure calls of [`calls`], which a front-end of your own (a device) can
//! run too, signed with [`calls::signature_headers`].
//!
//! | Task | Calls |
//! |---|---|
//! | Apply for access to the API | [`register`](LinkClient::register), [`registration_status`](LinkClient::registration_status), [`cancel_registration`](LinkClient::cancel_registration) |
//! | The company | [`grants_stream`] (blocking: `grants_iter`), [`grants`](LinkClient::grants), [`settings`](LinkClient::settings), [`update`](LinkClient::update), [`rename`](LinkClient::rename), [`cancel_rename`](LinkClient::cancel_rename) |
//! | Ask a client for access | [`request_access`](LinkClient::request_access), [`access_status`](LinkClient::access_status), [`revoke_grant`](LinkClient::revoke_grant) |
//! | A client's data | [`client_info`](LinkClient::client_info), [`mono_id`](LinkClient::mono_id), [`statement`](LinkClient::statement), [`statement_stream`] (blocking: `statement_iter`) |
//! | New transactions of all clients | [`set_webhook`](LinkClient::set_webhook), [`delete_webhook`](LinkClient::delete_webhook), [`webhook::Receiver`] |
//! | Documents signed with monoКЕП | [`create_signature`](LinkClient::create_signature), [`signature_status`](LinkClient::signature_status), [`cancel_signature`](LinkClient::cancel_signature), [`signature::parse_callback`] (unauthenticated: ask `signature_status`) |
//! | Exchange rates, the bank's key (no signature) | [`PublicClient`] (`GET /bank/currency`, `GET /bank/sync`) |
//!
//! According to unofficial developer chat reports from December 2026, signing the
//! provider agreement required a Ukrainian sole proprietor (ФОП) or legal entity.
//! Foreign apps were waiting for a new agreement. Check eligibility with the bank.
//!
//! # The key
//!
//! The company makes a secp256k1 key pair itself and keeps the private key; the bank
//! gets only the public one (the spec):
//!
//! ```text
//! openssl ecparam -name secp256k1 -genkey -noout -out private.pem
//! ```
//!
//! [`CorporateKey::from_pem_file`] loads it (SEC1 or PKCS#8) and checks it.
//! [`CorporateKey::key_id`] is the `X-Key-Id` of every call: hex SHA-1 of the public
//! point, which the bank shows once the application is approved. There is no test
//! environment: develop with a personal token, or with a key of its own for tests on
//! the production API.
//!
//! Every request is signed: `X-Time` (Unix seconds), and `X-Sign`, base64 of a DER
//! ECDSA signature of SHA-256 over `X-Time` + `X-Request-Id` (calls for a client's
//! data) or `X-Permissions` ([`request_access`](LinkClient::request_access)) + the path
//! without host or query, with no separators. A repeated request is signed anew. The
//! bank refuses an `X-Time` more than 10 minutes from its clock.
//!
//! # Getting access to a client
//!
#![cfg_attr(feature = "tokio", doc = "```no_run")]
#![cfg_attr(not(feature = "tokio"), doc = "```ignore")]
//! use monobank_corporate::{
//!     AccessDenied, AccessRequest, AuthStatus, Client, CorporateKey, Permission,
//! };
//!
//! # async fn run() -> Result<(), Box<dyn std::error::Error>> {
//! let client = Client::new(CorporateKey::from_pem_file("private.pem")?);
//!
//! // 1. Ask; show `accept_url` as a QR code or open it on the client's phone.
//! let access = client
//!     .request_access(
//!         &AccessRequest::new()
//!             .permissions([Permission::Name, Permission::PersonalAccounts])
//!             .callback("https://example.com/monobank/access"),
//!     )
//!     .await?;
//! println!("{}", access.accept_url);
//!
//! // 2. Wait until the client confirms (or the callback arrives), keeping the id.
//! loop {
//!     match client.access_status(&access.request_id).await {
//!         Ok(AuthStatus::Pending) => tokio::time::sleep(std::time::Duration::from_secs(5)).await,
//!         Ok(_) => break,
//!         Err(error) if AccessDenied::of(&error).is_some() => return Ok(()), // declined
//!         Err(error) => return Err(error.into()),
//!     }
//! }
//!
//! // 3. Read the data, for 90 days.
//! let info = client.client_info(&access.request_id).await?;
//! for account in &info.accounts {
//!     println!("{:?} {:?}", account.account_type, account.balance());
//! }
//! # Ok(())
//! # }
//! ```
//!
//! A client can revoke the access at any time; the bank sends no notice of that, and
//! the next call fails with 401 `X-Request-Id rejected`. [`AccessDenied::of`] reads
//! these answers.
//!
//! [`Grant::valid_until`] says when an access ends: compare it with the current time. A
//! status whose fields the SDK cannot read is an error, and in the list of grants such an
//! end is [`AccessEnd::Unknown`], so neither looks like an access without an end.
//!
//! # The accesses in force
//!
#![cfg_attr(feature = "tokio", doc = "```no_run")]
#![cfg_attr(not(feature = "tokio"), doc = "```ignore")]
//! # async fn run(client: monobank_corporate::Client) -> monobank_corporate::Result<()> {
//! use futures_util::TryStreamExt as _;
//!
//! // Every page. The walk stops with an error if the bank repeats a cursor. The bank
//! // allows 10 requests a minute per key: for more than ten pages give the client a
//! // rate limiter of 6 seconds.
//! let mut grants = std::pin::pin!(client.grants_stream(None));
//! while let Some(grant) = grants.try_next().await? {
//!     println!("{:?}", grant.expires_at);
//! }
//! # Ok(())
//! # }
//! ```
//!
//! # Identity data (monoID)
//!
//! For an access with permission `d`, [`mono_id`](LinkClient::mono_id) reads what
//! `client_info` does not have. An access without it is [`Error::MissingData`].
//!
#![cfg_attr(feature = "tokio", doc = "```no_run")]
#![cfg_attr(not(feature = "tokio"), doc = "```ignore")]
//! # use monobank_corporate::{Client, Error, RequestId};
//! # async fn run(client: Client, id: RequestId) -> monobank_corporate::Result<()> {
//! match client.mono_id(&id).await {
//!     // Personal data: keep it out of logs.
//!     Ok(identity) => println!("document on file: {}", identity.document_type.is_some()),
//!     Err(Error::MissingData(why)) => println!("{why}"),
//!     Err(error) => return Err(error),
//! }
//! # Ok(())
//! # }
//! ```
//!
//! # The company's webhook
//!
//! One webhook serves every client who gave access. Serve it first
//! (a [`webhook::Receiver`] built with `.corporate()`), then set it: the bank POSTs to the URL with no body to test
//! it, and the receiver answers that 200 by itself. A new URL replaces the old one.
//! [`Client::settings`](LinkClient::settings) returns the current URL (`webhook`), the only way to read it.
//!
#![cfg_attr(feature = "tokio", doc = "```no_run")]
#![cfg_attr(not(feature = "tokio"), doc = "```ignore")]
//! # async fn run(client: monobank_corporate::Client) -> monobank_corporate::Result<()> {
//! # let secret = "kV2x9Qm4Tz7Lp0Rs8Wn3Yb6Hc1Jd5Fg-";
//! let url = format!("https://example.com/webhooks/monobank/corporate/{secret}");
//! client.set_webhook(&url).await?;
//!
//! // To stop the events of all clients: the bank deletes the webhook when `webHookUrl`
//! // is empty (spec `v261113`), which `set_webhook` refuses, so there is a call for it.
//! client.delete_webhook().await?;
//! # Ok(())
//! # }
//! ```
//!
//! `grants`, `settings` and the webhook calls are the company's own, not a client's: they send no
//! `X-Request-Id`, and `X-Sign` covers `X-Time` and the path.
//!
//! # When the bank refuses the key
//!
//! An HTTP 403 means the bank refuses the key; [`KeyRefused::of`] says why. A key whose
//! application shows `Approved` can still be refused: monobank staff said in the API
//! developer chat (December 2026) that since 2026-12-05 providers who had not signed
//! the bank's new agreement get `403 Unknown 'X-Key-Id'` or `Key is not active:
//! agreement is not signed` ([`KeyRefused::AgreementNotSigned`]), and their webhooks
//! stop. Signing the agreement in the cabinet at <https://api.monobank.ua/> (as a sole
//! proprietor or a company registered in Ukraine) makes the same key work again. This
//! is not in the official docs.
//!
//! # Limits and repeats
//!
//! `grants` has a limit of 10 requests a minute per key, invalid requests and repeats
//! included. For statements and the other calls the spec documents no limit, only 429
//! for too many requests from one IP. Give the client a [`RateLimiter`] if you need one.
//! It is asked before every request, the client's own repeats included. Without one, a
//! `grants` call can spend 3 of the 10 with the default [`RetryPolicy`].
//!
//! The calls that only read
//! (grants, settings, access status, client info, statements, registration status, signature
//! status) are repeated after a temporary failure per the client's [`RetryPolicy`];
//! the others are sent once, because a failure can come after the bank did the work.
//!
//! # Private data
//!
//! The key's `Debug` shows only its id, and the `X-Sign` header is marked sensitive.
//! Names (of people, companies and documents), IBANs, card numbers, taxpayer numbers
//! and ЄДРПОУ codes, phones, e-mails, descriptions and signatures are hidden or masked
//! in `Debug`, and a URL shows as its origin. Errors never carry a body or a header
//! value.
//!
//! # Features
//!
//! - `std` (default): the standard library. Without it the crate is `no_std` +
//!   `alloc`: the models, the key ([`CorporateKey::from_pem`]), request signing at a
//!   time the caller gives ([`calls::signature_headers`]), the pure calls and the
//!   statement walk ([`calls::StatementPager`]). Without `std` the URL checks (of
//!   the webhook and the callbacks) run on the text, and `Debug` hides a whole URL
//!   rather than show its origin. The text check is stricter than the URL parser and
//!   refuses some hosts the bank would take: punycode (a label starting `xn--`), a
//!   trailing dot, `_` and other symbols, IPv4 numbers in hexadecimal or octal, and a
//!   last label starting `0x`.
//! - `tokio` (default): the async [`Client`] on tokio and reqwest, its statement
//!   stream and [`webhook::Receiver`].
//! - `blocking`: [`blocking::Client`], the same calls on the calling thread, on ureq.
//!   With defaults off, the blocking client needs neither tokio nor reqwest.
//! - `rustls` (default): TLS through rustls.
//! - `native-tls`: TLS through the platform's library. Turn off the default features to
//!   drop rustls, and then turn on `tokio` or `blocking` too: without one there is no
//!   client.
//! - `axum`: `webhook::Receiver::into_router`, and `WebhookError` implements
//!   `axum::response::IntoResponse`.
//! - `reqwest-0_13`: `configure_reqwest_0_13` on the client builders, to adjust the
//!   reqwest 0.13 client the SDK builds. Without it no reqwest type is part of this
//!   crate's API.
//! - `k256-0_14`: [`PublicKey`] (of [`CorporateKey::public_key`]) converts to and from
//!   `k256::PublicKey` (k256 0.14). Without it no k256 type is part of this crate's API.
//!

// docs.rs labels each item with the features it needs (see `[package.metadata.docs.rs]`).
// Links to items some builds leave out: to the item where it is built, else to docs.rs.
#![cfg_attr(feature = "tokio", doc = "[`Client`]: crate::Client")]
#![cfg_attr(
    not(feature = "tokio"),
    doc = concat!(
        "[`Client`]: https://docs.rs/monobank-corporate/",
        env!("CARGO_PKG_VERSION"),
        "/monobank_corporate/struct.Client.html"
    )
)]
#![cfg_attr(
    feature = "blocking",
    doc = "[`blocking::Client`]: crate::blocking::Client"
)]
#![cfg_attr(
    not(feature = "blocking"),
    doc = concat!(
        "[`blocking::Client`]: https://docs.rs/monobank-corporate/",
        env!("CARGO_PKG_VERSION"),
        "/monobank_corporate/blocking/struct.Client.html"
    )
)]
#![cfg_attr(
    feature = "tokio",
    doc = "[`statement_stream`]: crate::Client::statement_stream"
)]
#![cfg_attr(
    not(feature = "tokio"),
    doc = concat!(
        "[`statement_stream`]: https://docs.rs/monobank-corporate/",
        env!("CARGO_PKG_VERSION"),
        "/monobank_corporate/struct.Client.html#method.statement_stream"
    )
)]
#![cfg_attr(
    feature = "tokio",
    doc = "[`grants_stream`]: crate::Client::grants_stream"
)]
#![cfg_attr(
    not(feature = "tokio"),
    doc = concat!(
        "[`grants_stream`]: https://docs.rs/monobank-corporate/",
        env!("CARGO_PKG_VERSION"),
        "/monobank_corporate/struct.Client.html#method.grants_stream"
    )
)]
#![cfg_attr(
    feature = "tokio",
    doc = "[`webhook::Receiver`]: crate::webhook::Receiver"
)]
#![cfg_attr(
    not(feature = "tokio"),
    doc = concat!(
        "[`webhook::Receiver`]: https://docs.rs/monobank-corporate/",
        env!("CARGO_PKG_VERSION"),
        "/monobank_corporate/webhook/struct.Receiver.html"
    )
)]
#![cfg_attr(feature = "tokio", doc = "[`PublicClient`]: crate::PublicClient")]
#![cfg_attr(
    not(feature = "tokio"),
    doc = concat!(
        "[`PublicClient`]: https://docs.rs/monobank-corporate/",
        env!("CARGO_PKG_VERSION"),
        "/monobank_corporate/struct.PublicClient.html"
    )
)]
#![cfg_attr(feature = "tokio", doc = "[`RateLimiter`]: crate::RateLimiter")]
#![cfg_attr(
    not(feature = "tokio"),
    doc = concat!(
        "[`RateLimiter`]: https://docs.rs/monobank-corporate/",
        env!("CARGO_PKG_VERSION"),
        "/monobank_corporate/trait.RateLimiter.html"
    )
)]
#![cfg_attr(
    feature = "std",
    doc = "[`CorporateKey::from_pem_file`]: crate::CorporateKey::from_pem_file"
)]
#![cfg_attr(
    not(feature = "std"),
    doc = concat!(
        "[`CorporateKey::from_pem_file`]: https://docs.rs/monobank-corporate/",
        env!("CARGO_PKG_VERSION"),
        "/monobank_corporate/struct.CorporateKey.html#method.from_pem_file"
    )
)]
#![cfg_attr(docsrs, feature(doc_cfg))]
// Tests use the standard library in every build; the library itself is `no_std`
// without `std`.
#![cfg_attr(not(any(feature = "std", test)), no_std)]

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

mod access;
mod auth;
#[cfg(feature = "blocking")]
pub mod blocking;
pub mod calls;
mod check;
#[cfg(feature = "tokio")]
mod client;
mod client_info;
mod company;
mod endpoints;
mod errors;
mod grants;
mod key;
mod permission;
mod redact;
pub mod signature;
#[cfg(feature = "tokio")]
pub mod webhook;
mod wire;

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

pub use access::{
    AccessEnd, AccessRequest, AccessRequestCreated, AuthStatus, Grant, ProlongStatus, RequestId,
};
#[cfg(feature = "tokio")]
pub use client::{Client, ClientBuilder};
pub use client_info::{
    Account, ClientInfo, Gender, IdentityDocumentType, ManagedClient, MonoIdInfo,
};
pub use company::{
    CompanyInfo, CompanyUpdate, GrantRevoked, MAX_REGISTRATION_LOGO_BYTES, MAX_UPDATE_LOGO_BYTES,
    PermissionRequest, PermissionRequestStatus, Registration, RegistrationState,
    RegistrationStatus, RenameRequest, RenameStatus, Settings,
};
pub use errors::{AccessDenied, KeyRefused};
pub use grants::{GrantCursor, GrantInfo, GrantsPage, RequestIdMask};
pub use key::{CorporateKey, KeyError, KeyId};
pub use permission::{Permission, Permissions};

pub use jiff::Timestamp;
#[cfg(feature = "blocking")]
pub use monobank_core::BlockingRateLimiter;
#[cfg(feature = "std")]
pub use monobank_core::IntervalLimiter;
#[cfg(feature = "tokio")]
pub use monobank_core::RateLimiter;
pub use monobank_core::{
    ApiError, BoxFuture, DecodeError, Error, InvalidRequest, PageOverflow, RateLimitContext,
    ResponseTooLarge, Result, RetryPolicy, RowError, RowErrorKind, Rows, TransportError,
};
pub use monobank_personal::{
    AccountId, AccountType, CashbackType, ClientId, Iban, InvalidPublicKey, Jar, JarId, MaskedPan,
    PublicKey, Rate, Rates, SendId, ServerKey, ServerKeyId, StatementItem, StatementItemId, Tin,
};
#[cfg(feature = "tokio")]
pub use monobank_personal::{PublicClient, PublicClientBuilder};
pub use monobank_types::{Currency, Mcc, Money};

// Its expectations show URL origins, which need the parser of `std`.
#[cfg(all(test, feature = "std"))]
mod redact_tests;
#[cfg(test)]
#[cfg(feature = "tokio")]
mod report_names_tests;
