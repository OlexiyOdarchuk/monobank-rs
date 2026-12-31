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
//! | `personal` | `personal_routes` | `GET` and `POST` `/webhooks/monobank/personal/<secret>` | `PersonalWebhook` |
//! | `acquiring` | `acquiring_routes` | `POST` `/webhooks/monobank/acquiring/<secret>` | `AcquiringWebhook` |
//! | `installment` | `installment_routes` | `POST` [`INSTALLMENT_PATH`] | `InstallmentCallback` |
//! | `business` | `business_routes` | `POST` `/webhooks/monobank/business` | `BusinessWebhook` |
//! | `business` | `business_token_routes` | `POST` `/webhooks/monobank/business/token` | none: the token endpoint |
//!
//! [`routes`] (re-exported as `monobank_laravel::webhooks`) mounts the routes of every
//! API feature that is on.
//!
//! # The path secret
//!
//! The last segment of the personal and acquiring routes is a secret, so the webhook's
//! address is one outsiders cannot guess. It comes from
//! `MONOBANK_PERSONAL_WEBHOOK_PATH_SECRET` and `MONOBANK_ACQUIRING_WEBHOOK_PATH_SECRET`:
//! at least 32 characters of `A-Z a-z 0-9 - _`. Make one with
//!
//! ```sh
//! openssl rand -base64 32 | tr '+/' '-_' | tr -d '='
//! ```
//!
//! and give the bank the full address: `personal_path` for `set_webhook`,
//! `acquiring_path` for each invoice's `webHookUrl`. Both return the path as a
//! [`monobank::Secret`], so `Debug` does not show it. A request with another last
//! segment gets 404, the same answer for every wrong segment. The app does not start when a route is
//! mounted and its variable is missing or not of that form, and the message names the
//! variable, never the value. A variable that is set but not of that form stops the
//! start even when its route is not mounted, as a blank token does (maintainer,
//! 2026-12-17). The secret is a [`monobank::Secret`] in
//! [`MonobankConfig`](crate::MonobankConfig), and the route is mounted as
//! `.../{secret}`, so `route:list` shows the parameter, not the value. To change the
//! address, set a new secret and point the bank at the new path (`set_webhook` again;
//! the new `webHookUrl` for new invoices, while invoices already made keep the old one).
//!
//! Installment's route has no secret segment: the bank signs its callback with the
//! store's own secret.
//!
//! # The business webhook
//!
//! corp-api signs each event with the webhook's `signingSecret`
//! (`MONOBANK_BUSINESS_WEBHOOK_SIGNING_SECRET`) and sends the access token your own token
//! endpoint issued, so the route needs both: the variable, and the tokens, from the
//! package's token endpoint (below) or a `BusinessWebhookTokens` the app registers in
//! `with_services`. [`webhooks`](crate::webhooks) turns the route on only when the app
//! has them (see there), `business_routes` asks for them. The bank
//! does not repeat an event answered 400, 401 or 413, so the tokens have to be known
//! here. No token at all (or a lookup of `BusinessWebhookTokens::try_new` that
//! fails), a valid signature more than 300 s off the server's clock and a signature
//! version the SDK does not know are answered 503, and the bank delivers the event
//! again.
//!
//! # The token endpoint
//!
//! The bank gets a token from the address given as `token_url` while `save_webhook`
//! runs, presenting the webhook's `login` and `token_secret`, and sends the token with
//! every event. Set the same two in `MONOBANK_BUSINESS_WEBHOOK_LOGIN` and
//! `MONOBANK_BUSINESS_WEBHOOK_TOKEN_SECRET` (at least 32 bytes, such as
//! `openssl rand -base64 32`), mount `business_token_routes` (or
//! [`webhooks`](crate::webhooks)), and the provider:
//!
//! - registers a `monobank::business::webhook::TokenEndpoint` with those credentials,
//!   which serves `POST /webhooks/monobank/business/token`;
//! - gives the business receiver the endpoint's `active_tokens()` as its
//!   `BusinessWebhookTokens`.
//!
//! Tokens are computed from the credentials and the minute, not stored, so every
//! instance with the same variables issues and accepts the same tokens, also across a
//! restart. Serve both routes before calling `save_webhook`: the bank saves the settings
//! only when it gets a token.
//!
//! To replace the secret, put the old pair into `MONOBANK_BUSINESS_WEBHOOK_PREVIOUS_LOGIN`
//! and `MONOBANK_BUSINESS_WEBHOOK_PREVIOUS_TOKEN_SECRET`, the new one into the two
//! variables above, in every instance. When to call `save_webhook`, when to remove the old
//! pair and what to check then: "Replacing the secret" of
//! `monobank::business::webhook::TokenEndpoint`.
//!
//! `save_webhook` replaces the signing secret together with the token pair. If it changes,
//! put the old one into `MONOBANK_BUSINESS_WEBHOOK_PREVIOUS_SIGNING_SECRET` and the new
//! one into `MONOBANK_BUSINESS_WEBHOOK_SIGNING_SECRET` in the same rollout: the receiver
//! accepts a delivery signed with either. Remove the old one with the old pair.
//!
//! An app's own `TokenEndpoint` in `with_services` (an `on_rejected` hook, more pairs)
//! replaces the provider's for the route and for the receiver's tokens. An app's own
//! `BusinessWebhookTokens` replaces the tokens only: the receiver then refuses the
//! package endpoint's tokens, so mount the token route only when the receiver uses them.
//! The credentials are `Secret`s; no log line holds them or a token.
//!
//! The route answers as `TokenEndpoint::into_router` does: a refusal is the endpoint's
//! status with `{"error":"…"}` (400, 401, 408, 413). Two come from Laravel before the
//! endpoint sees the request, with Laravel's error page: 413 for a `Content-Length` over
//! 64 KiB, and 405 with `Allow: POST` for another method; an `on_rejected` hook sees
//! neither. Every other refusal reaches it, including a chunked body over the limit and
//! a body that broke off or was too slow.
//!
//! # Where the address is recorded
//!
//! laravel-rust records the request's path, the secret included, in:
//!
//! - every log line written while the request runs (the `request.path` field, in text
//!   and in JSON), which includes the error report of a 5xx answer, such as a failed
//!   listener's, and the logs of listeners that run within the request;
//! - the access line of each request (`debug` outside the `local` environment);
//! - the `url.path` attribute of the request's OpenTelemetry span.
//!
//! A proxy or load balancer in front of the app records it too. Error reports and
//! traces often go to an outside service: keep all of these as protected as `.env`, or
//! filter the path out before they leave the app.
//!
//! # A path of your own
//!
//! A handler can also be mounted at a path of your own, with the same body limit:
//! `route.post("/pay/mono/<segment>", webhook::acquiring).middleware(webhook::body_limit())`.
//! That address is the app's to choose, and no path secret is checked there; give it a
//! random last segment too, as the routes above have. The startup checks below cover
//! such a path as well.
//!
//! Laravel reads the body with the server's `body_timeout` (`SERVER_BODY_TIMEOUT`,
//! 60 seconds per 16 KB on average by default). The receiver builder's 10-second
//! limit applies only to the SDK's ready axum and actix-web routes.
//!
//! The routes limit the body to 1 MiB ([`body_limit`]), so Laravel stops reading it
//! there, before the signature is checked, whatever the app's global limit. Each handler
//! takes the body as sent (`RawDelivery`: Laravel does not parse it, whatever its
//! `Content-Type`), gives it with the headers to the API's receiver (signature, size,
//! parsing, deduplication) and, for a new event, dispatches the event
//! to the app's listeners. The work runs in a task of its own
//! ([`laravel::task::spawn`], which keeps the app's context), so a bank that hangs up
//! after its 5 s does not stop it halfway. The answer:
//!
//! | Status | When |
//! |---|---|
//! | 200 | a new event the listeners handled, a repeat of one already handled, or (personal route) a POST with no body, the corporate bank's test of a new URL: the listeners do not run |
//! | 200 | (personal, acquiring and business routes) a signed body the SDK cannot parse, or (business) an event type it does not know: the listeners get it as `WebhookEvent::Unparsed` |
//! | 400 | (installment) a signed body that is not the API's event; (any route) a multipart body |
//! | 401 | no signature, or not the bank's; (business) a token that is not among the app's |
//! | 404 | (business route under [`webhooks`](crate::webhooks)) the app set up neither the signing secret nor the tokens: the route is off |
//! | 405 | a method the route does not take, such as `GET` on the business route, off or on |
//! | 408 | a body that did not arrive whole, or took longer than the `server` config's `body_timeout` |
//! | 413 | the body is over 1 MiB |
//! | 503 | the bank's key could not be fetched, the cache store could not be reached, or another delivery of the event is being handled; (business) no token, a token lookup that failed, a signature more than 300 s off the server's clock, or a signature version the SDK does not know |
//! | 500 | a listener failed or panicked: the event is released, the bank's redelivery runs the listeners again |
//!
//! The 413 and 408 the route makes while it reads the body go through the receiver's
//! `refuse_too_large` and `refuse_incomplete_body`: logged, and seen by the `on_rejected`
//! hook of a receiver the app registers. A `Content-Length` over the limit Laravel
//! refuses before the handler runs, so that 413 is not reported. The
//! `limit` in a reported `TooLarge` is the receiver's `max_body`, not the route's own
//! limit (1 MiB) that refused the body: when the two differ, the number is the
//! receiver's (a known limitation; the answer to the bank is the same 413).
//!
//! A 4xx answer has a fixed text (`invalid signature`, `invalid body`, `body too
//! large`, `the body did not arrive whole`): nothing from the request goes back to the
//! sender. The business route sends it, and a fixed text for a 5xx too, as
//! `{"error":"..."}`, the body the corp-api spec suggests; it checks the token and the
//! form of the headers before it reads the body, and the time after the signature.
//!
//! # What reaches the Laravel log
//!
//! Laravel reports a 5xx with its whole cause chain. For a key that could not be
//! fetched, a deduper that failed and a token lookup that failed, the routes give it the
//! kind of failure without its source, which may hold connection details, a URL or what
//! another server answered. The source goes to the receiver's `on_rejected` hook: set one
//! on a receiver of your own to see it. A listener's error is your app's own and is
//! reported with its text.
//!
//! A listener or a receiver (its deduper, say) that panics is reported as `a listener of
//! the webhook event panicked` or `the webhook receiver panicked`, never with the panic's
//! message: tokio keeps the message in the task's error, and it is the app's free text,
//! which may hold request data (#253). Rust's panic hook still prints it to stderr.
//!
//! A failing cache store also gets a warning of its own from the deduper: the operation
//! (`claim`, `confirm` or `release`), the store's name and the class of the error, such
//! as `std::io::error::Error (ConnectionRefused)`, never its text.
//!
//! The SDK writes a warning of its own when it fetches the bank's key and fails, with the
//! error of the request: the call, the status and the bank's description, without the
//! query string.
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
//! their feature is on and take their client from the container, so an app's own client
//! in `with_services` serves the routes too: acquiring's and installment's API client,
//! and the personal receiver's `monobank::personal::PublicClient`, which fetches the
//! bank's key (a proxy, another base URL). When there is no client either, the error
//! names the variables.
//!
//! # Redeliveries
//!
//! When the default cache store is shared (any but `memory` and `discard`), the provider's
//! receivers remember processed events in it for a day with a
//! `CacheDeduper`: every instance of the app, and the app after a
//! deploy, answers a repeat 200 without running the listeners. A store that cannot be
//! reached answers 503. Otherwise they use
//! [`MemoryDeduper`](monobank::webhook::MemoryDeduper), per process and lost on restart.
//! A receiver of the app's own takes a deduper with `Receiver::builder(..).deduper(..)`;
//! register it in `with_services` (installment's is
//! `monobank::installment::webhook::Receiver`, also exported as
//! `InstallmentReceiver`).
//!
//! ## A deploy
//!
//! Laravel lets the requests in flight finish (`SERVER_SHUTDOWN_TIMEOUT`). A process
//! killed before a delivery's handling ends leaves its claim in the cache until the
//! receiver's lease ends, 30 s after it was made: a redelivery before that is answered
//! 503, a later one runs the listeners from the beginning. In the process that still
//! runs the listeners, a repeat of the event (or, except on the personal route, another
//! state of its invoice, order or payment) waits 3 s at most and is then answered 503.
//! Listeners that run longer than
//! the lease can overlap with a redelivery, so make them safe to repeat and queue long
//! work.

