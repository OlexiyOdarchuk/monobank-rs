//! The shared core of the monobank SDK: errors, the pure calls layer, retries, rate
//! limits, idempotency keys and secrets, and the HTTP transport every API crate uses.
//!
//! Most programs depend on the `monobank` crate, which re-exports what is here. The
//! types a user of the SDK meets:
//!
//! - [`Error`] and [`ApiError`]: what went wrong in a call, and what to do about it;
//!   [`TransportError`] when no answer came.
//! - [`RetryPolicy`]: which failed requests the SDK repeats by itself, and how long it
//!   waits between attempts.
//! - [`IntervalLimiter`] (and the [`RateLimiter`] trait): pace requests on the client
//!   side instead of hitting HTTP 429.
//! - [`IdempotencyKey`]: makes a payment or another mutating call safe to repeat.
//! - [`Secret`]: a token that does not show up in logs.
//! - [`webhook`]: what webhook receivers are built from; [`webhook::Deduper`] is the
//!   one you plug in.
//! - [`Call`]: one call without I/O, an [`ApiRequest`] and the step that reads its
//!   [`Answer`]. The `calls` module of each API crate returns them; every front-end
//!   (the async client, a blocking one, a device) runs them the same way, and
//!   [`endpoints!`] writes an endpoint's pure and async forms from one definition.
//!
//! # How a call is sent
//!
//! 1. The request is checked locally (ids in the path, header values); a bad one fails
//!    with [`Error::InvalidRequest`] and nothing is sent.
//! 2. The client's rate limiter, if any, is asked.
//! 3. The request is sent with the credentials, and repeated after a temporary failure
//!    if it is safe to repeat ([`RetryPolicy`] has the rules). Before each repeat the
//!    limiter is asked again, and then the credentials are computed again, so signatures
//!    stay fresh.
//! 4. The answer is read up to a limit (8 MiB, 64 KiB for an error status; a call that
//!    returns documents raises it): past it the SDK stops reading and discards the rest
//!    (HTTP/1.1 closes the connection, HTTP/2 resets the stream), and returns
//!    [`Error::ResponseTooLarge`] for an answer that was asked for, so a proxy or a
//!    wrong base URL cannot fill the memory.
//! 5. A status the call does not expect becomes [`Error::Api`]; a body that does not
//!    match becomes [`Error::Decode`].
//!
//! Nothing runs in the background: dropping the future of a call cancels it. Calls need
//! a tokio runtime with time and I/O enabled (what `#[tokio::main]` gives), and a client
//! belongs to one runtime: the runtime that opened a connection serves it, so a call from
//! another one can wait on a kept connection until it times out. Each `#[tokio::test]` is a
//! runtime of its own.
//!
//! # Logs
//!
//! Each call is one `tracing` span, `monobank.request`, with the method, the path
//! template of the spec (`/personal/statement/{account}/{from}/{to}`: no ids), the
//! status, the attempt number, the `outcome` (`ok`, or the kind of the error: `api`,
//! `transport`, `decode`...) and OpenTelemetry's `otel.status_code` (`OK`, `ERROR`). The
//! status is that of the last attempt, 0 if it got no answer after an earlier one did.
//! Retries add a `debug` event with the pause before the
//! retry (`wait_ms`, without the rate limiter's wait after it). The SDK logs no tokens,
//! ids, query strings, bodies or personal data, and `Display`/`Debug` of [`Error`] and
//! [`Secret`] leave them out too. The HTTP libraries have logs of their own. In the
//! blocking client the crates `ureq` and `ureq_proto` write whole requests and answers,
//! credentials and personal data included, to the `log` crate at trace level. The SDK keeps
//! what they log during a call out of `tracing`, so `tracing-subscriber` does not show it;
//! with a logger of `log` itself (`env_logger`), keep both off:
//! `RUST_LOG=trace,ureq=off,ureq_proto=off`.
//!
//! # Features
//!
//! - `std` (default): the operating system's random numbers ([`IdempotencyKey::new`],
//!   retry jitter) and clock, [`IntervalLimiter`], and conversions between this crate's
//!   [`Method`], [`StatusCode`] and [`Headers`] and the `http` crate's.
//! - `tokio` (default, implies `std`): the async front-end on tokio and reqwest, the
//!   [`RateLimiter`] trait, [`webhook`] and [`report`]. With `std` and `tokio` off the
//!   crate is `no_std` + `alloc`: errors, [`ApiRequest`], [`Call`], [`endpoints!`],
//!   [`RetryPolicy::next_delay`], [`Secret`] and the serde helpers, for devices.
//! - `blocking` (implies `std`): the blocking front-end on ureq 3, which runs calls on
//!   the calling thread with the same rules (base URL, retries, limits, errors), and the
//!   `BlockingRateLimiter` trait. No tokio and no reqwest. [`IntervalLimiter`] paces
//!   async and blocking clients from one queue. The blocking client sends no reports of
//!   undocumented behaviour (they need the async client).
//! - `rustls` (default): TLS through rustls with the system's certificate store.
//! - `native-tls`: TLS through the platform's library (OpenSSL, Secure Transport,
//!   `SChannel`). If both are on, this one is used, except by a client with a client
//!   certificate, which uses rustls.
//! - `axum`: [`webhook::WebhookError`] implements `axum::response::IntoResponse`.
//! - `reqwest-0_13`: the client builders of the API crates get
//!   `configure_reqwest_0_13`, which adjusts the `reqwest` 0.13 client the SDK builds.
//!   Without it no type of reqwest is part of the SDK's API, so a new reqwest is not a
//!   breaking change of the SDK: it comes with a feature of its own.
//! - `autoreport` (off by default): sends the reports of undocumented API behaviour that
//!   [`report`] warns about to the SDK's issue tracker, the shape only, never a value
//!   (see the README's "Undocumented behaviour reports"). Without it the crate has no
//!   code that sends one; the warn with a prefilled issue link appears either way.
//!
// Without the feature an item is not in this build: the link goes to the docs built
// with every feature, so the text reads the same.
#![cfg_attr(
    not(feature = "std"),
    doc = concat!(
        "[`IntervalLimiter`]: https://docs.rs/monobank-core/",
        env!("CARGO_PKG_VERSION"),
        "/monobank_core/struct.IntervalLimiter.html"
    )
)]
#![cfg_attr(
    not(feature = "std"),
    doc = concat!(
        "[`IdempotencyKey::new`]: https://docs.rs/monobank-core/",
        env!("CARGO_PKG_VERSION"),
        "/monobank_core/struct.IdempotencyKey.html#method.new"
    )
)]
#![cfg_attr(
    not(feature = "tokio"),
    doc = concat!(
        "[`RateLimiter`]: https://docs.rs/monobank-core/",
        env!("CARGO_PKG_VERSION"),
        "/monobank_core/trait.RateLimiter.html"
    )
)]
#![cfg_attr(
    not(feature = "tokio"),
    doc = concat!(
        "[`webhook`]: https://docs.rs/monobank-core/",
        env!("CARGO_PKG_VERSION"),
        "/monobank_core/webhook/index.html"
    )
)]
#![cfg_attr(
    not(feature = "tokio"),
    doc = concat!(
        "[`webhook::Deduper`]: https://docs.rs/monobank-core/",
        env!("CARGO_PKG_VERSION"),
        "/monobank_core/webhook/trait.Deduper.html"
    )
)]
#![cfg_attr(
    not(feature = "tokio"),
    doc = concat!(
        "[`webhook::WebhookError`]: https://docs.rs/monobank-core/",
        env!("CARGO_PKG_VERSION"),
        "/monobank_core/webhook/enum.WebhookError.html"
    )
)]
#![cfg_attr(
    not(feature = "tokio"),
    doc = concat!(
        "[`report`]: https://docs.rs/monobank-core/",
        env!("CARGO_PKG_VERSION"),
        "/monobank_core/report/index.html"
    )
)]
#![cfg_attr(not(feature = "std"), no_std)]
// docs.rs labels each item with the features it needs (see `[package.metadata.docs.rs]`).
#![cfg_attr(docsrs, feature(doc_cfg))]

