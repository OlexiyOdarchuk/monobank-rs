//! Client-side rate limiting.

use alloc::boxed::Box;
use core::fmt;
use core::future::Future;
use core::pin::Pin;
#[cfg(feature = "tokio")]
use core::task::{Poll, Waker};
#[cfg(feature = "std")]
use core::time::Duration;
#[cfg(feature = "std")]
use std::collections::{HashMap, VecDeque};
#[cfg(any(feature = "tokio", feature = "blocking"))]
use std::sync::Arc;
#[cfg(feature = "std")]
use std::sync::{Mutex, MutexGuard, PoisonError};
#[cfg(feature = "blocking")]
use std::thread::Thread;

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
/// the requests already waiting. A call you drop while it waits (a web server's timeout,
/// say) gives its place up: the calls behind it move up, and with none behind it nothing is
/// lost. Only a waiting call whose future is not polled (it sits in a buffer) can be
/// overtaken, once the turn of the one behind it comes. Keys that have been quiet are
/// forgotten once an interval, when the limiter is next used, so the memory stays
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
#[cfg_attr(not(any(feature = "tokio", feature = "blocking")), allow(dead_code))]
struct State {
    /// The calls of each key; `None` is the shared interval.
    keys: HashMap<Option<String>, Queue>,
    /// The id of the next call that asks.
    next_id: u64,
    /// When the keys are next looked through for quiet ones.
    sweep_at: Option<Instant>,
}

/// The calls that share one interval. Whatever waits are dropped, in whatever order the
/// calls are polled and however far the clock jumps:
///
/// 1. Two calls let through are never closer than the interval, counted between the
///    moments they were really let through, not between planned slots.
/// 2. Waiting calls go in the order they asked. The one exception is a call whose future
///    nobody polls (it sits in a buffer, say): a later one passes it once its own turn has
///    come, else it would wait for ever.
/// 3. A dropped wait leaves nothing behind: the calls after it move up, and with none
///    after it the next call finds the queue as if it had never been there.
#[cfg(feature = "std")]
#[cfg_attr(not(any(feature = "tokio", feature = "blocking")), allow(dead_code))]
struct Queue {
    /// The first call may go from here on: an interval after the last one let through, or
    /// when it asked, whichever is later.
    free: Instant,
    waiting: VecDeque<Waiter>,
}

#[cfg(feature = "std")]
#[cfg_attr(not(any(feature = "tokio", feature = "blocking")), allow(dead_code))]
struct Waiter {
    id: u64,
    /// How to tell it that a call before it is gone.
    wake: Option<Wake>,
    /// A later call went past it; it counts again once it is polled.
    passed: bool,
    /// Its turn has come, but a call before it has not gone: when it goes past.
    patience: Option<Instant>,
}

#[cfg(feature = "std")]
enum Wake {
    #[cfg(feature = "tokio")]
    Task(Waker),
    #[cfg(feature = "blocking")]
    Thread(Thread),
}

#[cfg(any(feature = "tokio", feature = "blocking"))]
impl Wake {
    fn wake(self) {
        match self {
            #[cfg(feature = "tokio")]
            Self::Task(waker) => waker.wake(),
            #[cfg(feature = "blocking")]
            Self::Thread(thread) => thread.unpark(),
        }
    }
}

/// How long a call whose turn has come lets each call before it go first (at most the
/// interval). After a jump of the clock several are due at once and wake in any order.
#[cfg(any(feature = "tokio", feature = "blocking"))]
const PATIENCE: Duration = Duration::from_millis(10);

#[cfg(feature = "std")]
impl fmt::Debug for IntervalLimiter {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // The keys are account ids and the like: count them, do not print them.
        let keys = self.state().keys.len();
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

