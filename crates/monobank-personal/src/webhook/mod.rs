//! Receiving the personal API's webhook: the bank's POST for each new transaction.
//!
//! 1. Make a [`Receiver`] when the app starts and serve it at an `https` URL: it
//!    answers the bank's GET with 200 (you do that in your framework, or
//!    `Receiver::into_router` does, with the `axum` feature) and checks every POST.
//! 2. Point the webhook there with [`Client::set_webhook`](crate::Client::set_webhook)
//!    (`POST /personal/webhook`, [official
//!    docs](https://api.monobank.ua/docs/index.html#tag/Kliyentski-personalni-dani/paths/~1personal~1webhook/post)).
//!    The bank first sends a GET to the URL and sets the webhook only if it gets 200.
//! 3. For each transaction the bank POSTs `{"type": "StatementItem", "data":
//!    {"account": ..., "statementItem": ...}}`, a [`WebhookEvent`]. Answer 200 within
//!    5 s; otherwise it delivers again after 60 and 600 s, and after the third failure
//!    it switches the webhook off (the spec).
//!
//! Signatures: the spec (`v250818`) documents none, but a live check on 2026-12-16
//! (issue #7) showed every event signed: `X-Key-Id` is the `serverKeyId` of
//! `GET /bank/sync`, and `X-Sign` is base64 of a raw 64-byte `r||s` ECDSA signature
//! (secp256k1) over SHA-256 of the exact body; the bank's GET check comes unsigned.
//! These are observations, not a documented contract. The receiver requires the
//! signature ([`verify`]), so a stranger who learns the URL cannot make up events.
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
//! - A delivery of an event that another delivery is processing right now is answered
//!   503 ([`WebhookError::InProgress`]), so the bank tries again later, when the first
//!   one has finished.
//! - A request that names an unknown key id in `X-Key-Id` makes the receiver fetch the
//!   bank's key again, at most once per 30 s. Only the current key is accepted: after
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
//! let webhook = Receiver::new().into_router(|event: WebhookEvent| async move {
//!     if let WebhookEvent::StatementItem(event) = event {
//!         println!("{} kopiyky", event.statement_item.amount);
//!     }
//!     Ok::<_, std::convert::Infallible>(())
//! });
//! // Answers `/monobank/webhook`, not `/monobank/webhook/`: set the URL without the
//! // trailing slash.
//! let app = axum::Router::new().nest("/monobank/webhook", webhook);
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
//! let app: axum::Router = axum::Router::new()
//!     .route("/monobank/webhook", post(monobank).get(async || StatusCode::OK))
//!     .layer(DefaultBodyLimit::max(monobank_personal::webhook::DEFAULT_MAX_BODY_BYTES))
//!     .with_state(Receiver::new());
//! # let _ = app;
//! ```
//!
//! # Laravel for Rust
//!
//! [Laravel for Rust](https://laravel.com/rust/docs) runs on axum 0.8, http 1 and tokio
//! 1, as the SDK does. Register the receiver once (`app.instance(Receiver::new())` in
//! `src/app.rs`), route the URL in a route file without the `web` group (no session,
//! no CSRF check), and give the receiver `request.headers()` and `request.content()`,
//! the body as sent. With the `axum` feature `WebhookError` is a response. Not compiled
//! here (it needs the `laravel` crate):
//!
//! ```ignore
//! // src/routes/webhooks.rs, registered with `routing.routes(routes::webhooks::routes)`
//! use laravel::http::StatusCode;
//! use laravel::prelude::*;
//! use monobank_personal::webhook::{Receiver, WebhookError, WebhookEvent};
//!
//! pub fn routes(route: &mut Router) {
//!     route.get("/monobank/webhook", async || StatusCode::OK);
//!     route.post("/monobank/webhook", monobank);
//! }
//!
//! async fn monobank(
//!     receiver: Inject<Receiver>,
//!     request: Request,
//! ) -> Result<StatusCode, WebhookError> {
//!     let receiver = Receiver::clone(&receiver);
//!     let headers = request.headers().clone();
//!     let body = request.content().unwrap_or_default().to_vec();
//!     // A task of its own: it finishes even if the bank hangs up and the request is
//!     // dropped.
//!     tokio::spawn(async move {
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
//!     .map_err(WebhookError::handler)??;
//!     Ok(StatusCode::OK)
//! }
//! ```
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
//! answer GET with 200.
//! The pieces are public too: [`verify`] checks a signature, [`parse`] reads an event;
//! the deduper and the errors are re-exported here, and the key cache is in
//! [`monobank_core::webhook`].

mod event;
mod receiver;
pub mod relay;
mod verify;

pub use event::{StatementEvent, UnknownEvent, WebhookEvent, parse};
pub use receiver::{DEFAULT_KEY_TIMEOUT, Receiver, ReceiverBuilder};
pub use verify::verify;

pub use http::HeaderMap;
pub use monobank_core::SignatureError;
pub use monobank_core::webhook::{
    Claim, ClaimToken, DEFAULT_LEASE, DEFAULT_MAX_BODY_BYTES, DEFAULT_MIN_REFRESH_INTERVAL,
    Deduper, Delivery, InvalidBody, KeyUnavailable, MAX_LEASE, MIN_LEASE, MemoryDeduper, Pending,
    WebhookError,
};
