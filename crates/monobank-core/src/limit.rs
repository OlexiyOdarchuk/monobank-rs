//! Client-side rate limiting.

use std::collections::HashMap;
use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use reqwest::Method;
use tokio::time::Instant;

use crate::error::Result;

/// About 30 years: a slot that far away is "never" for a client.
const FAR_FUTURE: Duration = Duration::from_secs(86_400 * 365 * 30);

/// A boxed future that is `Send`, as the object-safe traits of the SDK return.
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Decides when a request may go out.
///
/// A client calls [`acquire`](Self::acquire) once per call (not per retry) and sends
/// the request when the future completes with `Ok`. The [`RateLimitContext`] says what
/// the call is: its method, its path template and, when the API crate knows one, the
/// key it is limited by (for example the account of a statement request). Calls without
/// a key share one limit.
///
/// The SDK has [`IntervalLimiter`]; implement this trait for anything else: a token
/// bucket, or a limit shared between processes through Redis. Dropping the future must
/// cancel the wait. If the limiter cannot decide (its store is down), return
/// [`Error::RateLimiter`](crate::Error::RateLimiter): the call fails with it and nothing is sent.
///
/// ```
/// use std::time::Duration;
/// use monobank_core::{BoxFuture, Error, RateLimitContext, RateLimiter};
///
/// /// A store shared by all processes (Redis, a database): reserves the next slot of
/// /// a key and says how long to wait for it.
/// trait SlotStore: Send + Sync {
///     fn reserve<'a>(&'a self, key: &'a str) -> BoxFuture<'a, std::io::Result<Duration>>;
/// }
///
/// struct SharedLimiter<S> {
///     store: S,
/// }
///
/// impl<S: SlotStore> RateLimiter for SharedLimiter<S> {
///     fn acquire<'a>(&'a self, call: RateLimitContext<'a>) -> BoxFuture<'a, monobank_core::Result<()>> {
///         Box::pin(async move {
///             let key = format!("monobank:{}", call.key().unwrap_or(call.route()));
///             let wait = self
///                 .store
///                 .reserve(&key)
///                 .await
///                 .map_err(|e| Error::RateLimiter(Box::new(e)))?;
///             tokio::time::sleep(wait).await;
///             Ok(())
///         })
///     }
/// }
/// ```
pub trait RateLimiter: Send + Sync {
    /// Waits until the call described by `call` may be sent.
    ///
    /// # Errors
    ///
    /// [`Error::RateLimiter`](crate::Error::RateLimiter) if the limiter cannot decide; the call is then not sent.
    fn acquire<'a>(&'a self, call: RateLimitContext<'a>) -> BoxFuture<'a, Result<()>>;
}

impl<T: RateLimiter + ?Sized> RateLimiter for Arc<T> {
    fn acquire<'a>(&'a self, call: RateLimitContext<'a>) -> BoxFuture<'a, Result<()>> {
        (**self).acquire(call)
    }
}

/// What a [`RateLimiter`] learns about a call. More may be added; read it through the
/// methods.
#[non_exhaustive]
#[derive(Clone, Copy)]
pub struct RateLimitContext<'a> {
    method: &'a Method,
    route: &'a str,
    key: Option<&'a str>,
}

impl<'a> RateLimitContext<'a> {
    /// The call `method route`, limited by `key` if there is one. The transport makes
    /// it; build one yourself to test a limiter.
    #[must_use]
    pub fn new(method: &'a Method, route: &'a str, key: Option<&'a str>) -> Self {
        Self { method, route, key }
    }

    /// The HTTP method.
    #[must_use]
    pub fn method(&self) -> &'a Method {
        self.method
    }

    /// The path template of the call, such as `/personal/client-info` (no ids).
    #[must_use]
    pub fn route(&self) -> &'a str {
        self.route
    }

    /// What the API crate limits the call by, if anything; see its docs. It can be an
    /// account id: do not log it.
    #[must_use]
    pub fn key(&self) -> Option<&'a str> {
        self.key
    }
}

impl fmt::Debug for RateLimitContext<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RateLimitContext")
            .field("method", self.method)
            .field("route", &self.route)
            .field("has_key", &self.key.is_some())
            .finish()
    }
}