#[cfg(any(
    feature = "personal",
    feature = "acquiring",
    feature = "installment",
    feature = "business"
))]
use laravel::axum::body::Bytes;
#[cfg(any(
    feature = "personal",
    feature = "acquiring",
    feature = "installment",
    feature = "business"
))]
use laravel::axum::extract::FromRequest;
#[cfg(any(
    feature = "personal",
    feature = "acquiring",
    feature = "installment",
    feature = "business"
))]
use laravel::http::Request;
use laravel::http::StatusCode;
#[cfg(any(
    feature = "personal",
    feature = "acquiring",
    feature = "installment",
    feature = "business"
))]
use laravel::http::header::{self, HeaderMap};
use laravel::http::middleware::LimitBody;
#[cfg(any(feature = "personal", feature = "acquiring"))]
use laravel::http::{Middleware, Next, Response};
use laravel::routing::Router;
#[cfg(any(feature = "personal", feature = "acquiring"))]
use monobank::Secret;

/// The path of the personal webhook route without its last segment: `personal_routes`
/// mounts `GET` and `POST` `/webhooks/monobank/personal/<secret>`, with the secret from
/// `MONOBANK_PERSONAL_WEBHOOK_PATH_SECRET`. `personal_path` gives the full path.
pub const PERSONAL_PATH_PREFIX: &str = "/webhooks/monobank/personal";
/// The path of the acquiring webhook route without its last segment: `acquiring_routes`
/// mounts `POST` `/webhooks/monobank/acquiring/<secret>`, with the secret from
/// `MONOBANK_ACQUIRING_WEBHOOK_PATH_SECRET`. `acquiring_path` gives the full path.
pub const ACQUIRING_PATH_PREFIX: &str = "/webhooks/monobank/acquiring";
/// Where `installment_routes` mounts the installment callback. It has no secret
/// segment: the bank signs the callback with the store's own secret.
pub const INSTALLMENT_PATH: &str = "/webhooks/monobank/installment";

