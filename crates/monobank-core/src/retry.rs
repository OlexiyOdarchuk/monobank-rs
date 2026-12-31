//! When and how long to wait before repeating a request.

use core::time::Duration;

use jiff::civil::DateTime;
use jiff::tz::TimeZone;

#[cfg(any(feature = "tokio", feature = "blocking"))]
use crate::error::{Error, Result};
use crate::wire::{Headers, StatusCode};

/// When the SDK repeats a failed request by itself.
///
/// Before sending, the SDK retries connection failures for every method (DNS failure,
/// connection refused, failed TLS handshake). The same attempt limit and backoff apply.
///
/// For timeouts, including connect timeouts, and failures after sending, the SDK
/// repeats a request only if **both** hold:
///
/// 1. It cannot do the work twice: a read (`GET`, `HEAD`), a call with an
///    [`IdempotencyKey`](crate::IdempotencyKey), or a call the API crate documents as
///    idempotent. A `POST` that creates something (an invoice, a payment) without a key
///    is never sent again: a 502 can arrive after the bank already did the work, and a
///    second request would do it again. The same goes for a `DELETE`, unless the API
///    crate knows that repeating one is harmless: a 502 that comes after the bank
///    deleted the object would otherwise be followed by a 404 ("already cancelled"),
///    and the call would fail although it worked.
/// 2. The failure is temporary: no answer at all (connect error, timeout, broken
///    connection; an answer that broke off counts for a read only, as the bank has handled
///    the request), or HTTP 429 or any 5xx but 501 and 505, which a repeat does not change.
///    Other statuses are answers, not accidents, and come back as [`Error::Api`](crate::Error::Api) at once. A 403 from the
///    bank's edge ([`ApiError::is_edge_block`](crate::ApiError::is_edge_block)) is never
///    repeated.
///
/// Between attempts it waits:
///
/// - what the bank asked for in `Retry-After` (or corp-api's
///   `X-Rate-Limit-Retry-After-Seconds`), but at least 50 ms, if that is at most
///   [`max_delay`](Self::max_delay); if the bank asks for longer, the SDK does not wait
///   at all and returns the error, with [`ApiError::retry_after`](crate::ApiError::retry_after)
///   telling the caller how long the bank wants;
/// - otherwise a random time between zero and `base_delay × 2^(retry − 1)`, at most
///   `max_delay` ("full jitter": clients that failed together do not retry together).
///
/// # HTTP 429 (too many requests)
///
/// - **With a hint** (`Retry-After`, or corp-api's `X-Rate-Limit-Retry-After-Seconds`):
///   the SDK waits exactly that long and tries again, if the wait is at most
///   `max_delay`; a longer one is not waited out: the call fails at once with
///   [`ApiError::is_rate_limited`](crate::ApiError::is_rate_limited) and
///   [`retry_after`](crate::ApiError::retry_after) set.
/// - **Without a hint** (the personal API sends none): retried with the backoff above,
///   like a 5xx. With the defaults that is about 0.5 s and then 1 s, much shorter than
///   the personal API's 60-second window, so without a rate limiter those retries usually
///   get 429 again and the call fails with the last one. To stay under such limits, pace
///   the calls with an [`IntervalLimiter`]: the retries then wait for it too.
///
/// The default: 3 attempts in total, `base_delay` 500 ms, `max_delay` 30 s.
///
/// # With a rate limiter
///
/// A client's rate limiter, if it has one, is asked before every attempt: a retry waits as
/// above first and then for the limiter. The two do not add up with an
/// [`IntervalLimiter`]: its interval runs from the attempt before, so the longer of the
/// two decides. A call that is repeated takes longer that way: up to
/// (attempts − 1) × interval more, which is two minutes with 60 s and three attempts, and
/// 12 hours with an interval of 6 hours. It is longer still if other calls are waiting for
/// the same limiter (a retry goes after them). If a late answer is of no use to you, turn
/// the retries off with [`none`](Self::none).
///
/// ```
/// use std::time::Duration;
/// use monobank_core::RetryPolicy;
///
/// // Defaults: 3 attempts, 500 ms base, 30 s cap.
/// let default = RetryPolicy::default();
///
/// // Patient: 5 attempts, and accept a `Retry-After` of up to a minute.
/// let patient = RetryPolicy::default()
///     .max_attempts(5)
///     .max_delay(Duration::from_secs(61));
///
/// // Never repeat anything: the caller has its own retry loop.
/// let none = RetryPolicy::none();
/// # let _ = (default, patient, none);
/// ```
///
#[cfg_attr(feature = "std", doc = "[`IntervalLimiter`]: crate::IntervalLimiter")]
#[cfg_attr(
    not(feature = "std"),
    doc = docs_rs_link!("`IntervalLimiter`", "struct.IntervalLimiter.html")
)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RetryPolicy {
    max_attempts: u32,
    base_delay: Duration,
    max_delay: Duration,
}

impl Default for RetryPolicy {
    fn default() -> Self {
        Self {
            max_attempts: 3,
            base_delay: Duration::from_millis(500),
            max_delay: Duration::from_secs(30),
        }
    }
}

impl RetryPolicy {
    /// One attempt, no retries.
    #[must_use]
    pub fn none() -> Self {
        Self::default().max_attempts(1)
    }

    /// Attempts in total, the first one included. `0` and `1` both mean "no retries".
    #[must_use]
    pub fn max_attempts(mut self, attempts: u32) -> Self {
        self.max_attempts = attempts.max(1);
        self
    }

    /// The backoff of the first retry; each further retry doubles it.
    #[must_use]
    pub fn base_delay(mut self, delay: Duration) -> Self {
        self.base_delay = delay;
        self
    }

    /// The longest single wait, for backoff and for the bank's `Retry-After` alike.
    #[must_use]
    pub fn max_delay(mut self, delay: Duration) -> Self {
        self.max_delay = delay;
        self
    }

    #[cfg(test)]
    fn attempts(&self) -> u32 {
        self.max_attempts
    }

    /// How long to wait before retry number `retry` (1 for the second attempt), or
    /// `None` to stop because the bank asked for a longer wait than allowed. The jitter
    /// comes from the operating system's random numbers.
    #[cfg(test)]
    fn delay(&self, retry: u32, server_hint: Option<Duration>) -> Option<Duration> {
        self.delay_with(retry, server_hint, random_u64())
    }

