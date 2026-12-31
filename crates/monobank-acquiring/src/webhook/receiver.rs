//! The receiver: key, signature, body, freshness, redeliveries, in one call.

use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use http::HeaderMap;
use jiff::Timestamp;
use monobank_core::report;
use monobank_core::webhook::{
    BankKey, DEFAULT_LEASE, DEFAULT_MAX_BODY_BYTES, DEFAULT_MIN_REFRESH_INTERVAL, Deduper,
    Delivery, KeyCache, KeyUnavailable, MemoryDeduper, Pending, WebhookError, check_body_size,
    check_lease,
};
use monobank_core::webhook::{Deliveries, NoticeHook, Origin, WebhookNotice, within_limit};
use monobank_core::{BoxFuture, InvalidRequest, Result, SignatureError};
use tokio::time::Instant;
use tracing::Level;

use super::key::WebhookKey;
use super::unparsed::WebhookEvent;
use super::verify::XSign;
use crate::client::Client;
use crate::invoice::Invoice;

/// How long a delivery waits for the bank's key unless told otherwise: 3 s.
///
/// The bank documents no time limit for the answer; the personal API's is 5 s, and the
/// rest of it is for your handler.
pub const DEFAULT_KEY_TIMEOUT: Duration = Duration::from_secs(3);

/// The bound a claim (after up to `key_timeout` for the key) must end within. The
/// acquiring docs give no timing for the bank's attempts; this is the personal API's
/// first redelivery, so a claim left by a crash is gone before an attempt that soon.
const CLAIM_BOUND: Duration = Duration::from_secs(60);

/// What [`ReceiverBuilder::on_rejected`] keeps.
type RejectionHook = Arc<dyn Fn(&WebhookError) + Send + Sync + 'static>;

/// The key and when the fetch that got it started: a key fetched after a webhook
/// arrived is the bank's key of that moment, so a signature that fails with it is not
/// the bank's.
struct StampedKey {
    key: WebhookKey,
    fetch_started: Instant,
}

/// Receives acquiring webhooks: checks the size and the bank's signature, reads the
/// invoice (or gives a signed body it cannot read as [`WebhookEvent::Unparsed`]),
/// optionally sets aside old ones, filters the bank's redeliveries, and says
/// what to answer.
///
/// The bank posts the invoice to the `webHookUrl` given with
/// [`InvoiceRequest::webhook_url`](crate::invoice::InvoiceRequest::webhook_url) (and the
/// other payment calls) at each change of its status, signed with `X-Sign`
/// ([portal](https://monobank.ua/api-docs/acquiring/dev/webhooks)). Give the receiver
/// the request's headers and its body **as it came** (the bytes, not re-encoded JSON):
///
/// - **Recommended:** [`handle`](Self::handle), one call that runs your closure on a
///   new state of an invoice; if the closure succeeds, the state is confirmed, and if
///   it fails, the state is released and the answer is 500, so a redelivery
///   is processed. With the `axum` feature, `into_router` gives a ready axum router
///   built on it.
/// - [`receive`](Self::receive) returns a [`Pending`] invoice for you to process; then
///   [`confirm`](Pending::confirm) it when that succeeded, or
///   [`release`](Pending::release) it before answering with an error when it failed.
///
/// **One run at a time.** A repeat of a state that comes while the first delivery is
/// handled waits for it, as long as its own request lives, and gets its result: 200 if
/// the handler succeeded, a run of its own if it failed.
/// A direct [`handle`](Self::handle) or [`receive`](Self::receive) does not see its request
/// end, so it waits 3 s at most from its start, then returns
/// [`WebhookError::InProgress`] (503); another state of the same object, too. Two states of one invoice are handled one after the other, so a handler
/// that reads and writes the invoice does not run twice at once for it; this orders
/// nothing: compare [`modified_date`](Invoice::modified_date).
/// A state that was handled but that the deduper could not record is
/// remembered, the last 1024 of them, and not handled again.
///
/// All that holds inside one process, and for a [`Pending`] from `receive` only until its
/// lease ends. Between processes, and across a restart, there is
/// the deduper alone: a new state is claimed there for a lease
/// ([`dedup_lease`](ReceiverBuilder::dedup_lease), 30 s), and a delivery of it to
/// another process while the lease holds is answered 503
/// ([`WebhookError::InProgress`]).
/// Acquiring may retry a delivery that did not get a 200.
/// If processing stops before confirmation, the lease expires and the receiver
/// can process a later attempt.
///
/// **Run `handle` and `receive` in a task of their own** (`tokio::spawn`, then await
/// the handle), as `into_router` does. When the bank stops waiting for the answer,
/// most frameworks drop the request's future, which stops your processing halfway;
/// the state is then processed again on a later attempt, after the lease. A spawned
/// task runs to the end whatever happens to the request.
///
/// Answer the bank with 200 when they succeed (a duplicate too), and with
/// [`WebhookError::status`] when they fail. The acquiring docs name only `POST`, so
/// `into_router` answers other methods, `GET` and `HEAD` too, with 405 and
/// `Allow: POST`.
///
/// **The webhook, not the redirect, is the source of truth.** The buyer's browser may
/// never come back to `redirectUrl`, and anyone can open that URL; only a signed webhook
/// (or [`Client::invoice_status`](crate::Client::invoice_status)) says an invoice is
/// paid. Before acting on one, match its `invoiceId` to the one your own
/// [`create_invoice`](crate::Client::create_invoice) returned, then the amount and the
/// currency; a matching `reference` alone is never enough. The signature shows that the
/// bank sent the event, not that it is about your shop. Webhooks may come out of order (`success` before
/// `processing`): keep the state with the later
/// [`modified_date`](Invoice::modified_date). **Not every expired invoice sends a
/// webhook**: the docs for `invoice/create` promise one only for a hold not finalized in
/// time and for an unpaid invoice created with `saveCardData`, and those for
/// `payment-direct` and `wallet/payment` promise none. For the rest ask with
/// [`Client::poll_invoice`](crate::Client::poll_invoice) or
/// [`Client::invoice_status`](crate::Client::invoice_status).
///
/// The bank tries a delivery that got no 200 again: the docs say up to 3 attempts in
/// one place and up to 3 retries in another, and give no timing. So a delivery the
/// receiver cannot handle now (503) may be the last one; reconcile with
/// [`Client::statement`](crate::Client::statement) or `invoice_status`.
///
/// | Step | Fails with | Status |
/// |---|---|---|
/// | (`into_router`, `into_actix_resource` or [`Receiver::refuse_incomplete_body`], while the body is read) The body arrived whole | [`WebhookError::IncompleteBody`] | 408 |
/// | The body is at most [`max_body_bytes`](ReceiverBuilder::max_body_bytes) | [`WebhookError::TooLarge`] | 413 |
/// | `X-Sign` is there and is base64 of a DER signature | [`WebhookError::Signature`] | 401 |
/// | The bank's key, fetched with `GET /api/merchant/pubkey` the first time | [`WebhookError::KeyUnavailable`] | 503 |
/// | The signature matches the body | [`WebhookError::Signature`], or [`WebhookError::KeyUnavailable`] (see below) | 401 or 503 |
/// | The body is read; one that is not an invoice goes on as [`WebhookEvent::Unparsed`] | none | |
/// | Its `modifiedDate` is within [`max_age`](ReceiverBuilder::max_age), if set; an older one is [`Delivery::Stale`] (not claimed, the handler of `handle` does not run) | none | 200 |
/// | No other process is handling the state, and the request did not end, nor a direct call's 3 s, while it waited for this one ([`Deduper`]) | [`WebhookError::InProgress`] | 503 |
/// | The deduper's store answers | [`WebhookError::Deduper`] | 503 |
/// | Your handler (in `handle`) | [`WebhookError::Handler`] | 500 |
///
/// Every failure of `handle`, `receive` and `into_router` is logged as a `tracing`
/// event with its variant and status only (no body, URL, id or error text): `debug`
/// for what anyone on the internet can cause (401, 408, 413, and the 503s of a key it
/// cannot get and of a state in progress), `warn` for the rest (a failed deduper,
/// a failed handler; a failed fetch of the key is a `warn` of its own). To count or
/// alert on them, give [`on_rejected`](ReceiverBuilder::on_rejected).
///
/// The key: acquiring webhooks name no key, so a signature that fails is the only sign
/// that the bank changed its key, and anyone can POST to the URL with a made-up
/// signature. So the receiver fetches the key again after a failed signature at most
/// once per 30 s ([`min_key_refresh_interval`](ReceiverBuilder::min_key_refresh_interval);
/// 5 s after a failed fetch),
/// one fetch at a time, and the fetch is not cancelled when the request that started it
/// goes away (core's [`KeyCache`]): forged requests can neither make it call the bank
/// often nor keep it from fetching. A signature that fails is answered:
///
/// - 401 if the key it was checked with was fetched after the request arrived: that is
///   the bank's key of now, so the signature is not the bank's;
/// - 503 if the receiver could not get such a key (the refresh is throttled, failed,
///   or took longer than [`key_timeout`](ReceiverBuilder::key_timeout)): the webhook may
///   be the bank's after a change of key, and the bank's next attempt is checked with
///   the new key. A forged request that started a refresh just before the bank changed
///   its key therefore delays genuine webhooks by at most one interval; it cannot make
///   them fail as forged. The bank's attempts are signed anew: when it changed its key
///   on 2026-11-25, its repeated deliveries came signed with the new key (monobank's
///   developer chat), so only the current key is needed. monobank's support said on
///   2026-12-23 that the key has changed once so far, recently, and advised planning
///   for it (the answer did not name the API).
///
/// The key is fetched from the host the receiver runs on, with the merchant's token.
/// From addresses the bank takes for a proxy, a VPS or a script platform it answers
/// `GET /api/merchant/pubkey` with HTTP 400 `VPN_BLOCKED` (Apps Script, Cloudflare
/// Workers and Hetzner were reported in the developer chat; noted 2026-12-17). There
/// the receiver cannot get the key, and every webhook is answered 503: run it on a host
/// the bank accepts, or check a fetch from it before you rely on it.
///
/// Redeliveries are recognised by the state of the invoice (see
/// [`DedupKey for Invoice`](Invoice#impl-DedupKey-for-Invoice)) with a [`MemoryDeduper`]
/// of 100 000 states unless you give another [`Deduper`]. It forgets everything
/// when the process restarts; then a redelivery is processed twice, and a webhook
/// someone captured can be replayed (webhooks carry no one-time token). In production
/// use a persistent one shared by all instances, and keep the state with the later
/// `modifiedDate`, which makes a replay harmless.
///
/// Cheap to clone (an [`Arc`] inside); clones share the key and the deduper.
/// `Send + Sync + 'static`, needs no framework: make one when the app starts and put it
/// into your framework's state. See the [module docs](super) for axum and Laravel for
/// Rust.
///
/// ```no_run
/// use monobank_acquiring::Client;
/// use monobank_acquiring::invoice::InvoiceStatus;
/// use monobank_acquiring::webhook::{Receiver, WebhookEvent};
///
/// # async fn run(headers: monobank_acquiring::webhook::HeaderMap, body: Vec<u8>) {
/// let client = Client::new(std::env::var("MONO_ACQUIRING_TOKEN").unwrap_or_default());
/// let receiver = Receiver::new(client);
///
/// // In the POST handler of your framework:
/// let result = receiver
///     .handle(&headers, &body, |event| async move {
///         match event {
///             WebhookEvent::Invoice(invoice) if invoice.status == InvoiceStatus::Success => {
///                 println!("{} paid: {}", invoice.invoice_id, invoice.amount());
///             }
///             // Signed, but not readable: store `body()` and alert someone.
///             WebhookEvent::Unparsed(event) => eprintln!("{}", event.report()),
///             _ => {}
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
#[doc(alias = "webHookUrl")]
#[doc(alias = "X-Sign")]
pub struct Receiver {
    inner: Arc<Inner>,
}

