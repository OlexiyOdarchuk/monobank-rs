//! The bank's public key for webhooks, fetched once and refreshed under a throttle.

use std::fmt;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use tokio::time::Instant;

use crate::error::{Error, Result};
use crate::limit::BoxFuture;

/// How often the key may be fetched at most, unless the cache is told otherwise.
pub const DEFAULT_MIN_REFRESH_INTERVAL: Duration = Duration::from_secs(30);

/// How long after a failed fetch the next one may start, or the refresh interval if that
/// is shorter: with no key, or the wrong one, every webhook is refused meanwhile.
const FAILURE_PAUSE: Duration = Duration::from_secs(5);

/// How long one fetch may take, whoever waits for it: its connection, the client's own
/// timeout and the client's repeats all count. The bank sends a webhook again after 60 s
/// (personal), so a fetch that hangs from the first delivery must be over by then, with
/// [`FAILURE_PAUSE`]: 45 + 5 = 50 s. A longer one would cost that repeat too, two of the
/// bank's three attempts.
const FETCH_LIMIT: Duration = Duration::from_secs(45);

type Fetch<K> = dyn Fn() -> BoxFuture<'static, Result<BankKey<K>>> + Send + Sync;

/// A public key of the bank that signs webhooks, with the id the bank gives it.
///
/// `K` is the parsed key: a secp256k1 key for personal and corporate webhooks (from
/// `GET /bank/sync`), a P-256 key for acquiring ones (from `GET /api/merchant/pubkey`).
/// The id is what the bank sends in `X-Key-Id` (personal: `serverKeyId` of
/// `/bank/sync`); acquiring keys have none.
pub struct BankKey<K> {
    id: Option<String>,
    key: K,
}

impl<K> BankKey<K> {
    /// A key without an id.
    #[must_use]
    pub fn new(key: K) -> Self {
        Self { id: None, key }
    }

    /// The same key with the id the bank names it by in `X-Key-Id`.
    #[must_use]
    pub fn with_id(mut self, id: impl Into<String>) -> Self {
        self.id = Some(id.into());
        self
    }

    /// The id of the key, if the bank gives one.
    #[must_use]
    pub fn id(&self) -> Option<&str> {
        self.id.as_deref()
    }

    /// The key.
    #[must_use]
    pub fn key(&self) -> &K {
        &self.key
    }
}

impl<K> fmt::Debug for BankKey<K> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // `K` need not be `Debug`; the id is public (the bank sends it in every webhook).
        f.debug_struct("BankKey")
            .field("id", &self.id)
            .finish_non_exhaustive()
    }
}

/// The bank's public key, fetched when first needed and refreshed when the bank
/// rotates it, without letting forged webhooks turn into a flood of calls to the bank.
///
/// Anyone on the internet can send a request to a webhook URL. A receiver that fetched
/// the key again for every request it could not verify would make the bank's API the
/// target of the flood, and would soon be rate-limited by it. So the cache:
///
/// - fetches the key the first time it is asked for ([`get`](Self::get));
/// - fetches it again only when a request names another key id
///   ([`refresh_if`](Self::refresh_if)) or a signature did not verify with the cached
///   key ([`refresh_after_failure`](Self::refresh_after_failure));
/// - runs one fetch at a time: callers that need a fresh key while a fetch is running
///   wait for it and use its result;
/// - starts at most one fetch per [`min_refresh_interval`](Self::min_refresh_interval)
///   (default 30 s), or 5 s after one that failed; until then callers get the cached key at
///   once, even if it is stale;
/// - gives a fetch 45 s, and then counts it as failed;
/// - keeps the old key when a fetch fails (and logs a `warn` event with the error), so
///   the next allowed refresh tries again.
///
/// The receivers of the API crates hold one. Build your own for a receiver of your own,
/// with a fetch function that calls the bank. Nothing runs in the background: fetches
/// happen inside the calls. The running fetch belongs to the cache, not to the call that
/// started it: if that call is dropped (the client disconnected, a timeout fired), the
/// fetch stays and the next call that needs a fresh key carries it on. So a receiver
/// may wrap the key step in a short timeout (about 5 s, answered with 503) without
/// losing the fetch, and requests that disconnect cannot keep the key from being
/// fetched. Share the cache between tasks with an [`Arc`].
///
/// ```
/// use std::sync::Arc;
/// use monobank_core::webhook::{BankKey, KeyCache};
///
/// # #[derive(Clone)] struct BankClient;
/// # impl BankClient {
/// #     async fn server_key(&self) -> monobank_core::Result<(String, [u8; 65])> { Ok(("k1".into(), [4; 65])) }
/// # }
/// # #[tokio::main(flavor = "current_thread")]
/// # async fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let client = BankClient;
/// let keys = Arc::new(KeyCache::new(move || {
///     let client = client.clone();
///     Box::pin(async move {
///         let (id, point) = client.server_key().await?;
///         Ok(BankKey::new(point).with_id(id))
///     })
/// }));
///
/// // In the webhook handler: the key named by `X-Key-Id`, fetched again if it is new.
/// let key = keys.refresh_if("k1").await?;
/// assert_eq!(key.id(), Some("k1"));
/// # Ok(())
/// # }
/// ```
pub struct KeyCache<K> {
    fetch: Box<Fetch<K>>,
    min_interval: Duration,
    /// The key in use. A plain lock: it is held only to read or swap the `Arc`, never
    /// across an `await`, so verifying requests never wait for a fetch.
    current: Mutex<Option<Arc<BankKey<K>>>>,
    /// Held for the whole fetch, so only one runs and the others wait for its result.
    refresh: tokio::sync::Mutex<RefreshState<K>>,
}