    /// [`delay`](Self::delay) with the random number given.
    fn delay_with(
        &self,
        retry: u32,
        server_hint: Option<Duration>,
        random: u64,
    ) -> Option<Duration> {
        match server_hint {
            // "At once" would spend the attempts within a few milliseconds.
            Some(hint) if hint <= self.max_delay => {
                Some(hint.max(SHORTEST_HINT).min(self.max_delay))
            }
            Some(_) => None,
            None => Some(full_jitter(
                backoff_ceiling(self.base_delay, self.max_delay, retry),
                random,
            )),
        }
    }

    /// The decision after attempt number `attempt` (from 1) failed with a temporary
    /// error (an API error that
    /// [`ApiRequest::should_retry`](crate::ApiRequest::should_retry) accepts, or a
    /// transport failure the SDK's front-end judged safe to repeat): how long to wait
    /// before the next attempt, or `None` to give up and return that error.
    ///
    /// It gives up when the attempts are used up, or when the bank asked (`hint`, from
    /// [`ApiError::retry_after`](crate::ApiError::retry_after)) for a longer wait than
    /// [`max_delay`](Self::max_delay). A hint under 50 ms counts as 50 ms (never more than
    /// `max_delay`). Without a hint the wait is the full jitter of the
    /// type's docs; `random` is any random number (a device passes one from its RNG).
    /// Pure: every front-end (async, blocking, a device) makes the same decisions.
    ///
    /// ```
    /// use std::time::Duration;
    /// use monobank_core::RetryPolicy;
    ///
    /// let policy = RetryPolicy::default(); // 3 attempts
    /// let hint = Some(Duration::from_secs(2));
    /// assert_eq!(policy.next_delay(1, hint, 0), hint);
    /// assert_eq!(policy.next_delay(3, hint, 0), None); // no attempts left
    /// assert_eq!(policy.next_delay(1, Some(Duration::from_secs(60)), 0), None);
    /// ```
    #[must_use]
    pub fn next_delay(
        &self,
        attempt: u32,
        hint: Option<Duration>,
        random: u64,
    ) -> Option<Duration> {
        if attempt >= self.max_attempts {
            return None;
        }
        self.delay_with(attempt, hint, random)
    }
}

/// The least a repeat waits when the server names a wait (`0`, or a date in the past).
const SHORTEST_HINT: Duration = Duration::from_millis(50);

/// What one attempt came to.
#[cfg(any(feature = "tokio", feature = "blocking"))]
pub(crate) enum Attempt<T> {
    /// Final: success, or a failure that repeating would not fix.
    Done(Result<T>),
    /// Nothing was sent: the request could not be signed or built.
    NotSent(Error),
    /// A temporary failure; `hint` is the wait the server asked for.
    Retry {
        error: Error,
        status: Option<StatusCode>,
        hint: Option<Duration>,
    },
}

/// The retry loop's decisions, without its clock: every front-end runs its attempts
/// through one of these, so they repeat and wait alike. The decisions are
/// [`RetryPolicy::next_delay`]'s.
#[cfg(any(feature = "tokio", feature = "blocking"))]
pub(crate) struct Retries<'a> {
    policy: &'a RetryPolicy,
    /// The number of the attempt being made, from 1.
    number: u32,
}

/// What to do after an attempt.
#[cfg(any(feature = "tokio", feature = "blocking"))]
pub(crate) enum Next<T> {
    /// Return this.
    Done(Result<T>),
    /// Return the failure before this attempt, or this one if it was the first.
    NotSent(Error),
    /// Wait this long, then ask the rate limiter and make the next attempt. `failed` is
    /// what the attempt came to: the call's error if the limiter cannot decide.
    Wait { wait: Duration, failed: Error },
}

/// The call's error when the rate limiter failed with `limiter` before an attempt;
/// `failed` is the failure that made the call repeat (`None` before the first attempt).
///
/// `Error::RateLimiter` tells the caller that nothing was sent, so before a repeat the
/// limiter's error is only logged. Its fixed `Display` alone: the source is the user's, and
/// may name the key or the address of their store.
#[cfg(any(feature = "tokio", feature = "blocking"))]
fn refused(limiter: Error, failed: Option<Error>) -> Error {
    let Some(failed) = failed else {
        return limiter;
    };
    let error: &dyn core::fmt::Display = match &limiter {
        Error::RateLimiter(_) => &limiter,
        // A limiter should not return any other, and it may print what it holds.
        _ => &"not an Error::RateLimiter",
    };
    tracing::warn!(
        %error,
        "the rate limiter failed before a repeat: the request is not repeated, and the call \
         returns the failure before it"
    );
    failed
}

/// The call's error when an attempt could not be signed or built: that of the attempt before,
/// if there was one, as in [`refused`]. An authorizer may be the user's, so its error is not
/// logged.
#[cfg(any(feature = "tokio", feature = "blocking"))]
fn not_sent(error: Error, failed: Option<Error>) -> Error {
    let Some(failed) = failed else {
        return error;
    };
    tracing::warn!(
        "the repeat could not be signed or built: the request is not repeated, and the call \
         returns the failure before it"
    );
    failed
}

#[cfg(any(feature = "tokio", feature = "blocking"))]
impl<'a> Retries<'a> {
    pub(crate) fn new(policy: &'a RetryPolicy) -> Self {
        Self { policy, number: 1 }
    }

    /// The number of the next attempt, from 1.
    pub(crate) fn number(&self) -> u32 {
        self.number
    }

    /// The decision after the current attempt came to `attempt`; `random` is any
    /// random number, for the jitter.
    pub(crate) fn after<T>(&mut self, attempt: Attempt<T>, random: u64) -> Next<T> {
        let (error, status, hint) = match attempt {
            Attempt::Done(result) => return Next::Done(result),
            Attempt::NotSent(error) => return Next::NotSent(error),
            Attempt::Retry {
                error,
                status,
                hint,
            } => (error, status, hint),
        };
        let Some(wait) = self.policy.next_delay(self.number, hint, random) else {
            return Next::Done(Err(error));
        };
        // The pause alone: the rate limiter's wait after it is not known yet.
        let wait_ms = u64::try_from(wait.as_millis()).unwrap_or(u64::MAX);
        match status {
            Some(status) => {
                tracing::debug!(
                    attempt = self.number,
                    status = status.as_u16(),
                    wait_ms,
                    "retrying"
                );
            }
            None => tracing::debug!(
                attempt = self.number,
                wait_ms,
                "retrying after a transport error"
            ),
        }
        self.number += 1;
        Next::Wait {
            wait,
            failed: error,
        }
    }
}

