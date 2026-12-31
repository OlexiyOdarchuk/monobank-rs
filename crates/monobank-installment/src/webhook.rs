//! Receiving Покупка частинами callbacks: the bank's POST to `result_callback` when the
//! buyer accepts an order and when an order fails.
//!
//! 1. Make a [`Receiver`] with the store's [`Client`] when the app starts, and serve it
//!    at an `https` URL of your own.
//! 2. Give that URL as `result_callback` when you create an order
//!    ([`CreateOrderRequest::result_callback`](crate::order::CreateOrderRequest::result_callback))
//!    or a QR cart ([`QrCartRequest::new`](crate::qr::QrCartRequest::new)).
//! 3. The bank POSTs `{"order_id", "state", "order_sub_state"}` signed with the store's
//!    secret, in the `signature` header ([`Client::verify_callback`]). It does so only
//!    when the buyer accepts (`IN_PROCESS/WAITING_FOR_STORE_CONFIRM`) and when an order
//!    fails (`FAIL/*`); for a QR cart also `SUCCESS/ACTIVE`. Answer 200; the docs do
//!    not say what the bank does with anything else.
//!
//! What to rely on:
//!
//! - **A callback is a hint, not proof.** The signature covers only the body, and the
//!   bank sends the same body for the same state, so a captured callback can be posted
//!   again, after a [`Deduper`] forgot it or the service restarted. Hand over goods only
//!   on what the bank answers to [`Client::confirm_order`] or [`Client::order_state`],
//!   or on your own records.
//! - Callbacks do not come for every state: for the others, poll
//!   [`Client::order_state`].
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
//! use monobank_installment::webhook::Receiver;
//! use monobank_installment::{Client, OrderStateInfo};
//!
//! # fn run() -> Result<(), Box<dyn std::error::Error>> {
//! let client = Client::new(std::env::var("MONOBANK_INSTALLMENT_STORE_ID")?,
//!                          std::env::var("MONOBANK_INSTALLMENT_SECRET")?);
//! let webhook = Receiver::new(client).into_router(|state: OrderStateInfo| async move {
//!     if state.is_waiting_for_store_confirm() {
//!         // Queue the order for `confirm_and_hand_over` (see `Client::receive_callback`).
//!     }
//!     Ok::<_, std::convert::Infallible>(())
//! });
//! let app = axum::Router::new().nest("/webhooks/monobank/installment", webhook);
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
//! use monobank_installment::webhook::{Receiver, WebhookError};
//! use monobank_installment::Client;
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
//!             .handle(&headers, &body, |state| async move {
//!                 println!("{} is {}", state.order_id, state.state);
//!                 Ok::<_, std::convert::Infallible>(())
//!             })
//!             .await
//!     })
//!     .await
//!     .map_err(WebhookError::handler)??;
//!     Ok(StatusCode::OK)
//! }
//!
//! let receiver = Receiver::new(Client::new("store id", "store secret"));
//! let app: axum::Router = axum::Router::new()
//!     .route("/webhooks/monobank/installment", post(monobank))
//!     .layer(DefaultBodyLimit::max(monobank_installment::webhook::DEFAULT_MAX_BODY_BYTES))
//!     .with_state(receiver);
//! # let _ = app;
//! ```
//!
//! # actix-web
//!
//! The ready resource (feature `actix-web`): `Receiver::into_actix_resource(path,
//! handler)` gives an `actix_web::Resource` at `path` (such as
//! `/webhooks/monobank/installment`) with the answers, limits and `on_rejected` reports of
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
//!   not report it. Map a 5xx (deduper failed, your handler failed) to
//!   `laravel::Error::new(error.status(), ..)` with the variant's name only
//!   (`WebhookError::log_name`): Laravel reports it with its whole cause chain, and the
//!   source of a failed deduper may name a host or a store. A panic in your handler
//!   comes out of `laravel::task::spawn` as a `JoinError` with the panic's message: turn
//!   it into `WebhookError::handler` and map it the same way. The message then stays out
//!   of the Laravel log; Rust's panic hook still prints it to stderr, as for any panic. Log your handler's own
//!   errors inside it.
//! - **Take the body as `Bytes`** and the headers as `HeaderMap`, not Laravel's
//!   `Request`: `Request` parses a JSON body by its `Content-Type` and answers 400 when
//!   it is not JSON, before the receiver sees it. A signed body that is not a callback
//!   is then the receiver's to answer (400) and report. A multipart body, which the bank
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
//! The `monobank-laravel` package does all of this: its `webhook::installment_routes`
//! mounts `POST /webhooks/monobank/installment`, builds a [`Receiver`] from the store's
//! client (exported there as `InstallmentReceiver`) and dispatches an
//! `InstallmentCallback` event for each new state. By hand, the route file below is `monobank-laravel`'s
//! [`examples/installment_by_hand.rs`](https://github.com/OlexiyOdarchuk/monobank-rs/blob/main/crates/monobank-laravel/examples/installment_by_hand.rs),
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
//! use monobank::installment::OrderState;
//! use monobank::installment::webhook::{Receiver, WebhookError};
//! use monobank::webhook::DEFAULT_MAX_BODY_BYTES;
//!
//! pub fn routes(route: &mut Router) {
//!     // No secret segment: the store's own secret signs the callback. The receiver's own
//!     // limit, applied before the body is read.
//!     route
//!         .post("/webhooks/monobank/installment", monobank)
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
//!             .handle(&headers, &body, |state| async move {
//!                 if state.state == OrderState::Fail {
//!                     tracing::info!(order = %state.order_id, "monobank: order failed");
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
//! [`WebhookError::status`] on `Err`. The pieces are public too:
//! [`Client::receive_callback`] checks and reads a callback without a deduper,
//! [`parse_callback`] reads the body; the deduper and the errors are re-exported here.
//!
//! A signed body the receiver cannot read (answered 400), or reads with an enum value
//! the SDK does not know, is logged once at `warn` with a link to a prefilled issue
//! ([`monobank_core::report`]). The receiver never sends that report by itself, not even
//! with the `autoreport` feature: the store's secret comes from the application, so the
//! callback may not be the bank's.

