//! Client-side rate limiting.

use alloc::boxed::Box;
use core::fmt;
use core::future::Future;
use core::pin::Pin;
#[cfg(feature = "std")]
use core::time::Duration;
#[cfg(feature = "std")]
use std::collections::HashMap;
#[cfg(any(feature = "tokio", feature = "blocking"))]
use std::sync::Arc;
#[cfg(feature = "std")]
use std::sync::{Mutex, PoisonError};

#[cfg(any(feature = "tokio", feature = "blocking"))]
use crate::error::Result;
use crate::wire::Method;

/// The limiter's clock: tokio's with the `tokio` feature (so a test with a paused
/// clock runs its waits out at once), else the standard library's.
#[cfg(feature = "tokio")]
type Instant = tokio::time::Instant;
#[cfg(all(feature = "std", not(feature = "tokio")))]
type Instant = std::time::Instant;

/// About 30 years: a slot that far away is "never" for a client.
#[cfg(feature = "std")]
#[cfg_attr(not(any(feature = "tokio", feature = "blocking")), allow(dead_code))]
const FAR_FUTURE: Duration = Duration::from_secs(86_400 * 365 * 30);

/// A boxed future that is `Send`, as the object-safe traits of the SDK return.
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Decides when a request may go out.
///
/// A client calls [`acquire`](Self::acquire) before every request it sends, so also
/// before each repeat of a failed one, once its retry pause is over
/// ([`RetryPolicy`](crate::RetryPolicy)): the bank counts them all. It sends the request
/// when the future completes with `Ok`. The [`RateLimitContext`] says what the call is:
/// its method, its path template and, when the API crate knows one, the key it is limited
/// by (for example the jar id for a jar request). It is the same for every attempt of a
/// call. Calls without a key share one limit.
///
/// The SDK has [`IntervalLimiter`]; implement this trait for anything else: a token
/// bucket, or a limit shared between processes through Redis. Dropping the future must
/// cancel the wait. If the limiter cannot decide (its store is down), return
/// [`Error::RateLimiter`](crate::Error::RateLimiter): the request is not sent. Before the
/// first attempt the call fails with that error. Before a repeat the call returns the
/// failure that caused the repeat, so `Error::RateLimiter` always means that nothing was
/// sent; the SDK logs a `warn` without the error you put inside (it may name a key or
/// your store's address), so log that one in the limiter if you need it.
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
#[cfg(feature = "tokio")]
pub trait RateLimiter: Send + Sync {
    /// Waits until one request of the call described by `call` may be sent.
    ///
    /// # Errors
    ///
    /// [`Error::RateLimiter`](crate::Error::RateLimiter) if the limiter cannot decide; the
    /// request is then not sent.
    fn acquire<'a>(&'a self, call: RateLimitContext<'a>) -> BoxFuture<'a, Result<()>>;
}

#[cfg(feature = "tokio")]
impl<T: RateLimiter + ?Sized> RateLimiter for Arc<T> {
    fn acquire<'a>(&'a self, call: RateLimitContext<'a>) -> BoxFuture<'a, Result<()>> {
        (**self).acquire(call)
    }
}

/// Decides when a request of a blocking client may go out: the blocking twin of
/// [`RateLimiter`][rate-limiter] (`blocking` feature).
///
/// A blocking client calls [`acquire_blocking`](Self::acquire_blocking) before every
/// request it sends, repeats included (after their retry pause), on the calling thread,
/// and sends the request when it returns `Ok`.
/// [`IntervalLimiter`] implements both traits, so one limiter (in an `Arc`) can pace an
/// async and a blocking client together. If the limiter cannot decide, return
/// [`Error::RateLimiter`](crate::Error::RateLimiter): the request is not sent. Before the
/// first attempt the call fails with that error; before a repeat it returns the failure
/// that caused the repeat, and the SDK logs a `warn` without the error you put inside.
///
/// `acquire_blocking` may sleep the calling thread. A blocking client is not for async
/// tasks, where that would hold up the executor's thread: there, use the async client,
/// or run the blocking call in `tokio::task::spawn_blocking`.
///
/// ```
/// use monobank_core::{BlockingRateLimiter, RateLimitContext};
///
/// /// Lets every call through and counts them.
/// #[derive(Default)]
/// struct Counting(std::sync::atomic::AtomicUsize);
///
/// impl BlockingRateLimiter for Counting {
///     fn acquire_blocking(&self, _call: RateLimitContext<'_>) -> monobank_core::Result<()> {
///         // Relaxed: a plain counter, it publishes nothing.
///         self.0.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
///         Ok(())
///     }
/// }
/// ```
///
#[cfg_attr(feature = "tokio", doc = "[rate-limiter]: crate::RateLimiter")]
#[cfg_attr(not(feature = "tokio"), doc = docs_rs_link!("rate-limiter", "trait.RateLimiter.html"))]
#[cfg(feature = "blocking")]
pub trait BlockingRateLimiter: Send + Sync {
    /// Blocks until one request of the call described by `call` may be sent.
    ///
    /// # Errors
    ///
    /// [`Error::RateLimiter`](crate::Error::RateLimiter) if the limiter cannot decide;
    /// the request is then not sent.
    fn acquire_blocking(&self, call: RateLimitContext<'_>) -> Result<()>;
}

#[cfg(feature = "blocking")]
impl<T: BlockingRateLimiter + ?Sized> BlockingRateLimiter for Arc<T> {
    fn acquire_blocking(&self, call: RateLimitContext<'_>) -> Result<()> {
        (**self).acquire_blocking(call)
    }
}

/// What a [`RateLimiter`] learns about a call. More may be added; read it through the
/// methods.
///
#[cfg_attr(
    not(feature = "tokio"),
    doc = docs_rs_link!("`RateLimiter`", "trait.RateLimiter.html")
)]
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
/// allows `/personal/client-info` and a statement request once each per 60 seconds. An
/// `IntervalLimiter` makes the client wait instead of getting HTTP 429. The SDK's own
/// repeats of a failed request wait for the interval too, so a call that is repeated
/// takes longer, up to (attempts − 1) × interval: with 60 s and the default three
/// attempts, two minutes. With an interval of hours that is hours:
/// [`RetryPolicy::none`](crate::RetryPolicy::none) turns the repeats off.
///
/// - [`new`](Self::new): one interval for every request of the client.
/// - [`per_key`](Self::per_key): a separate interval for each key the API crate passes
///   (see its docs for what it uses as the key); requests without a key share one more.
///   A key may not name the token, so give clients with different tokens a limiter each.
///
/// Waiting requests go out in the order they asked; a repeat asks again, so it goes after
/// the requests already waiting. Keys that have been quiet for a
/// whole interval are forgotten when the limiter is next used, so the memory stays
/// bounded without a background task. Cheap to share: clone a client, or wrap the
/// limiter in an [`Arc`](std::sync::Arc) and give it to several clients so they share the limit.
///
/// It paces the async client as a `RateLimiter` (`tokio`
/// feature) and the blocking one as a `BlockingRateLimiter`
/// (`blocking` feature). Both take their slots from the same queue, so one limiter in an
/// `Arc` paces an async and a blocking client together. With `std` alone nothing uses
/// it.
///
/// ```no_run
/// use std::time::Duration;
/// use monobank_core::IntervalLimiter;
///
/// // One request per minute, whatever it is.
/// let strict = IntervalLimiter::new(Duration::from_secs(60));
///
/// // One request per minute for each key (all personal statements have one key).
/// let per_key = IntervalLimiter::per_key(Duration::from_secs(60));
/// # let _ = (strict, per_key);
/// // monobank::personal::Client::builder(token).rate_limiter(per_key).build()?;
/// ```
#[cfg(feature = "std")]
pub struct IntervalLimiter {
    interval: Duration,
    per_key: bool,
    state: Mutex<State>,
}