/// Runs `attempt` (numbered from 1) until it is done, the policy's attempts are used up, or
/// the server asks for a longer wait than the policy allows; sleeps between attempts.
/// Before every attempt, and after the sleep, it waits for `admit` (the rate limiter).
#[cfg(feature = "tokio")]
pub(crate) async fn run_with_retries<T, A, Admitted, F, Fut>(
    policy: &RetryPolicy,
    admit: A,
    attempt: F,
) -> Result<T>
where
    A: FnMut() -> Admitted,
    Admitted: Future<Output = Result<()>>,
    F: FnMut(u32) -> Fut,
    Fut: Future<Output = Attempt<T>>,
{
    run_with_retries_using(policy, random_u64, tokio::time::sleep, admit, attempt).await
}

/// [`run_with_retries`] with the random numbers from `random` and the waits done by
/// `sleep`.
#[cfg(feature = "tokio")]
async fn run_with_retries_using<T, A, Admitted, F, Fut, S, Slept>(
    policy: &RetryPolicy,
    mut random: impl FnMut() -> u64,
    mut sleep: S,
    mut admit: A,
    mut attempt: F,
) -> Result<T>
where
    A: FnMut() -> Admitted,
    Admitted: Future<Output = Result<()>>,
    F: FnMut(u32) -> Fut,
    Fut: Future<Output = Attempt<T>>,
    S: FnMut(Duration) -> Slept,
    Slept: Future<Output = ()>,
{
    let mut retries = Retries::new(policy);
    let mut before = None;
    loop {
        if let Err(e) = admit().await {
            return Err(refused(e, before));
        }
        match retries.after(attempt(retries.number()).await, random()) {
            Next::Done(result) => return result,
            Next::NotSent(error) => return Err(not_sent(error, before)),
            Next::Wait { wait, failed } => {
                sleep(wait).await;
                before = Some(failed);
            }
        }
    }
}

/// The blocking twin of [`run_with_retries`]: the same decisions, the calling thread
/// sleeps between attempts and in `admit`.
#[cfg(feature = "blocking")]
pub(crate) fn run_blocking<T>(
    policy: &RetryPolicy,
    admit: impl FnMut() -> Result<()>,
    attempt: impl FnMut(u32) -> Attempt<T>,
) -> Result<T> {
    run_blocking_using(policy, random_u64, std::thread::sleep, admit, attempt)
}

/// [`run_blocking`] with the random numbers from `random` and the waits done by
/// `sleep`.
#[cfg(feature = "blocking")]
fn run_blocking_using<T>(
    policy: &RetryPolicy,
    mut random: impl FnMut() -> u64,
    mut sleep: impl FnMut(Duration),
    mut admit: impl FnMut() -> Result<()>,
    mut attempt: impl FnMut(u32) -> Attempt<T>,
) -> Result<T> {
    let mut retries = Retries::new(policy);
    let mut before = None;
    loop {
        if let Err(e) = admit() {
            return Err(refused(e, before));
        }
        match retries.after(attempt(retries.number()), random()) {
            Next::Done(result) => return result,
            Next::NotSent(error) => return Err(not_sent(error, before)),
            Next::Wait { wait, failed } => {
                sleep(wait);
                before = Some(failed);
            }
        }
    }
}

/// `min(cap, base × 2^(retry − 1))`, without overflow.
pub(crate) fn backoff_ceiling(base: Duration, cap: Duration, retry: u32) -> Duration {
    let factor = 1u32
        .checked_shl(retry.saturating_sub(1))
        .unwrap_or(u32::MAX);
    base.checked_mul(factor).unwrap_or(Duration::MAX).min(cap)
}

/// A uniformly random wait in `[0, ceiling]`, from a random number.
pub(crate) fn full_jitter(ceiling: Duration, random: u64) -> Duration {
    let ceiling_nanos = u64::try_from(ceiling.as_nanos()).unwrap_or(u64::MAX);
    let nanos = match ceiling_nanos.checked_add(1) {
        Some(range) => random % range,
        None => random,
    };
    Duration::from_nanos(nanos)
}

/// Randomness for jitter. If the system generator fails, the middle of the range is
/// a fine wait: jitter only spreads clients out.
#[cfg(any(feature = "tokio", feature = "blocking"))]
fn random_u64() -> u64 {
    getrandom::u64().unwrap_or(u64::MAX / 2)
}

/// Statuses that mean "try again later", not "no".
#[doc(hidden)]
#[must_use]
pub fn is_retryable_status(status: StatusCode) -> bool {
    status == StatusCode::TOO_MANY_REQUESTS
        || (status.is_server_error()
            && status != StatusCode::NOT_IMPLEMENTED
            && status != StatusCode::HTTP_VERSION_NOT_SUPPORTED)
}

/// A server-supplied wait: `Retry-After` (seconds or an HTTP date), else corp-api's
/// `X-Rate-Limit-Retry-After-Seconds` (seconds).
///
/// A date is measured from the `Date` of the same answer, so this machine's clock does not
/// matter; from `now` only if the answer has no `Date` that can be read.
#[doc(hidden)]
#[must_use]
pub fn retry_after(headers: &Headers, now: Option<jiff::Timestamp>) -> Option<Duration> {
    let header = |name| headers.get_str(name).map(str::trim);
    header("retry-after")
        .and_then(|value| {
            delay_seconds(value).or_else(|| {
                let sent = header("date").and_then(|date| http_date(date, A_KNOWN_YEAR));
                until_http_date(value, sent.or(now)?)
            })
        })
        .or_else(|| header("x-rate-limit-retry-after-seconds").and_then(delay_seconds))
        .map(|wait| wait.min(LONGEST_HINT))
}

/// 2026-01-01T00:00:00Z: tells the century of a `Date` with a year of two digits, which this
/// machine's clock must not decide.
const A_KNOWN_YEAR: jiff::Timestamp = jiff::Timestamp::constant(1_767_225_600, 0);

/// The longest wait [`retry_after`] tells. A longer one means the same to a caller, and
/// this one can be added to a clock or stored without an overflow.
const LONGEST_HINT: Duration = Duration::from_secs(24 * 60 * 60);

