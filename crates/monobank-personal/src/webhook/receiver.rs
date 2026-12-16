//! The receiver: key, signature, body, redeliveries, in one call.

use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use http::HeaderMap;
use k256::ecdsa::VerifyingKey;
use monobank_core::webhook::{
    BankKey, DEFAULT_LEASE, DEFAULT_MAX_BODY_BYTES, DEFAULT_MIN_REFRESH_INTERVAL, Deduper,
    Delivery, KeyCache, KeyUnavailable, MemoryDeduper, WebhookError, check_body_size, claim,
    confirm, handle_with, release,
};
use monobank_core::{Result, SignatureError};

use super::event::{WebhookEvent, parse};
use super::verify::XSign;
use crate::public::PublicClient;
use crate::server_key::ServerKey;

/// How long a delivery waits for the bank's key unless told otherwise: 3 s.
///
/// The bank gives the whole answer 5 s (the spec); the rest is for your handler.
pub const DEFAULT_KEY_TIMEOUT: Duration = Duration::from_secs(3);

/// Receives the personal API's webhook events: checks the size and the bank's
/// signature, reads the event, filters the bank's redeliveries, and says what to
/// answer.
///
/// Set the webhook's URL with [`Client::set_webhook`](crate::Client::set_webhook)
/// (`POST /personal/webhook`, [official
/// docs](https://api.monobank.ua/docs/index.html#tag/Kliyentski-personalni-dani/paths/~1personal~1webhook/post));
/// the bank then sends each new transaction as a POST there. Give the receiver the
/// request's headers and its body **as it came** (the bytes, not re-encoded JSON):
///
/// - [`handle`](Self::handle) runs your closure on a new event; if the closure
///   succeeds, the event is confirmed, and if it fails, the event is released and the
///   answer is 500, so the bank's redelivery is processed. The main way in.
/// - [`receive`](Self::receive) returns the event for you to process; then call
///   [`confirm`](Self::confirm) when that succeeded, or [`release`](Self::release)
///   before answering with an error when it failed.
/// - With the `axum` feature, `into_router` gives a ready axum router.
///
/// A new event is claimed in the deduper for a lease
/// ([`dedup_lease`](ReceiverBuilder::dedup_lease), 30 s): a delivery of the same event
/// while the lease holds is answered 503 ([`WebhookError::InProgress`]), and the bank
/// tries again later. If the processing never ends (the process crashed, the request
/// was dropped), the lease runs out and the bank's redelivery 60 s later is
/// processed: the event is not lost.
///
/// **Run `handle` and `receive` in a task of their own** (`tokio::spawn`, then await
/// the handle), as `into_router` does. The bank hangs up after 5 s, and most
/// frameworks then drop the request's future, which stops your processing halfway;
/// the event is processed again on the redelivery, after the lease. A spawned task
/// runs to the end whatever happens to the request.
///
/// Answer the bank with 200 when they succeed (a duplicate too), and with
/// [`WebhookError::status`] when they fail. Answer a **GET** to the same URL with 200
/// and nothing else: the bank sends one, unsigned, to check the URL when the webhook
/// is set (observed on 2026-12-16), and the spec requires 200.
///
/// What the bank does, as observed on 2026-12-16 (issue #7; the spec `v250818`
/// documents no signature on events): every event is signed, `X-Key-Id` names the key
/// of `GET /bank/sync`, and `X-Sign` is base64 of a raw `r||s` ECDSA signature over
/// SHA-256 of the body (see [`verify`](super::verify)). So the signature is
/// required: an unsigned POST is answered 401.
///
/// Every answer other than 200 within 5 s makes the bank deliver the event again after
/// 60 and 600 s, and after the third failure it switches the webhook off until it is
/// set again (the spec). That includes 401 and 400, which the bank's own events never
/// get unless something is wrong.
///
/// | Step | Fails with | Status |
/// |---|---|---|
/// | The body is at most [`max_body_bytes`](ReceiverBuilder::max_body_bytes) | [`WebhookError::TooLarge`] | 413 |
/// | `X-Sign` is there and is a signature | [`WebhookError::Signature`] | 401 |
/// | The bank's key, fetched with `GET /bank/sync` the first time and again when `X-Key-Id` names another key | [`WebhookError::KeyUnavailable`] | 503 |
/// | The signature matches the body; a mismatch while `X-Key-Id` names a key that could not be fetched yet is 503 (below) | [`WebhookError::Signature`] | 401 |
/// | The body is an event | [`WebhookError::InvalidBody`] | 400 |
/// | No other delivery of the event is being processed ([`Deduper`]) | [`WebhookError::InProgress`] | 503 |
/// | The deduper's store answers | [`WebhookError::Deduper`] | 503 |
/// | Your handler (in `handle`) | [`WebhookError::Handler`] | 500 |
///
/// The key: anyone can POST to the URL and name any key id, so the receiver fetches
/// the key at most once per 30 s ([`min_key_refresh_interval`](ReceiverBuilder::min_key_refresh_interval)),
/// one fetch at a time, and the fetch is not cancelled when the request that started
/// it goes away (core's [`KeyCache`]): a stranger can neither make it call the bank
/// often nor keep it from fetching.
///
/// Only the bank's current key is accepted (no grace period for a retired one). When
/// `X-Key-Id` names a key other than the one held, the receiver fetches the key again:
///
/// - if a fetch finished during the delivery, the held key is what the bank serves
///   now, and a signature it does not verify is 401 (a forgery, or an event signed with
///   a key the bank has retired);
/// - if no fetch could run (inside the 30 s throttle, the fetch failed, or it took
///   longer than [`key_timeout`](ReceiverBuilder::key_timeout)), the named key may be
///   the bank's new one: 503, so the bank tries again a minute later, when the receiver
///   can fetch. So requests naming made-up key ids, sent faster than one per 30 s,
///   show up as 503 in your monitoring, not only as 401.
///
/// A delivery waits for the key at most [`key_timeout`](ReceiverBuilder::key_timeout)
/// (3 s), then gets 503; the fetch goes on for the next one.
///
/// The key is always fetched with the receiver's own [`PublicClient`]
/// (`https://api.monobank.ua` unless you give another with
/// [`key_client`](ReceiverBuilder::key_client)), never through the client the
/// webhook was set with: whatever receives or registers events, the key that checks
/// them comes from the bank.
///
/// Redeliveries are recognised by the account and the transaction id (`account|id`;
/// see [`WebhookEvent`]'s `DedupKey`) with a [`MemoryDeduper`] of the last 10 000
/// events unless you give another [`Deduper`]. A processed event is a
/// [`Delivery::Duplicate`], answered 200. Never use `X-Sign` for this: one event
/// has several valid signatures. It forgets everything when the
/// process restarts; then a redelivery is processed twice, and an event someone
/// captured can be replayed (events carry no one-time token). In production use a
/// persistent one shared by all instances.
///
/// Cheap to clone (an [`Arc`] inside); clones share the key and the deduper.
/// `Send + Sync + 'static`, needs no framework: make one when the app starts and put
/// it into your framework's state. See the [module docs](super) for axum and Laravel
/// for Rust.
///
/// ```no_run
/// use monobank_personal::webhook::{Receiver, WebhookEvent};
///
/// # async fn run(headers: monobank_personal::webhook::HeaderMap, body: Vec<u8>) {
/// let receiver = Receiver::new();
///
/// // In the POST handler of your framework:
/// let result = receiver
///     .handle(&headers, &body, |event| async move {
///         if let WebhookEvent::StatementItem(event) = event {
///             println!("{} kopiyky", event.statement_item.amount);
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
#[doc(alias = "/personal/webhook")]
pub struct Receiver {
    inner: Arc<Inner>,
}