    fn state(&self) -> MutexGuard<'_, State> {
        // Nothing that runs under the lock panics half-way through a change.
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// The decisions, without a clock or a timer: the same for every front-end.
#[cfg(any(feature = "tokio", feature = "blocking"))]
impl IntervalLimiter {
    /// Puts a call that asks at `now` at the end of its key's queue.
    fn ask(&self, key: Option<&str>, now: Instant) -> Place<'_> {
        let key = key.filter(|_| self.per_key).map(str::to_owned);
        let mut state = self.state();
        state.forget_quiet_keys(now, self.interval);
        let id = state.next_id;
        state.next_id += 1;
        let queue = state.keys.entry(key.clone()).or_insert_with(|| Queue {
            free: now,
            waiting: VecDeque::new(),
        });
        if queue.waiting.is_empty() {
            queue.free = queue.free.max(now);
        }
        queue.waiting.push_back(Waiter {
            id,
            wake: None,
            passed: false,
            patience: None,
        });
        drop(state);
        Place {
            limiter: self,
            key,
            id,
        }
    }

    /// `intervals` intervals after `from`. One past what `Instant` holds (an interval of
    /// `Duration::MAX`) means "not again": about 30 years stand in for it, the furthest
    /// tokio's own timers go.
    fn later(&self, from: Instant, intervals: usize) -> Instant {
        u32::try_from(intervals)
            .ok()
            .and_then(|n| self.interval.checked_mul(n))
            .and_then(|wait| from.checked_add(wait))
            .or_else(|| from.checked_add(FAR_FUTURE))
            .unwrap_or(from)
    }
}

#[cfg(any(feature = "tokio", feature = "blocking"))]
impl State {
    /// Drops the keys nobody waits for whose interval is over: they behave exactly like
    /// absent ones. Once an interval, so a call does not pay for the keys of the others,
    /// and only the keys of the last two intervals are held.
    fn forget_quiet_keys(&mut self, now: Instant, interval: Duration) {
        if self.sweep_at.is_some_and(|at| now < at) {
            return;
        }
        self.sweep_at = now.checked_add(interval);
        self.keys
            .retain(|_, queue| !queue.waiting.is_empty() || queue.free > now);
        // A burst of keys does not keep its memory once it is over.
        if self.keys.capacity() > 64 && self.keys.capacity() / 4 > self.keys.len() {
            self.keys.shrink_to(self.keys.len() * 2);
        }
    }
}

/// A call's place in the queue. Dropping it gives the place up, unless the call has gone.
#[cfg(any(feature = "tokio", feature = "blocking"))]
struct Place<'a> {
    limiter: &'a IntervalLimiter,
    key: Option<String>,
    id: u64,
}

#[cfg(any(feature = "tokio", feature = "blocking"))]
impl Place<'_> {
    /// Lets the call through at `now` (`None`; its place is then used up) or says when to
    /// look again. `wake` is told if that moment comes nearer.
    fn look(&self, now: Instant, wake: Wake) -> Option<Instant> {
        // The waker it had before is dropped here, not under the lock: that runs code of
        // the executor.
        let (until, _before) = self.look_locked(now, wake);
        until
    }

    /// [`look`](Self::look), and the waker the call left there before.
    fn look_locked(&self, now: Instant, wake: Wake) -> (Option<Instant>, Option<Wake>) {
        let mut state = self.limiter.state();
        let Some(queue) = state.keys.get_mut(&self.key) else {
            return (None, Some(wake));
        };
        let Some(at) = queue.waiting.iter().position(|w| w.id == self.id) else {
            return (None, Some(wake));
        };
        let ahead = queue.waiting.iter().take(at).filter(|w| !w.passed).count();
        let turn = self.limiter.later(queue.free, ahead);
        let Some(waiter) = queue.waiting.get_mut(at) else {
            return (None, Some(wake));
        };
        waiter.passed = false;
        let before = waiter.wake.take();
        if now < turn {
            waiter.patience = None;
            waiter.wake = Some(wake);
            return (Some(turn), before);
        }
        if ahead > 0 {
            // The calls before it were due earlier still. Those that are polled go now;
            // the later calls are the more patient, so that they keep their order too.
            let patience = PATIENCE.min(self.limiter.interval);
            let until = *waiter.patience.get_or_insert_with(|| {
                now + patience.saturating_mul(u32::try_from(ahead).unwrap_or(u32::MAX))
            });
            if now < until {
                waiter.wake = Some(wake);
                return (Some(until), before);
            }
            for earlier in queue.waiting.iter_mut().take(at) {
                earlier.passed = true;
            }
        }
        queue.waiting.remove(at);
        queue.free = self.limiter.later(now, 1);
        (None, before)
    }
}