/// `delay-seconds` of RFC 9110: digits, any number of them. One too big for the type is a
/// long wait, not a missing hint, which would be answered with a repeat at once.
fn delay_seconds(value: &str) -> Option<Duration> {
    let digits = value.strip_prefix('+').unwrap_or(value);
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    Some(Duration::from_secs(digits.parse().unwrap_or(u64::MAX)))
}

/// The wait until an HTTP date, zero for a date in the past. A date past the last moment
/// that can be calculated with (9999-12-30) is a long wait, not a missing hint, as in
/// [`delay_seconds`].
fn until_http_date(value: &str, now: jiff::Timestamp) -> Option<Duration> {
    if is_past_the_last_moment(value) {
        return Some(Duration::MAX);
    }
    let wait = http_date(value, now)?.duration_since(now);
    Some(Duration::try_from(wait).unwrap_or(Duration::ZERO))
}

/// Whether `value` is an HTTP date with a year of four digits that no [`jiff::Timestamp`] can
/// hold. RFC 850's form has two digits, so it is never that far.
fn is_past_the_last_moment(value: &str) -> bool {
    let at = match value.split_once(", ") {
        Some((_, rest)) => rest
            .strip_suffix(" GMT")
            .and_then(|rest| DateTime::strptime("%d %b %Y %H:%M:%S", rest).ok()),
        None => value
            .split_once(' ')
            .and_then(|(_, rest)| DateTime::strptime("%b %e %H:%M:%S %Y", rest).ok()),
    };
    at.is_some_and(|at| at.year() > 0 && in_utc(at).is_none())
}

/// The three forms of an HTTP date that RFC 9110 (5.6.7) has a recipient read:
/// IMF-fixdate, RFC 850's and asctime's. A wrong day of the week does not matter.
fn http_date(value: &str, now: jiff::Timestamp) -> Option<jiff::Timestamp> {
    static PARSER: jiff::fmt::rfc2822::DateTimeParser =
        jiff::fmt::rfc2822::DateTimeParser::new().relaxed_weekday(true);
    if let Ok(at) = PARSER.parse_timestamp(value) {
        return Some(at);
    }
    let at = match value.split_once(", ") {
        Some((_, rest)) => rfc_850_date(rest.strip_suffix(" GMT")?, now)?,
        None => {
            let (_, rest) = value.split_once(' ')?;
            DateTime::strptime("%b %e %H:%M:%S %Y", rest).ok()?
        }
    };
    in_utc(at)
}

/// `06-Nov-94 08:49:37`. The year is the latest one that is at most 50 years ahead.
fn rfc_850_date(value: &str, now: jiff::Timestamp) -> Option<DateTime> {
    let (date, time) = value.split_once(' ')?;
    let (day, year) = date.rsplit_once('-')?;
    let year = year
        .parse::<i16>()
        .ok()
        .filter(|y| (0..100).contains(y) && year.len() == 2)?;
    let today = TimeZone::UTC.to_datetime(now);
    let latest = today.checked_add(jiff::Span::new().years(50)).ok()?;
    let century = today.year() - today.year().rem_euclid(100);
    [100, 0, -100].into_iter().find_map(|shift| {
        // 29 February exists in one century and not in another.
        let text = alloc::format!("{day}-{:04} {time}", century + shift + year);
        let at = DateTime::strptime("%d-%b-%Y %H:%M:%S", text).ok()?;
        (at <= latest).then_some(at)
    })
}

fn in_utc(at: DateTime) -> Option<jiff::Timestamp> {
    TimeZone::UTC.to_timestamp(at).ok()
}

#[cfg(test)]
mod tests {
    use alloc::string::String;

    use proptest::prelude::*;

    use super::*;

    fn headers(name: &'static str, value: &str) -> Headers {
        let mut h = Headers::new();
        h.insert(name, String::from(value));
        h
    }

    /// 2026-01-01T00:00:00Z, so a date in `Retry-After` gives a known wait.
    fn now() -> jiff::Timestamp {
        jiff::Timestamp::from_second(1_767_225_600).unwrap()
    }

    fn retry_after(headers: &Headers) -> Option<Duration> {
        super::retry_after(headers, Some(now()))
    }

    // The decisions of the type's docs, without a runtime: stop when the attempts are
    // used up; a hint is waited out if it is at most `max_delay`, else the error is
    // returned; without a hint, full jitter under `base × 2^(n − 1)` capped at
    // `max_delay`.
    #[test]
    fn next_delay_follows_the_documented_rules() {
        let policy = RetryPolicy::default(); // 3 attempts, 500 ms, 30 s
        let hint = Some(Duration::from_secs(3));
        assert_eq!(policy.next_delay(1, hint, 7), hint);
        assert_eq!(policy.next_delay(2, hint, 7), hint);
        assert_eq!(policy.next_delay(3, hint, 7), None);
        assert_eq!(policy.next_delay(4, None, 7), None);
        assert_eq!(
            policy.next_delay(1, Some(Duration::from_secs(30)), 0),
            Some(Duration::from_secs(30))
        );
        assert_eq!(policy.next_delay(1, Some(Duration::from_secs(31)), 0), None);
        // "Now" is a pause of 50 ms (issue #453): three attempts within a few
        // milliseconds would be one.
        let floor = Some(Duration::from_millis(50));
        assert_eq!(policy.next_delay(1, Some(Duration::ZERO), 0), floor);
        assert_eq!(
            policy.next_delay(1, Some(Duration::from_millis(49)), 0),
            floor
        );
        // Never over `max_delay`, the longest single wait.
        let short = policy.max_delay(Duration::from_millis(20));
        assert_eq!(
            short.next_delay(1, Some(Duration::ZERO), 0),
            Some(Duration::from_millis(20))
        );
        // No hint: random 0 waits nothing; random = ceiling (in ns) waits the ceiling.
        assert_eq!(policy.next_delay(1, None, 0), Some(Duration::ZERO));
        assert_eq!(
            policy.next_delay(1, None, 500_000_000),
            Some(Duration::from_millis(500))
        );
        assert_eq!(
            policy.next_delay(2, None, 1_000_000_000),
            Some(Duration::from_secs(1))
        );
        // The range is 0 to the ceiling, both ends included: one past it wraps to 0.
        assert_eq!(
            policy.next_delay(1, None, 500_000_001),
            Some(Duration::ZERO)
        );
        assert_eq!(
            policy.next_delay(2, None, 1_000_000_001),
            Some(Duration::ZERO)
        );
        // One attempt: nothing is repeated, whatever the hint.
        assert_eq!(RetryPolicy::none().next_delay(1, None, 5), None);
        assert_eq!(RetryPolicy::none().next_delay(1, hint, 5), None);
    }