struct Inner {
    keys: KeyCache<ServerKey>,
    /// Only for `Debug`: the key cache holds its own clone inside the fetch closure.
    key_client: PublicClient,
    dedup: Arc<dyn Deduper>,
    lease: Duration,
    max_body: usize,
    key_timeout: Duration,
}

impl Default for Receiver {
    fn default() -> Self {
        Self::new()
    }
}

impl fmt::Debug for Receiver {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Receiver")
            .field("keys", &self.inner.keys)
            .field("key_client", &self.inner.key_client)
            .field("dedup_lease", &self.inner.lease)
            .field("max_body_bytes", &self.inner.max_body)
            .field("key_timeout", &self.inner.key_timeout)
            .finish_non_exhaustive()
    }
}

impl Receiver {
    /// A receiver with the defaults: the key from `https://api.monobank.ua`, a
    /// [`MemoryDeduper`], a body limit of 1 MiB. Does no I/O: the key is fetched by the
    /// first delivery.
    #[must_use]
    pub fn new() -> Self {
        Self::from_builder(Self::builder())
    }

    /// A builder to change the defaults: the deduper and its lease, the body limit, the
    /// client the key is fetched with, how the key is refreshed.
    ///
    /// ```
    /// use std::sync::Arc;
    ///
    /// use monobank_personal::webhook::{MemoryDeduper, Receiver};
    ///
    /// # fn run() -> monobank_personal::Result<()> {
    /// let receiver = Receiver::builder()
    ///     .deduper(Arc::new(MemoryDeduper::with_capacity(50_000)))
    ///     .max_body_bytes(256 * 1024)
    ///     .build()?;
    /// # let _ = receiver;
    /// # Ok(())
    /// # }
    /// ```
    pub fn builder() -> ReceiverBuilder {
        ReceiverBuilder {
            key_client: None,
            dedup: None,
            lease: DEFAULT_LEASE,
            max_body: DEFAULT_MAX_BODY_BYTES,
            min_refresh: DEFAULT_MIN_REFRESH_INTERVAL,
            key_timeout: DEFAULT_KEY_TIMEOUT,
        }
    }