#[cfg(feature = "std")]
#[derive(Default)]
struct State {
    /// When the next request of each key may go; `None` is the shared slot.
    next: HashMap<Option<String>, Instant>,
}

#[cfg(feature = "std")]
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

#[cfg(feature = "std")]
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
    #[cfg(any(feature = "tokio", feature = "blocking"))]
    fn reserve(&self, key: Option<&str>) -> Instant {
        self.reserve_at(key, Instant::now())
    }

    /// Reserves the next free moment for `key` at `now` and returns it: the decision,
    /// without the clock, the same for every front-end.
    #[cfg_attr(not(any(feature = "tokio", feature = "blocking")), allow(dead_code))]
    fn reserve_at(&self, key: Option<&str>, now: Instant) -> Instant {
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

#[cfg(feature = "tokio")]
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

#[cfg(feature = "blocking")]
impl BlockingRateLimiter for IntervalLimiter {
    /// Never fails. The slot is the one [`RateLimiter::acquire`][rate-limiter]
    /// would give (the same reservation, the same clock), so an async and a blocking
    /// client that share the limiter queue together.
    ///
    #[cfg_attr(feature = "tokio", doc = "[rate-limiter]: crate::RateLimiter::acquire")]
    #[cfg_attr(
        not(feature = "tokio"),
        doc = docs_rs_link!("rate-limiter", "trait.RateLimiter.html#tymethod.acquire")
    )]
    fn acquire_blocking(&self, call: RateLimitContext<'_>) -> Result<()> {
        let slot = self.reserve(call.key());
        let wait = slot.saturating_duration_since(Instant::now());
        if !wait.is_zero() {
            std::thread::sleep(wait);
        }
        Ok(())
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

    #[test]
    fn reserve_at_spaces_slots_by_the_interval() {
        let limiter = IntervalLimiter::per_key(MINUTE);
        let t0 = Instant::now();
        assert_eq!(limiter.reserve_at(Some("a"), t0), t0);
        assert_eq!(limiter.reserve_at(Some("a"), t0), t0 + MINUTE);
        assert_eq!(limiter.reserve_at(Some("b"), t0), t0);
        // Later than the reserved slot: now.
        let later = t0 + MINUTE * 5;
        assert_eq!(limiter.reserve_at(Some("a"), later), later);
        // Calls without a key share one interval of their own ("per_key" docs).
        assert_eq!(limiter.reserve_at(None, t0), t0);
        assert_eq!(limiter.reserve_at(None, t0), t0 + MINUTE);
        // A shared limiter has one slot for every call, with a key or without.
        let shared = IntervalLimiter::new(MINUTE);
        assert_eq!(shared.reserve_at(Some("a"), t0), t0);
        assert_eq!(shared.reserve_at(Some("b"), t0), t0 + MINUTE);
        assert_eq!(shared.reserve_at(None, t0), t0 + MINUTE * 2);
        // Asked before the slot comes, but after the previous one: still the slot.
        assert_eq!(shared.reserve_at(None, t0 + MINUTE * 2), t0 + MINUTE * 3);
        // Later than every reserved slot: now, and the next one an interval after it.
        assert_eq!(shared.reserve_at(Some("a"), later), later);
        assert_eq!(shared.reserve_at(Some("a"), later), later + MINUTE);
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