    proptest! {
        #[test]
        fn next_delay_never_exceeds_the_cap(
            attempt in 1u32..10,
            hint_ms in proptest::option::of(0u64..100_000),
            random in any::<u64>(),
        ) {
            let policy = RetryPolicy::default().max_attempts(5);
            let hint = hint_ms.map(Duration::from_millis);
            match policy.next_delay(attempt, hint, random) {
                Some(wait) => {
                    prop_assert!(attempt < 5);
                    prop_assert!(wait <= Duration::from_secs(30));
                    if let Some(hint) = hint {
                        prop_assert_eq!(wait, hint.max(Duration::from_millis(50)));
                    }
                }
                None => prop_assert!(attempt >= 5 || hint.is_some_and(|h| h > Duration::from_secs(30))),
            }
        }
    }

    #[test]
    fn ceiling_doubles_and_is_capped() {
        let base = Duration::from_millis(500);
        let cap = Duration::from_secs(30);
        assert_eq!(backoff_ceiling(base, cap, 1), Duration::from_millis(500));
        assert_eq!(backoff_ceiling(base, cap, 2), Duration::from_secs(1));
        assert_eq!(backoff_ceiling(base, cap, 3), Duration::from_secs(2));
        assert_eq!(backoff_ceiling(base, cap, 7), Duration::from_secs(30));
        assert_eq!(backoff_ceiling(base, cap, u32::MAX), cap);
        assert_eq!(
            backoff_ceiling(Duration::MAX, Duration::MAX, 40),
            Duration::MAX
        );
    }

    proptest! {
        #[test]
        fn jitter_stays_within_bounds(
            base_ms in 0u64..100_000,
            cap_ms in 0u64..1_000_000,
            retry in 0u32..100,
            random in any::<u64>(),
        ) {
            let base = Duration::from_millis(base_ms);
            let cap = Duration::from_millis(cap_ms);
            let ceiling = backoff_ceiling(base, cap, retry);
            let wait = full_jitter(ceiling, random);
            prop_assert!(wait <= ceiling);
            prop_assert!(wait <= cap);
            let exp = base.saturating_mul(1u32.checked_shl(retry.saturating_sub(1)).unwrap_or(u32::MAX));
            prop_assert!(wait <= exp);
        }

        #[test]
        fn policy_delay_stays_within_bounds(retry in 1u32..20) {
            let policy = RetryPolicy::default();
            let wait = policy.delay(retry, None).unwrap();
            prop_assert!(wait <= Duration::from_secs(30));
            prop_assert!(wait <= backoff_ceiling(Duration::from_millis(500), Duration::from_secs(30), retry));
        }
    }

    #[test]
    fn jitter_reaches_both_ends() {
        let ceiling = Duration::from_nanos(10);
        assert_eq!(full_jitter(ceiling, 0), Duration::ZERO);
        assert_eq!(full_jitter(ceiling, 10), ceiling);
        assert_eq!(full_jitter(ceiling, 11), Duration::ZERO);
        assert_eq!(full_jitter(Duration::MAX, 5), Duration::from_nanos(5));
    }

    #[test]
    fn server_hint_wins_unless_too_long() {
        let policy = RetryPolicy::default();
        assert_eq!(
            policy.delay(1, Some(Duration::from_secs(3))),
            Some(Duration::from_secs(3))
        );
        assert_eq!(policy.delay(1, Some(Duration::from_secs(60))), None);
        let patient = policy.max_delay(Duration::from_secs(61));
        assert_eq!(
            patient.delay(1, Some(Duration::from_secs(60))),
            Some(Duration::from_secs(60))
        );
    }

    #[test]
    fn attempts_are_at_least_one() {
        assert_eq!(RetryPolicy::none().attempts(), 1);
        assert_eq!(RetryPolicy::default().max_attempts(0).attempts(), 1);
        assert_eq!(RetryPolicy::default().attempts(), 3);
    }

    // The bank's clock against itself: this machine's may be anywhere.
    #[test]
    fn a_date_is_measured_from_the_date_of_the_same_answer() {
        let at = |seconds| jiff::Timestamp::from_second(seconds).unwrap();
        // 1970-01-01, 2100-01-01, none.
        for clock in [Some(at(0)), Some(at(4_102_444_800)), None] {
            let wait = |date: &str, until: &str| {
                let mut headers = headers("retry-after", until);
                headers.insert("date", String::from(date));
                super::retry_after(&headers, clock)
            };
            let seconds = |s| Some(Duration::from_secs(s));
            let date = "Thu, 01 Jan 2026 00:00:00 GMT";
            for (until, expected) in [
                ("Thu, 01 Jan 2026 00:01:40 GMT", seconds(100)),
                ("Thursday, 01-Jan-26 00:01:40 GMT", seconds(100)),
                ("Thu Jan  1 00:01:40 2026", seconds(100)),
                ("Wed, 31 Dec 2025 23:59:59 GMT", seconds(0)),
                (date, seconds(0)),
                // The same cap as for a number.
                ("Fri, 01 Jan 2027 00:00:00 GMT", seconds(86_400)),
                ("7", seconds(7)),
                ("soon", None),
            ] {
                assert_eq!(wait(date, until), expected, "{clock:?} {until}");
            }
            let old = wait(
                "Thursday, 01-Jan-26 00:00:00 GMT",
                "Thu, 01 Jan 2026 00:01:40 GMT",
            );
            assert_eq!(old, seconds(100), "{clock:?}");
        }
        // Past the last moment that can be calculated with, from any clock.
        for far in ["Fri, 31 Dec 9999 23:59:59 GMT", "Fri Dec 31 23:59:59 9999"] {
            let mut headers = headers("retry-after", far);
            assert_eq!(retry_after(&headers), Some(LONGEST_HINT), "{far}");
            headers.insert("date", String::from("Thu, 01 Jan 2026 00:00:00 GMT"));
            assert_eq!(super::retry_after(&headers, None), Some(LONGEST_HINT));
        }
        for no_date in ["Fri, 32 Dec 9999 23:59:59 GMT", "Fri, 31 Dec 9999 23:59:59"] {
            assert_eq!(
                retry_after(&headers("retry-after", no_date)),
                None,
                "{no_date}"
            );
        }
        // Without a date that can be read only the clock is left.
        let mut unread = headers("retry-after", "Thu, 01 Jan 2026 00:01:40 GMT");
        unread.insert("date", String::from("today"));
        assert_eq!(retry_after(&unread), Some(Duration::from_secs(100)));
        assert_eq!(super::retry_after(&unread, None), None);
    }

