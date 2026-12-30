- **Changed behaviour:** the rate limiter is asked before every attempt of a call, not once
  per call, so the SDK's own repeats keep the limit too (the bank counts them, and
  go-monobank-sdk does the same). A repeat waits for its retry pause or the bank's
  `Retry-After` first and then for the limiter; with `IntervalLimiter` the longer of the two
  decides. A repeated call takes longer: with an interval of 60 s and the default three
  attempts, up to two minutes more; `RetryPolicy::none()` turns repeats off, which is what a
  long interval needs (Open Banking's `per_key` of 6 hours, say). A limiter of
  your own gets one `acquire` (or `acquire_blocking`) per request sent, with the same key.
  `Error::RateLimiter` still means that nothing was sent: if the limiter fails before a
  repeat, the call returns the failure that caused the repeat and logs a `warn`. Nothing
  changes without a limiter.
- **Changed behaviour:** the personal and acquiring webhook receivers fetch the bank's key
  past the rate limiter of the client you give them, so a failed fetch is repeated at once
  and not an interval later. A receiver still fetches the key at most once in 30 s.