#[cfg(any(feature = "tokio", feature = "blocking"))]
impl Drop for Place<'_> {
    fn drop(&mut self) {
        let mut state = self.limiter.state();
        let Some(queue) = state.keys.get_mut(&self.key) else {
            return;
        };
        // Not there: the call has gone.
        let Some(at) = queue.waiting.iter().position(|w| w.id == self.id) else {
            return;
        };
        let gone = queue.waiting.remove(at);
        let behind: Vec<Wake> = queue
            .waiting
            .iter_mut()
            .skip(at)
            .filter_map(|w| w.wake.take())
            .collect();
        // Not under the lock: waking or dropping a waker runs code of the executor.
        drop(state);
        drop(gone);
        behind.into_iter().for_each(Wake::wake);
    }
}

#[cfg(feature = "tokio")]
impl RateLimiter for IntervalLimiter {
    /// Never fails.
    fn acquire<'a>(&'a self, call: RateLimitContext<'a>) -> BoxFuture<'a, Result<()>> {
        if self.interval.is_zero() {
            return Box::pin(core::future::ready(Ok(())));
        }
        // Asked before the future is polled, so requests keep the order in which they
        // asked. Dropping the future drops `place`.
        let place = self.ask(call.key(), Instant::now());
        let mut timer: Option<Pin<Box<tokio::time::Sleep>>> = None;
        Box::pin(core::future::poll_fn(move |cx| {
            loop {
                let wake = Wake::Task(cx.waker().clone());
                let Some(until) = place.look(Instant::now(), wake) else {
                    return Poll::Ready(Ok(()));
                };
                let timer = timer.get_or_insert_with(|| Box::pin(tokio::time::sleep_until(until)));
                if timer.deadline() != until {
                    timer.as_mut().reset(until);
                }
                if timer.as_mut().poll(cx).is_pending() {
                    return Poll::Pending;
                }
            }
        }))
    }
}