// The secret is a route parameter, not a literal segment, so `route:list` and the
// route's pattern in logs and traces show `{secret}`, never the value. `PathSecret`
// compares it.
#[cfg(feature = "personal")]
const PERSONAL_ROUTE: &str = "/webhooks/monobank/personal/{secret}";
#[cfg(feature = "acquiring")]
const ACQUIRING_ROUTE: &str = "/webhooks/monobank/acquiring/{secret}";
#[cfg(any(feature = "personal", feature = "acquiring"))]
const SECRET_PARAMETER: &str = "secret";

/// The full path of the personal webhook route, `/webhooks/monobank/personal/<secret>`.
/// Give the app's URL with it to `monobank::personal::Client::set_webhook`:
///
/// ```no_run
/// use laravel::OrAbort;
/// use laravel::container::Inject;
/// use monobank_laravel::{MonobankConfig, webhook};
///
/// pub async fn set_webhook(mono: Inject<monobank::personal::Client>) -> laravel::Result<()> {
///     let config = laravel::config();
///     let secret = config
///         .get::<MonobankConfig>()
///         .and_then(|monobank| monobank.personal_webhook_path_secret.as_ref())
///         .or_abort(500)?;
///     let path = webhook::personal_path(secret);
///     mono.set_webhook(&laravel::url::to(path.expose_secret()))
///         .await?;
///     Ok(())
/// }
/// ```
///
/// The path holds the secret, so it is a [`Secret`]: `Debug` shows `***`. Expose it
/// only to build the URL, and do not log that.
#[cfg(feature = "personal")]
#[must_use]
pub fn personal_path(secret: &Secret) -> Secret {
    Secret::from(format!("{PERSONAL_PATH_PREFIX}/{}", secret.expose_secret()))
}

/// The full path of the acquiring webhook route, `/webhooks/monobank/acquiring/<secret>`.
/// Give the app's URL with it as `webHookUrl` of each invoice:
/// `InvoiceRequest::webhook_url(laravel::url::to(webhook::acquiring_path(secret).expose_secret()))`,
/// with the secret read as in `personal_path`. The path holds the secret, so it is a
/// [`Secret`]: `Debug` shows `***`. The invoice request's `Debug` shows only the URL's
/// origin.
#[cfg(feature = "acquiring")]
#[must_use]
pub fn acquiring_path(secret: &Secret) -> Secret {
    Secret::from(format!(
        "{ACQUIRING_PATH_PREFIX}/{}",
        secret.expose_secret()
    ))
}

/// The body limit of the webhook routes: the receivers' own, so Laravel stops reading
/// at 1 MiB before the signature is checked, even when the app raised
/// its global limit. Put it on a handler mounted at a path of your own:
/// `route.post("/pay/mono", webhook::acquiring).middleware(webhook::body_limit())`.
#[must_use]
pub const fn body_limit() -> LimitBody {
    LimitBody::bytes(monobank::webhook::DEFAULT_MAX_BODY_BYTES)
}

/// Mounts the webhook routes of every API feature that is on: with
/// `features = ["acquiring"]`, the acquiring route alone. Re-exported as
/// `monobank_laravel::webhooks`, for `routing.routes(monobank_laravel::webhooks)`.
///
/// The corp-api route is on only in an app that set it up: with neither
/// `MONOBANK_BUSINESS_WEBHOOK_SIGNING_SECRET` nor `BusinessWebhookTokens` it answers 404
/// and the app starts, with one `info` line in the log; with one of the two the app does
/// not start. (`route:list` shows it either way: a route file cannot see the config.)
/// An app's own `business::webhook::Receiver` turns it on too. `business_routes` asks
/// for both. The token route is on when the token endpoint has credentials
/// (`MONOBANK_BUSINESS_WEBHOOK_LOGIN` and `MONOBANK_BUSINESS_WEBHOOK_TOKEN_SECRET`, or an
/// app's own `TokenEndpoint`), and answers 404 with one `info` line otherwise;
/// `business_token_routes` asks for them.
///
/// Under `webhooks`, make the `hook_url` of the corp-api webhook from `BUSINESS_PATH`
/// and your origin: `url::route(webhook::business, ())` does not resolve here.
pub fn routes(route: &mut Router) {
    #[cfg(feature = "business")]
    route
        .post(BUSINESS_PATH, business_if_configured)
        .middleware(body_limit());
    #[cfg(feature = "business")]
    route
        .post(BUSINESS_TOKEN_PATH, business_token_if_configured)
        .middleware(token_body_limit());
    #[cfg(feature = "personal")]
    personal_routes(route);
    #[cfg(feature = "acquiring")]
    acquiring_routes(route);
    #[cfg(feature = "installment")]
    installment_routes(route);
    let _ = route;
}

