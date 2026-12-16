//! Client-side rate limiting.

use std::collections::HashMap;
use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use tokio::time::Instant;

/// A boxed future that is `Send`, as the object-safe traits of the SDK return.
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Decides when a request may go out.
///
/// A client calls [`acquire`](Self::acquire) once per call (not per retry) and sends
/// the request when the future completes. `key` is what the call is limited by, when
/// the API crate knows it (for example the account of a statement request); calls
/// without a key share one limit.
///
/// The SDK has [`IntervalLimiter`]; implement this trait for anything else (a token
/// bucket, a limiter shared between processes through Redis). Dropping the future must
/// cancel the wait.
///
/// ```
/// use monobank_core::{BoxFuture, RateLimiter};
///
/// /// Lets everything through and counts the calls.
/// #[derive(Default)]
/// struct Counting(std::sync::atomic::AtomicUsize);
///
/// impl RateLimiter for Counting {
///     fn acquire<'a>(&'a self, _key: Option<&'a str>) -> BoxFuture<'a, ()> {
///         self.0.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
///         Box::pin(async {})
///     }
/// }
/// ```
pub trait RateLimiter: Send + Sync {
    /// Waits until a request limited by `key` may be sent.
    fn acquire<'a>(&'a self, key: Option<&'a str>) -> BoxFuture<'a, ()>;
}

impl<T: RateLimiter + ?Sized> RateLimiter for Arc<T> {
    fn acquire<'a>(&'a self, key: Option<&'a str>) -> BoxFuture<'a, ()> {
        (**self).acquire(key)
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
        state.next.insert(key, slot + self.interval);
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
    fn acquire<'a>(&'a self, key: Option<&'a str>) -> BoxFuture<'a, ()> {
        // Reserved before the future is polled, so requests keep the order in which
        // they asked. A dropped future leaves its slot reserved: the limit errs on the
        // slow side.
        let slot = self.reserve(key);
        Box::pin(tokio::time::sleep_until(slot))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MINUTE: Duration = Duration::from_secs(60);

    #[tokio::test(start_paused = true)]
    async fn shared_interval() {
        let limiter = IntervalLimiter::new(MINUTE);
        let start = Instant::now();
        limiter.acquire(None).await;
        assert_eq!(start.elapsed(), Duration::ZERO);
        limiter.acquire(Some("a")).await;
        assert_eq!(start.elapsed(), MINUTE);
        limiter.acquire(Some("b")).await;
        assert_eq!(start.elapsed(), 2 * MINUTE);
    }

    #[tokio::test(start_paused = true)]
    async fn per_key_intervals() {
        let limiter = IntervalLimiter::per_key(MINUTE);
        let start = Instant::now();
        limiter.acquire(Some("a")).await;
        limiter.acquire(Some("b")).await;
        limiter.acquire(None).await;
        assert_eq!(start.elapsed(), Duration::ZERO);
        limiter.acquire(Some("a")).await;
        assert_eq!(start.elapsed(), MINUTE);
        // "b" was free since the start: no wait.
        limiter.acquire(Some("b")).await;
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
                    limiter.acquire(None).await;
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
            limiter.acquire(Some(&i.to_string())).await;
        }
        assert_eq!(limiter.tracked_keys(), 100);
        tokio::time::advance(MINUTE).await;
        limiter.acquire(Some("new")).await;
        assert_eq!(limiter.tracked_keys(), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn dropped_wait_keeps_the_limit() {
        let limiter = IntervalLimiter::new(MINUTE);
        let start = Instant::now();
        limiter.acquire(None).await;
        drop(limiter.acquire(None));
        limiter.acquire(None).await;
        assert_eq!(start.elapsed(), 2 * MINUTE);
    }

    #[tokio::test(start_paused = true)]
    async fn debug_does_not_show_keys() {
        let limiter = IntervalLimiter::per_key(MINUTE);
        limiter.acquire(Some("UA213223130000026007233566001")).await;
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