#[cfg(feature = "blocking")]
impl BlockingRateLimiter for IntervalLimiter {
    /// Never fails. The call waits in the same queue as those of
    /// [`RateLimiter::acquire`][rate-limiter], so an async and a blocking client that
    /// share the limiter queue together.
    ///
    #[cfg_attr(feature = "tokio", doc = "[rate-limiter]: crate::RateLimiter::acquire")]
    #[cfg_attr(
        not(feature = "tokio"),
        doc = docs_rs_link!("rate-limiter", "trait.RateLimiter.html#tymethod.acquire")
    )]
    fn acquire_blocking(&self, call: RateLimitContext<'_>) -> Result<()> {
        if self.interval.is_zero() {
            return Ok(());
        }
        let asked = Instant::now();
        // This thread waits in real time, also where tokio's clock is paused (a test) and
        // would never reach the turn.
        let began = std::time::Instant::now();
        let place = self.ask(call.key(), asked);
        loop {
            let now = Instant::now().max(asked + began.elapsed());
            let wake = Wake::Thread(std::thread::current());
            let Some(until) = place.look(now, wake) else {
                return Ok(());
            };
            // Woken early (a call before it is gone, or for no reason), it looks again.
            std::thread::park_timeout(until.saturating_duration_since(now));
        }
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    impl IntervalLimiter {
        fn tracked_keys(&self) -> usize {
            self.state().keys.len()
        }
    }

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
        let now = Instant::now();
        let places = [(); 3].map(|()| limiter.ask(None, now));
        assert_eq!(look(&places[0], now), None);
        for waiting in &places[1..] {
            assert!(look(waiting, now).unwrap() >= now + FAR_FUTURE);
        }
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

    fn look(place: &Place<'_>, now: Instant) -> Option<Instant> {
        place.look(now, Wake::Thread(std::thread::current()))
    }

    // The first call is not polled and all are due: the later a call asked, the longer it
    // waits for those before it, so the second goes before the third, however they wake.
    #[tokio::test(start_paused = true)]
    async fn a_later_call_is_the_more_patient() {
        let limiter = IntervalLimiter::new(MINUTE);
        let start = Instant::now();
        let places = [(); 3].map(|()| limiter.ask(None, start));
        let due = start + MINUTE * 5;
        for (ahead, place) in (1..).zip(&places[1..]) {
            assert_eq!(look(place, due), Some(due + PATIENCE * ahead));
        }
        let later = due + PATIENCE;
        assert_eq!(look(&places[2], later), Some(due + PATIENCE * 2));
        assert_eq!(look(&places[1], later), None);
        assert_eq!(look(&places[2], later), Some(later + MINUTE));
    }

    #[tokio::test(start_paused = true)]
    async fn a_dropped_wait_costs_nothing() {
        // Issue #453: three dropped waits made the next call wait four intervals.
        let limiter = IntervalLimiter::new(MINUTE);
        let start = Instant::now();
        limiter.acquire(call(None)).await.unwrap();
        for _ in 0..3 {
            let wait = tokio::time::timeout(Duration::from_secs(1), limiter.acquire(call(None)));
            assert!(wait.await.is_err());
        }
        drop(limiter.acquire(call(None)));
        limiter.acquire(call(None)).await.unwrap();
        assert_eq!(start.elapsed(), MINUTE);
    }

    #[tokio::test(start_paused = true)]
    async fn a_dropped_wait_moves_the_later_ones_up() {
        let limiter = IntervalLimiter::new(MINUTE);
        let start = Instant::now();
        limiter.acquire(call(None)).await.unwrap();
        let dropped = limiter.acquire(call(None));
        let later = async {
            limiter.acquire(call(None)).await.unwrap();
            start.elapsed()
        };
        let drops = async {
            let wait = tokio::time::timeout(Duration::from_secs(30), dropped);
            assert!(wait.await.is_err());
        };
        assert_eq!(tokio::join!(later, drops).0, MINUTE);
    }

    // After a jump every waiting call is due at once: one goes, the others keep an
    // interval from the moment it went, and nobody overtakes.
    #[tokio::test(start_paused = true)]
    async fn a_jump_of_the_clock_lets_one_call_through() {
        let limiter: &'static IntervalLimiter = Box::leak(Box::new(IntervalLimiter::new(MINUTE)));
        limiter.acquire(call(None)).await.unwrap();
        let waits: Vec<_> = (0..5).map(|_| limiter.acquire(call(None))).collect();
        // Spawned last first, so that the later calls are polled before the earlier ones.
        let tasks: Vec<_> = waits
            .into_iter()
            .rev()
            .map(|wait| {
                tokio::spawn(async move {
                    wait.await.unwrap();
                    Instant::now()
                })
            })
            .collect();
        tokio::task::yield_now().await;
        let jumped = Instant::now() + MINUTE * 10;
        tokio::time::advance(MINUTE * 10).await;
        let mut gone = Vec::new();
        for task in tasks.into_iter().rev() {
            gone.push(task.await.unwrap());
        }
        assert!(gone[0] >= jumped);
        for pair in gone.windows(2) {
            assert_eq!(pair[1].duration_since(pair[0]), MINUTE, "{gone:?}");
        }
    }

    // A future that nobody polls must not hold the others up for ever: a consumer of
    // `buffered(n)` that itself calls the client would wait for itself.
    #[tokio::test(start_paused = true)]
    async fn a_wait_nobody_polls_is_passed_and_keeps_the_interval() {
        let limiter = IntervalLimiter::new(MINUTE);
        let start = Instant::now();
        limiter.acquire(call(None)).await.unwrap();
        let idle = limiter.acquire(call(None));
        limiter.acquire(call(None)).await.unwrap();
        // Its own turn, the second, and the patience.
        let second = start.elapsed();
        assert!(
            second >= MINUTE * 2 && second <= MINUTE * 2 + PATIENCE,
            "{second:?}"
        );
        // Passed, the idle one does not count: one interval, not two.
        limiter.acquire(call(None)).await.unwrap();
        assert_eq!(start.elapsed(), second + MINUTE);
        // Polled at last, it keeps the interval too.
        idle.await.unwrap();
        assert_eq!(start.elapsed(), second + MINUTE * 2);
    }

    #[cfg(feature = "blocking")]
    #[test]
    fn a_dropped_async_wait_wakes_a_blocked_thread() {
        let interval = Duration::from_millis(400);
        let limiter = IntervalLimiter::new(interval);
        limiter.acquire_blocking(call(None)).unwrap();
        let began = std::time::Instant::now();
        let dropped = limiter.acquire(call(None));
        std::thread::scope(|scope| {
            let blocked = scope.spawn(|| {
                limiter.acquire_blocking(call(None)).unwrap();
                began.elapsed()
            });
            std::thread::sleep(Duration::from_millis(50));
            drop(dropped);
            let waited = blocked.join().unwrap();
            assert!(waited < interval * 2, "{waited:?}");
        });
    }

    #[cfg(feature = "blocking")]
    #[test]
    fn blocked_threads_keep_the_interval() {
        let interval = Duration::from_millis(30);
        let limiter = IntervalLimiter::new(interval);
        let start = std::time::Instant::now();
        std::thread::scope(|scope| {
            for _ in 0..6 {
                scope.spawn(|| limiter.acquire_blocking(call(None)).unwrap());
            }
        });
        // The first at once, five more an interval apart.
        assert!(start.elapsed() >= interval * 5, "{:?}", start.elapsed());
    }

    #[cfg(feature = "blocking")]
    #[tokio::test(start_paused = true)]
    async fn a_blocking_wait_ends_although_the_clock_is_paused() {
        let limiter = IntervalLimiter::new(Duration::from_millis(20));
        tokio::task::spawn_blocking(move || {
            for _ in 0..3 {
                limiter.acquire_blocking(call(None)).unwrap();
            }
        })
        .await
        .unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn no_interval_no_wait() {
        let limiter = IntervalLimiter::per_key(Duration::ZERO);
        let start = Instant::now();
        for _ in 0..3 {
            limiter.acquire(call(Some("a"))).await.unwrap();
        }
        assert_eq!(start.elapsed(), Duration::ZERO);
        assert_eq!(limiter.tracked_keys(), 0);
    }

    // Issue #453, item 4: the keys are looked through once an interval, and what is held
    // are the keys of the last two intervals.
    #[test]
    fn keys_are_swept_once_an_interval_and_stay_bounded() {
        let limiter = IntervalLimiter::per_key(Duration::from_millis(100));
        let start = Instant::now();
        let mut sweeps = Vec::new();
        for n in 0..5_000_u64 {
            let now = start + Duration::from_millis(n);
            let place = limiter.ask(Some(&n.to_string()), now);
            assert_eq!(look(&place, now), None);
            assert!(limiter.tracked_keys() <= 201, "{}", limiter.tracked_keys());
            sweeps.push(limiter.state().sweep_at);
        }
        sweeps.dedup();
        assert_eq!(sweeps.len(), 50);
    }

    #[test]
    fn a_key_with_a_waiting_call_is_not_forgotten() {
        let limiter = IntervalLimiter::per_key(MINUTE);
        let start = Instant::now();
        assert_eq!(look(&limiter.ask(Some("a"), start), start), None);
        let waiting = limiter.ask(Some("a"), start);
        let later = start + MINUTE * 5;
        drop(limiter.ask(Some("b"), later));
        assert_eq!(limiter.tracked_keys(), 2);
        assert_eq!(look(&waiting, later), None);
        let next = limiter.ask(Some("a"), later);
        assert_eq!(look(&next, later), Some(later + MINUTE));
    }

    /// One call of the property test: its key, when it asks and when it gives up, in ms.
    #[derive(Debug, Clone)]
    struct Caller {
        key: usize,
        asks: u64,
        gives_up: Option<u64>,
    }

    /// Asks fall on multiples of 4 ms and drops 2 ms off them, so that a drop and a turn
    /// (the interval is a multiple of 4 too) never fall together.
    fn callers() -> impl Strategy<Value = Vec<Caller>> {
        let caller = (0..3_usize, 0..60_u64, proptest::option::of(0..120_u64));
        proptest::collection::vec(caller, 1..40).prop_map(|callers| {
            let mut callers: Vec<_> = callers
                .into_iter()
                .map(|(key, asks, patience)| Caller {
                    key,
                    asks: asks * 4,
                    gives_up: patience.map(|p| (asks + p) * 4 + 2),
                })
                .collect();
            callers.sort_by_key(|c| c.asks);
            callers
        })
    }

    /// When each caller goes by the rules alone, one millisecond after another: the first
    /// that waits goes once an interval has passed since the last one that went.
    fn by_the_rules(callers: &[Caller], interval: u64) -> Vec<Option<u64>> {
        let mut gone = vec![None; callers.len()];
        for key in 0..3 {
            let mut last: Option<u64> = None;
            for now in 0..3_000 {
                if last.is_some_and(|last| now < last + interval) {
                    continue;
                }
                let first = callers.iter().enumerate().find(|(n, c)| {
                    c.key == key
                        && gone[*n].is_none()
                        && c.asks <= now
                        && c.gives_up.is_none_or(|at| now < at)
                });
                if let Some((n, _)) = first {
                    gone[n] = Some(now);
                    last = Some(now);
                }
            }
        }
        gone
    }

    async fn by_the_limiter(callers: &[Caller], interval: u64) -> Vec<Option<u64>> {
        let limiter = Arc::new(IntervalLimiter::per_key(Duration::from_millis(interval)));
        let start = Instant::now();
        let mut tasks = Vec::new();
        for caller in callers.iter().cloned() {
            tokio::time::sleep_until(start + Duration::from_millis(caller.asks)).await;
            let limiter = Arc::clone(&limiter);
            tasks.push(tokio::spawn(async move {
                // No key for the third: the calls without one share an interval.
                let key = ["a", "b"].get(caller.key).copied();
                let wait = limiter.acquire(call(key));
                match caller.gives_up {
                    Some(at) => {
                        let at = start + Duration::from_millis(at);
                        tokio::time::timeout_at(at, wait).await.ok()?.unwrap();
                    }
                    None => wait.await.unwrap(),
                }
                Some(u64::try_from(start.elapsed().as_millis()).unwrap())
            }));
            // They ask in the order of the list.
            tokio::task::yield_now().await;
        }
        let mut gone = Vec::new();
        for task in tasks {
            gone.push(task.await.unwrap());
        }
        gone
    }

    proptest! {
        // The three rules of `Queue` at once: with every call polled, each goes exactly
        // when the rules say, whoever gives up.
        #[test]
        fn calls_go_when_the_rules_say(callers in callers(), interval in 1..12_u64) {
            let interval = interval * 4;
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_time()
                .start_paused(true)
                .build()
                .unwrap();
            let gone = runtime.block_on(by_the_limiter(&callers, interval));
            prop_assert_eq!(gone, by_the_rules(&callers, interval));
        }

        // Rule 1 with calls polled in any order or not at all, and a clock that stands
        // still or jumps; and nobody waits for ever.
        #[test]
        fn calls_let_through_are_never_closer_than_the_interval(
            steps in proptest::collection::vec(
                (0..4_u8, any::<prop::sample::Index>(), 0..150_u64),
                1..200,
            ),
        ) {
            let interval = Duration::from_millis(50);
            let limiter = IntervalLimiter::new(interval);
            let mut now = Instant::now();
            let mut last: Option<Instant> = None;
            let mut places = Vec::new();
            for (step, which, jump) in steps {
                match step {
                    0 => places.push(limiter.ask(None, now)),
                    1 if !places.is_empty() => {
                        places.remove(which.index(places.len()));
                    }
                    2 if !places.is_empty() => {
                        let at = which.index(places.len());
                        match look(&places[at], now) {
                            None => {
                                if let Some(last) = last {
                                    prop_assert!(now >= last + interval);
                                }
                                last = Some(now);
                                places.remove(at);
                            }
                            Some(until) => prop_assert!(until > now),
                        }
                    }
                    _ => now += Duration::from_millis(jump),
                }
            }
            // The last one alone is polled: it gets its turn past all the others.
            if let Some(place) = places.last() {
                let turns = u32::try_from(places.len()).unwrap() + 1;
                let limit = now + (interval + PATIENCE) * turns;
                while let Some(until) = look(place, now) {
                    now = until;
                    prop_assert!(now <= limit);
                }
                prop_assert!(last.is_none_or(|last| now >= last + interval));
            }
        }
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