/// Mounts `GET` and `POST` `/webhooks/monobank/personal/<secret>`, with the secret from
/// `MONOBANK_PERSONAL_WEBHOOK_PATH_SECRET` ([`personal_path`]). Set the webhook to this
/// URL with `monobank::personal::Client::set_webhook`. The `GET` answers 200 because the
/// spec describes one before the bank saves the address (monobank's support said on
/// 2026-12-23 that none is sent). Another last segment gets 404, the same answer for
/// every wrong segment.
#[cfg(feature = "personal")]
pub fn personal_routes(route: &mut Router) {
    route
        .get(PERSONAL_ROUTE, personal_check)
        .middleware(PathSecret::Personal);
    route
        .post(PERSONAL_ROUTE, personal_at_secret_path)
        .middleware(PathSecret::Personal)
        .middleware(body_limit());
}

/// Mounts `POST` `/webhooks/monobank/acquiring/<secret>`, with the secret from
/// `MONOBANK_ACQUIRING_WEBHOOK_PATH_SECRET` ([`acquiring_path`]). Give its URL as
/// `webHookUrl` when you create an invoice. Another last segment gets 404, the same
/// answer for every wrong segment.
#[cfg(feature = "acquiring")]
pub fn acquiring_routes(route: &mut Router) {
    route
        .post(ACQUIRING_ROUTE, acquiring_at_secret_path)
        .middleware(PathSecret::Acquiring)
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

/// The path secrets the routes compare with, copied from the config when the app
/// registers its services. Only valid ones: an invalid or missing secret stops the start
/// of an app that mounts the route, and here it matches nothing.
#[cfg(any(feature = "personal", feature = "acquiring"))]
#[derive(Debug, Clone, Default)]
pub(crate) struct PathSecrets {
    #[cfg(feature = "personal")]
    pub(crate) personal: Option<Secret>,
    #[cfg(feature = "acquiring")]
    pub(crate) acquiring: Option<Secret>,
}

/// The route middleware that answers 404 unless the route's last segment is the API's
/// path secret. It runs before the body is read, so every wrong segment gets the same
/// 404, whatever the body.
#[cfg(any(feature = "personal", feature = "acquiring"))]
#[derive(Debug, Clone, Copy)]
enum PathSecret {
    #[cfg(feature = "personal")]
    Personal,
    #[cfg(feature = "acquiring")]
    Acquiring,
}

#[cfg(any(feature = "personal", feature = "acquiring"))]
impl Middleware for PathSecret {
    async fn handle(&self, request: Request, next: Next) -> laravel::Result<Response> {
        let secrets = laravel::resolve::<PathSecrets>().await.ok();
        let expected = secrets.as_deref().and_then(|secrets| match self {
            #[cfg(feature = "personal")]
            Self::Personal => secrets.personal.as_ref(),
            #[cfg(feature = "acquiring")]
            Self::Acquiring => secrets.acquiring.as_ref(),
        });
        let allowed = match (expected, request.route(SECRET_PARAMETER)) {
            (Some(expected), Some(given)) => {
                same_secret(expected.expose_secret().as_bytes(), given.as_bytes())
            }
            _ => false,
        };
        if !allowed {
            // What the router answers an unknown path with, though the headers of the two
            // differ (an unknown path also lists the methods it allows).
            return Err(laravel::abort(404));
        }
        Ok(next.run(request).await)
    }
}

/// Compares the whole expected secret, with no early return, so the time taken depends
/// only on the expected length: not on how much of a guess was right, nor on the guess's
/// length.
#[cfg(any(feature = "personal", feature = "acquiring"))]
fn same_secret(expected: &[u8], given: &[u8]) -> bool {
    let mut difference = expected.len() ^ given.len();
    for (index, byte) in expected.iter().enumerate() {
        difference |= usize::from(byte ^ given.get(index).copied().unwrap_or(0));
    }
    std::hint::black_box(difference) == 0
}

/// A delivery as the bank sent it, headers and body: what the webhook handlers take in
/// place of [`laravel::http::Request`]. Laravel reads a `Request` before the handler runs
/// and answers 400 for a body that is not JSON while sent as `application/json`, so such a
/// body would never reach the receiver, and the bank does not deliver a corp-api event
/// again after a 400. Here the body is read as bytes, whatever its `Content-Type`, under
/// the route's [`body_limit`]. The exception is `multipart/form-data`, which no bank
/// sends: it is answered 400.
///
/// A handler of your own that wraps one of this module's takes it as its last argument
/// and passes it on.
#[cfg(any(
    feature = "personal",
    feature = "acquiring",
    feature = "installment",
    feature = "business"
))]
pub struct RawDelivery {
    headers: HeaderMap,
    /// Whether the request says it is a form with files.
    multipart: bool,
    // Not read yet: a route that is off says 404 first, and every route checks the
    // headers first.
    request: laravel::axum::extract::Request,
}

/// Why there is no body.
#[cfg(any(
    feature = "personal",
    feature = "acquiring",
    feature = "installment",
    feature = "business"
))]
enum Unread {
    /// A form with files: refused, since no bank sends one.
    Multipart,
    /// Over the limit, too slow, or cut off.
    Failed(laravel::Error),
}

#[cfg(any(
    feature = "personal",
    feature = "acquiring",
    feature = "installment",
    feature = "business"
))]
impl RawDelivery {
    /// Laravel's bytes of the body, held to the route's limit and to `body_timeout`.
    async fn body(self) -> Result<Bytes, Unread> {
        if self.multipart {
            return Err(Unread::Multipart);
        }
        let mut request = Request::from_http(self.request);
        match request.load_input().await {
            // `None` when a middleware of the app's already read a form with files.
            Ok(()) => request.content().cloned().ok_or(Unread::Multipart),
            Err(error) => Err(Unread::Failed(error)),
        }
    }

