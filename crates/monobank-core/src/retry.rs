//! When and how long to wait before repeating a request.

use std::time::Duration;

use reqwest::StatusCode;
use reqwest::header::{HeaderMap, RETRY_AFTER};

/// When the SDK repeats a failed request by itself.
///
/// A request is repeated only if **both** hold:
///
/// 1. It cannot do the work twice: a read (`GET`, `HEAD`, `DELETE`), a call with an
///    [`IdempotencyKey`](crate::IdempotencyKey), or a call the API crate documents as
///    idempotent. A `POST` that creates something (an invoice, a payment) without a key
///    is never repeated: a 502 can arrive after the bank already did the work, and a
///    second request would do it again.
/// 2. The failure is temporary: no answer at all (connect error, timeout, broken
///    connection), or HTTP 429, 500, 502, 503, 504. Other statuses are answers, not
///    accidents, and come back as [`Error::Api`](crate::Error::Api) at once. A 403 from the
///    bank's edge ([`ApiError::is_edge_block`](crate::ApiError::is_edge_block)) is never
///    repeated.
///
/// Between attempts it waits:
///
/// - what the bank asked for in `Retry-After` (or corp-api's
///   `X-Rate-Limit-Retry-After-Seconds`), if that is at most
///   [`max_delay`](Self::max_delay); if the bank asks for longer, the SDK does not wait
///   at all and returns the error, with [`ApiError::retry_after`](crate::ApiError::retry_after)
///   telling the caller how long the bank wants;
/// - otherwise a random time between zero and `base_delay × 2^(retry − 1)`, at most
///   `max_delay` ("full jitter": clients that failed together do not retry together).
///
/// The default: 3 attempts in total, `base_delay` 500 ms, `max_delay` 30 s.
///
/// The client-side rate limiter is asked once per call, not once per attempt: retries
/// are paced by the waits above.
///
/// ```
/// use std::time::Duration;
/// use monobank_core::RetryPolicy;
///
/// // Defaults: 3 attempts, 500 ms base, 30 s cap.
/// let default = RetryPolicy::default();
///
/// // Patient: 5 attempts, and wait out the personal API's 60-second limit.
/// let patient = RetryPolicy::default()
///     .max_attempts(5)
///     .max_delay(Duration::from_secs(61));
///
/// // Never repeat anything: the caller has its own retry loop.
/// let none = RetryPolicy::none();
/// # let _ = (default, patient, none);
/// ```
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

    pub(crate) fn attempts(&self) -> u32 {
        self.max_attempts
    }

    /// How long to wait before retry number `retry` (1 for the second attempt), or
    /// `None` to stop because the bank asked for a longer wait than allowed.
    pub(crate) fn delay(&self, retry: u32, server_hint: Option<Duration>) -> Option<Duration> {
        match server_hint {
            Some(hint) if hint <= self.max_delay => Some(hint),
            Some(_) => None,
            None => Some(full_jitter(
                backoff_ceiling(self.base_delay, self.max_delay, retry),
                random_u64(),
            )),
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
fn random_u64() -> u64 {
    getrandom::u64().unwrap_or(u64::MAX / 2)
}

/// Statuses that mean "try again later", not "no".
pub(crate) fn is_retryable_status(status: StatusCode) -> bool {
    matches!(
        status,
        StatusCode::TOO_MANY_REQUESTS
            | StatusCode::INTERNAL_SERVER_ERROR
            | StatusCode::BAD_GATEWAY
            | StatusCode::SERVICE_UNAVAILABLE
            | StatusCode::GATEWAY_TIMEOUT
    )
}

/// Transport failures where no answer arrived. Errors of building the request or of
/// redirects would fail the same way again.
pub(crate) fn is_retryable_transport(error: &reqwest::Error) -> bool {
    !(error.is_builder() || error.is_redirect() || error.is_status() || error.is_decode())
}

/// A server-supplied wait: `Retry-After` (seconds or an HTTP date), else corp-api's
/// `X-Rate-Limit-Retry-After-Seconds` (seconds).
pub(crate) fn retry_after(headers: &HeaderMap) -> Option<Duration> {
    let header = |name| {
        headers
            .get(name)
            .and_then(|v| v.to_str().ok())
            .map(str::trim)
    };
    if let Some(value) = header(RETRY_AFTER.as_str()) {
        if let Ok(seconds) = value.parse::<u64>() {
            return Some(Duration::from_secs(seconds));
        }
        if let Some(wait) = until_http_date(value) {
            return Some(wait);
        }
    }
    header("x-rate-limit-retry-after-seconds")
        .and_then(|v| v.parse::<u64>().ok())
        .map(Duration::from_secs)
}

/// The time from now until an HTTP date (`Sun, 06 Nov 1994 08:49:37 GMT`); zero if it
/// has passed.
fn until_http_date(value: &str) -> Option<Duration> {
    static PARSER: jiff::fmt::rfc2822::DateTimeParser = jiff::fmt::rfc2822::DateTimeParser::new();
    let at = PARSER.parse_timestamp(value).ok()?;
    let wait = at.duration_since(jiff::Timestamp::now());
    Some(Duration::try_from(wait).unwrap_or(Duration::ZERO))
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;
    use reqwest::header::HeaderValue;

    use super::*;

    fn headers(name: &'static str, value: &str) -> HeaderMap {
        let mut h = HeaderMap::new();
        h.insert(name, HeaderValue::from_str(value).unwrap());
        h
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
        assert_eq!(policy.delay(1, Some(Duration::ZERO)), Some(Duration::ZERO));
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
        let future = jiff::Timestamp::now() + jiff::SignedDuration::from_secs(100);
        let date = jiff::fmt::rfc2822::DateTimePrinter::new()
            .timestamp_to_rfc9110_string(&future)
            .unwrap();
        let wait = retry_after(&headers("retry-after", &date)).unwrap();
        assert!(
            wait > Duration::from_secs(95) && wait <= Duration::from_secs(100),
            "{wait:?}"
        );
        assert_eq!(
            retry_after(&headers("x-rate-limit-retry-after-seconds", "15")),
            Some(Duration::from_secs(15))
        );
        assert_eq!(retry_after(&HeaderMap::new()), None);
        // A huge value does not overflow; the policy then refuses to wait that long.
        assert_eq!(
            retry_after(&headers("retry-after", "18446744073709551615")),
            Some(Duration::from_secs(u64::MAX))
        );
    }

    #[test]
    fn retryable_statuses() {
        for s in [429, 500, 502, 503, 504] {
            assert!(is_retryable_status(StatusCode::from_u16(s).unwrap()), "{s}");
        }
        for s in [400, 401, 403, 404, 409, 501, 505] {
            assert!(
                !is_retryable_status(StatusCode::from_u16(s).unwrap()),
                "{s}"
            );
        }
    }
}
