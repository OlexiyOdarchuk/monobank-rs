//! Receiving acquiring webhooks: the bank's POST of an invoice at each change of its
//! status.
//!
//! 1. Make a [`Receiver`] with the merchant's [`Client`](crate::Client) when the app
//!    starts, and serve it at an `https` URL with a secret segment that outsiders
//!    cannot guess: `/webhooks/monobank/acquiring/<secret>`, the secret read from
//!    `MONOBANK_ACQUIRING_WEBHOOK_PATH_SECRET` (the name the Laravel packages use). Make
//!    it at least 32 characters of `A-Z a-z 0-9 - _`, for example with
//!    `openssl rand -base64 32 | tr '+/' '-_' | tr -d '='`, and keep it in the path,
//!    not the query. To change it, serve the new path too and give the new URL to new
//!    invoices; keep the old path until the invoices that carry it are final.
//! 2. Give that URL as `webHookUrl` when you create an invoice
//!    ([`InvoiceRequest::webhook_url`](crate::invoice::InvoiceRequest::webhook_url)).
//! 3. At each change of the invoice's status the bank POSTs the invoice, in the form of
//!    [`Client::invoice_status`](crate::Client::invoice_status), signed with `X-Sign`
//!    ([`verify`]). Answer 200; anything else makes it try again (up to 3 times, no
//!    timing given).
//!
//! What to rely on:
//!
//! - **The webhook, not the redirect, says what happened.** The buyer may never come
//!   back to `redirectUrl`, and anyone can open it.
//! - Before acting on a webhook, match its `invoiceId`, amount, currency and
//!   `reference` to an invoice your app created.
//! - Webhooks may come out of order: keep the state with the later
//!   [`modified_date`](crate::invoice::Invoice::modified_date).
//! - **No webhook comes when an invoice expires**: only
//!   [`Client::poll_invoice`](crate::Client::poll_invoice) and
//!   [`Client::invoice_status`](crate::Client::invoice_status) show `expired`. The
//!   spec says so ("окрім статусу `expired`"), and developers in monobank's developer
//!   chat confirmed it (noted 2026-12-17).
//! - An invoice made in EUR or USD comes in UAH: its amounts and fee are the
//!   hryvnias the bank settled, and `paymentInfo.fee` is `null` in the `created`
//!   webhook (developer chat; noted 2026-12-17).
//! - A delivery the bank gave up on is not sent again: reconcile with the statement
//!   ([`reconcile`](crate::reconcile)).
//! - A rejected delivery is logged (variant and status only); give
//!   [`ReceiverBuilder::on_rejected`] to count or alert on them.
//!
//! A runnable program with a test token and a tunnel, that makes an invoice, receives its
//! webhook and checks it against the invoice, is
//! [`examples/acquiring_axum.rs`](https://github.com/OlexiyOdarchuk/monobank-rs/blob/main/crates/monobank/examples/acquiring_axum.rs).
//!
//! The receiver takes the request's [`HeaderMap`] and its body as bytes, which every
//! framework gives, and returns [`WebhookError`], whose
//! [`status`](WebhookError::status) is the answer (with the `axum` feature it is an
//! `IntoResponse`). It is `Clone + Send + Sync + 'static`.
//!
//! # axum
//!
//! The ready router (feature `axum`):
//!
#![cfg_attr(feature = "axum", doc = "```no_run")]
#![cfg_attr(not(feature = "axum"), doc = "```ignore")]
//! use monobank_acquiring::Client;
//! use monobank_acquiring::invoice::{Invoice, InvoiceStatus};
//! use monobank_acquiring::webhook::Receiver;
//!
//! # async fn run() -> Result<(), Box<dyn std::error::Error>> {
//! let client = Client::new(std::env::var("MONO_ACQUIRING_TOKEN")?);
//! let webhook = Receiver::new(client).into_router(|invoice: Invoice| async move {
//!     if invoice.status == InvoiceStatus::Success {
//!         println!("{} paid", invoice.invoice_id);
//!     }
//!     Ok::<_, std::convert::Infallible>(())
//! });
//! let secret = std::env::var("MONOBANK_ACQUIRING_WEBHOOK_PATH_SECRET")?;
//! let app = axum::Router::new().nest(&format!("/webhooks/monobank/acquiring/{secret}"), webhook);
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
//! use monobank_acquiring::Client;
//! use monobank_acquiring::webhook::{Receiver, WebhookError};
//!
//! async fn monobank(
//!     State(receiver): State<Receiver>,
//!     headers: HeaderMap,
//!     body: Bytes,
//! ) -> Result<StatusCode, WebhookError> {
//!     // A task of its own: it finishes even if the bank hangs up and axum drops this
//!     // handler. (A panic in it answers 500 here, but unlike `into_router` leaves the
//!     // state claimed until the lease runs out.)
//!     tokio::spawn(async move {
//!         receiver
//!             .handle(&headers, &body, |invoice| async move {
//!                 println!("{} is {}", invoice.invoice_id, invoice.status);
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
//! let receiver = Receiver::new(Client::new("merchant token"));
//! let secret = std::env::var("MONOBANK_ACQUIRING_WEBHOOK_PATH_SECRET")?;
//! let app: axum::Router = axum::Router::new()
//!     .route(&format!("/webhooks/monobank/acquiring/{secret}"), post(monobank))
//!     .layer(DefaultBodyLimit::max(monobank_acquiring::webhook::DEFAULT_MAX_BODY_BYTES))
//!     .with_state(receiver);
//! # let _ = app;
//! # Ok(())
//! # }
//! ```
//!
//! # Laravel for Rust
//!
//! [Laravel for Rust](https://laravel.com/rust/docs) runs on axum 0.8, http 1 and tokio
//! 1, as the SDK does. Register the receiver once (`app.instance(Receiver::new(client))`
//! in `src/app.rs`), route the URL in a route file without the `web` group (no session,
//! no CSRF check), and give the receiver `request.headers()` and `request.content()`,
//! the body as sent. With the `axum` feature `WebhookError` is a response.
//!
//! The `monobank-laravel` package does all of this: its `webhook::acquiring_routes`
//! mounts the receiver at the secret path from `MONOBANK_ACQUIRING_WEBHOOK_PATH_SECRET`.
//! By hand, not compiled here (it needs the `laravel` crate):
//!
//! ```ignore
//! // src/routes/webhooks.rs, registered with `routing.routes(routes::webhooks::routes)`
//! use laravel::http::StatusCode;
//! use laravel::prelude::*;
//! use monobank_acquiring::invoice::InvoiceStatus;
//! use monobank_acquiring::webhook::{Receiver, WebhookError};
//!
//! pub fn routes(route: &mut Router) {
//!     // The secret segment from config (see step 1 above). Stop at boot without it:
//!     // an empty segment would leave the webhook at a path anyone can guess.
//!     let Ok(secret) = std::env::var("MONOBANK_ACQUIRING_WEBHOOK_PATH_SECRET") else {
//!         panic!("set MONOBANK_ACQUIRING_WEBHOOK_PATH_SECRET (32+ characters of A-Z a-z 0-9 - _)");
//!     };
//!     route.post(&format!("/webhooks/monobank/acquiring/{secret}"), monobank);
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
//!             .handle(&headers, &body, |invoice| async move {
//!                 if invoice.status == InvoiceStatus::Success {
//!                     tracing::info!(amount = invoice.amount, "monobank: invoice paid");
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
//! # Other frameworks, and your own receiver
//!
//! Give [`Receiver::handle`] or [`Receiver::receive`] the headers and the body bytes,
//! in a task of their own (`tokio::spawn`), and answer 200 on `Ok` and
//! [`WebhookError::status`] on `Err`. The pieces are public
//! too: [`WebhookKey`] reads the bank's key, [`verify`] checks a signature, [`parse`]
//! reads the invoice; the deduper and the errors are re-exported here, and the key
//! cache is in [`monobank_core::webhook`].

mod event;
mod key;
mod receiver;
mod verify;

pub(crate) use event::BodyDigest;
pub use event::parse;
pub use key::{InvalidWebhookKey, WebhookKey};
pub use receiver::{DEFAULT_KEY_TIMEOUT, Receiver, ReceiverBuilder};
pub use verify::verify;

pub use http::HeaderMap;
pub use monobank_core::SignatureError;
pub use monobank_core::webhook::{
    Claim, ClaimToken, DEFAULT_LEASE, DEFAULT_MAX_BODY_BYTES, DEFAULT_MIN_REFRESH_INTERVAL,
    DedupKey, Deduper, Delivery, InvalidBody, KeyUnavailable, MAX_LEASE, MIN_LEASE, MemoryDeduper,
    Pending, WebhookError,
};