    /// The body; one Laravel stopped reading is refused through `receiver`, so its log
    /// line and `on_rejected` hook see it (#334).
    async fn read(self, receiver: &(impl Refuses + Sync)) -> Result<Bytes, NotRead> {
        self.body().await.map_err(|unread| match unread {
            Unread::Multipart => NotRead::Multipart,
            // Over the route's limit with no `Content-Length` to refuse it by (Laravel
            // refuses a declared one before the handler runs).
            Unread::Failed(error) if error.status() == StatusCode::PAYLOAD_TOO_LARGE => {
                NotRead::Refused(receiver.refuse_too_large())
            }
            // Read without a `Content-Type`, Laravel answers 400 only for a stream that
            // failed before its end, and 408 for one slower than `body_timeout`. corp-api
            // and acquiring deliver again after a 408 (their docs; personal and
            // installment do not say); corp-api never after a 400.
            Unread::Failed(error)
                if matches!(
                    error.status(),
                    StatusCode::BAD_REQUEST | StatusCode::REQUEST_TIMEOUT
                ) =>
            {
                NotRead::Refused(receiver.refuse_incomplete_body())
            }
            Unread::Failed(error) => NotRead::Laravel(error),
        })
    }
}

/// Why a handler has no body, for its answer.
#[cfg(any(
    feature = "personal",
    feature = "acquiring",
    feature = "installment",
    feature = "business"
))]
enum NotRead {
    Multipart,
    /// Reported by the receiver already.
    Refused(monobank::webhook::WebhookError),
    Laravel(laravel::Error),
}

#[cfg(any(
    feature = "personal",
    feature = "acquiring",
    feature = "installment",
    feature = "business"
))]
impl From<NotRead> for laravel::Error {
    fn from(why: NotRead) -> Self {
        match why {
            NotRead::Multipart => laravel::abort(400),
            // A client error with its fixed text, as `answer` gives one.
            NotRead::Refused(error) => laravel::abort_with(error.status(), client_text(&error)),
            NotRead::Laravel(error) => error,
        }
    }
}

/// A receiver that reports what the route refused before its `handle` (the same two
/// methods on each API's receiver).
#[cfg(any(
    feature = "personal",
    feature = "acquiring",
    feature = "installment",
    feature = "business"
))]
trait Refuses {
    fn refuse_too_large(&self) -> monobank::webhook::WebhookError;
    fn refuse_incomplete_body(&self) -> monobank::webhook::WebhookError;
}

macro_rules! refuses {
    ($($feature:literal => $receiver:ty),* $(,)?) => {$(
        #[cfg(feature = $feature)]
        impl Refuses for $receiver {
            fn refuse_too_large(&self) -> monobank::webhook::WebhookError {
                <$receiver>::refuse_too_large(self)
            }
            fn refuse_incomplete_body(&self) -> monobank::webhook::WebhookError {
                <$receiver>::refuse_incomplete_body(self)
            }
        }
    )*};
}

refuses!(
    "personal" => monobank::personal::webhook::Receiver,
    "acquiring" => monobank::acquiring::webhook::Receiver,
    "installment" => monobank::installment::webhook::Receiver,
    "business" => monobank::business::webhook::Receiver,
);

#[cfg(any(
    feature = "personal",
    feature = "acquiring",
    feature = "installment",
    feature = "business"
))]
impl<S: Send + Sync> FromRequest<S> for RawDelivery {
    type Rejection = std::convert::Infallible;

    async fn from_request(
        mut request: laravel::axum::extract::Request,
        _state: &S,
    ) -> Result<Self, Self::Rejection> {
        let headers = request.headers().clone();
        // Without a `Content-Type` Laravel reads the bytes and nothing else, and still
        // holds them to the route's limit and body timeout.
        let content_type = request.headers_mut().remove(header::CONTENT_TYPE);
        let multipart = content_type
            .as_ref()
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.split(';').next())
            .is_some_and(|kind| kind.trim().eq_ignore_ascii_case("multipart/form-data"));
        Ok(Self {
            headers,
            multipart,
            request,
        })
    }
}

/// [`personal`] as [`personal_routes`] mounts it: its own handler, so the startup checks
/// tell the route with the path secret from a path of the app's own.
#[cfg(feature = "personal")]
pub(crate) async fn personal_at_secret_path(
    receiver: laravel::container::Inject<monobank::personal::webhook::Receiver>,
    delivery: RawDelivery,
) -> laravel::Result<StatusCode> {
    personal(receiver, delivery).await
}

/// [`acquiring`] as [`acquiring_routes`] mounts it, as [`personal_at_secret_path`].
#[cfg(feature = "acquiring")]
pub(crate) async fn acquiring_at_secret_path(
    receiver: laravel::container::Inject<monobank::acquiring::webhook::Receiver>,
    delivery: RawDelivery,
) -> laravel::Result<StatusCode> {
    acquiring(receiver, delivery).await
}

/// `GET` on the personal webhook: 200. The spec describes a `GET` to the URL before the
/// bank accepts it; monobank's support said on 2026-12-23 that none is sent, and the
/// answer does no harm.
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
    delivery: RawDelivery,
) -> laravel::Result<StatusCode> {
    use monobank::personal::webhook::Receiver;

    let headers = delivery.headers.clone();
    let mut delivery = delivery;
    // The signature header first: without one the body is read only to see that there is
    // none, the bank's test of an address. A body a middleware of the app's read already
    // is still there for `read`, so `handle` sees it.
    let unread = || std::mem::take(delivery.request.body_mut()).into_data_stream();
    if let Err(error) = receiver.__check_head(&headers, unread).await {
        return answer(Ok(Err(error)));
    }
    let body = delivery.read(&*receiver).await?;
    let receiver = Receiver::clone(&receiver);
    let outcome = laravel::task::spawn(async move {
        receiver
            .handle(&headers, &body, |event| {
                dispatch(crate::PersonalWebhook::new(event))
            })
            .await
    })
    .await
    .map_err(|error| TaskEnded::of(error.is_panic()));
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
    delivery: RawDelivery,
) -> laravel::Result<StatusCode> {
    use monobank::acquiring::webhook::Receiver;

    let headers = delivery.headers.clone();
    // The signature header first: without one the body is not read.
    if let Err(error) = receiver.__check_head(&headers) {
        return answer(Ok(Err(error)));
    }
    let body = delivery.read(&*receiver).await?;
    let receiver = Receiver::clone(&receiver);
    let outcome = laravel::task::spawn(async move {
        receiver
            .handle(&headers, &body, |event| {
                dispatch(crate::AcquiringWebhook::new(event))
            })
            .await
    })
    .await
    .map_err(|error| TaskEnded::of(error.is_panic()));
    answer(outcome)
}