    #[test]
    fn parses_retry_after() {
        assert_eq!(
            retry_after(&headers("retry-after", "120")),
            Some(Duration::from_secs(120))
        );
        assert_eq!(
            retry_after(&headers("retry-after", " 0 ")),
            Some(Duration::ZERO)
        );
        assert_eq!(retry_after(&headers("retry-after", "soon")), None);
        assert_eq!(retry_after(&headers("retry-after", "-5")), None);
        assert_eq!(
            retry_after(&headers("retry-after", "Sun, 06 Nov 1994 08:49:37 GMT")),
            Some(Duration::ZERO)
        );
        // 100 s after `now()`.
        assert_eq!(
            retry_after(&headers("retry-after", "Thu, 01 Jan 2026 00:01:40 GMT")),
            Some(Duration::from_secs(100))
        );
        // A date with no clock to compare to is not a wait.
        assert_eq!(
            super::retry_after(
                &headers("retry-after", "Thu, 01 Jan 2026 00:01:40 GMT"),
                None
            ),
            None
        );
        assert_eq!(
            retry_after(&headers("x-rate-limit-retry-after-seconds", "15")),
            Some(Duration::from_secs(15))
        );
        assert_eq!(retry_after(&Headers::new()), None);
        // Both headers: the standard one wins; an unreadable one falls back to corp-api's.
        let mut both = headers("retry-after", "7");
        both.insert("x-rate-limit-retry-after-seconds", "15");
        assert_eq!(retry_after(&both), Some(Duration::from_secs(7)));
        both.insert("retry-after", "soon");
        assert_eq!(retry_after(&both), Some(Duration::from_secs(15)));
    }

    const DAY: Duration = Duration::from_secs(86_400);

    // Issue #453: at most 24 h, and a number too big for any integer is a long wait, not
    // "no hint" (RFC 9110, 10.2.3: `delay-seconds = 1*DIGIT`, with no upper bound).
    #[test]
    fn a_long_wait_is_shown_as_24_hours() {
        for name in ["retry-after", "x-rate-limit-retry-after-seconds"] {
            assert_eq!(
                retry_after(&headers(name, "86399")),
                Some(DAY - Duration::from_secs(1))
            );
            for long in [
                "86400",
                "86401",
                "18446744073709551615",
                "18446744073709551616",
                "99999999999999999999999999999999999999999999",
            ] {
                assert_eq!(retry_after(&headers(name, long)), Some(DAY), "{long}");
            }
            for not_a_number in ["", "+", "9999999999999999999999x", "1e30", "1 2", "0.5"] {
                assert_eq!(
                    retry_after(&headers(name, not_a_number)),
                    None,
                    "{not_a_number}"
                );
            }
        }
        assert_eq!(
            retry_after(&headers("retry-after", "Fri, 01 Jan 2027 00:00:00 GMT")),
            Some(DAY)
        );
        // Such a wait is not waited out: the caller learns it.
        assert_eq!(RetryPolicy::default().next_delay(1, Some(DAY), 0), None);
    }

    // RFC 9110, 5.6.7: "a recipient ... MUST accept all three", with its own examples,
    // which are one moment.
    #[test]
    fn the_three_forms_of_a_date_are_read() {
        let forms = [
            "Sun, 06 Nov 1994 08:49:37 GMT",
            "Sunday, 06-Nov-94 08:49:37 GMT",
            "Sun Nov  6 08:49:37 1994",
        ];
        let moment: jiff::Timestamp = "1994-11-06T08:49:37Z".parse().unwrap();
        let before = moment - jiff::SignedDuration::from_secs(100);
        for form in forms {
            let headers = headers("retry-after", form);
            assert_eq!(
                super::retry_after(&headers, Some(before)),
                Some(Duration::from_secs(100)),
                "{form}"
            );
            assert_eq!(
                super::retry_after(&headers, Some(moment)),
                Some(Duration::ZERO),
                "{form}"
            );
            // Decades later: in the past.
            assert_eq!(retry_after(&headers), Some(Duration::ZERO), "{form}");
        }
        // A day of two digits in asctime's form, and a wrong weekday.
        for form in ["Thu Jan 01 00:01:40 2026", "Fri, 01 Jan 2026 00:01:40 GMT"] {
            assert_eq!(
                retry_after(&headers("retry-after", form)),
                Some(Duration::from_secs(100)),
                "{form}"
            );
        }
        for broken in [
            "Sunday, 99-Nov-94 08:49:37 GMT",
            "Sunday, 06-Nov-94",
            "Sun Nov  6 08:49:37",
            "Sun Nov  6 08:49:37 1994 and more",
            "Sunday, 06-Nov-94 08:49:37 EET",
        ] {
            assert_eq!(
                retry_after(&headers("retry-after", broken)),
                None,
                "{broken}"
            );
        }
    }

    // RFC 9110, 5.6.7: a two-digit year that "appears to be more than 50 years in the
    // future" is "the most recent year in the past that had the same last two digits".
    #[test]
    fn a_year_of_two_digits_is_at_most_50_years_ahead() {
        // `now()` is 2026-01-01T00:00:00Z.
        for (form, wait) in [
            ("Thursday, 01-Jan-26 00:01:40 GMT", Duration::from_secs(100)),
            ("Friday, 01-Jan-27 00:00:00 GMT", DAY),
            // 50 years to the second, then a second more: 1976.
            ("Wednesday, 01-Jan-76 00:00:00 GMT", DAY),
            ("Thursday, 01-Jan-76 00:00:01 GMT", Duration::ZERO),
            ("Friday, 31-Dec-99 23:59:59 GMT", Duration::ZERO),
        ] {
            assert_eq!(
                retry_after(&headers("retry-after", form)),
                Some(wait),
                "{form}"
            );
        }
    }

    /// A scenario for both loops: the attempts fail with these (status, hint) pairs,
    /// in order, then succeed; `None` is a transport error.
    #[cfg(all(feature = "tokio", feature = "blocking"))]
    type Scenario = &'static [Option<(u16, Option<u64>)>];