extern crate alloc;

/// A link reference definition `[label]: <url on docs.rs>` for an item a feature leaves
/// out of this build, so a doc that links it reads the same without the feature.
#[cfg_attr(
    feature = "tokio",
    expect(
        unused_macros,
        reason = "with `tokio` (and so `std`) every linked item exists"
    )
)]
macro_rules! docs_rs_link {
    ($label:literal, $path:literal) => {
        concat!(
            "[",
            $label,
            "]: https://docs.rs/monobank-core/",
            env!("CARGO_PKG_VERSION"),
            "/monobank_core/",
            $path
        )
    };
}

mod auth;
/// The blocking front-end (`blocking` feature); internal to the SDK's crates.
#[cfg(feature = "blocking")]
#[doc(hidden)]
pub mod blocking;
mod call;
mod error;
#[cfg(any(feature = "tokio", feature = "blocking"))]
mod front;
mod id;
mod id_type;
mod limit;
#[cfg(feature = "blocking")]
mod proxy_env;
#[cfg(feature = "tokio")]
pub mod report;
mod request;
mod retry;
mod secret;
pub mod serde_helpers;
mod string_enum;
#[cfg(any(feature = "tokio", feature = "blocking"))]
mod tls;
#[cfg(feature = "tokio")]
mod transport;
mod transport_error;
mod url_text;
mod walk;
#[cfg(feature = "tokio")]
pub mod webhook;
/// What parsing a webhook event returns, without I/O. With the `tokio` feature this
/// module also holds the building blocks of receivers (the bank's key, redelivery
/// filtering, body limits, what to answer).
#[cfg(not(feature = "tokio"))]
pub mod webhook {
    pub use crate::webhook_body::{DedupKey, InvalidBody};
    #[doc(hidden)]
    pub use crate::webhook_body::{REPEATED_KEY, has_repeated_key, refuse_repeated_keys};
}
mod webhook_body;
mod wire;
#[cfg(feature = "__report-names")]
#[doc(hidden)]
pub mod write_answers;