use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use monobank_core::Result;
use monobank_core::webhook::{Deliveries, NoticeHook, Origin, check_lease, within_limit};
use tracing::Level;

use crate::client::Client;
use crate::order::OrderStateInfo;

pub use crate::callback::parse_callback;
pub use http::HeaderMap;
pub use monobank_core::SignatureError;
pub use monobank_core::webhook::{
    Claim, ClaimToken, DEFAULT_LEASE, DEFAULT_MAX_BODY_BYTES, DedupKey, Deduper, Delivery,
    InvalidBody, MAX_LEASE, MIN_LEASE, MemoryDeduper, Pending, WebhookError, WebhookNotice,
};

/// What [`ReceiverBuilder::on_rejected`] keeps.
type RejectionHook = Arc<dyn Fn(&WebhookError) + Send + Sync + 'static>;

/// Receives Покупка частинами callbacks: checks the size and the store's signature,
/// reads the order state, filters the bank's redeliveries, and says what to answer.
///
/// The bank posts the state of an order to the `result_callback` given with
/// [`CreateOrderRequest::result_callback`](crate::order::CreateOrderRequest::result_callback),
/// signed with `signature` ([documentation](https://monobank.ua/api-docs/chast)). Give
/// the receiver the request's headers and its body **as it came** (the bytes, not
/// re-encoded JSON):
///
/// - **Recommended:** [`handle`](Self::handle), one call that runs your closure on a
///   new state of an order; if the closure succeeds, the state is confirmed, and if it
///   fails, the state is released and the answer is 500, so a redelivery is
///   processed. With the `axum` feature, `into_router` gives a ready axum router built
///   on it.
/// - [`receive`](Self::receive) returns a [`Pending`] state for you to process; then
///   [`confirm`](Pending::confirm) it when that succeeded, or
///   [`release`](Pending::release) it before answering with an error when it failed.
///
/// **One run at a time.** A repeat of a state that comes while the first delivery is
/// handled waits for it, as long as its own request lives, and gets its result: 200 if
/// the handler succeeded, a run of its own if it failed.
/// A direct [`handle`](Self::handle) or [`receive`](Self::receive) does not see its request
/// end, so it waits 3 s at most from its start, then returns
/// [`WebhookError::InProgress`] (503); another state of the same object, too. Two states of one order are handled one after the other, so a handler
/// that reads and writes the order does not run twice at once for it; this orders
/// nothing, the bank may send them in any order.
/// A state that was handled but that the deduper could not record is
/// remembered, the last 1024 of them, and not handled again.
///
/// All that holds inside one process, and for a [`Pending`] from `receive` only until its
/// lease ends. Between processes, and across a restart, there is
/// the deduper alone: a new state is claimed there for a lease
/// ([`dedup_lease`](ReceiverBuilder::dedup_lease), 30 s), and a delivery of it to
/// another process while the lease holds is answered 503
/// ([`WebhookError::InProgress`]).
/// The bank does not document retries for installment callbacks.
/// If processing stops before confirmation, the lease expires and the receiver
/// can process a later attempt.
///
/// **Run `handle` and `receive` in a task of their own** (`tokio::spawn`, then await
/// the handle), as `into_router` does. When the bank stops waiting for the answer, most
/// frameworks drop the request's future, which stops your processing halfway; the state
/// is then processed again on a later attempt, after the lease. A spawned task runs to
/// the end whatever happens to the request.
///
/// Answer the bank with 200 when they succeed (a duplicate too), and with
/// [`WebhookError::status`] when they fail. The docs name only `POST`, so
/// `into_router` answers other methods, `GET` and `HEAD` too, with 405 and
/// `Allow: POST`.
///
/// **A callback is a hint, not proof.** Its signature covers only the body, so a
/// captured callback can be posted again, also after the deduper forgot it. Before you
/// hand over goods, ask the bank ([`Client::order_state`], or
/// [`Client::confirm_order`]), or check your own records.
///
/// | Step | Fails with | Status |
/// |---|---|---|
/// | (`into_router`, `into_actix_resource` or [`Receiver::refuse_incomplete_body`], while the body is read) The body arrived whole | [`WebhookError::IncompleteBody`] | 408 |
/// | The body is at most [`max_body_bytes`](ReceiverBuilder::max_body_bytes) | [`WebhookError::TooLarge`] | 413 |
/// | `signature` is there, is base64 of 32 bytes, and is the body's HMAC under the store's secret | [`WebhookError::Signature`] | 401 |
/// | The client's secret is not empty (an empty one would let anyone sign) | [`WebhookError::Handler`] | 500 |
/// | The body is an order state | [`WebhookError::InvalidBody`] | 400 |
/// | No other process is handling the state, and the request did not end, nor a direct call's 3 s, while it waited for this one ([`Deduper`]) | [`WebhookError::InProgress`] | 503 |
/// | The deduper's store answers | [`WebhookError::Deduper`] | 503 |
/// | Your handler (in `handle`) | [`WebhookError::Handler`] | 500 |
///
/// Every failure of `handle`, `receive` and `into_router` is logged as a `tracing`
/// event with its variant and status only (no body, no order id, no error text):
/// `debug` for what anyone on the internet can cause (401, 408, 413, and a state in
/// progress), `warn` for the rest (400, an empty secret, a failed deduper, a failed
/// handler). To count or alert on them, give
/// [`on_rejected`](ReceiverBuilder::on_rejected).
///
/// There is no bank key to fetch: the signature is checked with the store's own secret,
/// so the receiver does no I/O and a forged request costs it one HMAC.
///
/// Redeliveries are recognised by the state of the order (see
/// [`DedupKey for OrderStateInfo`](OrderStateInfo#impl-DedupKey-for-OrderStateInfo): the
/// order id, the state and the sub-state), with a [`MemoryDeduper`] of 100 000
/// states unless you give another [`Deduper`]. It forgets everything when the process
/// restarts; then a redelivery is processed twice, and a callback someone captured can
/// be replayed (callbacks carry no one-time token). In production use a persistent
/// deduper shared by all instances, and make the handler safe to repeat.
///
/// Cheap to clone (an [`Arc`] inside); clones share the deduper. `Send + Sync +
/// 'static`, needs no framework: make one when the app starts and put it into your
/// framework's state. See the [module docs](self) for axum and Laravel for Rust.
///
/// ```no_run
/// use monobank_installment::webhook::Receiver;
/// use monobank_installment::{Client, OrderState};
///
/// # async fn run(headers: monobank_installment::webhook::HeaderMap, body: Vec<u8>) {
/// let client = Client::new("store id", "store secret");
/// let receiver = Receiver::new(client);
///
/// // In the POST handler of your framework:
/// let result = receiver
///     .handle(&headers, &body, |state| async move {
///         if state.state == OrderState::Fail {
///             println!("{} failed", state.order_id);
///         }
///         Ok::<_, std::io::Error>(())
///     })
///     .await;
/// let status = match result {
///     Ok(()) => 200,
///     Err(error) => error.status().as_u16(),
/// };
/// # let _ = status;
/// # }
/// ```
#[derive(Clone)]
#[doc(alias = "result_callback")]
#[doc(alias = "signature")]
pub struct Receiver {
    inner: Arc<Inner>,
}