    #[cfg(all(feature = "tokio", feature = "blocking"))]
    fn scripted(script: Scenario, number: u32) -> Attempt<u32> {
        match script.get(number as usize - 1) {
            None => Attempt::Done(Ok(number)),
            // Numbered, so a loop that returns another attempt's error is caught.
            Some(failure) => Attempt::Retry {
                error: Error::invalid(alloc::format!("attempt {number}")),
                status: failure.and_then(|(s, _)| StatusCode::from_u16(s).ok()),
                hint: failure.and_then(|(_, h)| h).map(Duration::from_secs),
            },
        }
    }

    /// The same scenario through the async loop and the blocking loop, each with a
    /// recorded sleep and the same random numbers: the same attempts, the same waits,
    /// the same result. The front-ends cannot drift apart.
    #[cfg(all(feature = "tokio", feature = "blocking"))]
    #[tokio::test]
    async fn the_async_and_the_blocking_loops_decide_alike() {
        let scenarios: &[(RetryPolicy, Scenario)] = &[
            (RetryPolicy::default(), &[]),
            (RetryPolicy::default(), &[Some((503, None))]),
            (RetryPolicy::default(), &[Some((503, None)), None]),
            // Attempts used up: the third failure is returned.
            (RetryPolicy::default(), &[None, None, None, None]),
            // The bank's wait, within max_delay, then one past it.
            (RetryPolicy::default(), &[Some((429, Some(2)))]),
            (RetryPolicy::default(), &[Some((429, Some(31)))]),
            (
                RetryPolicy::default().max_attempts(5),
                &[None, None, None, None],
            ),
            (RetryPolicy::none(), &[Some((500, None))]),
        ];
        for (policy, script) in scenarios {
            let numbers = || {
                let mut n = 0x9e37_79b9_7f4a_7c15_u64;
                move || {
                    n = n.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
                    n
                }
            };

            let async_slept = std::cell::Cell::new(Duration::ZERO);
            let mut async_waits = Vec::new();
            let async_result = run_with_retries_using(
                policy,
                numbers(),
                |wait| {
                    async_slept.set(async_slept.get() + wait);
                    std::future::ready(())
                },
                || std::future::ready(Ok(())),
                |n| {
                    async_waits.push(async_slept.get());
                    std::future::ready(scripted(script, n))
                },
            )
            .await;

            let slept = std::cell::Cell::new(Duration::ZERO);
            let mut blocking_waits = Vec::new();
            let blocking_result = run_blocking_using(
                policy,
                numbers(),
                |wait| slept.set(slept.get() + wait),
                || Ok(()),
                |n| {
                    blocking_waits.push(slept.get());
                    scripted(script, n)
                },
            );

            assert_eq!(async_waits, blocking_waits, "{script:?}");
            let async_result = async_result.map_err(|e| e.to_string());
            let blocking_result = blocking_result.map_err(|e| e.to_string());
            assert_eq!(async_result, blocking_result, "{script:?}");
            // The last attempt's error, never an earlier one.
            if let Err(e) = &blocking_result {
                let last = blocking_waits.len();
                assert!(e.ends_with(&format!("attempt {last}")), "{e} {script:?}");
            }
        }
    }

    /// What a loop did, in order.
    #[cfg(all(feature = "tokio", feature = "blocking"))]
    #[derive(Debug, Clone, PartialEq)]
    enum Did {
        Slept(Duration),
        AskedLimiter,
        Attempted(u32),
    }

    /// Runs `script` through both loops with a limiter whose request number `refuses`
    /// (from 1) fails, and returns what each did and came to.
    #[cfg(all(feature = "tokio", feature = "blocking"))]
    async fn with_limiter(
        script: Scenario,
        refuses: Option<usize>,
    ) -> [(Vec<Did>, std::result::Result<u32, String>); 2] {
        use std::cell::RefCell;
        let policy = RetryPolicy::default();
        let ask = |did: &RefCell<Vec<Did>>| {
            did.borrow_mut().push(Did::AskedLimiter);
            let did = did.borrow();
            let asked = did.iter().filter(|d| **d == Did::AskedLimiter).count();
            if Some(asked) == refuses {
                Err(Error::RateLimiter("store down".into()))
            } else {
                Ok(())
            }
        };

        let did = RefCell::new(Vec::new());
        let result = run_with_retries_using(
            &policy,
            || 0,
            |wait| {
                did.borrow_mut().push(Did::Slept(wait));
                std::future::ready(())
            },
            || std::future::ready(ask(&did)),
            |n| {
                did.borrow_mut().push(Did::Attempted(n));
                std::future::ready(scripted(script, n))
            },
        )
        .await;
        let in_async = (did.take(), result.map_err(|e| e.to_string()));

        let result = run_blocking_using(
            &policy,
            || 0,
            |wait| did.borrow_mut().push(Did::Slept(wait)),
            || ask(&did),
            |n| {
                did.borrow_mut().push(Did::Attempted(n));
                scripted(script, n)
            },
        );
        [in_async, (did.take(), result.map_err(|e| e.to_string()))]
    }

    /// Issue #437: the limiter is asked before every attempt, and before a repeat only
    /// once its pause is over.
    #[cfg(all(feature = "tokio", feature = "blocking"))]
    #[tokio::test]
    async fn the_limiter_is_asked_before_every_attempt_after_the_pause() {
        let two = Duration::from_secs(2);
        for (did, result) in with_limiter(&[Some((429, Some(2))), None], None).await {
            assert_eq!(
                did,
                [
                    Did::AskedLimiter,
                    Did::Attempted(1),
                    Did::Slept(two),
                    Did::AskedLimiter,
                    Did::Attempted(2),
                    Did::Slept(Duration::ZERO),
                    Did::AskedLimiter,
                    Did::Attempted(3),
                ]
            );
            assert_eq!(result, Ok(3));
        }
        // No repeat follows, so the limiter is not asked for one: attempts used up, and
        // a wait past `max_delay`.
        for (did, _) in with_limiter(&[None, None, None], None).await {
            assert_eq!(did.last(), Some(&Did::Attempted(3)));
        }
        for (did, _) in with_limiter(&[Some((429, Some(31)))], None).await {
            assert_eq!(did, [Did::AskedLimiter, Did::Attempted(1)]);
        }
    }