/// Keeps a minimum interval between requests: all of them, or each key separately.
///
/// Most monobank limits are "one call per N seconds" per token: the personal API
/// allows `/personal/client-info` and each statement request once per 60 seconds. An
/// `IntervalLimiter` makes the client wait instead of getting HTTP 429.
///
/// - [`new`](Self::new): one interval for every request of the client.
/// - [`per_key`](Self::per_key): a separate interval for each key the API crate passes
///   (see its docs for what it uses as the key); requests without a key share one more.
///
/// Waiting requests go out in the order they asked. Keys that have been quiet for a
/// whole interval are forgotten when the limiter is next used, so the memory stays
/// bounded without a background task. Cheap to share: clone a client, or wrap the
/// limiter in an [`Arc`] and give it to several clients so they share the limit.
///
/// ```no_run
/// use std::time::Duration;
/// use monobank_core::IntervalLimiter;
///
/// // One request per minute, whatever it is.
/// let strict = IntervalLimiter::new(Duration::from_secs(60));
///
/// // One request per minute for each key (for example each account's statement).
/// let per_account = IntervalLimiter::per_key(Duration::from_secs(60));
/// # let _ = (strict, per_account);
/// // monobank::personal::Client::builder(token).rate_limiter(per_account).build()?;
/// ```
pub struct IntervalLimiter {
    interval: Duration,
    per_key: bool,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    /// When the next request of each key may go; `None` is the shared slot.
    next: HashMap<Option<String>, Instant>,
}

impl fmt::Debug for IntervalLimiter {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // The keys are account ids and the like: count them, do not print them.
        let keys = self
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .next
            .len();
        f.debug_struct("IntervalLimiter")
            .field("interval", &self.interval)
            .field("per_key", &self.per_key)
            .field("tracked_keys", &keys)
            .finish()
    }
}

impl IntervalLimiter {
    /// At most one request per `interval`, whatever its key.
    #[must_use]
    pub fn new(interval: Duration) -> Self {
        Self {
            interval,
            per_key: false,
            state: Mutex::default(),
        }
    }

    /// At most one request per `interval` for each key; requests without a key share
    /// one interval.
    #[must_use]
    pub fn per_key(interval: Duration) -> Self {
        Self {
            per_key: true,
            ..Self::new(interval)
        }
    }

    /// Reserves the next free moment for `key` and returns it.
    fn reserve(&self, key: Option<&str>) -> Instant {
        let now = Instant::now();
        let key = if self.per_key {
            key.map(str::to_owned)
        } else {
            None
        };
        // A panic elsewhere while holding the lock cannot leave the map half-updated
        // in a harmful way: at worst a slot is reserved twice.
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        // A key whose next slot has passed behaves exactly like an absent one.
        state.next.retain(|_, next| *next > now);
        let slot = state.next.get(&key).map_or(now, |next| (*next).max(now));
        // An interval past what `Instant` holds (`Duration::MAX`) means "not again":
        // the furthest slot tokio's own timers use, about 30 years, stands in for it.
        let next = slot
            .checked_add(self.interval)
            .or_else(|| slot.checked_add(FAR_FUTURE))
            .unwrap_or(slot);
        state.next.insert(key, next);
        slot
    }

    #[cfg(test)]
    fn tracked_keys(&self) -> usize {
        self.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .next
            .len()
    }
}