/// `POST` of the installment callback: checks it with the
/// `monobank::installment::webhook::Receiver` singleton
/// ([`InstallmentReceiver`](crate::InstallmentReceiver)) and dispatches
/// [`InstallmentCallback`](crate::InstallmentCallback).
///
/// # Errors
///
/// The statuses in the [module docs](self).
#[cfg(feature = "installment")]
pub async fn installment(
    receiver: laravel::container::Inject<crate::InstallmentReceiver>,
    delivery: RawDelivery,
) -> laravel::Result<StatusCode> {
    let headers = delivery.headers.clone();
    // The signature header first: without one the body is not read.
    if let Err(error) = receiver.__check_head(&headers) {
        return answer(Ok(Err(error)));
    }
    let body = delivery.read(&*receiver).await?;
    let receiver = crate::InstallmentReceiver::clone(&receiver);
    let outcome = laravel::task::spawn(async move {
        receiver
            .handle(&headers, &body, |state| {
                dispatch(crate::InstallmentCallback::new(state))
            })
            .await
    })
    .await
    .map_err(|error| TaskEnded::of(error.is_panic()));
    answer(outcome)
}

/// Where [`business_routes`] mounts the corp-api payment webhook (feature `business`).
#[cfg(feature = "business")]
pub const BUSINESS_PATH: &str = "/webhooks/monobank/business";

/// Mounts `POST` [`BUSINESS_PATH`]. Give its URL (the origin and that path; under
/// [`webhooks`](crate::webhooks) too) as the `hook_url` of
/// `monobank::business::webhooks::WebhookSettings`; the token endpoint (`token_url`) is
/// the app's own. The route has no secret segment: every event carries a token of that
/// endpoint and an HMAC signature.
#[cfg(feature = "business")]
pub fn business_routes(route: &mut Router) {
    route.post(BUSINESS_PATH, business).middleware(body_limit());
}

/// The corp-api route as [`routes`] mounts it: 404 in an app that does not receive
/// corp-api webhooks, as the provider decided at boot. A route that is on and cannot
/// resolve its receiver answers 500, which the bank retries.
#[cfg(feature = "business")]
pub(crate) async fn business_if_configured(
    off: laravel::container::Inject<crate::business::BusinessRouteOff>,
    delivery: RawDelivery,
) -> laravel::Result<laravel::axum::response::Response> {
    use laravel::axum::response::IntoResponse as _;

    if off.get() {
        return Ok(StatusCode::NOT_FOUND.into_response());
    }
    let receiver = laravel::resolve::<monobank::business::webhook::Receiver>().await?;
    business(receiver, delivery).await
}

/// `POST` of the corp-api payment webhook: checks it with the
/// `monobank::business::webhook::Receiver` singleton and dispatches
/// [`BusinessWebhook`](crate::BusinessWebhook).
///
/// The bank retries only a 3xx, a 408, a 429, a 5xx or no answer: an event answered 400,
/// 401 or 413 never comes again. So the token endpoint's tokens have to be known here. No token,
/// a failing token lookup, a clock more than 300 s off and an unknown signature version
/// are answered 503, which the bank retries. A body that does not arrive whole is 408, as
/// through `Receiver::into_router`, reported through the receiver's
/// `refuse_incomplete_body`.
///
/// The token and the form of the headers are checked before the body is read, the
/// signature after it, and then the time. A refusal has a JSON body, `{"error":"..."}`, whatever the request accepts.
///
/// # Errors
///
/// The statuses in the [module docs](self).
#[cfg(feature = "business")]
pub async fn business(
    receiver: laravel::container::Inject<monobank::business::webhook::Receiver>,
    delivery: RawDelivery,
) -> laravel::Result<laravel::axum::response::Response> {
    use monobank::business::webhook::{Receiver, refusal};
    use monobank::webhook::WebhookError;

    let receiver = Receiver::clone(&receiver);
    let headers = delivery.headers.clone();
    // The token and the form of the headers, before the body is read; in a task, so a
    // panic in the token lookup is reported as one in the receiver is.
    let checked = {
        let (receiver, headers) = (receiver.clone(), headers.clone());
        laravel::task::spawn(async move { receiver.__check_head(&headers).await }).await
    };
    let head = match checked {
        Ok(Ok(head)) => head,
        Ok(Err(error)) => return Ok(business_answer(Ok(Err(error)))),
        Err(error) => return Ok(business_answer(Err(TaskEnded::of(error.is_panic())))),
    };
    let body = match delivery.read(&receiver).await {
        Ok(body) => body,
        Err(NotRead::Multipart) => {
            let error = WebhookError::from(monobank::webhook::InvalidBody::new("a form"));
            return Ok(refusal(&error).map(laravel::axum::body::Body::from));
        }
        Err(NotRead::Refused(error)) => {
            return Ok(refusal(&error).map(laravel::axum::body::Body::from));
        }
        Err(NotRead::Laravel(error)) => return Err(error),
    };
    let outcome = laravel::task::spawn(async move {
        receiver
            .__handle_checked(&head, &headers, &body, |event| {
                dispatch(crate::BusinessWebhook::new(event))
            })
            .await
    })
    .await
    .map_err(|error| TaskEnded::of(error.is_panic()));
    Ok(business_answer(outcome))
}

