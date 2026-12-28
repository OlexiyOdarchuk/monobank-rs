# Errors, retries and limits

One error type, `Error`, for every call of every crate. It is `#[non_exhaustive]`: keep a wildcard
arm. Printing it is safe (no token, body, query string or personal data).

| Variant | Meaning | Do |
|---|---|---|
| `Api` | The bank answered with an unexpected status | Ask the `ApiError` |
| `Transport` | No answer | Retry later; for a payment, read its state first |
| `Decode` | Success status, body of another shape | Report it; do not repeat a payment |
| `ResponseTooLarge` | Answer past the size limit (a proxy, a wrong URL) | Check the network |
| `InvalidRequest` | Refused locally, nothing sent | Fix the input |
| `InsecureUrl` | Plain `http` to another machine | Use `https` |
| `Signature` | A webhook did not verify | Answer with an error, do not act |
| `RateLimiter`, `Deduper` | Your own limiter or deduper failed | See its error |
| `PageOverflow` | 500+ statement rows in one second | See `personal.md` |

`ApiError`: branch on `status()` and `code()`, not on `description()` (the bank's text, often
Ukrainian). Helpers: `is_unauthorized`, `is_forbidden`, `is_not_found`, `is_rate_limited` (429 or
code `TMR`), `is_edge_block` (a 403 that is a page: `text/html`, or a body neither
blank nor JSON; the bank's edge blocked the IP for about a day; never retry it),
`retry_after`.

<!-- example: monobank/errors#next_step -->
```rust
/// What a program should do after a call failed, once the SDK has done its own retries.
enum Next {
    /// Try again, but not sooner than this.
    WaitAndRetry(Duration),
    /// Do not call the bank from this address for now: more calls make a block longer.
    StopCalling,
    /// The token is wrong or revoked: a person must get a new one.
    FixCredentials,
    /// Something a repeat will not fix (a bug, a changed answer): look at the error.
    Report,
}

fn next_step(error: &Error) -> Next {
    match error {
        // The bank's edge blocked the address (an HTML 403), usually for about a day.
        Error::Api(e) if e.is_edge_block() => Next::StopCalling,
        // 429, or the code `TMR`. Wait what the bank asked; the personal API asks nothing,
        // and its window is 60 seconds.
        Error::Api(e) if e.is_rate_limited() => {
            Next::WaitAndRetry(e.retry_after().unwrap_or(Duration::from_secs(60)))
        }
        Error::Api(e) if e.is_unauthorized() || e.is_forbidden() => Next::FixCredentials,
        // No answer at all: the network, or TLS. The SDK repeated what is safe to repeat.
        Error::Transport(_) => Next::WaitAndRetry(Duration::from_secs(10)),
        // `Error` may get new variants: anything else is a case for a person.
        _ => Next::Report,
    }
}
```

## What the SDK retries

Only a request that cannot do the work twice (`GET`/`HEAD`, a call with an `IdempotencyKey`, or a
call its crate marks idempotent) and only after a temporary failure (no answer, 429, 500, 502, 503,
504). A `POST` that creates something is never repeated: a 502 can come after the bank did the work.
The acquiring crate sends its `POST` calls once, so after `Error::Transport` read the invoice's state
before trying again. Waits: the bank's `Retry-After` if at most `max_delay`, else exponential backoff
with full jitter (base 500 ms, cap 30 s, 3 attempts). A longer wait than the cap is not waited out:
the error comes back with `retry_after()`. The personal API sends no `Retry-After`, so its 429 is
retried after about 0.5 s and 1 s, which does not outwait its 60 s window: use a limiter.

<!-- example: monobank/errors#policy -->
```rust
// The defaults are 3 attempts, 500 ms base delay, 30 s cap. Spelled out here; change
// what your program needs. `RetryPolicy::none()` turns the SDK's retries off.
let client = PublicClient::builder()
    .retry(
        RetryPolicy::default()
            .max_attempts(3)
            .base_delay(Duration::from_millis(500))
            .max_delay(Duration::from_secs(30)),
    )
    .build()?;
```

## Bank limits

| Call | Limit | Source |
|---|---|---|
| Rates | updated at most once in 5 minutes; 1 request per minute per IP; more calls get 429 | spec; per minute: corporate spec v261113 |
| `client_info` | one call per 60 s | spec |
| `statement` | one call per 60 s, per token | spec; per token: monobank's support (2026-12-23); not enforced in a live check on 2026-12-24 |
| Jars | not published; 429 `TMR` seen once (2026-12-16); `send.monobank.ua` is tighter | observed |
| Too many calls from one IP | blocked for about a day (`is_edge_block`) | observed |

An unlisted limit is unknown, not absent.

## The limiter

`IntervalLimiter::new(interval)` spaces all calls of a client; `IntervalLimiter::per_key(interval)`
spaces each key separately. Corporate statements use the access and account together. Jars use
the jar id. Calls without a key share one interval. It is asked once per call, not per retry. Make one client per token and share it:
clones share the limiter. To share a limit between different clients, wrap the limiter in an `Arc`.
For several processes implement `RateLimiter` over Redis or a database.

<!-- example: monobank/rates#limiter -->
```rust
// A safety net on top of the cache: if some loop asks too often, the client waits
// instead of the bank answering HTTP 429 (and, for a flood, blocking the address).
let client = PublicClient::builder()
    .rate_limiter(IntervalLimiter::new(Duration::from_secs(5 * 60)))
    .build()?;
```