pub use call::{Answer, Call};
#[doc(hidden)]
pub use call::{Object, decode_json, read_json, without_bom};
pub use error::{
    ApiError, DecodeError, Error, InvalidRequest, PageOverflow, ResponseTooLarge, Result,
    SignatureError,
};
pub use id::IdempotencyKey;
#[cfg(feature = "blocking")]
pub use limit::BlockingRateLimiter;
#[cfg(feature = "std")]
pub use limit::IntervalLimiter;
#[cfg(feature = "tokio")]
pub use limit::RateLimiter;
pub use limit::{BoxFuture, RateLimitContext};
pub use request::{ApiRequest, RetryClass, is_blank, is_iban};
pub use retry::RetryPolicy;
pub use secret::Secret;
pub use transport_error::TransportError;
pub use wire::{HeaderName, HeaderValue, Headers, Method, StatusCode};

#[doc(hidden)]
pub use auth::{Authorizer, NoAuth, SignableRequest, TokenAuth};
#[doc(hidden)]
pub use error::is_hidden_char;
#[doc(hidden)]
#[cfg(any(feature = "tokio", feature = "blocking"))]
pub use front::{USER_AGENT, ensure_secure_url};
#[doc(hidden)]
#[cfg(feature = "std")]
pub use id::uuid_v4;
#[doc(hidden)]
pub use id::{is_same_id, is_uuid};
#[doc(hidden)]
pub use retry::{is_retryable_status, retry_after};
#[doc(hidden)]
#[cfg(feature = "tokio")]
pub use transport::{ApiResponse, Transport, TransportBuilder};
#[cfg(feature = "__url-check")]
#[doc(hidden)]
pub use url_text::ensure_url_as_written;
#[doc(hidden)]
pub use url_text::{
    WebUrl, ensure_explicit_host, ensure_url_text_as_written, is_this_machine, web_url_of_text,
};
#[doc(hidden)]
pub use walk::statement_walk_end;

/// What the macros of this crate refer to; not part of the API.
#[doc(hidden)]
pub mod __private {
    pub use alloc::borrow::ToOwned;
    pub use alloc::string::String;

    /// For the API crates that send requests of their own (the personal webhook
    /// relay) and for `configure_reqwest_0_13`: hidden, so not part of the API.
    #[cfg(feature = "tokio")]
    pub use reqwest;
    pub use serde;

