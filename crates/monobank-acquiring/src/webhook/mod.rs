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
//!    ([`verify`]). Answer 200; anything else makes it try again (up to 3 attempts in
//!    all, no timing given).
//!
//! What to rely on:
//!
//! - **The webhook, not the redirect, says what happened.** The buyer may never come
//!   back to `redirectUrl`, and anyone can open it.
//! - Before acting on a webhook, match its `invoiceId` to the one your own
//!   [`create_invoice`](crate::Client::create_invoice) returned and you stored, then the
//!   amount and the currency. A matching `reference` alone is never enough. The signature shows that the bank sent
//!   the event, not that it is about your shop.
//! - Webhooks may come out of order: keep the state with the later
//!   [`modified_date`](crate::invoice::Invoice::modified_date).
//! - **Not every expired invoice sends a webhook.** The docs for `invoice/create`
//!   promise one in two cases: a hold not finalized in time (a `processing` webhook
//!   comes before it), and an invoice created with `saveCardData` whose term ended
//!   unpaid (up to 30 s late). For other unpaid invoices, ask with
//!   [`Client::poll_invoice`](crate::Client::poll_invoice) or
//!   [`Client::invoice_status`](crate::Client::invoice_status). The docs for
//!   `payment-direct` and `wallet/payment` promise no `expired` webhook. (Developers in
//!   monobank's developer chat reported that no `expired` webhooks come at all; noted
//!   2026-12-17, before the two cases in the docs were known.)
//! - An invoice made in EUR or USD comes in UAH: its amounts and fee are the
//!   hryvnias the bank settled, and `paymentInfo.fee` is `null` in the `created`
//!   webhook (developer chat; noted 2026-12-17).
//! - A delivery the bank gave up on is not sent again: reconcile with the statement
//!   ([`reconcile`](crate::reconcile)).
//! - **A signed body the SDK cannot read is not an error**: no `invoiceId`, `status`,
//!   `amount` or `ccy`, a field of another type, a repeated key. The handler gets it as
//!   [`WebhookEvent::Unparsed`], never as an invoice, so it cannot look like a payment:
//!   store [`UnparsedEvent::body`] and ask the bank for the invoice's status. It is
//!   answered 200 once the handler succeeded: refused, it would only come twice more.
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
//! use monobank_acquiring::invoice::InvoiceStatus;
//! use monobank_acquiring::webhook::{Receiver, WebhookEvent};
//!
//! # async fn run() -> Result<(), Box<dyn core::error::Error>> {
//! let client = Client::new(std::env::var("MONO_ACQUIRING_TOKEN")?);
//! let webhook = Receiver::new(client).into_router(|event: WebhookEvent| async move {
//!     match event {
//!         WebhookEvent::Invoice(invoice) if invoice.status == InvoiceStatus::Success => {
//!             println!("{} paid", invoice.invoice_id);
//!         }
//!         // Signed, and not readable by this SDK: store `event.body()`.
//!         WebhookEvent::Unparsed(event) => eprintln!("{}", event.report()),
//!         _ => {}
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
//!             .handle(&headers, &body, |event| async move {
//!                 if let Some(invoice) = event.as_invoice() {
//!                     println!("{} is {}", invoice.invoice_id, invoice.status);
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
//! # actix-web
//!
//! The ready resource (feature `actix-web`): `Receiver::into_actix_resource(path,
//! handler)` gives an `actix_web::Resource` at `path` (such as
//! `/webhooks/monobank/acquiring/<secret>`) with the answers, limits and `on_rejected` reports of
//! the axum router. actix-web builds the app once per worker thread, so clone the
//! receiver into the `HttpServer::new` factory; the method's docs have an example.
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
//!   it is not JSON, before the receiver sees it. A signed body that is not an invoice
//!   is then the receiver's to pass on ([`WebhookEvent::Unparsed`]) and report. A multipart body, which the bank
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
//! The `monobank-laravel` package does all of this: its `webhook::acquiring_routes`
//! mounts the receiver at the secret path from `MONOBANK_ACQUIRING_WEBHOOK_PATH_SECRET`.
//! By hand, the route file below is `monobank-laravel`'s
//! [`examples/acquiring_by_hand.rs`](https://github.com/OlexiyOdarchuk/monobank-rs/blob/main/crates/monobank-laravel/examples/acquiring_by_hand.rs),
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
//! use monobank::acquiring::invoice::InvoiceStatus;
//! use monobank::acquiring::webhook::{Receiver, WebhookError, WebhookEvent};
//! use monobank::webhook::DEFAULT_MAX_BODY_BYTES;
//!
//! pub fn routes(route: &mut Router) {
//!     // The secret segment from config (step 1 in `monobank::acquiring::webhook`). Stop at
//!     // boot without it: an empty segment would leave the webhook at a path anyone can
//!     // guess.
//!     let Some(secret) = std::env::var("MONOBANK_ACQUIRING_WEBHOOK_PATH_SECRET")
//!         .ok()
//!         .filter(|s| !s.is_empty())
//!     else {
//!         panic!("set MONOBANK_ACQUIRING_WEBHOOK_PATH_SECRET (32+ characters of A-Z a-z 0-9 - _)");
//!     };
//!     // The receiver's own limit, applied before the body is read.
//!     route
//!         .post(&format!("/webhooks/monobank/acquiring/{secret}"), monobank)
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
//!                 match event {
//!                     WebhookEvent::Invoice(invoice) if invoice.status == InvoiceStatus::Success => {
//!                         tracing::info!(amount = invoice.amount, "monobank: invoice paid");
//!                     }
//!                     // Signed, and not readable by the SDK: never a payment.
//!                     WebhookEvent::Unparsed(event) => {
//!                         tracing::warn!("{}", event.report());
//!                     }
//!                     _ => {}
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
//! # Other frameworks, and your own receiver
//!
//! Give [`Receiver::handle`] or [`Receiver::receive`] the headers and the body bytes,
//! in a task of their own (`tokio::spawn`), and answer 200 on `Ok` and
//! [`WebhookError::status`] on `Err`. The pieces are public
//! too: [`WebhookKey`] reads the bank's key, [`verify`] checks a signature, [`parse`]
//! reads the invoice; the deduper and the errors are re-exported here, and the key
//! cache is in [`monobank_core::webhook`].
//!
//! A signed body the receiver cannot read (given to your handler as
//! [`WebhookEvent::Unparsed`]), or reads with an enum value
//! the SDK does not know, is logged once at `warn` with a link to a prefilled issue
//! ([`monobank_core::report`]). With the `autoreport` feature, turned on in the final
//! application, the receiver sends that report too: names and JSON types only, never a
//! value.

mod event;
pub(crate) mod key;
#[cfg(feature = "tokio")]
mod receiver;
#[cfg(feature = "tokio")]
mod unparsed;
mod verify;

pub(crate) use event::BodyDigest;
pub use event::parse;
pub use key::{InvalidWebhookKey, WebhookKey};
#[cfg(feature = "tokio")]
pub use receiver::{DEFAULT_KEY_TIMEOUT, Receiver, ReceiverBuilder};
#[cfg(feature = "tokio")]
pub use unparsed::{UnparsedEvent, WebhookEvent};
pub use verify::verify;

#[cfg(feature = "tokio")]
pub use http::HeaderMap;
pub use monobank_core::SignatureError;
#[cfg(feature = "tokio")]
pub use monobank_core::webhook::{
    Claim, ClaimToken, DEFAULT_LEASE, DEFAULT_MAX_BODY_BYTES, DEFAULT_MIN_REFRESH_INTERVAL,
    Deduper, Delivery, KeyUnavailable, MAX_LEASE, MIN_LEASE, MemoryDeduper, Pending, WebhookError,
    WebhookNotice,
};
pub use monobank_core::webhook::{DedupKey, InvalidBody};
