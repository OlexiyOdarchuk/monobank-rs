//! Receiving the personal API's webhook: the bank's POST for each new transaction.
//!
//! 1. Make a [`Receiver`] when the app starts and serve it at an `https` URL: it
//!    answers a GET with 200 (you do that in your framework, or
//!    `Receiver::into_router` does, with the `axum` feature) and checks every POST. A
//!    POST without a body, which is how the bank tests a corporate webhook's URL, it
//!    answers 200 and does nothing else.
//! 2. Point the webhook there with [`Client::set_webhook`](crate::Client::set_webhook)
//!    (`POST /personal/webhook`, [official
//!    docs](https://api.monobank.ua/docs/index.html#tag/Kliyentski-personalni-dani/paths/~1personal~1webhook/post)).
//!    The spec describes a GET to the URL first, which must answer 200; monobank's
//!    support said on 2026-12-23 that the bank sends no such request. Answering a GET
//!    with 200 does no harm. A 200 from `POST /personal/webhook` means the address is
//!    accepted and saved (monobank's support said on 2026-12-23), but developers have
//!    reported otherwise: compare [`ClientInfo::web_hook_url`](crate::ClientInfo::web_hook_url)
//!    with the URL afterwards.
//! 3. For each transaction the bank POSTs `{"type": "StatementItem", "data":
//!    {"account": ..., "statementItem": ...}}`, a [`WebhookEvent`]. Answer 200 within
//!    5 s. According to the spec, with no reply the bank retries after 60 and 600 s
//!    and disables the webhook after the third failure. Bank support confirmed on
//!    2026-12-24 that sending stops after the failures, and said on 2026-12-30 that
//!    the webhook has to be registered again for later transactions. Fix the
//!    endpoint, then call [`Client::set_webhook`](crate::Client::set_webhook) again.
//!
//! A [client payment](crate::payment) created without a `callbackUrl` sends its final
//! status to this webhook too, without a `type`: [`WebhookEvent::Payment`]. The spec does
//! not say whether the bank signs it, and no live check has shown it: an unsigned one is
//! answered 401 like any other, so do not rely on it for a payment's result. Ask
//! [`Client::payment_status`](crate::Client::payment_status), or give the payment a
//! callback URL of its own
//! ([`PaymentRequest::callback_url`](crate::payment::PaymentRequest::callback_url)).
//!
//! Signatures: the personal spec (`v250818`) documents none (the corporate spec
//! v261113 describes the same scheme for its webhooks), but a live check on 2026-12-16
//! (issue #7) showed every event signed: `X-Key-Id` is the `serverKeyId` of
//! `GET /bank/sync`, and `X-Sign` is base64 of a raw 64-byte `r||s` ECDSA signature
//! (secp256k1) over SHA-256 of the exact body. The receiver does not check a GET.
//! These are observations, not a documented contract. The receiver requires the
//! signature ([`verify`]), so a stranger who learns the URL cannot make up events.
//!
//! # The URL
//!
//! Serve the webhook at a path with a secret segment that outsiders cannot guess, read
//! from config: `/webhooks/monobank/personal/<secret>`, the secret from
//! `MONOBANK_PERSONAL_WEBHOOK_PATH_SECRET` (the name the Laravel packages use). Make
//! it at least 32 characters of `A-Z a-z 0-9 - _`, for example with
//! `openssl rand -base64 32 | tr '+/' '-_' | tr -d '='`. Put it in the path, not the
//! query. To change it, serve the new path and call
//! [`Client::set_webhook`](crate::Client::set_webhook) with the new URL; keep the old
//! path for about 11 minutes after that call succeeded, since the bank redelivers
//! events after 60 and 600 s.
//!
//! The signature shows that the bank sent an event, but one key signs every
//! customer's events, so a signed event can be about an account that is not yours. A
//! secret path keeps the URL to you, and
//! [`accounts`](ReceiverBuilder::accounts) hands your handler only the accounts and
//! jars you name; the others are answered 200 and set aside. An app that acts on money
//! arriving also matches the amount and comment to its own order, and deduplicates
//! (the receiver's deduper drops the bank's redeliveries).
//!
//! Bank staff confirmed that shared cards can send events for accounts missing from
//! `client_info()`. Without [`accounts`](ReceiverBuilder::accounts), the handler
//! receives these. If you filter with it, include the ids explicitly. For forwarding, add
//! [`relay_accounts`](ReceiverBuilder::relay_accounts) and check each target's filter.
//!
//! Developers report that auxiliary jars can have an empty `sendId` and answer
//! `400 invalid 'account'` for statements while still sending events. Treat events
//! as new transactions only. Later comments, notes, tags and hold settlement have
//! not produced updates. Where statements are available, read them for final amounts.
//!
//! The receiver takes the request's [`HeaderMap`] and its body as bytes, which every
//! framework gives, and returns [`WebhookError`], whose
//! [`status`](WebhookError::status) is the answer (with the `axum` feature it is an
//! `IntoResponse`). It is `Clone + Send + Sync + 'static`.
//!
//! Three things to know before writing your own handler:
//!
//! - **Run the receiver in a task of its own** (`tokio::spawn`, then await it). The
//!   bank hangs up after 5 s and frameworks then drop the request's future, which
//!   stops your processing halfway. The event is not lost (its claim in the deduper
//!   runs out after the [lease](ReceiverBuilder::dedup_lease) and the bank's
//!   redelivery is processed), but a task of its own lets the processing finish.
//!   The examples below do this; `Receiver::into_router` does it for you.
//! - A delivery of an event that another one is processing right now waits for its
//!   result; if another process holds the event, it is answered 503
//!   ([`WebhookError::InProgress`]), allowing a later attempt.
//! - A request that names an unknown key id in `X-Key-Id` makes the receiver fetch the
//!   bank's key again, at most once per 30 s (5 s after a failed fetch). Only the current key is accepted: after
//!   a fetch, a key id that is not the bank's is 401. Inside the throttle, or when the
//!   fetch failed, it is 503 (it could be the bank right after it changed its key), so
//!   scanners and forged requests also show up as 5xx in monitoring.
//!
//! # axum
//!
//! The ready router (feature `axum`):
//!
#![cfg_attr(feature = "axum", doc = "```no_run")]
#![cfg_attr(not(feature = "axum"), doc = "```ignore")]
//! use monobank_personal::webhook::{Receiver, WebhookEvent};
//!
//! # async fn run() -> Result<(), Box<dyn std::error::Error>> {
//! let secret = std::env::var("MONOBANK_PERSONAL_WEBHOOK_PATH_SECRET")?;
//! let webhook = Receiver::new().into_router(|event: WebhookEvent| async move {
//!     if let WebhookEvent::StatementItem(event) = event {
//!         println!("{} kopiyky", event.statement_item.amount);
//!     }
//!     Ok::<_, std::convert::Infallible>(())
//! });
//! // Answers the path without a trailing slash: set the URL without it.
//! let app = axum::Router::new().nest(&format!("/webhooks/monobank/personal/{secret}"), webhook);
//! # let _ = app;
//! # Ok(())
//! # }
//! ```
//!
//! Or your own handler, with the receiver in the state:
//!
#![cfg_attr(feature = "axum", doc = "```no_run")]
#![cfg_attr(not(feature = "axum"), doc = "```ignore")]
//! use axum::body::Bytes;
//! use axum::extract::{DefaultBodyLimit, State};
//! use axum::http::{HeaderMap, StatusCode};
//! use axum::routing::post;
//! use monobank_personal::webhook::{Receiver, WebhookError, WebhookEvent};
//!
//! async fn monobank(
//!     State(receiver): State<Receiver>,
//!     headers: HeaderMap,
//!     body: Bytes,
//! ) -> Result<StatusCode, WebhookError> {
//!     // A task of its own: it finishes even if the bank hangs up and axum drops this
//!     // handler. (A panic in it answers 500 here, but unlike `into_router` does not
//!     // release the event: the redelivery runs it after the lease.)
//!     tokio::spawn(async move {
//!         receiver
//!             .handle(&headers, &body, |event| async move {
//!                 if let WebhookEvent::StatementItem(event) = event {
//!                     println!("{} kopiyky", event.statement_item.amount);
//!                 }
//!                 Ok::<_, std::convert::Infallible>(())
//!             })
//!             .await
//!     })
//!     .await
//!     .map_err(WebhookError::handler)??;
//!     Ok(StatusCode::OK)
//! }
//!
//! # fn run() -> Result<(), std::env::VarError> {
//! let secret = std::env::var("MONOBANK_PERSONAL_WEBHOOK_PATH_SECRET")?;
//! let app: axum::Router = axum::Router::new()
//!     .route(
//!         &format!("/webhooks/monobank/personal/{secret}"),
//!         post(monobank).get(async || StatusCode::OK),
//!     )
//!     .layer(DefaultBodyLimit::max(monobank_personal::webhook::DEFAULT_MAX_BODY_BYTES))
//!     .with_state(Receiver::new());
//! # let _ = app;
//! # Ok(())
//! # }
//! ```
//!
//! # actix-web
//!
//! The ready resource (feature `actix-web`): `Receiver::into_actix_resource(path,
//! handler)` gives an `actix_web::Resource` at `path` (such as
//! `/webhooks/monobank/personal/<secret>`) with the answers, limits and `on_rejected` reports of
//! the axum router. actix-web builds the app once per worker thread, so clone the
//! receiver into the `HttpServer::new` factory; the method's docs have an example.
//! The relay's HTTP API has its twin too: `Receiver::relay_api_actix_service`, a `Route`
//! for `App::default_service`.
//!
//! # Laravel for Rust
//!
//! [Laravel for Rust](https://laravel.com/rust/docs) (checked with `laravel-rust` 0.7.0)
//! runs on axum 0.8, http 1 and tokio 1, as the SDK does. Four things differ from a
//! plain axum handler:
//!
//! - **The handler returns `laravel::Result<StatusCode>`.** Laravel has its own
//!   `IntoResponse`, which covers a fixed list of axum types, so `Result<_,
//!   WebhookError>` is not a valid return type (the `axum` feature's `IntoResponse` is
//!   axum's). Map a 4xx (a forged or malformed delivery) with `laravel::abort_with` and
//!   a fixed text, as Laravel shows a client error's message to the sender; Laravel does
//!   not report it. Map a 5xx (key unavailable, deduper failed, your handler failed)
//!   to `laravel::Error::new(error.status(), ..)` with the variant's name only
//!   (`WebhookError::log_name`): Laravel reports it with its whole cause chain, and the
//!   source of a failed key fetch or deduper may name a host or a store. A panic in
//!   your handler comes out of `laravel::task::spawn` as a `JoinError` with the panic's
//!   message: turn it into `WebhookError::handler` and map it the same way. The message
//!   then stays out of the Laravel log; Rust's panic hook still prints it to stderr, as
//!   for any panic. Log your
//!   handler's own errors inside it.
//! - **Take the body as `Bytes`** and the headers as `HeaderMap`, not Laravel's
//!   `Request`: `Request` parses a JSON body by its `Content-Type` and answers 400 when
//!   it is not JSON, before the receiver sees it. A signed body the SDK cannot read
//!   reaches your handler as `WebhookEvent::Unparsed`. A multipart body, which the bank
//!   never sends, is only bytes too, and fails the signature check.
//! - **Run the receiver in `laravel::task::spawn`**, not `tokio::spawn`, which loses the
//!   app's context (`resolve`, `event::dispatch`, logging). Register the receiver once,
//!   in `with_services` in `src/app.rs` (`app.instance(receiver)`), and take it in the
//!   handler as `Inject<Receiver>`. Shutdown does not wait for such a task by itself: it
//!   is waited for only while the handler is awaiting it.
//! - **Mount the route where the bank is not turned away.** A route file without a
//!   group (`routing.routes(..)`: no session, no CSRF check, none of the app's own
//!   `api` middleware) is the best place; `routes/api.rs` works too (its routes are under
//!   `/api`, with the `api` middleware). In the `web` group the CSRF check answers the
//!   bank 403 (`TokenMismatch`, since `laravel-rust` 0.3.0), unless the route has
//!   `.without_middleware::<PreventRequestForgery>()`.
//!
//! The `monobank-laravel` package does all of this: its `webhook::personal_routes`
//! mounts the receiver at the secret path from `MONOBANK_PERSONAL_WEBHOOK_PATH_SECRET`.
//! By hand, the route file below is `monobank-laravel`'s
//! [`examples/personal_by_hand.rs`](https://github.com/OlexiyOdarchuk/monobank-rs/blob/main/crates/monobank-laravel/examples/personal_by_hand.rs),
//! compiled in CI (`tests/manual_pattern.rs` runs the same
//! pattern in each of the places above):
//!
//! ```ignore
//! // src/routes/webhooks.rs, registered with `routing.routes(routes::webhooks::routes)`
//! use laravel::axum::body::Bytes;
//! use laravel::http::StatusCode;
//! use laravel::http::header::HeaderMap;
//! use laravel::http::middleware::LimitBody;
//! use laravel::prelude::*;
//! use monobank::personal::webhook::{Receiver, WebhookError, WebhookEvent};
//! use monobank::webhook::DEFAULT_MAX_BODY_BYTES;
//!
//! pub fn routes(route: &mut Router) {
//!     // The secret segment from config ("The URL" in `monobank::personal::webhook`). Stop
//!     // at boot without it: an empty segment would leave the webhook at a path anyone can
//!     // guess.
//!     let Some(secret) = std::env::var("MONOBANK_PERSONAL_WEBHOOK_PATH_SECRET")
//!         .ok()
//!         .filter(|s| !s.is_empty())
//!     else {
//!         panic!("set MONOBANK_PERSONAL_WEBHOOK_PATH_SECRET (32+ characters of A-Z a-z 0-9 - _)");
//!     };
//!     let path = format!("/webhooks/monobank/personal/{secret}");
//!     route.get(&path, async || StatusCode::OK);
//!     // The receiver's own limit, applied before the body is read.
//!     route
//!         .post(&path, monobank)
//!         .middleware(LimitBody::bytes(DEFAULT_MAX_BODY_BYTES));
//! }
//!
//! async fn monobank(
//!     receiver: Inject<Receiver>,
//!     headers: HeaderMap,
//!     body: Bytes,
//! ) -> laravel::Result<StatusCode> {
//!     let receiver = Receiver::clone(&receiver);
//!     // A task of its own: it finishes even if the bank hangs up and the request is
//!     // dropped.
//!     laravel::task::spawn(async move {
//!         receiver
//!             .handle(&headers, &body, |event| async move {
//!                 if let WebhookEvent::StatementItem(event) = event {
//!                     tracing::info!(amount = event.statement_item.amount, "monobank");
//!                 }
//!                 Ok::<_, std::convert::Infallible>(())
//!             })
//!             .await
//!     })
//!     .await
//!     // A panic in the handler is `WebhookError::Handler` too: its message stays out of
//!     // the Laravel log (Rust's panic hook still prints it to stderr, as for any panic).
//!     .unwrap_or_else(|panic| Err(WebhookError::handler(panic)))
//!     .map_err(|error| {
//!         if error.status().is_client_error() {
//!             // Laravel shows a client error's message to the sender: a fixed text.
//!             laravel::abort_with(error.status(), "invalid request")
//!         } else {
//!             // Laravel logs a 5xx with its whole cause chain: the variant alone.
//!             laravel::Error::new(error.status(), WebhookFailed(error.log_name()))
//!         }
//!     })?;
//!     Ok(StatusCode::OK)
//! }
//!
//! /// A 5xx as Laravel reports it, without the source, which may name a host or a store.
//! #[derive(Debug)]
//! struct WebhookFailed(&'static str);
//!
//! impl std::fmt::Display for WebhookFailed {
//!     fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
//!         write!(f, "monobank webhook failed: {}", self.0)
//!     }
//! }
//!
//! impl std::error::Error for WebhookFailed {}
//! ```
//!
//! # Events this SDK cannot read
//!
//! When the bank changes its format (a fractional `amount`, `mcc: null`, a field of
//! another type), the SDK may not be able to parse a signed event. The receiver does
//! not refuse it: answering 400 would make the bank deliver it twice more and then
//! switch the webhook off, for every program on the token. Your handler gets it as
//! [`WebhookEvent::Unparsed`]: the bank's bytes ([`UnparsedEvent::body`]) and the
//! reason ([`UnparsedEvent::reason`], such as `data.statementItem.amount: expected an
//! integer, got a string`). The answer is 200 once the handler succeeds and 500 when
//! it fails, as for any event, and a redelivery of the same body is a duplicate.
//!
//! Handle it by storing the body and alerting someone, and expect it after the bank
//! changes its format. [`UnparsedEvent::report`] gives a ready message with a link to a
//! new issue in the SDK's repository, prefilled with the SDK's version, the OS, the
//! reason and the event's shape (every value replaced by its JSON type, and every key
//! that is not a field name the SDK reads shown as `"?"`, so no personal data).
//! Nothing is sent: the issue is made only if you submit it. A handler that returns
//! `Ok` without looking at the event (a wildcard arm) gets that message logged at
//! `warn` by [`Receiver::handle`], once per body. [`UnparsedEvent::from_body`] makes
//! one for your tests.
//!
//! ```
//! use monobank_personal::webhook::WebhookEvent;
//!
//! # async fn keep(_: &[u8]) -> Result<(), std::io::Error> { Ok(()) }
//! async fn on_event(event: WebhookEvent) -> Result<(), std::io::Error> {
//!     match event {
//!         WebhookEvent::StatementItem(event) => println!("{}", event.statement_item.amount),
//!         WebhookEvent::Unparsed(event) => {
//!             // Keep the bytes first: an error here answers 500 and releases the event.
//!             keep(event.body()).await?;
//!             tracing::error!("{}", event.report());
//!         }
//!         _ => {} // a type this SDK does not know yet
//!     }
//!     Ok(())
//! }
//! ```
//!
//! With [`accounts`](ReceiverBuilder::accounts), an unparsed event whose `data.account`
//! can be read from the body and is not one of them is left out like any other
//! account's event; one whose account cannot be read reaches your handler, since
//! nothing tells whose it is. With an age check, its time is read from the body too.
//!
//! # Passing events on to other programs
//!
//! The bank sends the events of a token to one URL. To give them to several programs,
//! each with its own filter, add relay targets to the receiver
//! ([`ReceiverBuilder::relay_to`]); a program can also register with a relay instead of
//! the bank ([`relay::Source`]). See [`relay`].
//!
//! # Other frameworks, and your own receiver
//!
//! Give [`Receiver::handle`] (recommended: one call) or [`Receiver::receive`] (then
//! confirm or release the [`Pending`] event) the headers and the body bytes in a task
//! of their own, answer 200 on `Ok` and [`WebhookError::status`] on `Err`, and
//! answer GET with 200. Do not check for an empty body yourself: both calls answer the
//! bank's test POST, which has none, with `Ok` (`handle`) or [`Delivery::Duplicate`]
//! (`receive`), without the handler.
//! The pieces are public too: [`verify`] checks a signature, [`parse`] reads an event
//! (an error for a body it cannot read; only the receiver gives `Unparsed`);
//! the deduper and the errors are re-exported here, and the key cache is in
//! [`monobank_core::webhook`].

pub(crate) mod event;
mod payment;
#[cfg(feature = "tokio")]
pub(crate) mod receiver;
#[cfg(feature = "tokio")]
pub mod relay;
mod text;
mod unparsed;
mod verify;

pub use event::{StatementEvent, UnknownEvent, WebhookEvent, parse};
pub use payment::PaymentEvent;
#[cfg(feature = "tokio")]
pub use receiver::{DEFAULT_KEY_TIMEOUT, Receiver, ReceiverBuilder};
pub use unparsed::UnparsedEvent;

#[cfg(feature = "tokio")]
pub use monobank_core::report::Report;
pub use verify::verify;

#[cfg(feature = "tokio")]
pub use http::HeaderMap;
pub use monobank_core::SignatureError;
pub use monobank_core::webhook::InvalidBody;
#[cfg(feature = "tokio")]
pub use monobank_core::webhook::{
    Claim, ClaimToken, DEFAULT_LEASE, DEFAULT_MAX_BODY_BYTES, DEFAULT_MIN_REFRESH_INTERVAL,
    Deduper, Delivery, KeyUnavailable, MAX_LEASE, MIN_LEASE, MemoryDeduper, Pending, WebhookError,
    WebhookNotice,
};