struct RefreshState<K> {
    /// The fetch started and not finished yet. Kept here, not in the future of the
    /// call that started it, so a dropped call leaves it for the next one to drive:
    /// otherwise one request per interval that disconnects early would cancel every
    /// fetch and keep the cache empty.
    in_flight: Option<BoxFuture<'static, Result<BankKey<K>>>>,
    /// When the fetch in `in_flight` started.
    started: Instant,
    /// No fetch starts until this long after this moment.
    pause: Option<(Instant, Duration)>,
    /// Why the last fetch failed, while no fetch has succeeded since.
    last_error: Option<Arc<Error>>,
}

impl<K> RefreshState<K> {
    /// How long the running fetch may still take.
    fn time_left(&self, now: Instant) -> Duration {
        FETCH_LIMIT.saturating_sub(now.saturating_duration_since(self.started))
    }

    /// Ends a fetch that reached [`FETCH_LIMIT`] as failed at that moment, however much
    /// later somebody noticed.
    fn give_up(&mut self, pause: Duration) {
        tracing::warn!(
            "monobank: fetching the bank's webhook key took longer than 45 s and was given \
             up; keeping the previous key"
        );
        self.in_flight = None;
        self.last_error = None;
        self.pause = Some((self.started, FETCH_LIMIT + pause));
    }
}

impl<K> fmt::Debug for KeyCache<K> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let current = self.current();
        f.debug_struct("KeyCache")
            .field("key_id", &current.as_deref().and_then(BankKey::id))
            .field("has_key", &current.is_some())
            .field("min_refresh_interval", &self.min_interval)
            .finish_non_exhaustive()
    }
}

