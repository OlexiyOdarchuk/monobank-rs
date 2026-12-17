//! Webhook routes: the bank's deliveries checked, deduplicated and dispatched as events.
//!
//! Mount each API's routes with its function, in `src/app.rs`, with the group-less route
//! file, not in `web` or `api`:
//!
#![cfg_attr(feature = "acquiring", doc = "```no_run")]
#![cfg_attr(not(feature = "acquiring"), doc = "```ignore")]
//! use laravel::Application;
//!
//! fn main() -> std::process::ExitCode {
//!     Application::configure()
//!         .with_providers(|providers| {
//!             providers.add(monobank_laravel::MonobankServiceProvider);
//!         })
//!         .with_routing(|routing, _| {
//!             routing.routes(monobank_laravel::webhook::acquiring_routes);
//!         })
//!         .run()
//! }
//! ```
//!
//! `web` would answer the bank 403: its CSRF check refuses a cross-site POST without a
//! token. `api` would run the app's own API middleware (an auth check answers the bank
//! 401). A group-less route has no session, no CSRF check and none of that.
//!
//! | Feature | Function | Route | Event |
//! |---|---|---|---|
//! | `personal` | `personal_routes` | `GET` and `POST` [`PERSONAL_PATH`] | [`PersonalWebhook`](crate::PersonalWebhook) |
//! | `acquiring` | `acquiring_routes` | `POST` [`ACQUIRING_PATH`] | [`AcquiringWebhook`](crate::AcquiringWebhook) |
//! | `installment` | `installment_routes` | `POST` [`INSTALLMENT_PATH`] | [`InstallmentCallback`](crate::InstallmentCallback) |
//!
//! [`routes`] (re-exported as `monobank_laravel::webhooks`) mounts the routes of every
//! API feature that is on. A handler can also be mounted at a path of your own, with
//! the same body limit: `route.post("/pay/mono", webhook::acquiring)
//! .middleware(webhook::body_limit())`.
//!
//! The routes limit the body to 1 MiB ([`body_limit`]), so Laravel stops reading and
//! parsing it there, before the signature is checked, whatever the app's global limit.
//! Each handler takes the body as sent, gives it with the headers to the API's receiver
//! (signature, size, parsing, deduplication) and, for a new event, dispatches the event
//! to the app's listeners. The work runs in a task of its own
//! ([`laravel::task::spawn`], which keeps the app's context), so a bank that hangs up
//! after its 5 s does not stop it halfway. The answer:
//!
//! | Status | When |
//! |---|---|
//! | 200 | a new event the listeners handled, or a repeat of one already handled |
//! | 400 | the body is not the API's event, or not JSON (Laravel parses an `application/json` body before the handler), or multipart |
//! | 401 | no signature, or not the bank's |
//! | 413 | the body is over 1 MiB |
//! | 503 | the bank's key could not be fetched, or another delivery of the event is being handled |
//! | 500 | a listener failed or panicked: the event is released, the bank's redelivery runs the listeners again |
//!
//! A 4xx answer has a fixed text (`invalid signature`, `invalid body`, `body too
//! large`): nothing from the request goes back to the sender.
//!
//! # When a listener fails
//!
//! Laravel runs an event's listeners one after another and stops at the first error.
//! The side effects of the listeners before it stay, and the bank's redelivery runs all
//! of them again, so every listener must be safe to repeat. A queued listener
//! (`#[listener(queued)]`) succeeds once its job is on the queue: the bank is answered
//! 200, and a failure of the job later is handled by the queue's retries and
//! `failed_jobs`, never by a redelivery. The job carries the event, personal data
//! included (names, IBANs in a payment's details), into the queue store and
//! `failed_jobs`; keep them as protected as the database.
//!
//! # Startup checks
//!
//! The app does not start when a route is mounted (at any path, more than one, or with
//! parameters) but its receiver cannot be built or its event has no listener: the
//! bank's deliveries would be confirmed and lost. The receivers are registered whenever
//! their feature is on; acquiring's and installment's take the client from the
//! container, so an app's own client in `with_services` serves the routes too. When
//! there is no client either, the error names the variables.
//!
//! Redeliveries are recognised by the receivers' [`MemoryDeduper`](monobank::webhook::MemoryDeduper):
//! per process and lost on restart, so after a deploy a redelivery can run the listeners
//! a second time. Make listeners safe to repeat, or replace the receivers with ones that
//! share a deduper.