impl RateLimiter for IntervalLimiter {
    /// Never fails.
    fn acquire<'a>(&'a self, call: RateLimitContext<'a>) -> BoxFuture<'a, Result<()>> {
        // Reserved before the future is polled, so requests keep the order in which
        // they asked. A dropped future leaves its slot reserved: the limit errs on the
        // slow side.
        let slot = self.reserve(call.key());
        Box::pin(async move {
            tokio::time::sleep_until(slot).await;
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MINUTE: Duration = Duration::from_secs(60);

    fn call(key: Option<&str>) -> RateLimitContext<'_> {
        RateLimitContext::new(&Method::GET, "/route", key)
    }

    #[test]
    fn context_debug_hides_the_key() {
        let debug = format!("{:?}", call(Some("acc-SECRET")));
        assert!(!debug.contains("acc-SECRET"), "{debug}");
        assert!(debug.contains("/route"), "{debug}");
    }

    #[tokio::test(start_paused = true)]
    async fn shared_interval() {
        let limiter = IntervalLimiter::new(MINUTE);
        let start = Instant::now();
        limiter.acquire(call(None)).await.unwrap();
        assert_eq!(start.elapsed(), Duration::ZERO);
        limiter.acquire(call(Some("a"))).await.unwrap();
        assert_eq!(start.elapsed(), MINUTE);
        limiter.acquire(call(Some("b"))).await.unwrap();
        assert_eq!(start.elapsed(), 2 * MINUTE);
    }

    #[test]
    fn an_interval_past_any_instant_does_not_panic() {
        let limiter = IntervalLimiter::new(Duration::MAX);
        let first = limiter.reserve(None);
        let second = limiter.reserve(None);
        assert!(second >= first + FAR_FUTURE);
    }

    #[tokio::test(start_paused = true)]
    async fn per_key_intervals() {
        let limiter = IntervalLimiter::per_key(MINUTE);
        let start = Instant::now();
        limiter.acquire(call(Some("a"))).await.unwrap();
        limiter.acquire(call(Some("b"))).await.unwrap();
        limiter.acquire(call(None)).await.unwrap();
        assert_eq!(start.elapsed(), Duration::ZERO);
        limiter.acquire(call(Some("a"))).await.unwrap();
        assert_eq!(start.elapsed(), MINUTE);
        // "b" was free since the start: no wait.
        limiter.acquire(call(Some("b"))).await.unwrap();
        assert_eq!(start.elapsed(), MINUTE);
    }

    #[tokio::test(start_paused = true)]
    async fn concurrent_requests_are_spaced() {
        let limiter = Arc::new(IntervalLimiter::new(Duration::from_secs(1)));
        let start = Instant::now();
        let tasks: Vec<_> = (0..5)
            .map(|_| {
                let limiter = Arc::clone(&limiter);
                tokio::spawn(async move {
                    limiter.acquire(call(None)).await.unwrap();
                    start.elapsed()
                })
            })
            .collect();
        let mut waits = Vec::new();
        for t in tasks {
            waits.push(t.await.unwrap());
        }
        waits.sort();
        let expected: Vec<_> = (0..5).map(Duration::from_secs).collect();
        assert_eq!(waits, expected);
    }

    #[tokio::test(start_paused = true)]
    async fn idle_keys_are_dropped() {
        let limiter = IntervalLimiter::per_key(MINUTE);
        for i in 0..100 {
            limiter.acquire(call(Some(&i.to_string()))).await.unwrap();
        }
        assert_eq!(limiter.tracked_keys(), 100);
        tokio::time::advance(MINUTE).await;
        limiter.acquire(call(Some("new"))).await.unwrap();
        assert_eq!(limiter.tracked_keys(), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn dropped_wait_keeps_the_limit() {
        let limiter = IntervalLimiter::new(MINUTE);
        let start = Instant::now();
        limiter.acquire(call(None)).await.unwrap();
        drop(limiter.acquire(call(None)));
        limiter.acquire(call(None)).await.unwrap();
        assert_eq!(start.elapsed(), 2 * MINUTE);
    }

    #[tokio::test(start_paused = true)]
    async fn debug_does_not_show_keys() {
        let limiter = IntervalLimiter::per_key(MINUTE);
        limiter
            .acquire(call(Some("UA213223130000026007233566001")))
            .await
            .unwrap();
        let debug = format!("{limiter:?}");
        assert!(!debug.contains("UA2132"), "{debug}");
        assert!(debug.contains("tracked_keys: 1"), "{debug}");
    }

    #[test]
    fn shares_through_arc() {
        fn check<T: RateLimiter + 'static>(_: &T) {}
        let shared = Arc::new(IntervalLimiter::new(MINUTE));
        check(&shared);
        let as_dyn: Arc<dyn RateLimiter> = shared;
        check(&as_dyn);
    }
}