struct Inner {
    keys: KeyCache<StampedKey>,
    deliveries: Deliveries,
    /// Zero for none.
    handler_timeout: Duration,
    max_body: usize,
    body_timeout: Duration,
    key_timeout: Duration,
    max_age: Option<Duration>,
    on_rejected: Option<RejectionHook>,
    /// How reports of undocumented behaviour leave: the client's proxy.
    via: report::Via,
}

impl fmt::Debug for Receiver {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Receiver")
            .field("keys", &self.inner.keys)
            .field("dedup_lease", &self.inner.deliveries.lease())
            .field("handler_timeout", &self.inner.handler_timeout)
            .field("max_body_bytes", &self.inner.max_body)
            .field("body_timeout", &self.inner.body_timeout)
            .field("key_timeout", &self.inner.key_timeout)
            .field("max_age", &self.inner.max_age)
            .field("on_rejected", &self.inner.on_rejected.is_some())
            .finish_non_exhaustive()
    }
}

impl Receiver {
    /// A receiver with the defaults: the key fetched with `client` (the merchant's), a
    /// [`MemoryDeduper`] with a 30 s lease, a body limit of 1 MiB, no age limit. Does no I/O: the key is
    /// fetched by the first delivery.
    ///
    /// The key is fetched through `client`, so its base URL, HTTP client and retries
    /// apply; it must reach the bank's own `/api/merchant/pubkey`. Its rate limiter, if it
    /// has one, does not cover this call: after a failed fetch the repeat would wait out
    /// the limiter's interval while deliveries are answered 503. The receiver itself
    /// fetches the key at most once per
    /// [`min_key_refresh_interval`](ReceiverBuilder::min_key_refresh_interval) (plus the
    /// client's repeats of a failed request).
    #[must_use]
    pub fn new(client: Client) -> Self {
        Self::from_builder(Self::builder(client))
    }