impl<K: Send + Sync + 'static> KeyCache<K> {
    /// An empty cache that gets the key by calling `fetch`.
    ///
    /// `fetch` is called inside [`get`](Self::get), [`refresh_if`](Self::refresh_if) and
    /// [`refresh_after_failure`](Self::refresh_after_failure), at most once per
    /// [`min_refresh_interval`](Self::min_refresh_interval). An error it returns is
    /// logged and kept for the callers that find no key.
    ///
    /// Callers that need a fresh key wait while it runs, and the bank waits only a few
    /// seconds for the answer to a webhook; callers may give up on their own (with a
    /// timeout) and the fetch goes on with the next one. A fetch still running after 45
    /// seconds is given up as failed, so that with the 5 seconds after a failure a new one
    /// can start before the bank's repeat, 60 s after the first delivery. If `fetch` or its future
    /// panics, the panic reaches the caller that was driving it, and the next allowed
    /// refresh starts a new fetch.
    #[must_use]
    pub fn new<F>(fetch: F) -> Self
    where
        F: Fn() -> BoxFuture<'static, Result<BankKey<K>>> + Send + Sync + 'static,
    {
        Self {
            fetch: Box::new(fetch),
            min_interval: DEFAULT_MIN_REFRESH_INTERVAL,
            current: Mutex::new(None),
            refresh: tokio::sync::Mutex::new(RefreshState {
                in_flight: None,
                started: Instant::now(),
                pause: None,
                last_error: None,
            }),
        }
    }

    /// The shortest time between the starts of two fetches. Default:
    /// [`DEFAULT_MIN_REFRESH_INTERVAL`] (30 s).
    ///
    /// A shorter one picks up a rotated key sooner, but lets forged requests cause more
    /// calls to the bank. A refresh missed now is made for a later webhook.
    ///
    /// After a fetch that failed the next one may start 5 s later, or after this interval
    /// if it is shorter. A fetch still running is not replaced before its 45 s are over,
    /// so a slow key endpoint gets time to answer even with a short interval.
    #[must_use]
    pub fn min_refresh_interval(mut self, interval: Duration) -> Self {
        self.min_interval = interval;
        self
    }

    /// The cached key, fetched first if there is none yet.
    ///
    /// # Errors
    ///
    /// [`KeyUnavailable`] if there is no key and none could be fetched: the fetch
    /// failed, or the last one started less than the minimum interval ago.
    pub async fn get(&self) -> std::result::Result<Arc<BankKey<K>>, KeyUnavailable> {
        self.refresh_when(|current| current.is_none()).await
    }

    /// The key named `key_id_seen`: the cached one if it has that id, otherwise the key
    /// fetched again (the bank rotated it).
    ///
    /// Call it with the `X-Key-Id` of a webhook. The id is not checked against
    /// anything: a forged request can name any id, which is why fetches are throttled.
    /// Inside the throttle, or when the fetch fails, the cached key is returned even
    /// though its id differs; verifying the signature with it then fails.
    ///
    /// # Errors
    ///
    /// [`KeyUnavailable`] if there is no key at all and none could be fetched.
    pub async fn refresh_if(
        &self,
        key_id_seen: &str,
    ) -> std::result::Result<Arc<BankKey<K>>, KeyUnavailable> {
        self.refresh_when(|current| {
            current.is_none_or(|key| key.id.as_deref() != Some(key_id_seen))
        })
        .await
    }

    /// A newer key than `failed`, which did not verify a signature: fetched again,
    /// unless another caller already replaced it.
    ///
    /// For APIs without key ids (acquiring), where a failed signature is the only sign
    /// of a rotated key. If the result is the same key (`Arc::ptr_eq(&result, failed)`:
    /// inside the throttle, or the fetch failed), there is no point verifying again.
    ///
    /// # Errors
    ///
    /// [`KeyUnavailable`] if there is no key at all and none could be fetched.
    pub async fn refresh_after_failure(
        &self,
        failed: &Arc<BankKey<K>>,
    ) -> std::result::Result<Arc<BankKey<K>>, KeyUnavailable> {
        // Pointer equality: the caller holds `failed`, so its address cannot be reused
        // by a newer key while we compare.
        self.refresh_when(|current| current.is_none_or(|key| Arc::ptr_eq(key, failed)))
            .await
    }

    /// The key without fetching anything, if one is cached.
    #[must_use]
    pub fn cached(&self) -> Option<Arc<BankKey<K>>> {
        self.current()
    }

    fn failure_pause(&self) -> Duration {
        FAILURE_PAUSE.min(self.min_interval)
    }

    async fn refresh_when(
        &self,
        stale: impl Fn(Option<&Arc<BankKey<K>>>) -> bool,
    ) -> std::result::Result<Arc<BankKey<K>>, KeyUnavailable> {
        let current = self.current();
        if !stale(current.as_ref()) {
            return current.ok_or_else(KeyUnavailable::never_fetched);
        }
        let mut state = self.refresh.lock().await;
        // Another caller may have refreshed while this one waited for the lock: its
        // result is what this one would fetch.
        let current = self.current();
        if !stale(current.as_ref()) {
            return current.ok_or_else(KeyUnavailable::never_fetched);
        }
        let now = Instant::now();
        // A fetch left behind by a dropped call is carried on, not started again, until
        // its limit: with a short interval and callers that time out, each caller would
        // otherwise throw away a fetch that was about to finish, and none would. Past the
        // limit it may hang forever, and its result, if it ever came, could be hours old.
        if state.in_flight.is_some() && state.time_left(now).is_zero() {
            state.give_up(self.failure_pause());
        }
        if state.in_flight.is_none() {
            if state
                .pause
                .is_some_and(|(since, pause)| now.saturating_duration_since(since) < pause)
            {
                return current.ok_or_else(|| KeyUnavailable::from_state(&state));
            }
            state.started = now;
            state.pause = Some((now, self.min_interval));
            state.in_flight = Some((self.fetch)());
        }
        let left = state.time_left(now);
        let result = {
            let slot = ClearOnPanic(&mut state.in_flight);
            // Never `None` here: it was just filled or found filled.
            let Some(fetch) = slot.0.as_mut() else {
                return current.ok_or_else(KeyUnavailable::never_fetched);
            };
            tokio::time::timeout(left, fetch.as_mut()).await
        };
        let Ok(result) = result else {
            state.give_up(self.failure_pause());
            return current.ok_or_else(KeyUnavailable::never_fetched);
        };
        state.in_flight = None;
        match result {
            Ok(key) => {
                let key = Arc::new(key);
                *self.current.lock().unwrap_or_else(PoisonError::into_inner) =
                    Some(Arc::clone(&key));
                state.last_error = None;
                Ok(key)
            }
            Err(error) => {
                tracing::warn!(
                    error = %error,
                    "monobank: fetching the bank's webhook key failed; keeping the previous key"
                );
                state.pause = Some((Instant::now(), self.failure_pause()));
                let error = Arc::new(error);
                state.last_error = Some(Arc::clone(&error));
                current.ok_or(KeyUnavailable {
                    source: Some(error),
                })
            }
        }
    }
}