    fn from_builder(builder: ReceiverBuilder) -> Self {
        let key_client = builder.key_client.unwrap_or_default();
        let fetch_client = key_client.clone();
        let keys = KeyCache::new(move || {
            let client = fetch_client.clone();
            Box::pin(async move {
                let key = client.server_key().await?;
                let id = key.key_id.as_str().to_owned();
                Ok(BankKey::new(key).with_id(id))
            })
        })
        .min_refresh_interval(builder.min_refresh);
        let dedup = builder
            .dedup
            .unwrap_or_else(|| Arc::new(MemoryDeduper::new()));
        Self {
            inner: Arc::new(Inner {
                keys,
                key_client,
                dedup,
                lease: builder.lease,
                max_body: builder.max_body,
                key_timeout: builder.key_timeout,
            }),
        }
    }

    /// Checks a delivery and runs `handler` on its event, once per event: the main way
    /// to receive.
    ///
    /// `headers` and `body` are those of the bank's POST, the body as it came. Returns
    /// `Ok` for a new event your handler processed (the event is then confirmed) and
    /// for a redelivery of one already processed (the handler does not run): answer
    /// both with 200. If the handler fails, the event is released and the result is
    /// [`WebhookError::Handler`] (500), so the bank's redelivery runs the handler
    /// again. A delivery that comes while another delivery of the event is being
    /// handled gets [`WebhookError::InProgress`] (503). The handler runs inside the
    /// request, within the bank's 5 s: put long work on a queue, and keep it well
    /// inside the [lease](ReceiverBuilder::dedup_lease).
    ///
    /// **If the returned future is dropped after the event was claimed** (the bank hung
    /// up after 5 s and the framework cancelled the request), the handler stops
    /// halfway; the claim holds until its lease runs out, and the bank's redelivery
    /// after that runs the handler again. Run the call in a task of its own, as below
    /// and as `into_router` does, so it finishes. A panic in the handler is not caught
    /// either; `into_router` releases the event then.
    ///
    /// # Errors
    ///
    /// [`WebhookError`]; its [`status`](WebhookError::status) is the answer. See the
    /// table on [`Receiver`].
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use monobank_personal::webhook::{HeaderMap, Receiver, WebhookError, WebhookEvent};
    ///
    /// # async fn store(_: &monobank_personal::StatementItem) -> Result<(), std::io::Error> { Ok(()) }
    /// async fn on_post(
    ///     receiver: Receiver,
    ///     headers: HeaderMap,
    ///     body: Vec<u8>,
    /// ) -> Result<(), WebhookError> {
    ///     // A task of its own: it runs to the end even if this request is cancelled.
    ///     tokio::spawn(async move {
    ///         receiver
    ///             .handle(&headers, &body, |event| async move {
    ///                 match event {
    ///                     WebhookEvent::StatementItem(event) => store(&event.statement_item).await,
    ///                     _ => Ok(()), // a type this SDK does not know yet
    ///                 }
    ///             })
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
        let event = self.verified_event(headers, body).await?;
        handle_with(&*self.inner.dedup, event, self.inner.lease, handler).await
    }

    /// Checks a delivery and returns its event, for full control over what follows.
    ///
    /// [`Delivery::New`] holds a verified event that the deduper has now claimed for
    /// the [lease](ReceiverBuilder::dedup_lease); [`Delivery::Duplicate`] is a
    /// redelivery of one already processed. Answer both with 200. Then:
    ///
    /// - when your processing of a new event succeeded, call
    ///   [`confirm`](Self::confirm), so later deliveries are duplicates;
    /// - when it failed, call [`release`](Self::release) before answering with an
    ///   error, so the bank's redelivery is processed.
    ///
    /// Without either, the claim holds until the lease runs out: deliveries until then
    /// are answered 503, and the one after is processed again. [`handle`](Self::handle)
    /// does all of this for you. Run `receive` and the processing in a task of their
    /// own (`tokio::spawn`), so a request the framework drops does not stop them
    /// halfway.
    ///
    /// # Errors
    ///
    /// [`WebhookError`]; its [`status`](WebhookError::status) is the answer. See the
    /// table on [`Receiver`]. [`WebhookError::InProgress`] when another delivery of the
    /// event holds its claim.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use monobank_personal::webhook::{Delivery, Receiver, WebhookError};
    ///
    /// # async fn save(_: &monobank_personal::webhook::WebhookEvent) -> Result<(), std::io::Error> { Ok(()) }
    /// async fn on_post(
    ///     receiver: &Receiver,
    ///     headers: &monobank_personal::webhook::HeaderMap,
    ///     body: &[u8],
    /// ) -> Result<(), WebhookError> {
    ///     let Delivery::New(event) = receiver.receive(headers, body).await? else {
    ///         return Ok(()); // a redelivery: already processed
    ///     };
    ///     if let Err(error) = save(&event).await {
    ///         receiver.release(&event).await?;
    ///         return Err(WebhookError::handler(error));
    ///     }
    ///     // Saved: answer 200 even if the deduper cannot record it right now.
    ///     let _ = receiver.confirm(&event).await;
    ///     Ok(())
    /// }
    /// ```
    pub async fn receive(
        &self,
        headers: &HeaderMap,
        body: &[u8],
    ) -> std::result::Result<Delivery<WebhookEvent>, WebhookError> {
        let event = self.verified_event(headers, body).await?;
        claim(&*self.inner.dedup, event, self.inner.lease).await
    }

    /// Marks an event [`receive`](Self::receive) returned as new as processed: the
    /// bank's later deliveries of it are [`Delivery::Duplicate`]. Call it when your
    /// processing succeeded.
    ///
    /// # Errors
    ///
    /// [`WebhookError::Deduper`] if the deduper's store fails. The event was
    /// processed, so answer 200 all the same; the claim holds until its lease runs out,
    /// and a redelivery after that (if the bank sends one) is processed again.
    pub async fn confirm(&self, event: &WebhookEvent) -> std::result::Result<(), WebhookError> {
        confirm(&*self.inner.dedup, event).await
    }

    /// Frees an event [`receive`](Self::receive) returned as new, so the bank's
    /// redelivery of it is processed: call it when processing the event failed, before
    /// answering with an error. A confirmed event stays confirmed.
    ///
    /// Call it within the [lease](ReceiverBuilder::dedup_lease): after the lease ran
    /// out, a redelivery may hold the event, and this would free its claim.
    ///
    /// # Errors
    ///
    /// [`WebhookError::Deduper`] if the deduper's store fails; the claim then holds
    /// until its lease runs out, and the redelivery after that is processed.
    pub async fn release(&self, event: &WebhookEvent) -> std::result::Result<(), WebhookError> {
        release(&*self.inner.dedup, event).await
    }

    /// The bank's key the receiver holds now, if it has fetched one. Does no I/O.
    #[must_use]
    pub fn cached_key(&self) -> Option<ServerKey> {
        self.inner.keys.cached().map(|key| key.key().clone())
    }

    /// Size, signature and parsing; everything but the deduper.
    async fn verified_event(
        &self,
        headers: &HeaderMap,
        body: &[u8],
    ) -> std::result::Result<WebhookEvent, WebhookError> {
        check_body_size(body, self.inner.max_body)?;
        // Before the key: a request that cannot verify must not cause a fetch.
        let x_sign = header(headers, "x-sign")?.ok_or(SignatureError::Missing)?;
        let x_sign = XSign::parse(x_sign)?;
        let key_id = header(headers, "x-key-id")?;
        let (key, fresh) = self.key(key_id).await?;
        if let Err(error) = x_sign.verify(&VerifyingKey::from(&key.key().public_key), body) {
            // Only the bank's current key is accepted (maintainer, 2026-12-16). If a
            // fetch finished during this delivery, the held key is the current one and
            // a webhook naming another is 401, whether forged or signed with a retired
            // key. If no fetch could run (throttled, failed), the named key may be the
            // bank's new one: 503, so the redelivery is checked after the throttle.
            if !fresh && key_id.is_some_and(|id| key.id() != Some(id)) {
                return Err(KeyUnavailable::new().into());
            }
            return Err(error.into());
        }
        // `headers` and `body` are only borrowed: after this point they are still the
        // bank's exact bytes and its `X-Sign` and `X-Key-Id`, as a relay that forwards
        // the event unchanged needs them.
        Ok(parse(body)?)
    }

    /// The key named `key_id`, or the cached one; waits at most `key_timeout`. The
    /// flag says whether a fetch finished during this call (by this delivery or another
    /// one it waited for): then the key is what the bank serves now.
    async fn key(
        &self,
        key_id: Option<&str>,
    ) -> std::result::Result<(Arc<BankKey<ServerKey>>, bool), WebhookError> {
        let keys = &self.inner.keys;
        // Every successful fetch makes a new `Arc`: a different one afterwards means a
        // fetch finished in between.
        let before = keys.cached();
        let wait = async {
            match key_id {
                Some(id) => keys.refresh_if(id).await,
                None => keys.get().await,
            }
        };
        // A fetch this delivery stops waiting for stays in the cache, and the next
        // delivery carries it on.
        match tokio::time::timeout(self.inner.key_timeout, wait).await {
            Ok(key) => {
                let key = key?;
                let fresh = before.is_none_or(|before| !Arc::ptr_eq(&before, &key));
                Ok((key, fresh))
            }
            Err(_elapsed) => Err(KeyUnavailable::new().into()),
        }
    }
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
    key_client: Option<PublicClient>,
    dedup: Option<Arc<dyn Deduper>>,
    lease: Duration,
    max_body: usize,
    min_refresh: Duration,
    key_timeout: Duration,
}