    /// A builder to change the defaults: the deduper and its lease, the body limit, the
    /// age limit, how the key is refreshed.
    ///
    /// ```
    /// use std::sync::Arc;
    /// use std::time::Duration;
    ///
    /// use monobank_acquiring::Client;
    /// use monobank_acquiring::webhook::{MemoryDeduper, Receiver};
    ///
    /// # fn run() -> monobank_acquiring::Result<()> {
    /// let receiver = Receiver::builder(Client::new("merchant token"))
    ///     .deduper(Arc::new(MemoryDeduper::with_capacity(50_000)))
    ///     .max_body_bytes(256 * 1024)
    ///     .max_age(Duration::from_secs(24 * 3600))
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
            min_refresh: DEFAULT_MIN_REFRESH_INTERVAL,
            key_timeout: DEFAULT_KEY_TIMEOUT,
            max_age: None,
            on_rejected: None,
            on_notice: None,
        }
    }

    fn from_builder(builder: ReceiverBuilder) -> Self {
        // Past the client's rate limiter: a fetch repeated after a failure would wait there
        // longer than the cache gives a fetch, and no key would come. The cache allows one
        // fetch per `min_key_refresh_interval`.
        let client = builder.client.without_rate_limiter();
        Self::with_fetch(builder, move || {
            let client = client.clone();
            Box::pin(async move { client.webhook_key().await })
        })
    }

    /// The receiver with `fetch` as the way to get the key: the bank in production, a
    /// fake one in tests.
    fn with_fetch<F>(builder: ReceiverBuilder, fetch: F) -> Self
    where
        F: Fn() -> BoxFuture<'static, Result<WebhookKey>> + Send + Sync + 'static,
    {
        let via = builder.client.report_via().clone();
        let keys = KeyCache::new(move || {
            // Taken when the cache starts the fetch, not when it ends: a key whose fetch
            // started after a request arrived is the bank's key of that moment.
            let fetch_started = Instant::now();
            let key = fetch();
            Box::pin(async move {
                let key = key.await?;
                Ok(BankKey::new(StampedKey { key, fetch_started }))
            })
        })
        .min_refresh_interval(builder.min_refresh);
        let dedup = builder
            .dedup
            .unwrap_or_else(|| Arc::new(MemoryDeduper::new()));
        Self {
            inner: Arc::new(Inner {
                keys,
                deliveries: Deliveries::new(dedup, builder.lease, "acquiring", builder.on_notice),
                handler_timeout: builder.handler_timeout,
                max_body: builder.max_body,
                body_timeout: builder.body_timeout,
                key_timeout: builder.key_timeout,
                max_age: builder.max_age,
                on_rejected: builder.on_rejected,
                via,
            }),
        }
    }

    /// Checks a delivery and runs `handler` on its event, once per state of an invoice:
    /// the recommended way to receive.
    ///
    /// `headers` and `body` are those of the bank's POST, the body as it came. Returns
    /// `Ok` for a new state your handler processed (the state is then confirmed), for a
    /// redelivery of one already processed, and for a state older than
    /// [`max_age`](ReceiverBuilder::max_age) (in the last two the handler does not
    /// run): answer all with 200. To see old states, use [`receive`](Self::receive).
    /// If the handler fails, the state is released and the result is
    /// [`WebhookError::Handler`] (500), so a redelivery runs the handler
    /// again. A delivery that comes
    /// while another one of the state is being handled waits for its result; it gets
    /// [`WebhookError::InProgress`] (503) if another process handles it. The handler runs inside the
    /// request: answer quickly, put long work on a queue, and keep it well inside the
    /// [lease](ReceiverBuilder::dedup_lease).
    ///
    /// States may come out of order: compare [`modified_date`](Invoice::modified_date)
    /// with the one you stored before you apply a state.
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
    /// use monobank_acquiring::webhook::{HeaderMap, Receiver, WebhookError, WebhookEvent};
    ///
    /// # async fn store(_: &WebhookEvent) -> Result<(), std::io::Error> { Ok(()) }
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
    ///             .handle(&headers, &body, |event| async move { store(&event).await })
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
        F: FnOnce(WebhookEvent) -> Fut,
        Fut: Future<Output = std::result::Result<(), E>>,
        E: Into<Box<dyn std::error::Error + Send + Sync + 'static>>,
    {
        let limit = self.inner.handler_timeout;
        let handler = |event| within_limit(limit, handler, event);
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
        F: FnOnce(WebhookEvent) -> Fut,
        Fut: Future<Output = std::result::Result<(), E>>,
        E: Into<Box<dyn std::error::Error + Send + Sync + 'static>>,
    {
        let result: std::result::Result<(), WebhookError> = async {
            let (event, seen) = self.verified_event(headers, body).await?;
            if event.as_invoice().is_some_and(|i| self.is_stale(i)) {
                return Ok(());
            }
            let origin = origin.with_sighting(seen);
            self.inner.deliveries.handle(event, origin, handler).await
        }
        .await;
        result.inspect_err(|error| self.rejected(error))
    }

    /// Checks a delivery and returns its invoice, for full control over what follows.
    /// Prefer [`handle`](Self::handle), which does the rest in one call.
    ///
    /// - [`Delivery::New`] holds a verified event as a [`Pending`]: the deduper has
    ///   claimed its state for the [lease](ReceiverBuilder::dedup_lease). When your
    ///   processing succeeded, call [`pending.confirm()`](Pending::confirm), so later
    ///   deliveries are duplicates; when it failed, call
    ///   [`pending.release()`](Pending::release) before answering with an error, so
    ///   the bank's redelivery is processed. What the SDK could not read, or did not know,
    ///   is reported by `confirm` ([`monobank_core::report`]), so an unreadable state you
    ///   always release is never reported.
    /// - [`Delivery::Duplicate`]: a redelivery of a state already processed.
    /// - [`Delivery::Stale`] holds the bare invoice, older than
    ///   [`max_age`](ReceiverBuilder::max_age): it was not claimed, so there is nothing
    ///   to confirm or release; reconcile it or ignore it.
    ///
    /// Answer all three with 200. A `Pending` dropped without confirm or release is
    /// safe: the claim holds until the lease runs out, deliveries until then are
    /// answered 503, and the one after is processed again. Run `receive` and the
    /// processing in a task of their own (`tokio::spawn`), so a request the framework
    /// drops does not stop them halfway.
    ///
    /// # Errors
    ///
    /// [`WebhookError`]; its [`status`](WebhookError::status) is the answer. See the
    /// table on [`Receiver`]. [`WebhookError::InProgress`] when another process, or
    /// a `Pending` dropped before its lease ended, holds the claim.
    ///
    /// While a [`Pending`] lives, other deliveries of the state, and other states of the
    /// invoice,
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
    /// use monobank_acquiring::invoice::Invoice;
    /// use monobank_acquiring::webhook::{
    ///     Delivery, HeaderMap, Receiver, WebhookError, WebhookEvent,
    /// };
    ///
    /// # async fn save(_: &WebhookEvent) -> Result<(), std::io::Error> { Ok(()) }
    /// # async fn check_later(_: &Invoice) {}
    /// async fn on_post(
    ///     receiver: &Receiver,
    ///     headers: &HeaderMap,
    ///     body: &[u8],
    /// ) -> Result<(), WebhookError> {
    ///     let pending = match receiver.receive(headers, body).await? {
    ///         Delivery::New(pending) => pending,
    ///         Delivery::Duplicate => return Ok(()), // already processed
    ///         Delivery::Stale(invoice) => {
    ///             check_later(&invoice).await; // e.g. against `invoice_status`
    ///             return Ok(());
    ///         }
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
    ) -> std::result::Result<Delivery<Pending<WebhookEvent>, Invoice>, WebhookError> {
        let origin = self.inner.deliveries.direct();
        let result: std::result::Result<_, WebhookError> = async {
            let (event, seen) = self.verified_event(headers, body).await?;
            let event = match event {
                WebhookEvent::Invoice(invoice) if self.is_stale(&invoice) => {
                    return Ok(Delivery::Stale(invoice));
                }
                event => event,
            };
            // The core claim never makes a stale delivery: its `Stale` holds `Infallible`.
            let origin = origin.with_sighting(seen);
            let claimed = self.inner.deliveries.receive(event, origin).await?;
            Ok(match claimed {
                Delivery::New(pending) => Delivery::New(pending),
                Delivery::Duplicate => Delivery::Duplicate,
            })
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
    /// # use monobank_acquiring::webhook::Receiver;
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
    /// use monobank_acquiring::Client;
    /// use monobank_acquiring::webhook::Receiver;
    ///
    /// let receiver = Receiver::new(Client::new("merchant token"));
    /// // Your server stopped reading the body at the receiver's limit:
    /// let refusal = receiver.refuse_too_large();
    /// assert_eq!(refusal.status(), 413);
    /// # Ok::<_, monobank_acquiring::Error>(())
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
    /// [`WebhookError::IncompleteBody`], 408. Not 200, so the bank tries the delivery
    /// again (the docs: up to 3 attempts in all).
    ///
    /// For a host that reads the body itself, as
    /// [`refuse_too_large`](Self::refuse_too_large): logged and given to
    /// [`on_rejected`](ReceiverBuilder::on_rejected). `into_router` (feature `axum`) and
    /// `into_actix_resource` (feature `actix-web`) call this themselves.
    ///
    /// ```
    /// use monobank_acquiring::Client;
    /// use monobank_acquiring::webhook::Receiver;
    ///
    /// let receiver = Receiver::new(Client::new("merchant token"));
    /// // The connection broke while your server read the body:
    /// let refusal = receiver.refuse_incomplete_body();
    /// assert_eq!(refusal.status(), 408);
    /// # Ok::<_, monobank_acquiring::Error>(())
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
                "monobank: an acquiring webhook was rejected"
            );
        } else {
            tracing::debug!(
                variant,
                status,
                "monobank: an acquiring webhook was rejected"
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

    /// The bank's key the receiver holds now, if it has fetched one. Does no I/O.
    #[must_use]
    pub fn cached_key(&self) -> Option<WebhookKey> {
        self.inner.keys.cached().map(|key| key.key().key)
    }

    /// Whether `invoice` is older than `max_age`, if one is set.
    fn is_stale(&self, invoice: &Invoice) -> bool {
        let age = self
            .inner
            .max_age
            .and_then(|max_age| stale_age(invoice, max_age));
        if let Some(age) = age {
            self.inner.deliveries.notify(&WebhookNotice::stale(age));
        }
        age.is_some()
    }

    /// The check that needs no body, for the ready routes and the Laravel ones: whether
    /// `X-Sign` is there and can be a signature. Then the body is read and given to
    /// [`handle`](Self::handle), which checks it. An error is the answer; it is logged and
    /// given to `on_rejected` here.
    ///
    /// # Errors
    /// [`WebhookError::Signature`].
    #[doc(hidden)]
    pub fn __check_head(&self, headers: &HeaderMap) -> std::result::Result<(), WebhookError> {
        signature_of(headers)
            .map(drop)
            .map_err(WebhookError::from)
            .inspect_err(|error| self.rejected(error))
    }

    /// Size, signature and parsing; everything but the age and the deduper.
    async fn verified_event(
        &self,
        headers: &HeaderMap,
        body: &[u8],
    ) -> std::result::Result<(WebhookEvent, Option<report::Sighting>), WebhookError> {
        let arrived = Instant::now();
        check_body_size(body, self.inner.max_body)?;
        // Before the key: a request that cannot verify must not cause a fetch.
        let x_sign = signature_of(headers)?;
        // `None`: a `key_timeout` past what `Instant` holds, which means no limit.
        let deadline = arrived.checked_add(self.inner.key_timeout);
        let keys = &self.inner.keys;

        let key = within(deadline, keys.get()).await?;
        if let Err(error) = x_sign.verify(&key.key().key, body) {
            if key.key().fetch_started >= arrived {
                return Err(error.into());
            }
            let fresh = within(deadline, keys.refresh_after_failure(&key)).await?;
            // No newer key now (throttled, or the fetch failed): the webhook may be the
            // bank's, signed with a key it switched to; 503 makes the bank try again,
            // where 401 would call it forged.
            if Arc::ptr_eq(&fresh, &key) {
                return Err(KeyUnavailable::new().into());
            }
            if let Err(error) = x_sign.verify(&fresh.key().key, body) {
                return Err(if fresh.key().fetch_started >= arrived {
                    error.into()
                } else {
                    KeyUnavailable::new().into()
                });
            }
        }
        // The same bytes that verified, never before: a forged body is not read, is not
        // reported and gets no key. Signed: what the SDK cannot read, or reads with a value
        // it does not know, is reported once the bank is answered (`monobank_core::report`:
        // names and JSON types only).
        let watch = report::DecodeWatch::start();
        let event = WebhookEvent::from_verified(body);
        let unknown = watch.saw_unknown();
        drop(watch);
        const WHERE: &str = "webhook:acquiring";
        let via = &self.inner.via;
        let seen = match &event {
            WebhookEvent::Invoice(_) => {
                report::Sighting::read::<Invoice>(WHERE, via, headers, body, unknown)
            }
            WebhookEvent::Unparsed(event) => {
                tracing::warn!(
                    reason = event.reason(),
                    "monobank: a signed acquiring webhook this SDK could not read is passed \
                     on as WebhookEvent::Unparsed"
                );
                Some(report::Sighting::unread::<Invoice>(
                    WHERE, via, headers, body,
                ))
            }
        };
        Ok((event, seen))
    }
}

/// Waits for the key until `deadline`; a fetch this delivery stops waiting for stays
/// in the cache, and the next delivery carries it on.
async fn within<K>(
    deadline: Option<Instant>,
    wait: impl Future<Output = std::result::Result<Arc<K>, KeyUnavailable>>,
) -> std::result::Result<Arc<K>, WebhookError> {
    let Some(deadline) = deadline else {
        return Ok(wait.await?);
    };
    match tokio::time::timeout_at(deadline, wait).await {
        Ok(key) => Ok(key?),
        Err(_elapsed) => Err(KeyUnavailable::new().into()),
    }
}

/// How old `invoice`'s `modifiedDate` is, if that is more than `max_age`. One without the date
/// is not: it is let through, with a `warn`.
fn stale_age(invoice: &Invoice, max_age: Duration) -> Option<Duration> {
    let Some(modified) = invoice.modified_date else {
        tracing::warn!(
            "monobank: an acquiring webhook without modifiedDate was let through (max_age)"
        );
        return None;
    };
    let age = Timestamp::now()
        .as_second()
        .saturating_sub(modified.as_second());
    let limit = i64::try_from(max_age.as_secs()).unwrap_or(i64::MAX);
    if age > limit {
        tracing::warn!(
            age_seconds = age,
            max_age_seconds = limit,
            "monobank: an acquiring webhook older than max_age was set aside as stale"
        );
        return u64::try_from(age).ok().map(Duration::from_secs);
    }
    None
}

/// The signature of a delivery, decoded: all that can be refused without the body and
/// the key.
fn signature_of(headers: &HeaderMap) -> std::result::Result<XSign, SignatureError> {
    XSign::parse(header(headers, "x-sign")?.ok_or(SignatureError::Missing)?)
}

/// A header as text: `None` if it is absent or empty.
fn header<'a>(
    headers: &'a HeaderMap,
    name: &str,
) -> std::result::Result<Option<&'a str>, SignatureError> {
    match headers.get(name) {
        None => Ok(None),
        Some(value) => match value.to_str() {
            Ok("") => Ok(None),
            Ok(text) => Ok(Some(text)),
            Err(_) => Err(SignatureError::Malformed),
        },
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
    min_refresh: Duration,
    key_timeout: Duration,
    max_age: Option<Duration>,
    on_rejected: Option<RejectionHook>,
    on_notice: Option<NoticeHook>,
}

