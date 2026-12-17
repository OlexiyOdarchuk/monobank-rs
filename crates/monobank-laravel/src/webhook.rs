//! Webhook routes: the bank's deliveries checked, deduplicated and dispatched as events.
//!
//! Mount them in `src/app.rs` with the group-less route file, not in `web` or `api`:
//!
//! ```no_run
//! use laravel::Application;
//!
//! fn main() -> std::process::ExitCode {
//!     Application::configure()
//!         .with_providers(|providers| {
//!             providers.add(monobank_laravel::MonobankServiceProvider);
//!         })
//!         .with_routing(|routing, _| {
//!             routing.routes(monobank_laravel::webhooks);
//!         })
//!         .run()
//! }
//! ```
//!
//! `web` would answer the bank 403: its CSRF check refuses a cross-site POST without a
//! token. `api` would run the app's own API middleware (an auth check answers the bank
//! 401). A group-less route has no session, no CSRF check and none of that.
//!
//! [`routes`] (re-exported as `monobank_laravel::webhooks`) mounts the routes of every
//! API feature that is on; [`personal_routes`], [`acquiring_routes`] and
//! [`installment_routes`] mount one each. A handler can also be mounted at a path of
//! your own (`route.post("/pay/mono", monobank_laravel::webhook::acquiring)`).
//!
//! | Feature | Route | Event |
//! |---|---|---|
//! | `personal` | `GET` and `POST` [`PERSONAL_PATH`] | [`PersonalWebhook`](crate::PersonalWebhook) |
//! | `acquiring` | `POST` [`ACQUIRING_PATH`] | [`AcquiringWebhook`](crate::AcquiringWebhook) |
//! | `installment` | `POST` [`INSTALLMENT_PATH`] | [`InstallmentCallback`](crate::InstallmentCallback) |
//!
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
//! The app does not start when a route is mounted but its receiver has no
//! configuration (acquiring and installment need their client's variables; the error
//! names them) or its event has no listener (the bank's deliveries would be confirmed
//! and lost).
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
use laravel::routing::Router;

/// Where [`personal_routes`] mounts the personal webhook (`GET` and `POST`).
pub const PERSONAL_PATH: &str = "/webhooks/monobank/personal";
/// Where [`acquiring_routes`] mounts the acquiring webhook.
pub const ACQUIRING_PATH: &str = "/webhooks/monobank/acquiring";
/// Where [`installment_routes`] mounts the installment callback.
pub const INSTALLMENT_PATH: &str = "/webhooks/monobank/installment";

/// Mounts the webhook routes of every API feature that is on. Re-exported as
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
    route.post(PERSONAL_PATH, personal);
}

/// Mounts `POST` [`ACQUIRING_PATH`]. Give its URL as `webHookUrl` when you create an
/// invoice.
#[cfg(feature = "acquiring")]
pub fn acquiring_routes(route: &mut Router) {
    route.post(ACQUIRING_PATH, acquiring);
}

/// Mounts `POST` [`INSTALLMENT_PATH`]. Give its URL as `result_callback` when you
/// create an order.
#[cfg(feature = "installment")]
pub fn installment_routes(route: &mut Router) {
    route.post(INSTALLMENT_PATH, installment);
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
        // 4xx are expected outcomes (Laravel does not report them); 5xx are reported.
        Ok(Err(error)) => Err(laravel::Error::new(error.status(), error)),
        Err(panic) => Err(laravel::Error::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            panic,
        )),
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