struct Inner {
    client: Client,
    deliveries: Deliveries,
    /// Zero for none.
    handler_timeout: Duration,
    max_body: usize,
    body_timeout: Duration,
    on_rejected: Option<RejectionHook>,
}

impl fmt::Debug for Receiver {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // The client's secret is a `Secret` and prints as `***`.
        f.debug_struct("Receiver")
            .field("client", &self.inner.client)
            .field("dedup_lease", &self.inner.deliveries.lease())
            .field("handler_timeout", &self.inner.handler_timeout)
            .field("max_body_bytes", &self.inner.max_body)
            .field("body_timeout", &self.inner.body_timeout)
            .field("on_rejected", &self.inner.on_rejected.is_some())
            .finish_non_exhaustive()
    }
}

impl Receiver {
    /// A receiver with the defaults: callbacks checked with `client`'s store secret, a
    /// [`MemoryDeduper`] with a 30 s lease, a body limit of 1 MiB. Does no I/O.
    #[must_use]
    pub fn new(client: Client) -> Self {
        Self::from_builder(Self::builder(client))
    }

    /// A builder to change the defaults: the deduper and its lease, the body limit, a
    /// hook for rejected callbacks.
    ///
    /// ```
    /// use std::sync::Arc;
    ///
    /// use monobank_installment::Client;
    /// use monobank_installment::webhook::{MemoryDeduper, Receiver};
    ///
    /// # fn run() -> monobank_installment::Result<()> {
    /// let receiver = Receiver::builder(Client::new("store id", "store secret"))
    ///     .deduper(Arc::new(MemoryDeduper::with_capacity(50_000)))
    ///     .max_body_bytes(256 * 1024)
    ///     .build()?;
    /// # let _ = receiver;
    /// # Ok(())
    /// # }
    /// ```
    pub fn builder(client: Client) -> ReceiverBuilder {
        ReceiverBuilder {
            client,
            dedup: None,
            lease: DEFAULT_LEASE,
            handler_timeout: Duration::ZERO,
            max_body: DEFAULT_MAX_BODY_BYTES,
            body_timeout: monobank_core::webhook::DEFAULT_BODY_TIMEOUT,
            on_rejected: None,
            on_notice: None,
        }
    }

    fn from_builder(builder: ReceiverBuilder) -> Self {
        let dedup = builder
            .dedup
            .unwrap_or_else(|| Arc::new(MemoryDeduper::new()));
        Self {
            inner: Arc::new(Inner {
                client: builder.client,
                deliveries: Deliveries::new(dedup, builder.lease, "installment", builder.on_notice),
                handler_timeout: builder.handler_timeout,
                max_body: builder.max_body,
                body_timeout: builder.body_timeout,
                on_rejected: builder.on_rejected,
            }),
        }
    }

