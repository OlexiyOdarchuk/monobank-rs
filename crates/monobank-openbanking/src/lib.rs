//! monobank Open Banking: the Ukrainian PSD2 API on the Berlin Group `NextGenPSD2`
//! model, for licensed third parties (TPPs). With the customer's consent you read
//! their accounts, balances and statements, and you initiate payments they confirm in
//! the bank.
//!
//! An unofficial SDK; most programs use it through the `monobank` crate. The official
//! documentation is at <https://ob.mono.bank/>; how Open Banking works in Ukraine, at
//! <https://bank.gov.ua/ua/payments/open-banking>.
//!
//! # What is here
//!
//! | Task | Calls |
//! |---|---|
//! | Get the customer's consent | [`create_consent`](LinkClient::create_consent), [`start_consent_authorisation`](LinkClient::start_consent_authorisation), [`consent_status`](LinkClient::consent_status), [`consent`](LinkClient::consent), [`revoke_consent`](LinkClient::revoke_consent) |
//! | Read their accounts | [`accounts`](LinkClient::accounts), [`accounts_with_balances`](LinkClient::accounts_with_balances), [`balances`](LinkClient::balances), [`transactions`](LinkClient::transactions), [`transactions_stream`](calls::TransactionsPager) |
//! | Initiate a payment | [`create_payment`](LinkClient::create_payment), [`start_payment_authorisation`](LinkClient::start_payment_authorisation), [`payment_status`](LinkClient::payment_status), [`payment_authorisation_status`](LinkClient::payment_authorisation_status), [`payment`](LinkClient::payment), [`payment_authorisations`](LinkClient::payment_authorisations), [`cancel_payment`](LinkClient::cancel_payment) |
//! | Get a test certificate | [`CertificateDesk::request_certificate`](calls::request_certificate), [`CertificateDesk::certificate_status`](calls::certificate_status) |
//!
//! The [`consent`], [`account`] and [`payment`] modules describe each flow; the
//! [`certificate`] module, how to get a test certificate.
//!
//! # Credentials: a client certificate
//!
//! There is no token. The bank knows you by the qualified certificate for website
//! authentication (QWAC) your client presents in the TLS handshake (mutual TLS). In
//! production it comes from a qualified trust service provider; for the stage, the
//! bank's `CertificateDesk` issues a test one. Give it to
//! `ClientBuilder::identity` as PEM (the chain and the private key), or (with the
//! `reqwest-0_13` feature) present it from `configure_reqwest_0_13`. A missing,
//! expired or refused certificate usually ends the handshake, so the call fails with
//! [`Error::Transport`], not with an HTTP status; the spec also lists 401 on most
//! calls.
//!
#![cfg_attr(feature = "tokio", doc = "```no_run")]
#![cfg_attr(not(feature = "tokio"), doc = "```ignore")]
//! use jiff::civil::date;
//! use monobank_openbanking::consent::{
//!     AccessRight, AccountAccess, AccountReference, AccountRights, CreateConsentRequest,
//!     Recurrence,
//! };
//! use monobank_openbanking::{Client, Environment, Iban, Psu};
//!
//! # async fn run() -> Result<(), Box<dyn std::error::Error>> {
//! let client = Client::builder(Environment::Stage)
//!     .identity(
//!         std::fs::read_to_string("qwac.pem")?,
//!         std::fs::read_to_string("qwac.key")?,
//!     )
//!     .build()?;
//!
//! // The customer, at their own device, agrees to show one account for a year.
//! let iban = Iban::new("UA973220010000026204373247216");
//! let consent = client
//!     .create_consent(
//!         &CreateConsentRequest::new(
//!             Psu::new("203.0.113.7".parse()?).person(iban.clone()),
//!             AccountAccess::new().card(AccountRights::new(
//!                 AccountReference::new(iban).currency("UAH"),
//!                 [AccessRight::Balances, AccessRight::Transactions],
//!             )),
//!             Recurrence::Recurring,
//!             date(2027, 12, 1),
//!             4,
//!         )
//!         .redirect_uri("https://tpp.example/consent/done"),
//!     )
//!     .await?;
//! let authorisation = client.start_consent_authorisation(&consent.consent_id).await?;
//! if let Some(link) = &authorisation.links.sca_redirect {
//!     println!("send the customer to {}", link.href);
//! }
//!
//! // Once consent_status says Valid:
//! for account in client.accounts_with_balances(&consent.consent_id).await? {
//!     println!("{}: {} balances", account.resource_id, account.balances.len());
//! }
//! # Ok(())
//! # }
//! ```
//!
//! # Environments
//!
//! [`Environment::Production`] (`https://openbanking.mono.bank/ext`) and
//! [`Environment::Stage`] (`https://openbanking-ext.mono.st4g3.com/ext`), the servers of
//! the spec; each needs its own certificate. The test-certificate desk has a host of
//! its own ([`CERTIFICATE_DESK_URL`]) and its own client.
//!
//! # Request headers and answers
//!
//! The headers of the spec are typed parts of the calls: `Consent-ID` is the
//! [`ConsentId`] the account calls take, the `PSU-*` headers are a [`Psu`],
//! `TPP-Redirect-URI` is `redirect_uri` of a request, `TPP-SCA-Approach-Preference` an
//! argument. Every call sends a fresh `X-Request-ID` (UUID v4), kept for the repeats of
//! that call; pin your own with `Client::with_request_id`. What the bank answers in
//! headers is in the returned types: `ASPSP-SCA-Approach` as `sca_approach`,
//! `Location` as `location`.
//!
//! # Repeats and limits
//!
//! Reads (`GET`, and the desk's status) are repeated after a temporary failure, per the
//! client's [`RetryPolicy`]. So are revoking a consent and cancelling a payment, which
//! end the same way when sent twice. Nothing that creates is: the API has no
//! idempotency key, so a repeat of a payment after a lost answer could make a second
//! one.
//!
//! When the outcome of a create, a revoke or a cancel is left open (no answer, a lost
//! or unreadable one, a 3xx, 408, 5xx), the error's text says what to check. A timeout
//! there can still be [`is_timeout`](TransportError::is_timeout): a general retry of
//! timeouts must not send a create again. A lost answer to a new consent
//! or payment leaves no id to look it up by. An unreadable one, such as a `201` with a
//! blank status, may still have it: [`DecodeError::id`] names a payment or its
//! authorisation (an authorisation's id is taken for payments only); a consent's id is only
//! in [`DecodeError::body`]. The API lists
//! neither consents nor payments: for a payment what is left is the payer's statement, if you hold a consent
//! of theirs.
//!
//! A consent's `frequencyPerDay` is your budget of account calls a day; the spec does
//! not say how the bank enforces it, and the account calls give the consent id to the
//! client's rate limiter as its key, so
//! `IntervalLimiter::per_key(Duration::from_secs(86_400 / 4))` paces each consent of 4
//! calls a day. Use [`RetryPolicy::none`] beside it: the client's repeats wait for the
//! limiter too, so with retries one failed read could hold the call for 12 hours. The
//! spec does not say which calls the bank counts: repeated reads may count too.
//!
//! # Errors
//!
//! Every call returns [`Error`], the one error type of the SDK. The bank's error
//! answers are `{"apiClientMessages": [{"category", "code", "text"}]}`: the first
//! message is in [`ApiError::code`] and [`ApiError::description`], all of them in
//! [`client_messages`]. The one code the spec spells out is [`CURRENCY_MISMATCH`].
//!
//! # Private data
//!
//! The certificate's key is held as a [`Secret`] and then by the TLS library; `Debug`
//! of the client and its builder shows the certificate's SHA-256 fingerprint, never
//! the key. IBANs, the customer's address, names, the payee's tax or passport number,
//! payment purposes and a certificate applicant's contacts and ЄДРПОУ code are masked
//! in `Debug`, and a URL shows as its origin. Logs never carry a body.
//!
//! # Features
//!
//! - `std` and `tokio` (default) provide the async client.
//! - `blocking` provides synchronous clients and a statement iterator.
//! - Without default features, [`calls`] and models use `no_std` with `alloc`.
//!   Your connector must present the QWAC on devices. The SDK device connector
//!   does not provide mutual TLS.
//!
//! - `rustls` (default): TLS through rustls. Whenever it is compiled in, a client with
//!   a certificate uses it, also next to `native-tls` (other clients of the build keep
//!   native-tls). The key may be PKCS#8, SEC1 (EC) or PKCS#1 (RSA).
//! - `native-tls` alone: the platform's TLS. It does not turn a client on: with
//!   `default-features = false` add `tokio` or `blocking` (with the `monobank` crate,
//!   name one of them too). The key must be PKCS#8, and on macOS RSA
//!   (the test desk issues ECDSA certificates). On Windows schannel cannot present a
//!   client certificate given as PEM, so `ClientBuilder::build` refuses it and asks
//!   for the `rustls` feature.
//! - `reqwest-0_13`: `configure_reqwest_0_13` on the client builders, to adjust the
//!   reqwest 0.13 client the SDK builds. Without it no reqwest type is part of this
//!   crate's API.
//!
//! A client certificate needs one of them: without, `ClientBuilder::build` says so.