impl fmt::Debug for ReceiverBuilder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ReceiverBuilder")
            .field("key_client", &self.key_client)
            .field("dedup_lease", &self.lease)
            .field("max_body_bytes", &self.max_body)
            .field("min_key_refresh_interval", &self.min_refresh)
            .field("key_timeout", &self.key_timeout)
            .finish_non_exhaustive()
    }
}

impl ReceiverBuilder {
    /// Where redeliveries are remembered. Default: a [`MemoryDeduper`] of the last
    /// 10 000 events, lost when the process restarts.
    ///
    /// The keys it gets are the events' [`DedupKey`](monobank_core::webhook::DedupKey)
    /// (`account|id` for a transaction), never `X-Sign`, which differs between
    /// deliveries of one event.
    ///
    /// How long a processed event is remembered is the deduper's choice: the bank
    /// redelivers within about 11 minutes, so it must hold at least that long. In
    /// production, and with several instances of the service, give one over a store
    /// they share. To keep a handle to it, pass an [`Arc`] (it implements
    /// [`Deduper`] too).
    pub fn deduper(mut self, deduper: impl Deduper + 'static) -> Self {
        self.dedup = Some(Arc::new(deduper));
        self
    }

    /// How long a new event is claimed while it is processed. Default:
    /// [`DEFAULT_LEASE`] (30 s).
    ///
    /// While the lease holds, another delivery of the event is answered 503
    /// ([`WebhookError::InProgress`]). When processing ends, the event is confirmed or
    /// released; if it never ends (a crash, a dropped request), the lease runs out and
    /// the next delivery is processed. Keep it longer than your handler takes and
    /// shorter than the bank's first redelivery (60 s), or a claim left behind makes
    /// that redelivery fail too.
    #[doc(alias = "lease")]
    pub fn dedup_lease(mut self, lease: Duration) -> Self {
        self.lease = lease;
        self
    }