    /// Checks a callback and runs `handler` on its state, once per state: the
    /// recommended way to receive.
    ///
    /// `headers` and `body` are those of the bank's POST, the body as it came. Returns
    /// `Ok` for a new state your handler processed (the state is then confirmed) and
    /// for a redelivery of one already processed (the handler does not run): answer
    /// both with 200. If the handler fails, the state is released and the result is
    /// [`WebhookError::Handler`] (500), so a redelivery runs the handler
    /// again. A delivery that comes
    /// while another one of the state is being handled waits for its result; it gets
    /// [`WebhookError::InProgress`] (503) if another process handles it. The handler runs inside the
    /// request: answer quickly, put long work on a queue, and keep it well inside the
    /// [lease](ReceiverBuilder::dedup_lease).
    ///
    /// **If the returned future is dropped after the state was claimed** (the bank
    /// stopped waiting and the framework cancelled the request), the handler stops
    /// halfway; the claim holds until its lease runs out, and the bank's next attempt
    /// after that runs the handler again. Run the call in a task of its own, as below
    /// and as `into_router` does, so it finishes. A panic in the handler is not caught
    /// either; `into_router` releases the state then.
    ///
    /// # Panics
    ///
    /// Outside a tokio runtime with time enabled.
    ///
    /// # Errors
    ///
    /// [`WebhookError`]; its [`status`](WebhookError::status) is the answer. See the
    /// table on [`Receiver`].
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use monobank_installment::OrderStateInfo;
    /// use monobank_installment::webhook::{HeaderMap, Receiver, WebhookError};
    ///
    /// # async fn queue(_: &OrderStateInfo) -> Result<(), std::io::Error> { Ok(()) }
    /// async fn on_post(
    ///     receiver: Receiver,
    ///     headers: HeaderMap,
    ///     body: Vec<u8>,
    /// ) -> Result<(), WebhookError> {
    ///     // A task of its own: it runs to the end even if this request is cancelled.
    ///     // A panic in it leaves the state claimed until the lease runs out; see
    ///     // `into_router` for releasing it at once.
    ///     tokio::spawn(async move {
    ///         receiver
    ///             .handle(&headers, &body, |state| async move { queue(&state).await })
    ///             .await
    ///     })
    ///     .await
    ///     .map_err(WebhookError::handler)?
    /// }
    /// ```
    pub async fn handle<F, Fut, E>(
        &self,
        headers: &HeaderMap,
        body: &[u8],
        handler: F,
    ) -> std::result::Result<(), WebhookError>
    where
        F: FnOnce(OrderStateInfo) -> Fut,
        Fut: Future<Output = std::result::Result<(), E>>,
        E: Into<Box<dyn std::error::Error + Send + Sync + 'static>>,
    {
        let limit = self.inner.handler_timeout;
        let handler = |state| within_limit(limit, handler, state);
        self.run(headers, body, self.inner.deliveries.direct(), handler)
            .await
    }

    /// [`handle`](Self::handle) for a delivery from `origin`, with a handler that keeps
    /// the time limit itself.
    async fn run<F, Fut, E>(
        &self,
        headers: &HeaderMap,
        body: &[u8],
        origin: Origin,
        handler: F,
    ) -> std::result::Result<(), WebhookError>
    where
        F: FnOnce(OrderStateInfo) -> Fut,
        Fut: Future<Output = std::result::Result<(), E>>,
        E: Into<Box<dyn std::error::Error + Send + Sync + 'static>>,
    {
        let result: std::result::Result<(), WebhookError> = async {
            let (state, seen) = self.verified_state(headers, body)?;
            let origin = origin.with_sighting(seen);
            self.inner.deliveries.handle(state, origin, handler).await
        }
        .await;
        result.inspect_err(|error| self.rejected(error))
    }