impl fmt::Debug for ReceiverBuilder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // The client's token is a `Secret` and prints as `***`.
        f.debug_struct("ReceiverBuilder")
            .field("client", &self.client)
            .field("dedup_lease", &self.lease)
            .field("handler_timeout", &self.handler_timeout)
            .field("max_body_bytes", &self.max_body)
            .field("body_timeout", &self.body_timeout)
            .field("min_key_refresh_interval", &self.min_refresh)
            .field("key_timeout", &self.key_timeout)
            .field("max_age", &self.max_age)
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
    /// ([`MIN_LEASE`](monobank_core::webhook::MIN_LEASE) to
    /// [`MAX_LEASE`](monobank_core::webhook::MAX_LEASE)), checked by
    /// [`build`](Self::build). Default: [`DEFAULT_LEASE`] (30 s).
    ///
    /// While the lease holds, a delivery of the state to another process is answered 503
    /// ([`WebhookError::InProgress`]). When processing ends, the state is confirmed or
    /// released; if it never ends (a crash, a dropped request), the lease runs out and
    /// the next delivery is processed. Keep it longer than your handler
    /// takes: one that outlives it (logged as a `warn`) still runs once in this process,
    /// but another process may run the state too. The
    /// acquiring docs do not say when the bank tries again, so `build` holds it to the
    /// personal API's bound: the claim is made after the key, which can take up to
    /// [`key_timeout`](Self::key_timeout), and a lease plus key timeout of 60 s or more
    /// is refused (the defaults, 30 s + 3 s, are well inside). Under 1 s, a store's
    /// expiry (Redis `PX`) cannot hold it.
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

    /// The largest body accepted, in bytes. Default:
    /// [`DEFAULT_MAX_BODY_BYTES`] (1 MiB); an invoice with its basket is a few
    /// kilobytes.
    ///
    /// Set the same limit in your framework, so a larger body is refused while it is
    /// read rather than after; `Receiver::into_router` (feature `axum`) and
    /// `Receiver::into_actix_resource` (feature `actix-web`) do.
    ///
    /// A body over the limit is logged at `debug` only (anyone can send one), so a
    /// limit set too small shows up only through
    /// [`on_rejected`](Self::on_rejected) or `debug` logs.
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

    /// The shortest time between two fetches of the key. Default:
    /// [`DEFAULT_MIN_REFRESH_INTERVAL`] (30 s). After a fetch that failed the next one may
    /// start 5 s later, or after this interval if it is shorter; one that hangs is given up
    /// after 45 s, so that a later attempt of the bank gets a new one.
    ///
    /// Shorter picks up a new key of the bank sooner, but lets forged requests cause
    /// more calls to the bank with the merchant's token (and use up its rate limit).
    /// A genuine webhook that came inside the interval after the bank changed its key
    /// is answered 503 and checked again on the bank's next attempt.
    pub fn min_key_refresh_interval(mut self, interval: Duration) -> Self {
        self.min_refresh = interval;
        self
    }

    /// How long a delivery waits for the key to be fetched before it is answered 503.
    /// Default: [`DEFAULT_KEY_TIMEOUT`] (3 s). The fetch itself goes on for the next
    /// delivery.
    ///
    /// Together with [`dedup_lease`](Self::dedup_lease) it must stay under 60 s
    /// (checked by [`build`](Self::build)).
    pub fn key_timeout(mut self, timeout: Duration) -> Self {
        self.key_timeout = timeout;
        self
    }

    /// Sets aside a signed invoice whose `modifiedDate` is older than `max_age` by this
    /// machine's clock: it is answered 200, not recorded by the deduper, and comes out
    /// of [`receive`](Receiver::receive) as [`Delivery::Stale`]; the handler of
    /// [`handle`](Receiver::handle) does not run for it. An invoice without
    /// `modifiedDate` is let through as usual. Both are logged as a `warn` event, with
    /// the age only. Off by default.
    ///
    /// A signature proves the body came from the bank, not when: someone who captured
    /// a webhook can send it again. With a persistent deduper and states ordered by
    /// `modifiedDate` a replay changes nothing, so most receivers do not need this.
    ///
    /// **A genuine webhook delivered late is set aside too**: `modifiedDate` is when
    /// the invoice changed, not when the webhook was sent, and the bank's attempts are
    /// not timed in the docs. The 200 ends the bank's attempts, so check a stale state
    /// against [`Client::invoice_status`](crate::Client::invoice_status) (with
    /// `receive`), or catch it with reconciliation
    /// ([`Client::statement`](crate::Client::statement)). Use a generous limit (hours,
    /// not minutes).
    #[doc(alias = "modifiedDate")]
    pub fn max_age(mut self, max_age: Duration) -> Self {
        self.max_age = Some(max_age);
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
    /// the URL, [`WebhookError::KeyUnavailable`] for minutes is a key the receiver
    /// cannot fetch. Its `Display` is safe to log as long as your handler's and your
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
    /// use monobank_acquiring::Client;
    /// use monobank_acquiring::webhook::{Receiver, WebhookError};
    ///
    /// # fn run() -> monobank_acquiring::Result<()> {
    /// let forged = Arc::new(AtomicU64::new(0));
    /// let counter = Arc::clone(&forged);
    /// let receiver = Receiver::builder(Client::new("merchant token"))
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
    /// ([`WebhookNotice::NotReleased`]), an invoice
    /// older than [`max_age`](Self::max_age) ([`WebhookNotice::Stale`]). Unset by default; they are logged either way.
    ///
    /// It runs inside the delivery, as [`on_rejected`](Self::on_rejected): keep it quick
    /// and do not block in it. A panic in it is caught and logged.
    pub fn on_notice(mut self, hook: impl Fn(&WebhookNotice) + Send + Sync + 'static) -> Self {
        self.on_notice = Some(Arc::new(hook));
        self
    }

    /// Makes the receiver. Does no I/O: the key is fetched by the first delivery.
    ///
    /// # Errors
    ///
    /// [`Error::InvalidRequest`](monobank_core::Error::InvalidRequest), with a message
    /// that names the limit and why:
    ///
    /// - [`dedup_lease`](Self::dedup_lease) is outside 1 to 59 s;
    /// - `dedup_lease` plus [`key_timeout`](Self::key_timeout) is 60 s or more. The
    ///   claim is made after the key, which can take up to `key_timeout`, and should
    ///   end before the bank's next attempt.
    ///   The bound does not count what else comes before the claim's end: the wait for
    ///   another delivery of this process (3 s in a direct call, longer in a ready route)
    ///   and up to 2 s of the store. Leave room for them if you raise either.
    pub fn build(self) -> Result<Receiver> {
        check_lease(self.lease)?;
        if self.lease.saturating_add(self.key_timeout) >= CLAIM_BOUND {
            return Err(InvalidRequest::new(
                "the webhook dedup lease plus the key timeout must be under 60 seconds: \
                 the claim is made after the key is fetched and should end before the \
                 bank's next attempt",
            )
            .into());
        }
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
        F: FnOnce(WebhookEvent) -> Fut + Send + 'static,
        Fut: Future<Output = std::result::Result<(), E>> + Send + 'static,
        E: Into<Box<dyn std::error::Error + Send + Sync + 'static>> + Send + 'static,
    {
        let reporter = self.clone();
        let limit = self.inner.handler_timeout;
        let handler = move |event| within_limit(limit, handler, event);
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

    use super::{Receiver, WebhookEvent};

    impl Receiver {
        /// A ready [`axum::Router`] for the webhook URL: POST runs
        /// [`handle`](Self::handle) with `handler`.
        ///
        /// The route is `/`: mount it where `webHookUrl` points with
        /// [`Router::nest`]. A request whose `X-Sign` is missing or cannot be a
        /// signature is answered 401 without waiting for its body. Bodies over
        /// [`max_body_bytes`](super::ReceiverBuilder::max_body_bytes) are refused
        /// with 413 while they are read. A handler error answers 500 and the state is
        /// released, allowing a later retry; other failures answer
        /// [`WebhookError::status`](crate::webhook::WebhookError::status) with a short
        /// fixed text (503 for a delivery of
        /// a state another process is handling). A state older than
        /// [`max_age`](super::ReceiverBuilder::max_age) answers 200 without running the
        /// handler. Other methods, `GET` and `HEAD` too, get 405 with `Allow: POST`.
        /// `nest("/webhooks/monobank/acquiring/<secret>", ..)` answers that path but
        /// not the path with a trailing slash, so give `webHookUrl` without one.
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
        /// Each POST runs in a task of its own (`tokio::spawn`), so the handler finishes
        /// even when the bank stops waiting and axum drops the request, and is not
        /// stopped halfway. If the handler panics, the answer is 500 and the state is
        /// released, so a redelivery can run it again.
        ///
        /// Every failure (a body over the limit included) is logged with its variant
        /// and status, and given to
        /// [`on_rejected`](super::ReceiverBuilder::on_rejected) if set. A body cut off mid-request
        /// gets the same reporting and a 408 (`IncompleteBody`).
        ///
        /// Needs the `axum` feature.
        ///
        /// ```no_run
        /// use monobank_acquiring::Client;
        /// use monobank_acquiring::webhook::{Receiver, WebhookEvent};
        ///
        /// # async fn run() -> Result<(), Box<dyn std::error::Error>> {
        /// let client = Client::new(std::env::var("MONO_ACQUIRING_TOKEN")?);
        /// let webhook = Receiver::new(client).into_router(|event: WebhookEvent| async move {
        ///     match event {
        ///         WebhookEvent::Invoice(i) => println!("{} is {}", i.invoice_id, i.status),
        ///         WebhookEvent::Unparsed(event) => eprintln!("{}", event.report()),
        ///         _ => {}
        ///     }
        ///     Ok::<_, std::convert::Infallible>(())
        /// });
        /// // A path with a secret segment (see the module docs).
        /// let secret = std::env::var("MONOBANK_ACQUIRING_WEBHOOK_PATH_SECRET")?;
        /// let app =
        ///     axum::Router::new().nest(&format!("/webhooks/monobank/acquiring/{secret}"), webhook);
        /// # let _ = app;
        /// # Ok(())
        /// # }
        /// ```
        pub fn into_router<F, Fut, E>(self, handler: F) -> Router
        where
            F: Fn(WebhookEvent) -> Fut + Clone + Send + Sync + 'static,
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

#[cfg(test)]
mod tests {
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use base64::Engine as _;
    use base64::engine::general_purpose::STANDARD;
    use http::{HeaderValue, StatusCode};
    use monobank_core::{Error, InvalidRequest};
    use p256::ecdsa::signature::Signer as _;
    use p256::ecdsa::{Signature, SigningKey};

    use super::*;
    use crate::invoice::InvoiceStatus;

    /// The bank's key endpoint: the key it gives now (`None`: it fails), how long it
    /// takes, and how often it was asked.
    struct FakeBank {
        key: Mutex<Option<WebhookKey>>,
        delay: Mutex<Duration>,
        fetches: AtomicUsize,
    }

    impl FakeBank {
        fn new(signer: &SigningKey) -> Arc<Self> {
            Arc::new(Self {
                key: Mutex::new(Some(public(signer))),
                delay: Mutex::new(Duration::ZERO),
                fetches: AtomicUsize::new(0),
            })
        }

        fn rotate_to(&self, signer: &SigningKey) {
            *self.key.lock().unwrap() = Some(public(signer));
        }

        fn fail(&self) {
            *self.key.lock().unwrap() = None;
        }

        fn fetches(&self) -> usize {
            self.fetches.load(Ordering::SeqCst)
        }
    }

    fn signer(first: u8) -> SigningKey {
        let scalar: Vec<u8> = (first..first + 32).collect();
        SigningKey::from_slice(&scalar).unwrap()
    }

    fn public(signer: &SigningKey) -> WebhookKey {
        WebhookKey::from_verifying_key(*signer.verifying_key())
    }

    fn receiver_with(
        bank: &Arc<FakeBank>,
        configure: impl FnOnce(ReceiverBuilder) -> ReceiverBuilder,
    ) -> Receiver {
        let bank = Arc::clone(bank);
        let builder = configure(Receiver::builder(Client::new("secret-merchant-token")));
        Receiver::with_fetch(builder, move || {
            let bank = Arc::clone(&bank);
            Box::pin(async move {
                bank.fetches.fetch_add(1, Ordering::SeqCst);
                let delay = *bank.delay.lock().unwrap();
                tokio::time::sleep(delay).await;
                let key = *bank.key.lock().unwrap();
                key.ok_or_else(|| Error::from(InvalidRequest::new("the bank is down")))
            })
        })
    }

    fn receiver(bank: &Arc<FakeBank>) -> Receiver {
        receiver_with(bank, |builder| builder)
    }

    fn invoice_body(status: &str, modified: &str) -> Vec<u8> {
        format!(
            r#"{{"invoiceId":"p2_9ZgpZVsl3","status":"{status}","amount":4200,"ccy":980,"modifiedDate":"{modified}"}}"#
        )
        .into_bytes()
    }

    fn paid() -> Vec<u8> {
        invoice_body("success", "2026-12-16T10:01:00Z")
    }

    fn signed(signer: &SigningKey, body: &[u8]) -> HeaderMap {
        let signature: Signature = signer.sign(body);
        let mut headers = HeaderMap::new();
        let value = STANDARD.encode(signature.to_der().as_bytes());
        headers.insert("x-sign", HeaderValue::from_str(&value).unwrap());
        headers
    }

    /// Handles a delivery with a handler that counts its runs; the status answered.
    async fn deliver(
        receiver: &Receiver,
        headers: &HeaderMap,
        body: &[u8],
        runs: &AtomicUsize,
    ) -> StatusCode {
        let result = receiver
            .handle(headers, body, |event| async move {
                let invoice = event.as_invoice().expect("an invoice");
                assert_eq!(invoice.invoice_id.as_str(), "p2_9ZgpZVsl3");
                runs.fetch_add(1, Ordering::SeqCst);
                Ok::<_, std::convert::Infallible>(())
            })
            .await;
        match result {
            Ok(()) => StatusCode::OK,
            Err(error) => error.status(),
        }
    }

    #[test]
    fn is_clone_send_sync_static_and_hides_the_token() {
        fn assert_traits<T: Clone + Send + Sync + 'static>() {}
        assert_traits::<Receiver>();
        let builder = Receiver::builder(Client::new("secret-merchant-token"));
        assert!(!format!("{builder:?}").contains("secret-merchant-token"));
        let receiver = builder.build().unwrap();
        assert!(!format!("{receiver:?}").contains("secret-merchant-token"));
    }

    #[tokio::test(start_paused = true)]
    async fn a_valid_delivery_runs_the_handler_once_and_redeliveries_do_not() {
        let bank_key = signer(1);
        let bank = FakeBank::new(&bank_key);
        let receiver = receiver(&bank);
        let runs = AtomicUsize::new(0);
        let body = paid();
        let headers = signed(&bank_key, &body);
        assert_eq!(
            deliver(&receiver, &headers, &body, &runs).await,
            StatusCode::OK
        );
        assert_eq!(
            deliver(&receiver, &headers, &body, &runs).await,
            StatusCode::OK
        );
        assert_eq!(runs.load(Ordering::SeqCst), 1);
        assert_eq!(bank.fetches(), 1);
        assert_eq!(receiver.cached_key(), Some(public(&bank_key)));

        // Another state in the same second is new (go-monobank-sdk took it for a
        // redelivery).
        let other = invoice_body("processing", "2026-12-16T10:01:00Z");
        let headers = signed(&bank_key, &other);
        assert_eq!(
            deliver(&receiver, &headers, &other, &runs).await,
            StatusCode::OK
        );
        assert_eq!(runs.load(Ordering::SeqCst), 2);
    }

    /// The key's fetch hangs from the first delivery on: that one is answered 503 after
    /// `key_timeout`, and the bank's repeat about 60 s later is accepted, with no key
    /// held before and with one the bank has replaced.
    #[tokio::test(start_paused = true)]
    async fn a_fetch_that_hangs_costs_one_delivery_not_the_repeat() {
        for repeat in [58, 60, 61, 63, 64, 66] {
            for replaced in [false, true] {
                let (old, new) = (signer(1), signer(101));
                let bank = FakeBank::new(&old);
                let receiver = receiver(&bank);
                let runs = AtomicUsize::new(0);
                let body = paid();
                if replaced {
                    let first = invoice_body("processing", "2026-12-16T10:00:00Z");
                    let headers = signed(&old, &first);
                    let status = deliver(&receiver, &headers, &first, &runs).await;
                    assert_eq!(status, StatusCode::OK);
                    tokio::time::advance(DEFAULT_MIN_REFRESH_INTERVAL).await;
                }
                let before = runs.load(Ordering::SeqCst);
                bank.rotate_to(&new);
                *bank.delay.lock().unwrap() = Duration::from_secs(24 * 3600);
                let headers = signed(&new, &body);
                let start = Instant::now();
                let status = deliver(&receiver, &headers, &body, &runs).await;
                assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
                assert_eq!(start.elapsed(), DEFAULT_KEY_TIMEOUT);
                assert_eq!(runs.load(Ordering::SeqCst), before);

                *bank.delay.lock().unwrap() = Duration::ZERO;
                tokio::time::sleep_until(start + Duration::from_secs(repeat)).await;
                let status = deliver(&receiver, &headers, &body, &runs).await;
                assert_eq!(status, StatusCode::OK, "repeat at {repeat} s, {replaced}");
                assert_eq!(runs.load(Ordering::SeqCst), before + 1);
            }
        }
    }

    #[tokio::test(start_paused = true)]
    async fn bad_requests_are_refused_without_fetching_the_key() {
        let bank_key = signer(1);
        let bank = FakeBank::new(&bank_key);
        let small = receiver_with(&bank, |b| b.max_body_bytes(64));
        let runs = AtomicUsize::new(0);
        let body = paid();
        // Oversized.
        let headers = signed(&bank_key, &body);
        assert_eq!(
            deliver(&small, &headers, &body, &runs).await,
            StatusCode::PAYLOAD_TOO_LARGE
        );
        let receiver = receiver(&bank);
        // No signature, an empty one, one that is not a DER signature.
        let mut bad = vec![HeaderMap::new()];
        for value in ["", "not base64!", "AAAA"] {
            let mut headers = HeaderMap::new();
            headers.insert("x-sign", HeaderValue::from_str(value).unwrap());
            bad.push(headers);
        }
        let mut binary = HeaderMap::new();
        binary.insert("x-sign", HeaderValue::from_bytes(b"\xff\xfe").unwrap());
        bad.push(binary);
        for headers in &bad {
            assert_eq!(
                deliver(&receiver, headers, &body, &runs).await,
                StatusCode::UNAUTHORIZED
            );
        }
        assert_eq!(bank.fetches(), 0);
        assert_eq!(runs.load(Ordering::SeqCst), 0);
    }

    /// It is handed on whole, once, whatever its age: it has no date to tell.
    #[tokio::test(start_paused = true)]
    async fn a_signed_body_that_is_not_an_invoice_is_unparsed() {
        let bank_key = signer(1);
        let bank = FakeBank::new(&bank_key);
        let receiver = receiver_with(&bank, |b| b.max_age(Duration::from_secs(60)));
        let body = br#"{"invoiceId":"","status":"success","amount":1,"ccy":980}"#;
        let headers = signed(&bank_key, body);
        let Delivery::New(pending) = receiver.receive(&headers, body).await.unwrap() else {
            panic!("new");
        };
        let WebhookEvent::Unparsed(event) = pending.event() else {
            panic!("an invoice without an id");
        };
        assert_eq!(event.body(), body);
        assert_eq!(event.reason(), "invoiceId: empty");
        pending.confirm().await;
        assert!(matches!(
            receiver.receive(&headers, body).await,
            Ok(Delivery::Duplicate)
        ));
    }

    /// What the models take for no data is that in a webhook too, once its signature is
    /// checked: an id, a status or a currency that says nothing makes it no invoice, any
    /// other odd value is `None`.
    async fn verified(body: &str) -> WebhookEvent {
        let bank_key = signer(1);
        let bank = FakeBank::new(&bank_key);
        let receiver = receiver(&bank);
        // Another's signature first: nothing is said of the body.
        let forged = receiver
            .receive(&signed(&signer(50), body.as_bytes()), body.as_bytes())
            .await;
        assert_eq!(forged.err().map(|e| e.status().as_u16()), Some(401));
        let delivery = receiver
            .receive(&signed(&bank_key, body.as_bytes()), body.as_bytes())
            .await;
        let Ok(Delivery::New(pending)) = delivery else {
            panic!("{body}");
        };
        pending.event().clone()
    }

    async fn unparsed_reason(body: &str) -> String {
        match verified(body).await {
            WebhookEvent::Unparsed(event) => {
                assert_eq!(event.body(), body.as_bytes());
                event.reason().to_owned()
            }
            event => panic!("{event:?}"),
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_signed_currency_of_0_is_unparsed() {
        let body = r#"{"invoiceId":"i","status":"success","amount":1,"ccy":0}"#;
        assert_eq!(
            unparsed_reason(body).await,
            "ccy: a value of the right type that could not be read"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_signed_blank_status_is_unparsed() {
        let body = r#"{"invoiceId":"i","status":" ","amount":1,"ccy":980}"#;
        assert_eq!(unparsed_reason(body).await, "status: empty");
    }

    #[tokio::test(start_paused = true)]
    async fn a_signed_blank_id_is_unparsed() {
        let body = r#"{"invoiceId":" ","status":"success","amount":1,"ccy":980}"#;
        assert_eq!(unparsed_reason(body).await, "invoiceId: empty");
    }

    /// Not a stale event either: it has no date to tell its age by.
    #[tokio::test(start_paused = true)]
    async fn a_signed_date_in_the_year_1_is_no_date() {
        let body = r#"{"invoiceId":"i","status":"success","amount":1,"ccy":980,
            "createdDate":"0001-01-01T00:00:00Z","modifiedDate":"0001-01-01T00:00:00Z"}"#;
        let event = verified(body).await;
        let invoice = event.as_invoice().expect("an invoice");
        assert_eq!((invoice.created_date, invoice.modified_date), (None, None));

        let bank_key = signer(1);
        let receiver = receiver_with(&FakeBank::new(&bank_key), |b| {
            b.max_age(Duration::from_secs(60))
        });
        let headers = signed(&bank_key, body.as_bytes());
        assert!(matches!(
            receiver.receive(&headers, body.as_bytes()).await,
            Ok(Delivery::New(_))
        ));
    }

    #[tokio::test(start_paused = true)]
    async fn a_signed_unreadable_fee_loses_nothing_else() {
        let body = r#"{"invoiceId":"i","status":"success","amount":1,"ccy":980,
            "paymentInfo":{"fee":"x","agentFee":{},"rrn":"060189181768"}}"#;
        let event = verified(body).await;
        let invoice = event.as_invoice().expect("an invoice");
        let info = invoice.payment_info.as_ref().expect("paymentInfo");
        assert_eq!((info.fee, info.agent_fee), (None, None));
        assert!(info.rrn.is_some());
    }

    #[tokio::test(start_paused = true)]
    async fn forged_requests_cannot_make_the_receiver_call_the_bank_often() {
        let bank_key = signer(1);
        let attacker = signer(50);
        let bank = FakeBank::new(&bank_key);
        let receiver = receiver(&bank);
        let runs = AtomicUsize::new(0);
        let body = paid();
        let forged = signed(&attacker, &body);

        // The first one fetches the key: checked with the bank's key of now, it is
        // forged.
        assert_eq!(
            deliver(&receiver, &forged, &body, &runs).await,
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(bank.fetches(), 1);
        for round in 0..3 {
            // A flood inside the interval: no fetch, and 503 (the receiver cannot
            // tell them from the bank's webhooks with a new key).
            for _ in 0..100 {
                tokio::time::advance(Duration::from_millis(250)).await;
                assert_eq!(
                    deliver(&receiver, &forged, &body, &runs).await,
                    StatusCode::SERVICE_UNAVAILABLE
                );
            }
            assert_eq!(bank.fetches(), 1 + round);
            tokio::time::advance(Duration::from_secs(6)).await;
            // After the interval one of them refreshes, and is 401.
            assert_eq!(
                deliver(&receiver, &forged, &body, &runs).await,
                StatusCode::UNAUTHORIZED
            );
            assert_eq!(bank.fetches(), 2 + round);
        }
        // The bank's own webhook goes through all along.
        let genuine = signed(&bank_key, &body);
        assert_eq!(
            deliver(&receiver, &genuine, &body, &runs).await,
            StatusCode::OK
        );
        assert_eq!(runs.load(Ordering::SeqCst), 1);
        assert_eq!(bank.fetches(), 4);
    }

    #[tokio::test(start_paused = true)]
    async fn a_rotated_key_is_fetched_on_the_first_failed_signature() {
        let old = signer(1);
        let new = signer(101);
        let bank = FakeBank::new(&old);
        let receiver = receiver(&bank);
        let runs = AtomicUsize::new(0);
        let first = invoice_body("processing", "2026-12-16T10:00:00Z");
        assert_eq!(
            deliver(&receiver, &signed(&old, &first), &first, &runs).await,
            StatusCode::OK
        );

        bank.rotate_to(&new);
        tokio::time::advance(Duration::from_secs(31)).await;
        let body = paid();
        assert_eq!(
            deliver(&receiver, &signed(&new, &body), &body, &runs).await,
            StatusCode::OK
        );
        assert_eq!(runs.load(Ordering::SeqCst), 2);
        assert_eq!(bank.fetches(), 2);
        assert_eq!(receiver.cached_key(), Some(public(&new)));
    }

    #[tokio::test(start_paused = true)]
    async fn a_forged_request_before_a_rotation_does_not_make_genuine_webhooks_forged() {
        let old = signer(1);
        let new = signer(101);
        let attacker = signer(50);
        let bank = FakeBank::new(&old);
        let receiver = receiver(&bank);
        let runs = AtomicUsize::new(0);
        let body = paid();
        let first = invoice_body("processing", "2026-12-16T10:00:00Z");
        assert_eq!(
            deliver(&receiver, &signed(&old, &first), &first, &runs).await,
            StatusCode::OK
        );

        // The attacker starts a refresh, which arms the throttle (go-monobank-sdk then
        // answered the bank's webhooks with the new key 401 for 30 s).
        tokio::time::advance(Duration::from_secs(40)).await;
        let forged = signed(&attacker, &body);
        assert_eq!(
            deliver(&receiver, &forged, &body, &runs).await,
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(bank.fetches(), 2);

        // The bank changes its key and delivers inside the throttle: 503, not 401.
        bank.rotate_to(&new);
        tokio::time::advance(Duration::from_secs(5)).await;
        let genuine = signed(&new, &body);
        assert_eq!(
            deliver(&receiver, &genuine, &body, &runs).await,
            StatusCode::SERVICE_UNAVAILABLE
        );
        // The attacker keeps sending; whoever comes first after the interval
        // refreshes, and the key it gets is the bank's new one.
        for _ in 0..20 {
            tokio::time::advance(Duration::from_secs(1)).await;
            assert_ne!(
                deliver(&receiver, &forged, &body, &runs).await,
                StatusCode::OK
            );
        }
        assert!(bank.fetches() <= 3, "fetches: {}", bank.fetches());
        tokio::time::advance(Duration::from_secs(10)).await;
        assert_ne!(
            deliver(&receiver, &forged, &body, &runs).await,
            StatusCode::OK
        );
        // The bank's next attempt verifies.
        assert_eq!(
            deliver(&receiver, &genuine, &body, &runs).await,
            StatusCode::OK
        );
        assert_eq!(runs.load(Ordering::SeqCst), 2);
        assert_eq!(bank.fetches(), 3);
    }

    #[tokio::test(start_paused = true)]
    async fn no_key_yet_is_503_and_a_failed_fetch_is_not_retried_inside_the_interval() {
        let bank_key = signer(1);
        let bank = FakeBank::new(&bank_key);
        bank.fail();
        let receiver = receiver(&bank);
        let runs = AtomicUsize::new(0);
        let body = paid();
        let headers = signed(&bank_key, &body);
        for _ in 0..10 {
            assert_eq!(
                deliver(&receiver, &headers, &body, &runs).await,
                StatusCode::SERVICE_UNAVAILABLE
            );
        }
        // go-monobank-sdk fetched again for every request while the key endpoint failed.
        assert_eq!(bank.fetches(), 1);
        bank.rotate_to(&bank_key);
        tokio::time::advance(Duration::from_secs(31)).await;
        assert_eq!(
            deliver(&receiver, &headers, &body, &runs).await,
            StatusCode::OK
        );
        assert_eq!(bank.fetches(), 2);
    }

    #[tokio::test(start_paused = true)]
    async fn a_slow_key_is_503_after_the_timeout_and_the_fetch_goes_on() {
        let bank_key = signer(1);
        let bank = FakeBank::new(&bank_key);
        *bank.delay.lock().unwrap() = Duration::from_secs(10);
        let receiver = receiver(&bank);
        let runs = AtomicUsize::new(0);
        let body = paid();
        let headers = signed(&bank_key, &body);
        let started = Instant::now();
        assert_eq!(
            deliver(&receiver, &headers, &body, &runs).await,
            StatusCode::SERVICE_UNAVAILABLE
        );
        assert_eq!(started.elapsed(), DEFAULT_KEY_TIMEOUT);
        tokio::time::advance(Duration::from_secs(8)).await;
        assert_eq!(
            deliver(&receiver, &headers, &body, &runs).await,
            StatusCode::OK
        );
        assert_eq!(bank.fetches(), 1);
    }

    /// The key is the bank's when an unchanged client fetched it; the reports of a client
    /// the app redirected or adjusted are held.
    #[test]
    fn reports_are_held_unless_the_key_is_the_banks() {
        let via = |client: Client| format!("{:?}", Receiver::new(client).inner.via);
        assert!(via(Client::new("token")).contains("held: None"));
        let elsewhere = Client::builder("token")
            .base_url("http://127.0.0.1:9")
            .build()
            .unwrap();
        let elsewhere = via(elsewhere);
        assert!(elsewhere.contains("base URL is overridden"), "{elsewhere}");
        #[cfg(feature = "reqwest-0_13")]
        {
            let adjusted = Client::builder("token")
                .configure_reqwest_0_13(|http| http)
                .build()
                .unwrap();
            let adjusted = via(adjusted);
            assert!(adjusted.contains("adjusted by the app"), "{adjusted}");
        }
    }

    #[tokio::test(start_paused = true)]
    async fn max_age_sets_old_invoices_aside_with_200_and_lets_undated_ones_through() {
        let bank_key = signer(1);
        let bank = FakeBank::new(&bank_key);
        let runs = AtomicUsize::new(0);
        let now = Timestamp::now();
        let old = invoice_body(
            "success",
            &(now - jiff::SignedDuration::from_hours(2)).to_string(),
        );
        let fresh = invoice_body(
            "hold",
            &(now - jiff::SignedDuration::from_mins(5)).to_string(),
        );
        let undated = br#"{"invoiceId":"p2_9ZgpZVsl3","status":"failure","amount":4200,"ccy":980}"#;

        let ages = Arc::new(Mutex::new(Vec::new()));
        let hook = Arc::clone(&ages);
        let strict = receiver_with(&bank, |b| {
            b.max_age(Duration::from_secs(3600))
                .on_notice(move |notice| match notice {
                    WebhookNotice::Stale { age, .. } => hook.lock().unwrap().push(age.as_secs()),
                    other => panic!("{other:?}"),
                })
        });
        // Not signed by the bank: refused, and no word of its age.
        let forged = signed(&signer(2), &old);
        let status = deliver(&strict, &forged, &old, &runs).await;
        assert!(status.is_client_error() || status.is_server_error());
        assert!(ages.lock().unwrap().is_empty());
        for body in [&old[..], &undated[..], &fresh[..]] {
            let headers = signed(&bank_key, body);
            assert_eq!(
                deliver(&strict, &headers, body, &runs).await,
                StatusCode::OK
            );
        }
        assert_eq!(runs.load(Ordering::SeqCst), 2, "the old one did not run");
        let seen = ages.lock().unwrap().clone();
        assert!(matches!(seen[..], [7200..7260]), "{seen:?}");

        // `receive` shows it, every time: the deduper does not record a stale state.
        let headers = signed(&bank_key, &old);
        for _ in 0..2 {
            let delivery = strict.receive(&headers, &old).await.unwrap();
            let Delivery::Stale(invoice) = delivery else {
                panic!("{delivery:?}");
            };
            assert_eq!(invoice.status, InvoiceStatus::Success);
        }

        let lenient = receiver(&bank);
        for body in [&old[..], &undated[..]] {
            let headers = signed(&bank_key, body);
            assert_eq!(
                deliver(&lenient, &headers, body, &runs).await,
                StatusCode::OK
            );
        }
        assert_eq!(runs.load(Ordering::SeqCst), 4);
    }

    #[tokio::test(start_paused = true)]
    async fn a_failed_handler_is_500_and_the_redelivery_runs_it_again() {
        let bank_key = signer(1);
        let bank = FakeBank::new(&bank_key);
        let receiver = receiver(&bank);
        let body = paid();
        let headers = signed(&bank_key, &body);
        let error = receiver
            .handle(&headers, &body, |_| async { Err("database down") })
            .await
            .unwrap_err();
        assert_eq!(error.status(), StatusCode::INTERNAL_SERVER_ERROR);
        let runs = AtomicUsize::new(0);
        assert_eq!(
            deliver(&receiver, &headers, &body, &runs).await,
            StatusCode::OK
        );
        assert_eq!(runs.load(Ordering::SeqCst), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn receive_claims_until_confirm_or_release_or_the_lease_ends() {
        let bank_key = signer(1);
        let bank = FakeBank::new(&bank_key);
        let receiver = receiver(&bank);
        let body = paid();
        let headers = signed(&bank_key, &body);
        let Delivery::New(pending) = receiver.receive(&headers, &body).await.unwrap() else {
            panic!("a first delivery is new");
        };
        let invoice = pending.event().as_invoice().unwrap();
        assert_eq!(invoice.status, InvoiceStatus::Success);

        // Before confirm: another delivery waits 3 s, then is 503.
        let second = receiver.receive(&headers, &body);
        let second = tokio::time::timeout(Duration::from_secs(4), second).await;
        assert!(matches!(second, Ok(Err(WebhookError::InProgress))));

        // Released: the next delivery is new again.
        pending.release().await.unwrap();
        let Delivery::New(pending) = receiver.receive(&headers, &body).await.unwrap() else {
            panic!("a released state is new again");
        };
        pending.confirm().await;
        assert!(
            receiver
                .receive(&headers, &body)
                .await
                .unwrap()
                .is_duplicate()
        );

        // Dropped without either: 503 while the lease holds, new after it.
        let other = invoice_body("reversed", "2026-12-16T10:05:00Z");
        let headers = signed(&bank_key, &other);
        let Delivery::New(claimed) = receiver.receive(&headers, &other).await.unwrap() else {
            panic!("new");
        };
        drop(claimed);
        tokio::time::advance(DEFAULT_LEASE - Duration::from_millis(1)).await;
        assert!(matches!(
            receiver.receive(&headers, &other).await,
            Err(WebhookError::InProgress)
        ));
        tokio::time::advance(Duration::from_millis(1)).await;
        let Delivery::New(_claimed) = receiver.receive(&headers, &other).await.unwrap() else {
            panic!("the lease ran out: new again");
        };
    }

    #[tokio::test(start_paused = true)]
    async fn every_rejection_reaches_on_rejected_and_answers_do_not() {
        let bank_key = signer(1);
        let bank = FakeBank::new(&bank_key);
        let seen = Arc::new(Mutex::new(Vec::new()));
        let hook_seen = Arc::clone(&seen);
        let store = Arc::new(MemoryDeduper::new());
        let another_instance = receiver_with(&bank, |b| b.deduper(Arc::clone(&store)));
        let receiver = receiver_with(&bank, |b| {
            b.deduper(store)
                .max_body_bytes(256)
                .on_rejected(move |error: &WebhookError| {
                    hook_seen
                        .lock()
                        .unwrap()
                        .push((error.log_name(), error.status().as_u16()));
                })
        });
        assert!(format!("{receiver:?}").contains("on_rejected: true"));
        let runs = AtomicUsize::new(0);
        let body = paid();

        // 401: no signature.
        deliver(&receiver, &HeaderMap::new(), &body, &runs).await;
        // 413.
        let huge = vec![b' '; 300];
        deliver(&receiver, &signed(&bank_key, &huge), &huge, &runs).await;
        // 503: another instance of the service is processing the state.
        let headers = signed(&bank_key, &body);
        let Delivery::New(pending) = another_instance.receive(&headers, &body).await.unwrap()
        else {
            panic!("new");
        };
        assert!(receiver.receive(&headers, &body).await.is_err());
        pending.release().await.unwrap();
        // 500: the handler failed.
        let failed = receiver
            .handle(&headers, &body, |_| async { Err("database down") })
            .await;
        assert!(failed.is_err());
        // 200s are not rejections: a new state, then its duplicate.
        for _ in 0..2 {
            assert_eq!(
                deliver(&receiver, &headers, &body, &runs).await,
                StatusCode::OK
            );
        }

        assert_eq!(
            *seen.lock().unwrap(),
            vec![
                ("Signature", 401),
                ("TooLarge", 413),
                ("InProgress", 503),
                ("Handler", 500),
            ]
        );
    }

    #[tokio::test(start_paused = true)]
    async fn without_a_hook_a_rejection_is_only_logged() {
        let bank_key = signer(1);
        let bank = FakeBank::new(&bank_key);
        let receiver = receiver(&bank);
        assert!(format!("{receiver:?}").contains("on_rejected: false"));
        let runs = AtomicUsize::new(0);
        assert_eq!(
            deliver(&receiver, &HeaderMap::new(), &paid(), &runs).await,
            StatusCode::UNAUTHORIZED
        );
    }

    #[tokio::test(start_paused = true)]
    async fn an_undated_invoice_is_handled_once_per_body() {
        let bank_key = signer(1);
        let bank = FakeBank::new(&bank_key);
        let receiver = receiver(&bank);
        let runs = AtomicUsize::new(0);
        let undated = |status: &str| {
            format!(r#"{{"invoiceId":"p2_9ZgpZVsl3","status":"{status}","amount":4200,"ccy":980}}"#)
                .into_bytes()
        };
        let success = undated("success");
        let headers = signed(&bank_key, &success);
        for _ in 0..2 {
            assert_eq!(
                deliver(&receiver, &headers, &success, &runs).await,
                StatusCode::OK
            );
        }
        assert_eq!(
            runs.load(Ordering::SeqCst),
            1,
            "two identical bodies: one claim"
        );

        let processing = undated("processing");
        let headers = signed(&bank_key, &processing);
        assert_eq!(
            deliver(&receiver, &headers, &processing, &runs).await,
            StatusCode::OK
        );
        assert_eq!(
            runs.load(Ordering::SeqCst),
            2,
            "another status: a claim of its own"
        );
    }

    #[test]
    fn build_checks_the_lease() {
        let builder = || Receiver::builder(Client::new("t"));
        assert!(builder().build().is_ok());
        for lease in [
            Duration::ZERO,
            Duration::from_millis(999),
            Duration::from_secs(60),
        ] {
            assert!(builder().dedup_lease(lease).build().is_err(), "{lease:?}");
        }
        let error = builder()
            .dedup_lease(Duration::from_secs(50))
            .key_timeout(Duration::from_secs(10))
            .build()
            .unwrap_err();
        assert!(error.to_string().contains("60 seconds"), "{error}");
        assert!(
            builder()
                .dedup_lease(Duration::from_secs(50))
                .key_timeout(Duration::from_secs(9))
                .build()
                .is_ok()
        );
    }
}