    /// Called by `string_enum!` before it reads its value: a report of undocumented
    /// behaviour marks the place as an enum. Nothing without the `tokio` front-end.
    #[inline]
    pub fn note_enum() {
        #[cfg(feature = "tokio")]
        crate::report::__note_enum();
    }

    /// Whether the decode going on is a report's second look at a body, made only for
    /// what it finds: a lenient decoder then reads its part as the plain type, so the
    /// report still names the fields inside.
    #[inline]
    #[must_use]
    pub fn is_probing() -> bool {
        #[cfg(feature = "tokio")]
        {
            crate::report::__is_probing()
        }
        #[cfg(not(feature = "tokio"))]
        false
    }

    /// For a decoder, when [`is_probing`]: the field it reads, which the call can't do
    /// without, came blank or as the value that means none.
    #[inline]
    pub fn note_missing() {
        #[cfg(feature = "tokio")]
        crate::report::__note_missing();
    }

    /// For a decoder, when [`is_probing`]: `value` does not fit a field the spec types as
    /// an integer.
    #[inline]
    pub fn note_not_integer(value: &serde_json::Value) {
        #[cfg(feature = "tokio")]
        crate::report::__note_not_integer(value);
        #[cfg(not(feature = "tokio"))]
        let _ = value;
    }

    /// As [`note_not_integer`], for a field the spec types as a string.
    #[inline]
    pub fn note_not_string(value: &serde_json::Value) {
        #[cfg(feature = "tokio")]
        crate::report::__note_not_string(value);
        #[cfg(not(feature = "tokio"))]
        let _ = value;
    }

    /// Called by `string_enum!` when it kept a value as `Unknown`.
    #[inline]
    pub fn note_unknown(value: &str) {
        #[cfg(feature = "tokio")]
        crate::report::__note_unknown(value);
        #[cfg(not(feature = "tokio"))]
        let _ = value;
    }

    /// For a value a lenient decoder could not read, such as a time: reported without
    /// it, with its JSON type.
    #[inline]
    pub fn note_unreadable(value: &serde_json::Value) {
        #[cfg(feature = "tokio")]
        crate::report::__note_unreadable(value);
        #[cfg(not(feature = "tokio"))]
        let _ = value;
    }

    /// Whether a report of undocumented behaviour reads the body now, to find what in it
    /// is new. A decoder that reads a copy of a value then reads the value itself, in
    /// [`leniently`], or the report cannot say where in the body it is.
    #[inline]
    #[must_use]
    pub fn probing() -> bool {
        #[cfg(feature = "tokio")]
        return crate::report::__probing();
        #[cfg(not(feature = "tokio"))]
        return false;
    }

    /// Runs `read`, which reads a field that may be of any form: what does not fit there
    /// does not fail the body, and a report does not say so.
    #[inline]
    pub fn leniently<R>(read: impl FnOnce() -> R) -> R {
        #[cfg(feature = "tokio")]
        return crate::report::__leniently(read);
        #[cfg(not(feature = "tokio"))]
        return read();
    }

    /// [`leniently`], for a decoder that calls [`note_misfit`] when no report reads the
    /// body: a report then names the place of what does not fit.
    #[inline]
    pub fn leniently_noted<R>(read: impl FnOnce() -> R) -> R {
        #[cfg(feature = "tokio")]
        return crate::report::__leniently_noted(read);
        #[cfg(not(feature = "tokio"))]
        return read();
    }

    /// For a value of another form than its field's, which the model reads as missing:
    /// reported with its JSON type only, neither its class nor its length.
    #[inline]
    pub fn note_misfit(value: &serde_json::Value) {
        #[cfg(feature = "tokio")]
        crate::report::__note_misfit(value);
        #[cfg(not(feature = "tokio"))]
        let _ = value;
    }

    /// As [`note_unknown`], for an enum whose values a report leaves out.
    #[inline]
    pub fn note_unknown_unshown(value: &str) {
        #[cfg(feature = "tokio")]
        crate::report::__note_unknown_unshown(value);
        #[cfg(not(feature = "tokio"))]
        let _ = value;
    }
}