/// The answer of the business route: a refusal has the JSON body the spec suggests, as
/// `Receiver::into_router` sends it, not Laravel's error page. A 5xx is reported to
/// Laravel as [`answer`] reports one.
#[cfg(feature = "business")]
fn business_answer(
    outcome: Result<Result<(), monobank::webhook::WebhookError>, TaskEnded>,
) -> laravel::axum::response::Response {
    use laravel::axum::response::IntoResponse as _;
    use monobank::business::webhook::refusal;
    use monobank::webhook::WebhookError;

    let (answer, report) = match outcome {
        Ok(Ok(())) => return StatusCode::OK.into_response(),
        Ok(Err(error)) => {
            let (status, answer) = (error.status(), refusal(&error));
            let report = (!status.is_client_error())
                .then(|| laravel::Error::new(status, without_source(error)));
            (answer, report)
        }
        Err(ended) => (
            refusal(&WebhookError::handler("the receiver failed")),
            Some(laravel::Error::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                ReceiverFailed(ended),
            )),
        ),
    };
    if let Some(error) = report {
        laravel::report(error);
    }
    answer.map(laravel::axum::body::Body::from)
}

/// Where [`business_token_routes`] mounts the token endpoint of the corp-api payment
/// webhook (feature `business`).
#[cfg(feature = "business")]
pub const BUSINESS_TOKEN_PATH: &str = "/webhooks/monobank/business/token";

/// The token endpoint's own limit: Laravel stops reading at 64 KiB and answers 413.
#[cfg(feature = "business")]
const fn token_body_limit() -> LimitBody {
    LimitBody::bytes(monobank::business::webhook::MAX_TOKEN_REQUEST_BYTES)
}

/// Mounts `POST` [`BUSINESS_TOKEN_PATH`], the token endpoint of the corp-api payment
/// webhook, served by the `monobank::business::webhook::TokenEndpoint` singleton. Give
/// its URL as the `token_url` of `monobank::business::webhooks::WebhookSettings`, with
/// the same `login` and `token_secret` as in `MONOBANK_BUSINESS_WEBHOOK_LOGIN` and
/// `MONOBANK_BUSINESS_WEBHOOK_TOKEN_SECRET`. The provider builds the endpoint from
/// those variables and gives its tokens to the business receiver, so an app needs no
/// code of its own (see [the token endpoint](self#the-token-endpoint)). The app does not
/// start when the route is mounted and the variables are not set.
#[cfg(feature = "business")]
pub fn business_token_routes(route: &mut Router) {
    route
        .post(BUSINESS_TOKEN_PATH, business_token)
        .middleware(token_body_limit());
}

/// The token route as [`routes`] mounts it: 404 in an app without the token endpoint's
/// credentials, as the provider decided at boot.
#[cfg(feature = "business")]
pub(crate) async fn business_token_if_configured(
    delivery: RawDelivery,
) -> laravel::Result<laravel::axum::response::Response> {
    use laravel::axum::response::IntoResponse as _;

    // Resolved here, not injected: with the route off there is no endpoint to inject.
    if laravel::resolve::<crate::business::TokenEndpointUnset>()
        .await?
        .get()
    {
        return Ok(StatusCode::NOT_FOUND.into_response());
    }
    let endpoint = laravel::resolve::<monobank::business::webhook::TokenEndpoint>().await?;
    business_token(endpoint, delivery).await
}

/// `POST` of the corp-api token endpoint: `TokenEndpoint::issue` with the request's
/// headers and body, answered as `TokenEndpoint::into_router` answers. A token is 200
/// with `Cache-Control: no-store`; a refusal has the endpoint's status and its fixed
/// `{"error":"…"}`: 400 not a token request (a multipart form too), 401 unknown
/// credentials, 408 a body that did not arrive whole or took longer than the `server`
/// config's `body_timeout`, 413 a body over 64 KiB.
///
/// Laravel answers two requests before this handler sees them, with its own error
/// page (JSON when the request asks for it): 413 for a body whose `Content-Length` is
/// over the limit, and 405 with `Allow: POST` for another method. Every other refusal
/// goes to the endpoint's `on_rejected` hook and its log line.
///
/// # Errors
///
/// None of its own: every refusal is an answer.
#[cfg(feature = "business")]
pub async fn business_token(
    endpoint: laravel::container::Inject<monobank::business::webhook::TokenEndpoint>,
    delivery: RawDelivery,
) -> laravel::Result<laravel::axum::response::Response> {
    use laravel::axum::response::IntoResponse as _;

    let headers = delivery.headers.clone();
    let body = match delivery.body().await {
        Ok(body) => body,
        // Not read, and no token request either: the endpoint refuses an empty body
        // as malformed, as it would the form's bytes.
        Err(Unread::Multipart) => Bytes::new(),
        // A chunked body that went over the limit.
        Err(Unread::Failed(error)) if error.status() == StatusCode::PAYLOAD_TOO_LARGE => {
            return Ok(endpoint.refuse_too_large().into_response());
        }
        // Broke off (Laravel's 400) or too slow (its 408): `into_router` says 408 for
        // both, and the bank asks again.
        Err(Unread::Failed(_)) => return Ok(endpoint.refuse_incomplete_body().into_response()),
    };
    Ok(match endpoint.issue(&headers, &body) {
        // The answer the ready endpoints send, so the two cannot drift.
        Ok(issued) => issued
            .response()
            .map(laravel::axum::body::Body::from)
            .into_response(),
        Err(error) => error.into_response(),
    })
}

/// Runs the listeners in a task of their own, so a panic in one comes back as an
/// error: the receiver then releases the event, and the bank's redelivery is
/// processed, instead of the claim blocking it until the lease runs out.
#[cfg_attr(
    not(any(
        feature = "personal",
        feature = "acquiring",
        feature = "installment",
        feature = "business"
    )),
    expect(dead_code, reason = "used only by the webhook handlers")
)]
async fn dispatch<E: Send + Sync + 'static>(event: E) -> Result<(), ListenerFailed> {
    match laravel::task::spawn(laravel::event::dispatch(event)).await {
        Ok(Ok(())) => Ok(()),
        Ok(Err(error)) => Err(ListenerFailed::Error(error)),
        Err(error) => Err(ListenerFailed::Ended(TaskEnded::of(error.is_panic()))),
    }
}