#[cfg(any(feature = "personal", feature = "acquiring", feature = "installment"))]
use laravel::OrAbort;
#[cfg(any(feature = "personal", feature = "acquiring", feature = "installment"))]
use laravel::http::Request;
use laravel::http::StatusCode;
use laravel::http::middleware::LimitBody;
use laravel::routing::Router;

/// Where [`personal_routes`] mounts the personal webhook (`GET` and `POST`).
pub const PERSONAL_PATH: &str = "/webhooks/monobank/personal";
/// Where [`acquiring_routes`] mounts the acquiring webhook.
pub const ACQUIRING_PATH: &str = "/webhooks/monobank/acquiring";
/// Where [`installment_routes`] mounts the installment callback.
pub const INSTALLMENT_PATH: &str = "/webhooks/monobank/installment";

/// The body limit of the webhook routes: the receivers' own, so Laravel stops reading
/// (and parsing JSON) at 1 MiB before the signature is checked, even when the app raised
/// its global limit. Put it on a handler mounted at a path of your own:
/// `route.post("/pay/mono", webhook::acquiring).middleware(webhook::body_limit())`.
#[must_use]
pub const fn body_limit() -> LimitBody {
    LimitBody::bytes(monobank::webhook::DEFAULT_MAX_BODY_BYTES)
}

/// Mounts the webhook routes of every API feature that is on: with
/// `features = ["acquiring"]`, the acquiring route alone. Re-exported as
/// `monobank_laravel::webhooks`, for `routing.routes(monobank_laravel::webhooks)`.
pub fn routes(route: &mut Router) {
    #[cfg(feature = "personal")]
    personal_routes(route);
    #[cfg(feature = "acquiring")]
    acquiring_routes(route);
    #[cfg(feature = "installment")]
    installment_routes(route);
    let _ = route;
}

/// Mounts `GET` and `POST` [`PERSONAL_PATH`]. Set the webhook to this URL with
/// `monobank::personal::Client::set_webhook`; the bank sends the `GET` first and sets
/// the webhook only when it gets 200.
#[cfg(feature = "personal")]
pub fn personal_routes(route: &mut Router) {
    route.get(PERSONAL_PATH, personal_check);
    route.post(PERSONAL_PATH, personal).middleware(body_limit());
}

/// Mounts `POST` [`ACQUIRING_PATH`]. Give its URL as `webHookUrl` when you create an
/// invoice.
#[cfg(feature = "acquiring")]
pub fn acquiring_routes(route: &mut Router) {
    route
        .post(ACQUIRING_PATH, acquiring)
        .middleware(body_limit());
}

/// Mounts `POST` [`INSTALLMENT_PATH`]. Give its URL as `result_callback` when you
/// create an order.
#[cfg(feature = "installment")]
pub fn installment_routes(route: &mut Router) {
    route
        .post(INSTALLMENT_PATH, installment)
        .middleware(body_limit());
}

/// `GET` on the personal webhook: 200, the answer the bank needs before it accepts the
/// URL.
#[cfg(feature = "personal")]
pub async fn personal_check() -> StatusCode {
    StatusCode::OK
}

/// `POST` of the personal webhook: checks the delivery with the
/// `monobank::personal::webhook::Receiver` singleton and dispatches
/// [`PersonalWebhook`](crate::PersonalWebhook).
///
/// # Errors
///
/// The statuses in the [module docs](self).
#[cfg(feature = "personal")]
pub async fn personal(
    receiver: laravel::container::Inject<monobank::personal::webhook::Receiver>,
    request: Request,
) -> laravel::Result<StatusCode> {
    use monobank::personal::webhook::Receiver;

    // The body as sent; `None` only for a multipart body, which no bank sends.
    let body = request.content().or_abort(400)?.clone();
    let headers = request.headers().clone();
    let receiver = Receiver::clone(&receiver);
    let outcome = laravel::task::spawn(async move {
        receiver
            .handle(&headers, &body, |event| {
                dispatch(crate::PersonalWebhook::new(event))
            })
            .await
    })
    .await;
    answer(outcome)
}