// docs.rs labels each item with the features it needs (see `[package.metadata.docs.rs]`).
#![cfg_attr(docsrs, feature(doc_cfg))]
// Tests use the standard library in every build; the library itself is `no_std`
// without `std`.
#![cfg_attr(not(any(feature = "std", test)), no_std)]

extern crate alloc;

/// What the standard library's prelude gives, from `alloc`, so that the code reads the
/// same with and without `std`.
#[allow(unused_imports, reason = "not every module uses every name")]
mod prelude {
    pub(crate) use alloc::borrow::ToOwned;
    pub(crate) use alloc::boxed::Box;
    pub(crate) use alloc::format;
    pub(crate) use alloc::string::{String, ToString};
    pub(crate) use alloc::vec;
    pub(crate) use alloc::vec::Vec;
}

#[cfg(feature = "tokio")]
mod client;
mod common;
#[cfg(any(feature = "tokio", feature = "blocking"))]
mod front;
#[cfg(any(feature = "tokio", feature = "blocking"))]
mod identity;

pub mod account;
#[cfg(feature = "blocking")]
pub mod blocking;
pub mod calls;
pub mod certificate;
pub mod consent;
pub mod payment;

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

pub use account::TransactionId;
pub use certificate::{CERTIFICATE_DESK_URL, CertificateRequest, Csr};
#[cfg(feature = "tokio")]
pub use certificate::{CertificateDesk, CertificateDeskBuilder};
#[cfg(feature = "tokio")]
pub use client::{Client, ClientBuilder};
pub use common::{
    AccountId, Amount, AuthorisationId, CURRENCY_MISMATCH, ClientMessage, ConsentId, CurrencyCode,
    Environment, Href, Iban, PageId, PaymentId, Psu, RequestId, ScaApproach, ScaStatus,
    client_messages,
};

#[cfg(feature = "blocking")]
pub use monobank_core::BlockingRateLimiter;
#[cfg(feature = "std")]
pub use monobank_core::IntervalLimiter;
pub use monobank_core::{
    ApiError, DecodeError, Error, InvalidRequest, ResponseTooLarge, Result, RetryPolicy, RowError,
    RowErrorKind, Rows, Secret, TransportError,
};
#[cfg(feature = "tokio")]
pub use monobank_core::{BoxFuture, RateLimitContext, RateLimiter};
pub use monobank_types::{Currency, Mcc, Money};

/// Dates and times in the API: from `jiff`, re-exported so the version always matches.
pub use jiff::Timestamp;
pub use jiff::civil::Date;

#[cfg(all(test, feature = "std"))]
mod redact_tests;
#[cfg(all(test, feature = "tokio"))]
mod report_names_tests;