    /// The largest body accepted, in bytes. Default:
    /// [`DEFAULT_MAX_BODY_BYTES`] (1 MiB); an event is a few kilobytes.
    ///
    /// Set the same limit in your framework, so a larger body is refused while it is
    /// read rather than after; `Receiver::into_router` (feature `axum`) does.
    pub fn max_body_bytes(mut self, max: usize) -> Self {
        self.max_body = max;
        self
    }

    /// The client the bank's key is fetched with (`GET /bank/sync`). Default:
    /// [`PublicClient::new`], which asks `https://api.monobank.ua`.
    ///
    /// Give one for your own HTTP client (a proxy, timeouts), retries, a rate limiter,
    /// or a test server. It must reach the bank's own `/bank/sync`: the key decides
    /// which events are genuine, so never point it at anything that also forwards or
    /// receives events.
    pub fn key_client(mut self, client: PublicClient) -> Self {
        self.key_client = Some(client);
        self
    }

    /// The shortest time between two fetches of the key. Default:
    /// [`DEFAULT_MIN_REFRESH_INTERVAL`] (30 s).
    ///
    /// Shorter picks up a new key of the bank sooner, but lets forged requests cause
    /// more calls to the bank; a delivery that came inside the interval with a new key
    /// is answered 503 and delivered again a minute later anyway.
    pub fn min_key_refresh_interval(mut self, interval: Duration) -> Self {
        self.min_refresh = interval;
        self
    }