/// `POST` of the acquiring webhook: checks the delivery with the
/// `monobank::acquiring::webhook::Receiver` singleton and dispatches
/// [`AcquiringWebhook`](crate::AcquiringWebhook).
///
/// # Errors
///
/// The statuses in the [module docs](self).
#[cfg(feature = "acquiring")]
pub async fn acquiring(
    receiver: laravel::container::Inject<monobank::acquiring::webhook::Receiver>,
    request: Request,
) -> laravel::Result<StatusCode> {
    use monobank::acquiring::webhook::Receiver;

    // The body as sent; `None` only for a multipart body, which no bank sends.
    let body = request.content().or_abort(400)?.clone();
    let headers = request.headers().clone();
    let receiver = Receiver::clone(&receiver);
    let outcome = laravel::task::spawn(async move {
        receiver
            .handle(&headers, &body, |invoice| {
                dispatch(crate::AcquiringWebhook::new(invoice))
            })
            .await
    })
    .await;
    answer(outcome)
}

/// `POST` of the installment callback: checks it with the
/// [`InstallmentReceiver`](crate::InstallmentReceiver) singleton and dispatches
/// [`InstallmentCallback`](crate::InstallmentCallback).
///
/// # Errors
///
/// The statuses in the [module docs](self).
#[cfg(feature = "installment")]
pub async fn installment(
    receiver: laravel::container::Inject<crate::InstallmentReceiver>,
    request: Request,
) -> laravel::Result<StatusCode> {
    // The body as sent; `None` only for a multipart body, which no bank sends.
    let body = request.content().or_abort(400)?.clone();
    let headers = request.headers().clone();
    let receiver = crate::InstallmentReceiver::clone(&receiver);
    let outcome = laravel::task::spawn(async move {
        receiver
            .handle(&headers, &body, |state| {
                dispatch(crate::InstallmentCallback::new(state))
            })
            .await
    })
    .await;
    answer(outcome)
}

/// Runs the listeners in a task of their own, so a panic in one comes back as an
/// error: the receiver then releases the event, and the bank's redelivery is
/// processed, instead of the claim blocking it until the lease runs out.
#[cfg_attr(
    not(any(feature = "personal", feature = "acquiring", feature = "installment")),
    expect(dead_code, reason = "used only by the webhook handlers")
)]
async fn dispatch<E: Send + Sync + 'static>(event: E) -> Result<(), ListenerFailed> {
    match laravel::task::spawn(laravel::event::dispatch(event)).await {
        Ok(Ok(())) => Ok(()),
        Ok(Err(error)) => Err(ListenerFailed::Error(error)),
        Err(panic) => Err(ListenerFailed::Panic(Box::new(panic))),
    }
}

/// The answer to the bank.
#[cfg_attr(
    not(any(feature = "personal", feature = "acquiring", feature = "installment")),
    expect(dead_code, reason = "used only by the webhook handlers")
)]
fn answer<P: std::error::Error + Send + Sync + 'static>(
    outcome: Result<Result<(), monobank::webhook::WebhookError>, P>,
) -> laravel::Result<StatusCode> {
    match outcome {
        Ok(Ok(())) => Ok(StatusCode::OK),
        // 4xx are expected outcomes, with a fixed text as monobank-core's axum answer
        // has: Laravel shows a client error's message to the sender, and nothing from
        // the request goes back. 5xx keep the error, which Laravel reports and does not
        // show outside debug mode.
        Ok(Err(error)) if error.status().is_client_error() => {
            Err(laravel::abort_with(error.status(), client_text(&error)))
        }
        Ok(Err(error)) => Err(laravel::Error::new(error.status(), error)),
        Err(panic) => Err(laravel::Error::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            panic,
        )),
    }
}

#[cfg_attr(
    not(any(feature = "personal", feature = "acquiring", feature = "installment")),
    expect(dead_code, reason = "used only by the webhook handlers")
)]
fn client_text(error: &monobank::webhook::WebhookError) -> &'static str {
    use monobank::webhook::WebhookError;
    match error {
        WebhookError::Signature(_) => "invalid signature",
        WebhookError::InvalidBody(_) => "invalid body",
        WebhookError::TooLarge { .. } => "body too large",
        _ => "invalid request",
    }
}

/// A listener's failure, as the receivers take it: `laravel::Error` is not a
/// `std::error::Error`.
#[derive(Debug)]
enum ListenerFailed {
    Error(laravel::Error),
    Panic(Box<dyn std::error::Error + Send + Sync>),
}

impl std::fmt::Display for ListenerFailed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Error(error) => write!(f, "a listener of the webhook event failed: {error}"),
            Self::Panic(_) => f.write_str("a listener of the webhook event panicked"),
        }
    }
}

impl std::error::Error for ListenerFailed {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Error(_) => None,
            Self::Panic(panic) => Some(&**panic),
        }
    }
}