    /// Checks a callback and returns its state, for full control over what follows.
    /// Prefer [`handle`](Self::handle), which does the rest in one call.
    ///
    /// - [`Delivery::New`] holds a verified state as a [`Pending`]: the deduper has
    ///   claimed it for the [lease](ReceiverBuilder::dedup_lease). When your processing
    ///   succeeded, call [`pending.confirm()`](Pending::confirm), so later deliveries
    ///   are duplicates; when it failed, call [`pending.release()`](Pending::release)
    ///   before answering with an error, so a redelivery is processed. A value the SDK
    ///   does not know is reported by `confirm` ([`monobank_core::report`]).
    /// - [`Delivery::Duplicate`]: a redelivery of a state already processed.
    ///
    /// Answer both with 200. A `Pending` dropped without confirm or release is safe:
    /// the claim holds until the lease runs out, deliveries until then are answered
    /// 503, and the one after is processed again. Run `receive` and the processing in a
    /// task of their own (`tokio::spawn`), so a request the framework drops does not
    /// stop them halfway.
    ///
    /// # Errors
    ///
    /// [`WebhookError`]; its [`status`](WebhookError::status) is the answer. See the
    /// table on [`Receiver`]. [`WebhookError::InProgress`] when another process, or
    /// a `Pending` dropped before its lease ended, holds the claim.
    ///
    /// While a [`Pending`] lives, other deliveries of the state, and other states of the
    /// order,
    /// wait for it, a direct call 3 s at most, and are then answered 503:
    /// put slow work on a queue and confirm the event at once. It holds them until it is confirmed,
    /// released or dropped, and no longer than the
    /// [lease](ReceiverBuilder::dedup_lease), so one that got lost does not block them for
    /// ever. After the lease the state can be processed a second time, in this process too, so
    /// confirm it before, or begin [`Pending::handle`] before: that one holds them for as long
    /// as its handler runs.
    ///
    /// # Panics
    ///
    /// Outside a tokio runtime with time enabled.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use monobank_installment::OrderStateInfo;
    /// use monobank_installment::webhook::{Delivery, HeaderMap, Receiver, WebhookError};
    ///
    /// # async fn save(_: &OrderStateInfo) -> Result<(), std::io::Error> { Ok(()) }
    /// async fn on_post(
    ///     receiver: &Receiver,
    ///     headers: &HeaderMap,
    ///     body: &[u8],
    /// ) -> Result<(), WebhookError> {
    ///     let pending = match receiver.receive(headers, body).await? {
    ///         Delivery::New(pending) => pending,
    ///         Delivery::Duplicate => return Ok(()), // already processed
    ///     };
    ///     if let Err(error) = save(pending.event()).await {
    ///         pending.release().await?;
    ///         return Err(WebhookError::handler(error));
    ///     }
    ///     // Saved: answer 200. A deduper that cannot record it now is logged, and
    ///     // there is nothing else to do (see `Pending::confirm`).
    ///     pending.confirm().await;
    ///     Ok(())
    /// }
    /// ```
    pub async fn receive(
        &self,
        headers: &HeaderMap,
        body: &[u8],
    ) -> std::result::Result<Delivery<Pending<OrderStateInfo>>, WebhookError> {
        let origin = self.inner.deliveries.direct();
        let result: std::result::Result<_, WebhookError> = async {
            let (state, seen) = self.verified_state(headers, body)?;
            let origin = origin.with_sighting(seen);
            self.inner.deliveries.receive(state, origin).await
        }
        .await;
        result.inspect_err(|error| self.rejected(error))
    }

    /// Waits until no delivery is being handled, for `timeout` at most, and returns how
    /// many did not finish: those that still run, and those that were cut since the
    /// receiver was built. 0 when every one came to its end.
    ///
    /// The ready routes run each delivery in a task of its own, which goes on when the
    /// bank hung up. Keep a clone of the receiver and call this before the runtime ends:
    ///
    /// - axum: once the server has stopped (`with_graceful_shutdown` returned). It does
    ///   not wait for a handler whose sender is gone.
    /// - actix-web: before the server stops: `handle.pause()`, this, `handle.stop(true)`.
    ///   A worker without connections ends at once, and the handlers of senders whose
    ///   connection was reset are cut with it.
    ///
    /// A handler that was cut leaves its claim until the lease runs out. Only the ready
    /// routes can tell that: a direct [`handle`](Self::handle) whose future was dropped is
    /// not counted. A [`Pending`] from [`receive`](Self::receive) counts until it is
    /// confirmed, released or dropped.
    ///
    /// It stops nothing: deliveries that come meanwhile are handled, and waited for.
    ///
    /// ```no_run
    /// # use std::time::Duration;
    /// # use monobank_installment::webhook::Receiver;
    /// # async fn stop(receiver: Receiver) {
    /// let left = receiver.wait_for_handlers(Duration::from_secs(20)).await;
    /// if left > 0 {
    ///     tracing::warn!(left, "stopping with webhook handlers that did not finish");
    /// }
    /// # }
    /// ```
    pub async fn wait_for_handlers(&self, timeout: Duration) -> usize {
        self.inner.deliveries.wait(timeout).await
    }

    /// Reports a body over [`max_body_bytes`](ReceiverBuilder::max_body_bytes) that your
    /// server refused while reading it, before `handle` or `receive` could see it, and
    /// returns what to answer with: [`WebhookError::TooLarge`] with this receiver's
    /// limit, 413.
    ///
    /// For a host that reads the body itself (the Laravel routes, a framework of your
    /// own): the refusal is logged and goes to
    /// [`on_rejected`](ReceiverBuilder::on_rejected), as the failures of `handle` do (a
    /// panicking hook changes nothing). Call it only when your server stopped reading at
    /// the limit: `handle` refuses a longer body itself. `into_router` (feature `axum`)
    /// and `into_actix_resource` (feature `actix-web`) call this themselves.
    ///
    /// ```
    /// use monobank_installment::Client;
    /// use monobank_installment::webhook::Receiver;
    ///
    /// let receiver = Receiver::new(Client::new("store id", "store secret"));
    /// // Your server stopped reading the body at the receiver's limit:
    /// let refusal = receiver.refuse_too_large();
    /// assert_eq!(refusal.status(), 413);
    /// # Ok::<_, monobank_installment::Error>(())
    /// ```
    #[must_use = "the error is the answer to send"]
    pub fn refuse_too_large(&self) -> WebhookError {
        let error = WebhookError::TooLarge {
            limit: self.inner.max_body,
        };
        self.rejected(&error);
        error
    }