    /// How long a delivery waits for the key to be fetched before it is answered 503.
    /// Default: [`DEFAULT_KEY_TIMEOUT`] (3 s). The fetch itself goes on for the next
    /// delivery.
    pub fn key_timeout(mut self, timeout: Duration) -> Self {
        self.key_timeout = timeout;
        self
    }

    /// Makes the receiver. Does no I/O: the key is fetched by the first delivery.
    ///
    /// # Errors
    ///
    /// None of the options above can fail. The `Result` is there for options that
    /// check a value (such as the URLs of the planned webhook relay), so they can be
    /// added without changing this call.
    pub fn build(self) -> Result<Receiver> {
        Ok(Receiver::from_builder(self))
    }
}

#[cfg(feature = "axum")]
mod with_axum {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    use axum::Router;
    use axum::body::Bytes;
    use axum::extract::DefaultBodyLimit;
    use axum::routing::get;
    use http::{HeaderMap, StatusCode};
    use tokio::time::Instant;

    use super::Receiver;
    use crate::webhook::{WebhookError, WebhookEvent, parse};

    impl Receiver {
        /// A ready [`axum::Router`] for the webhook URL: GET answers 200 (the bank's
        /// check of the URL), POST runs [`handle`](Self::handle) with `handler`.
        ///
        /// The route is `/`: mount it where the webhook URL points with
        /// [`Router::nest`]. `nest("/monobank/webhook", ..)` answers
        /// `/monobank/webhook` but not `/monobank/webhook/`, so set the webhook's URL
        /// without the trailing slash. Bodies over
        /// [`max_body_bytes`](super::ReceiverBuilder::max_body_bytes) are refused
        /// with 413 while they are read. A handler error answers 500 and the event is
        /// released, so the bank delivers it again; other failures answer
        /// [`WebhookError::status`] with a short fixed text (503 for a delivery of an
        /// event another one is processing). Other methods get 405.
        ///
        /// Each POST runs in a task of its own (`tokio::spawn`), so the handler finishes
        /// even when the bank hangs up after 5 s and axum drops the request, and is not
        /// stopped halfway. If the handler panics, the answer is 500 and the event is
        /// released, so the redelivery runs it again.
        ///
        /// Needs the `axum` feature.
        ///
        /// ```no_run
        /// use monobank_personal::webhook::{Receiver, WebhookEvent};
        ///
        /// # async fn run() -> Result<(), Box<dyn std::error::Error>> {
        /// let webhook = Receiver::new().into_router(|event: WebhookEvent| async move {
        ///     if let Some(event) = event.as_statement_item() {
        ///         println!("{} kopiyky", event.statement_item.amount);
        ///     }
        ///     Ok::<_, std::convert::Infallible>(())
        /// });
        /// let app = axum::Router::new().nest("/monobank/webhook", webhook);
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
            let post = move |headers: HeaderMap, body: Bytes| {
                let receiver = self.clone();
                let handler = handler.clone();
                async move {
                    // Set when the handler is called, which is after the event was
                    // verified and claimed: only then is there anything to release.
                    let called = Arc::new(AtomicBool::new(false));
                    let flag = Arc::clone(&called);
                    // Before the claim, so it never says the lease holds when the
                    // deduper says it ran out.
                    let started = Instant::now();
                    let task = {
                        let receiver = receiver.clone();
                        let body = body.clone();
                        tokio::spawn(async move {
                            let handler = move |event| {
                                // Relaxed: the join below orders it before the load.
                                flag.store(true, Ordering::Relaxed);
                                handler(event)
                            };
                            receiver.handle(&headers, &body, handler).await
                        })
                    };
                    match task.await {
                        Ok(result) => result.map(|()| StatusCode::OK),
                        Err(join_error) => {
                            // The handler panicked: release the event, as `handle` does
                            // for an error. The answer is 500 either way; a deduper that
                            // cannot release leaves the claim until its lease runs out.
                            // After the lease a redelivery may hold the event: leave it.
                            if called.load(Ordering::Relaxed)
                                && started.elapsed() < receiver.inner.lease
                                && let Ok(event) = parse(&body)
                            {
                                let _ = receiver.release(&event).await;
                            }
                            Err(WebhookError::handler(join_error))
                        }
                    }
                }
            };
            Router::new()
                .route("/", get(async || StatusCode::OK).post(post))
                .layer(DefaultBodyLimit::max(limit))
        }
    }
}