/// Empties the slot of the running fetch if polling it panics: a future that panicked
/// panics again on every later poll, so keeping it would break the cache for good. A
/// caller that is merely dropped (not panicking) leaves the fetch for the next one.
struct ClearOnPanic<'a, T>(&'a mut Option<T>);

impl<T> Drop for ClearOnPanic<'_, T> {
    fn drop(&mut self) {
        if std::thread::panicking() {
            *self.0 = None;
        }
    }
}

impl<K> KeyCache<K> {
    fn current(&self) -> Option<Arc<BankKey<K>>> {
        self.current
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

/// The bank's webhook key is not available: none has been fetched yet, and the fetch
/// failed or is throttled; or (made by a receiver with [`new`](Self::new)) the key a
/// webhook names could not be had in time.
///
/// A receiver answers it with HTTP 503 (see
/// [`WebhookError::KeyUnavailable`](super::WebhookError::KeyUnavailable)); whether the bank
/// delivers the webhook again depends on the API. The error of the failed fetch, if any,
/// is its [`source`](std::error::Error::source).
#[derive(Debug, Clone, thiserror::Error)]
#[error("the bank's webhook key is not available yet")]
pub struct KeyUnavailable {
    #[source]
    source: Option<Arc<Error>>,
}

impl Default for KeyUnavailable {
    fn default() -> Self {
        Self::new()
    }
}

impl KeyUnavailable {
    /// One without a fetch error, for a receiver that cannot verify now but may later:
    /// the webhook names a key other than the cached one and the cache would not fetch
    /// again yet (throttled, or the fetch failed), or the fetch is still running when
    /// the receiver stops waiting for it. Answered with 503 (try again
    /// later) instead of 401 for a webhook that may be genuine.
    #[must_use]
    pub fn new() -> Self {
        Self::never_fetched()
    }

    fn never_fetched() -> Self {
        Self { source: None }
    }

    fn from_state<K>(state: &RefreshState<K>) -> Self {
        Self {
            source: state.last_error.clone(),
        }
    }

    /// The error of the last fetch, if it failed (rather than being throttled or
    /// cancelled).
    #[must_use]
    pub fn fetch_error(&self) -> Option<&Error> {
        self.source.as_deref()
    }
}