    /// `Error::RateLimiter` says that nothing was sent, so only the first request to the
    /// limiter may end the call with it.
    #[cfg(all(feature = "tokio", feature = "blocking"))]
    #[tokio::test]
    async fn a_limiter_that_fails_before_a_repeat_gives_the_earlier_failure() {
        for (did, result) in with_limiter(&[None, None], Some(1)).await {
            assert_eq!(did, [Did::AskedLimiter]);
            let error = result.unwrap_err();
            assert_eq!(error, Error::RateLimiter("".into()).to_string());
        }
        for refuses in [2_u32, 3] {
            for (did, result) in with_limiter(&[None, None], Some(refuses as usize)).await {
                // It ends at the limiter: the repeat is not sent.
                assert_eq!(did.last(), Some(&Did::AskedLimiter));
                let error = result.unwrap_err();
                let earlier = format!("attempt {}", refuses - 1);
                assert!(error.ends_with(&earlier), "{error}");
            }
        }
    }

    /// Runs the retry loop over a fake attempt that fails `failures` times with
    /// `hint`, and returns how long after the start each attempt began.
    async fn attempt_times(
        policy: RetryPolicy,
        failures: u32,
        hint: Option<Duration>,
    ) -> (Result<()>, Vec<Duration>) {
        attempt_times_with(policy, failures, hint, || std::future::ready(Ok(()))).await
    }

    /// [`attempt_times`] with a rate limiter.
    async fn attempt_times_with<Admitted: Future<Output = Result<()>>>(
        policy: RetryPolicy,
        failures: u32,
        hint: Option<Duration>,
        admit: impl FnMut() -> Admitted,
    ) -> (Result<()>, Vec<Duration>) {
        let start = tokio::time::Instant::now();
        let mut times = Vec::new();
        let result = run_with_retries(&policy, admit, |n| {
            times.push(start.elapsed());
            async move {
                if n <= failures {
                    Attempt::Retry {
                        error: Error::invalid("temporary"),
                        status: Some(StatusCode::SERVICE_UNAVAILABLE),
                        hint,
                    }
                } else {
                    Attempt::Done(Ok(()))
                }
            }
        })
        .await;
        (result, times)
    }

    /// The times of the attempts of a call that fails twice, with an `IntervalLimiter`.
    async fn paced_times(interval: u64, hint: Option<u64>) -> Vec<u64> {
        use crate::limit::{IntervalLimiter, RateLimitContext, RateLimiter};
        let limiter = IntervalLimiter::new(Duration::from_secs(interval));
        let (result, times) = attempt_times_with(
            RetryPolicy::default(),
            2,
            hint.map(Duration::from_secs),
            || limiter.acquire(RateLimitContext::new(&crate::wire::Method::GET, "/x", None)),
        )
        .await;
        assert!(result.is_ok());
        times.iter().map(Duration::as_secs).collect()
    }

    #[tokio::test(start_paused = true)]
    async fn repeats_keep_the_interval_of_the_limiter() {
        // Pauses of at most 0.5 s and 1 s run out inside the interval.
        assert_eq!(paced_times(60, None).await, [0, 60, 120]);
        // The bank's wait and the interval run together: the longer one decides, they do
        // not add up.
        assert_eq!(paced_times(10, Some(7)).await, [0, 10, 20]);
        assert_eq!(paced_times(10, Some(30)).await, [0, 30, 60]);
    }

    #[tokio::test(start_paused = true)]
    async fn a_repeat_waits_behind_the_calls_that_asked_before_it() {
        use crate::limit::{IntervalLimiter, RateLimitContext, RateLimiter};
        let limiter = std::sync::Arc::new(IntervalLimiter::new(Duration::from_secs(60)));
        let ask = || limiter.acquire(RateLimitContext::new(&crate::wire::Method::GET, "/x", None));
        let mut first = true;
        let (result, times) = attempt_times_with(RetryPolicy::default(), 1, None, || {
            let slot = ask();
            // Another call asks while the first attempt is out: it gets the slot at 60 s.
            if std::mem::take(&mut first) {
                let limiter = std::sync::Arc::clone(&limiter);
                tokio::spawn(async move {
                    let get = &crate::wire::Method::GET;
                    limiter
                        .acquire(RateLimitContext::new(get, "/x", None))
                        .await
                });
            }
            slot
        })
        .await;
        assert!(result.is_ok());
        assert_eq!(times, [Duration::ZERO, Duration::from_secs(120)]);
    }

    #[tokio::test(start_paused = true)]
    async fn backoff_waits_stay_within_bounds() {
        let policy = RetryPolicy::default()
            .base_delay(Duration::from_secs(1))
            .max_delay(Duration::from_secs(5));
        for _ in 0..20 {
            let (result, times) = attempt_times(policy.max_attempts(6), 10, None).await;
            assert!(result.is_err());
            assert_eq!(times.len(), 6);
            let ceilings = [1, 2, 4, 5, 5].map(Duration::from_secs);
            for (pair, ceiling) in times.windows(2).zip(ceilings) {
                let gap = pair[1] - pair[0];
                assert!(gap <= ceiling, "{gap:?} > {ceiling:?}");
            }
        }
    }

    #[tokio::test(start_paused = true)]
    async fn server_wait_is_kept_exactly() {
        let (result, times) =
            attempt_times(RetryPolicy::default(), 1, Some(Duration::from_secs(7))).await;
        assert!(result.is_ok());
        assert_eq!(times, [Duration::ZERO, Duration::from_secs(7)]);
    }

    #[tokio::test(start_paused = true)]
    async fn longer_server_wait_stops_at_once() {
        let (result, times) =
            attempt_times(RetryPolicy::default(), 1, Some(Duration::from_secs(31))).await;
        assert!(result.is_err());
        assert_eq!(times, [Duration::ZERO]);
    }

    #[tokio::test(start_paused = true)]
    async fn attempts_are_limited() {
        let (result, times) = attempt_times(RetryPolicy::default().max_attempts(1), 5, None).await;
        assert!(result.is_err());
        assert_eq!(times.len(), 1);
        let (result, times) = attempt_times(RetryPolicy::default(), 2, None).await;
        assert!(result.is_ok());
        assert_eq!(times.len(), 3);
    }

    #[test]
    fn retryable_statuses() {
        let retryable = |s: u16| is_retryable_status(StatusCode::from_u16(s).unwrap());
        // Every 5xx but 501 and 505, which a repeat does not change.
        for s in 500..=599 {
            assert_eq!(retryable(s), s != 501 && s != 505, "{s}");
        }
        for s in 100..=499 {
            assert_eq!(retryable(s), s == 429, "{s}");
        }
    }
}