    /// Reports a body that did not arrive whole (the connection broke or stalled while
    /// your server read it) and returns what to answer with:
    /// [`WebhookError::IncompleteBody`], 408. The same status as the other receivers;
    /// the docs do not say which answers the bank delivers again after.
    ///
    /// For a host that reads the body itself, as
    /// [`refuse_too_large`](Self::refuse_too_large): logged and given to
    /// [`on_rejected`](ReceiverBuilder::on_rejected). `into_router` (feature `axum`) and
    /// `into_actix_resource` (feature `actix-web`) call this themselves.
    ///
    /// ```
    /// use monobank_installment::Client;
    /// use monobank_installment::webhook::Receiver;
    ///
    /// let receiver = Receiver::new(Client::new("store id", "store secret"));
    /// // The connection broke while your server read the body:
    /// let refusal = receiver.refuse_incomplete_body();
    /// assert_eq!(refusal.status(), 408);
    /// # Ok::<_, monobank_installment::Error>(())
    /// ```
    #[must_use = "the error is the answer to send"]
    pub fn refuse_incomplete_body(&self) -> WebhookError {
        let error = WebhookError::IncompleteBody;
        self.rejected(&error);
        error
    }

    /// Logs a failure by its variant and status, and gives it to the `on_rejected`
    /// hook. Never the error's text: a handler's or a deduper's error may quote data.
    fn rejected(&self, error: &WebhookError) {
        let (variant, status) = (error.log_name(), error.status().as_u16());
        if error.log_level() == Level::WARN {
            tracing::warn!(
                variant,
                status,
                "monobank: an installment callback was rejected"
            );
        } else {
            tracing::debug!(
                variant,
                status,
                "monobank: an installment callback was rejected"
            );
        }
        if !error.notify(self.inner.on_rejected.as_deref()) {
            tracing::warn!(
                variant,
                status,
                "monobank: the on_rejected hook panicked; the answer is unchanged"
            );
        }
    }

    /// The check that needs no body, for the ready routes and the Laravel ones: whether
    /// `signature` is there and can be a signature. Then the body is read and given to
    /// [`handle`](Self::handle), which checks it. An error is the answer; it is logged and
    /// given to `on_rejected` here.
    ///
    /// # Errors
    /// [`WebhookError::Signature`].
    #[doc(hidden)]
    pub fn __check_head(&self, headers: &HeaderMap) -> std::result::Result<(), WebhookError> {
        crate::callback::signature_of(headers)
            .map(drop)
            .map_err(WebhookError::from)
            .inspect_err(|error| self.rejected(error))
    }

    /// Size, signature and parsing: everything but the deduper. And what is to be reported
    /// of the state once the bank is answered.
    fn verified_state(
        &self,
        headers: &HeaderMap,
        body: &[u8],
    ) -> std::result::Result<(OrderStateInfo, Option<monobank_core::report::Sighting>), WebhookError>
    {
        self.inner
            .client
            .receive_callback_within(headers, body, self.inner.max_body)
    }
}

/// Changes the defaults of a [`Receiver`]; made by [`Receiver::builder`].
#[must_use]
pub struct ReceiverBuilder {
    client: Client,
    dedup: Option<Arc<dyn Deduper>>,
    lease: Duration,
    handler_timeout: Duration,
    max_body: usize,
    body_timeout: Duration,
    on_rejected: Option<RejectionHook>,
    on_notice: Option<NoticeHook>,
}

impl fmt::Debug for ReceiverBuilder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // The client's secret is a `Secret` and prints as `***`.
        f.debug_struct("ReceiverBuilder")
            .field("client", &self.client)
            .field("dedup_lease", &self.lease)
            .field("handler_timeout", &self.handler_timeout)
            .field("max_body_bytes", &self.max_body)
            .field("body_timeout", &self.body_timeout)
            .field("on_rejected", &self.on_rejected.is_some())
            .finish_non_exhaustive()
    }
}

impl ReceiverBuilder {
    /// Where redeliveries are remembered. Default: a [`MemoryDeduper`] of
    /// 100 000 states, lost when the process restarts.
    ///
    /// How long a state is remembered is the deduper's choice: it must outlast the
    /// bank's attempts, whose timing the docs do not give, so keep keys for a day or
    /// more. In production, and with several instances of the service, give one over a
    /// store they share. To keep a handle to it, pass an [`Arc`] (it implements
    /// [`Deduper`] too).
    pub fn deduper(mut self, deduper: impl Deduper + 'static) -> Self {
        self.dedup = Some(Arc::new(deduper));
        self
    }

    /// How long a new state is claimed while it is processed: from 1 to 59 s
    /// ([`MIN_LEASE`] to [`MAX_LEASE`]), checked by [`build`](Self::build). Default:
    /// [`DEFAULT_LEASE`] (30 s).
    ///
    /// While the lease holds, a delivery of the state to another process is answered 503
    /// ([`WebhookError::InProgress`]). When processing ends, the state is confirmed or
    /// released; if it never ends (a crash, a dropped request), the lease runs out and
    /// the next delivery is processed. Keep it longer than your handler
    /// takes: one that outlives it (logged as a `warn`) still runs once in this process,
    /// but another process may run the state too. Under
    /// 1 s, a store's expiry (Redis `PX`) cannot hold it.
    #[doc(alias = "lease")]
    pub fn dedup_lease(mut self, lease: Duration) -> Self {
        self.lease = lease;
        self
    }