/// The answer to the bank.
#[cfg_attr(
    not(any(feature = "personal", feature = "acquiring", feature = "installment")),
    expect(
        dead_code,
        reason = "used only by the webhook handlers; the business receiver makes its own answer"
    )
)]
fn answer(
    outcome: Result<Result<(), monobank::webhook::WebhookError>, TaskEnded>,
) -> laravel::Result<StatusCode> {
    match outcome {
        Ok(Ok(())) => Ok(StatusCode::OK),
        // 4xx are expected outcomes, with a fixed text as monobank-core's axum answer
        // has: Laravel shows a client error's message to the sender, and nothing from
        // the request goes back. A 5xx is an error, which Laravel reports and does not
        // show outside debug mode.
        Ok(Err(error)) if error.status().is_client_error() => {
            Err(laravel::abort_with(error.status(), client_text(&error)))
        }
        Ok(Err(error)) => Err(laravel::Error::new(error.status(), without_source(error))),
        Err(ended) => Err(laravel::Error::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            ReceiverFailed(ended),
        )),
    }
}

/// The error as Laravel may log it. Laravel writes the whole cause chain, and the source
/// of a failed key fetch, deduper or token lookup may hold connection details, a URL or
/// what another server answered: the report keeps the variant alone. The source stays
/// with the receiver's `on_rejected`. A listener's error is the app's own, reported as
/// any error of the app's code.
#[cfg_attr(
    not(any(
        feature = "personal",
        feature = "acquiring",
        feature = "installment",
        feature = "business"
    )),
    expect(dead_code, reason = "used only by the webhook handlers")
)]
fn without_source(error: monobank::webhook::WebhookError) -> monobank::webhook::WebhookError {
    use monobank::webhook::WebhookError;
    match error {
        WebhookError::KeyUnavailable(_) => {
            WebhookError::KeyUnavailable(monobank::webhook::KeyUnavailable::new())
        }
        // `Error::Deduper` cannot be empty.
        WebhookError::Deduper(_) => WebhookError::Deduper(monobank::Error::Deduper(
            "the store's error is not logged".into(),
        )),
        WebhookError::TokensUnavailable(_) => WebhookError::TokensUnavailable(None),
        // `WebhookError` is `#[non_exhaustive]`, so the compiler does not ask: a new
        // variant that carries a source must get its own arm here, or Laravel logs it.
        other => other,
    }
}

#[cfg_attr(
    not(any(
        feature = "personal",
        feature = "acquiring",
        feature = "installment",
        feature = "business"
    )),
    expect(dead_code, reason = "used only by the webhook handlers")
)]
fn client_text(error: &monobank::webhook::WebhookError) -> &'static str {
    use monobank::webhook::WebhookError;
    match error {
        WebhookError::Signature(_) => "invalid signature",
        WebhookError::InvalidBody(_) => "invalid body",
        WebhookError::TooLarge { .. } => "body too large",
        WebhookError::IncompleteBody => "the body did not arrive whole",
        _ => "invalid request",
    }
}

/// A listener's failure, as the receivers take it: `laravel::Error` is not a
/// `std::error::Error`.
#[derive(Debug)]
enum ListenerFailed {
    Error(laravel::Error),
    Ended(TaskEnded),
}

impl std::fmt::Display for ListenerFailed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Error(error) => write!(f, "a listener of the webhook event failed: {error}"),
            Self::Ended(ended) => write!(f, "a listener of the webhook event {ended}"),
        }
    }
}

impl std::error::Error for ListenerFailed {}

/// How a task of listeners or of a receiver ended without finishing: the class only.
/// tokio's `JoinError` of a panic carries the panic's message, free text from the app's
/// code that may hold request data, and Laravel logs an error's whole cause chain, so
/// the error is dropped here and only the class goes on (#253).
#[derive(Debug, Clone, Copy)]
enum TaskEnded {
    Panicked,
    Cancelled,
}

impl TaskEnded {
    fn of(panicked: bool) -> Self {
        if panicked {
            Self::Panicked
        } else {
            Self::Cancelled
        }
    }
}

impl std::fmt::Display for TaskEnded {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Panicked => "panicked",
            Self::Cancelled => "was cancelled",
        })
    }
}

/// A receiver's task that panicked (in a deduper, say) or was cancelled, as Laravel
/// reports it: a fixed text and no source.
#[derive(Debug)]
struct ReceiverFailed(TaskEnded);

impl std::fmt::Display for ReceiverFailed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "the webhook receiver {}", self.0)
    }
}

impl std::error::Error for ReceiverFailed {}

#[cfg(all(test, any(feature = "personal", feature = "acquiring")))]
mod tests {
    use super::*;

    #[test]
    fn same_secret_needs_every_byte_and_the_length() {
        assert!(same_secret(b"abcdef", b"abcdef"));
        assert!(!same_secret(b"abcdef", b"abcdeg"));
        assert!(!same_secret(b"abcdef", b"Abcdef"));
        assert!(!same_secret(b"abcdef", b"abcde"));
        assert!(!same_secret(b"abcdef", b"abcdefg"));
        assert!(!same_secret(b"abcdef", b""));
        assert!(!same_secret(b"", b"a"));
        assert!(same_secret(b"", b""));
        // A guess that is the secret padded with zero bytes is not the secret.
        assert!(!same_secret(b"ab", b"ab\0"));
        assert!(!same_secret(b"ab\0", b"ab"));
    }

    #[cfg(feature = "personal")]
    #[test]
    fn the_personal_route_is_the_prefix_and_a_parameter() {
        assert_eq!(
            PERSONAL_ROUTE,
            format!("{PERSONAL_PATH_PREFIX}/{{{SECRET_PARAMETER}}}")
        );
        let secret = Secret::from("s".repeat(32));
        let path = personal_path(&secret);
        assert_eq!(
            path.expose_secret(),
            format!("/webhooks/monobank/personal/{}", "s".repeat(32))
        );
        assert_eq!(format!("{path:?}"), "***");
    }

    #[cfg(feature = "acquiring")]
    #[test]
    fn the_acquiring_route_is_the_prefix_and_a_parameter() {
        assert_eq!(
            ACQUIRING_ROUTE,
            format!("{ACQUIRING_PATH_PREFIX}/{{{SECRET_PARAMETER}}}")
        );
        let secret = Secret::from("s".repeat(32));
        let path = acquiring_path(&secret);
        assert_eq!(
            path.expose_secret(),
            format!("/webhooks/monobank/acquiring/{}", "s".repeat(32))
        );
        assert_eq!(format!("{path:?}"), "***");
    }
}