    /// How long the handler may run. Default: [`Duration::ZERO`], no limit.
    ///
    /// Past the limit the handler's future is dropped where it waits, the state is
    /// released and the answer is 500, so a redelivery runs it again. Set it only if
    /// the handler can stop at any `await` without leaving work half done; what it
    /// spawned goes on. Without a limit, one that never ends holds the state (and
    /// [`wait_for_handlers`](Receiver::wait_for_handlers)) for as long as the process
    /// lives. [`receive`](Receiver::receive) has no handler, so no limit either.
    pub fn handler_timeout(mut self, timeout: Duration) -> Self {
        self.handler_timeout = timeout;
        self
    }

    /// The largest body accepted, in bytes. Default: [`DEFAULT_MAX_BODY_BYTES`]
    /// (1 MiB); a callback is a hundred bytes.
    ///
    /// Set the same limit in your framework, so a larger body is refused while it is
    /// read rather than after; `Receiver::into_router` (feature `axum`) and
    /// `Receiver::into_actix_resource` (feature `actix-web`) do.
    ///
    /// A body over the limit is logged at `debug` only (anyone can send one), so a
    /// limit set too small shows up only through [`on_rejected`](Self::on_rejected) or
    /// `debug` logs.
    pub fn max_body_bytes(mut self, max: usize) -> Self {
        self.max_body = max;
        self
    }

    /// Time to read the whole body in the ready axum and actix-web routes.
    /// The default is 10 seconds from the first read. [`Duration::ZERO`] disables
    /// this limit. Expiry is logged and reported to [`on_rejected`](Self::on_rejected)
    /// as an incomplete body (408). The limit excludes processing and does not
    /// apply when your server reads the body itself.
    pub fn body_timeout(mut self, timeout: Duration) -> Self {
        self.body_timeout = timeout;
        self
    }

    /// Calls `hook` with every failure of [`handle`](Receiver::handle),
    /// [`receive`](Receiver::receive), `into_router` (feature `axum`) and
    /// `into_actix_resource` (feature `actix-web`; including an oversized body (413)
    /// or an incomplete body (408)), before it is answered: to
    /// count them in your metrics or to alert on them. Unset by default; the failures
    /// are logged either way (see [`Receiver`]).
    ///
    /// [`WebhookError::status`] gives the answer, and matching the variant tells what
    /// went wrong: a stream of [`WebhookError::Signature`] is someone else posting to
    /// the URL. Its `Display` is safe to log as long as your handler's and your
    /// deduper's errors are; the body is never in it.
    ///
    /// The hook runs inside the request, on the task that handles it, once per
    /// failure: keep it quick and do not block in it. A panic in it is caught and
    /// logged as a `warn` (without its message), and the answer stays what it was.
    ///
    /// ```
    /// use std::sync::Arc;
    /// use std::sync::atomic::{AtomicU64, Ordering};
    ///
    /// use monobank_installment::Client;
    /// use monobank_installment::webhook::{Receiver, WebhookError};
    ///
    /// # fn run() -> monobank_installment::Result<()> {
    /// let forged = Arc::new(AtomicU64::new(0));
    /// let counter = Arc::clone(&forged);
    /// let receiver = Receiver::builder(Client::new("store id", "store secret"))
    ///     .on_rejected(move |error: &WebhookError| {
    ///         if matches!(error, WebhookError::Signature(_)) {
    ///             counter.fetch_add(1, Ordering::Relaxed);
    ///         }
    ///     })
    ///     .build()?;
    /// # let _ = receiver;
    /// # Ok(())
    /// # }
    /// ```
    pub fn on_rejected(mut self, hook: impl Fn(&WebhookError) + Send + Sync + 'static) -> Self {
        self.on_rejected = Some(Arc::new(hook));
        self
    }

    /// Calls `hook` with what the receiver did not refuse a delivery for and that still
    /// asks for a look: a handled event the deduper could not record
    /// ([`WebhookNotice::NotRecorded`]), a claim it could not free
    /// ([`WebhookNotice::NotReleased`]). Unset by default; they are logged either way.
    ///
    /// It runs inside the delivery, as [`on_rejected`](Self::on_rejected): keep it quick
    /// and do not block in it. A panic in it is caught and logged.
    pub fn on_notice(mut self, hook: impl Fn(&WebhookNotice) + Send + Sync + 'static) -> Self {
        self.on_notice = Some(Arc::new(hook));
        self
    }

    /// Makes the receiver. Does no I/O.
    ///
    /// # Errors
    ///
    /// [`Error::InvalidRequest`](monobank_core::Error::InvalidRequest) if
    /// [`dedup_lease`](Self::dedup_lease) is outside 1 to 59 s, with a message that
    /// names the range and why.
    pub fn build(self) -> Result<Receiver> {
        check_lease(self.lease)?;
        Ok(Receiver::from_builder(self))
    }
}

#[cfg(feature = "actix-web")]
mod with_actix;

/// What the axum router and the actix-web resource share.
#[cfg(any(feature = "axum", feature = "actix-web"))]
impl Receiver {
    /// Runs [`handle`](Self::handle) on a delivery whose body was read, detached from
    /// the request (see `run_detached`). `handle` reports its own failures; a panic
    /// outside the handler is reported here, and its claim runs out with the lease.
    async fn deliver<B, F, Fut, E>(
        self,
        headers: HeaderMap,
        body: B,
        handler: F,
    ) -> std::result::Result<(), WebhookError>
    where
        B: AsRef<[u8]> + Send + 'static,
        F: FnOnce(OrderStateInfo) -> Fut + Send + 'static,
        Fut: Future<Output = std::result::Result<(), E>> + Send + 'static,
        E: Into<Box<dyn std::error::Error + Send + Sync + 'static>> + Send + 'static,
    {
        let reporter = self.clone();
        let limit = self.inner.handler_timeout;
        let handler = move |state| within_limit(limit, handler, state);
        let run = move |handler, origin| async move {
            self.run(&headers, body.as_ref(), origin, handler).await
        };
        let outcome =
            monobank_core::webhook::run_detached(&reporter.inner.deliveries, handler, run).await;
        outcome.unwrap_or_else(|error| {
            reporter.rejected(&error);
            Err(error)
        })
    }
}

#[cfg(feature = "axum")]
mod with_axum {
    use axum::Router;
    use axum::extract::DefaultBodyLimit;
    use axum::response::IntoResponse as _;
    use axum::routing::post as post_only;
    use http::{HeaderMap, StatusCode};
    use monobank_core::webhook::__body::{BodyError, read_axum};

    use super::Receiver;
    use crate::order::OrderStateInfo;

    impl Receiver {
        /// A ready [`axum::Router`] for the callback URL: POST runs
        /// [`handle`](Self::handle) with `handler`.
        ///
        /// The route is `/`: mount it where `result_callback` points with
        /// [`Router::nest`]. A request whose `signature` is missing or cannot be a
        /// signature is answered 401 without waiting for its body. Bodies over
        /// [`max_body_bytes`](super::ReceiverBuilder::max_body_bytes) are refused with
        /// 413 while they are read. A handler error answers 500 and the state is
        /// released, allowing a later retry; other failures answer
        /// [`WebhookError::status`](crate::webhook::WebhookError::status) with a short
        /// fixed text (503 for a delivery of
        /// a state another process is handling). Other methods, `GET` and `HEAD` too, get 405
        /// with `Allow: POST`.
        /// `nest("/webhooks/monobank/installment", ..)` answers that path but not the
        /// path with a trailing slash, so give `result_callback` without one.
        ///
        /// [`body_timeout`](super::ReceiverBuilder::body_timeout) gives the whole body
        /// 10 seconds by default. A timeout is reported as an incomplete body (408).
        /// The handler runs outside this limit.
        /// The route sees a request only after its headers, so limit the time to read them
        /// in the server in front of it.
        ///
        /// Before the process ends, wait for the handlers with
        /// [`wait_for_handlers`](Self::wait_for_handlers) on a clone of the receiver.
        ///
        /// Each POST runs in a task of its own (`tokio::spawn`), so the handler
        /// finishes even when the bank stops waiting and axum drops the request, and is
        /// not stopped halfway. If the handler panics, the answer is 500 and the state
        /// is released, so a redelivery can run it again.
        ///
        /// Every failure (a body over the limit included) is logged with its variant
        /// and status, and given to
        /// [`on_rejected`](super::ReceiverBuilder::on_rejected) if set. A body cut off mid-request
        /// gets the same reporting and a 408 (`IncompleteBody`).
        ///
        /// Needs the `axum` feature.
        ///
        /// ```no_run
        /// use monobank_installment::webhook::Receiver;
        /// use monobank_installment::{Client, OrderStateInfo};
        ///
        /// # fn run() -> Result<(), Box<dyn std::error::Error>> {
        /// let client = Client::new(
        ///     std::env::var("MONOBANK_INSTALLMENT_STORE_ID")?,
        ///     std::env::var("MONOBANK_INSTALLMENT_SECRET")?,
        /// );
        /// let webhook = Receiver::new(client).into_router(|state: OrderStateInfo| async move {
        ///     println!("{} is {}", state.order_id, state.state);
        ///     Ok::<_, std::convert::Infallible>(())
        /// });
        /// let app = axum::Router::new().nest("/webhooks/monobank/installment", webhook);
        /// # let _ = app;
        /// # Ok(())
        /// # }
        /// ```
        pub fn into_router<F, Fut, E>(self, handler: F) -> Router
        where
            F: Fn(OrderStateInfo) -> Fut + Clone + Send + Sync + 'static,
            Fut: Future<Output = Result<(), E>> + Send + 'static,
            E: Into<Box<dyn std::error::Error + Send + Sync + 'static>> + Send + 'static,
        {
            let limit = self.inner.max_body;
            let post = move |headers: HeaderMap, request: axum::extract::Request| {
                let receiver = self.clone();
                let handler = handler.clone();
                async move {
                    if let Err(error) = receiver.__check_head(&headers) {
                        return error.into_response();
                    }
                    let body = match read_axum(request, limit, receiver.inner.body_timeout).await {
                        Ok(body) => body,
                        // `DefaultBodyLimit` refuses it before `handle` sees it; it is
                        // reported here, so the hook sees every failure.
                        Err(BodyError::TooLarge) => {
                            return receiver.refuse_too_large().into_response();
                        }
                        // axum's own answer would be 400.
                        Err(BodyError::Incomplete) => {
                            return receiver.refuse_incomplete_body().into_response();
                        }
                    };
                    match receiver.deliver(headers, body, handler).await {
                        Ok(()) => StatusCode::OK.into_response(),
                        Err(error) => error.into_response(),
                    }
                }
            };
            Router::new()
                .route("/", post_only(post))
                .layer(DefaultBodyLimit::max(limit))
        }
    }
}
