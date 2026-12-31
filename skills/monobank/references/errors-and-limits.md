# Errors, retries and limits

One error type, `Error`, for every call of every crate. It is `#[non_exhaustive]`: keep a wildcard
arm. Printing it is safe (no token, body, query string or personal data).

| Variant | Meaning | Do |
|---|---|---|
| `Api` | The bank answered with an unexpected status | Ask the `ApiError` |
| `Transport` | No answer, or (`is_body()`) a success whose body was lost | Retry later; for a payment, read its state first: with `is_body()` it may have been made (`is_timeout()` is then false) |
| `Decode` | Success status, body of another shape (a page to a call that returns nothing too), or with a repeated field that the SDK reads (the text names it) | Report it; do not repeat a payment |
| `ResponseTooLarge` | Answer past the size limit (a proxy, a wrong URL) | Check the network |
| `InvalidRequest` | Refused locally, nothing sent | Fix the input |
| `InsecureUrl` | Plain `http` to another machine | Use `https` |
| `Signature` | A webhook did not verify | Answer with an error, do not act |
| `RateLimiter`, `Deduper` | Your own limiter or deduper failed | See its error |
| `Row` | One row of a list cannot be read (`RowError`: number, list, field, kind; no values). Only from streams, iterators and `daily_report_rows`; a call for one page is `Decode`, with `DecodeError::row()` | The walk goes on, but its rows are not the whole list: do not reconcile, decide or move a "read up to here" mark past it |
| `PageOverflow` | 500+ statement rows in one second | See `personal.md` |
| `MissingData` | A readable answer without the call's data (`mono_id` for an access without permission `d`) | Use the call that fits the access |
| `StateFileInUse` | Another process or receiver uses the relay's `RelayApi::state_file` | Stop it first; `ReceiverBuilder::build_async` waits up to 30 s |

`Error::may_have_been_done()` is true when a call that changes something may have done it
although it returned the error: look the object up before a repeat, or repeat with the same
`IdempotencyKey`. Do not work it out from the variant or the status: a last 4xx is open too when
an earlier attempt may have arrived. `ApiError::id()`, `DecodeError::id()` and
`TransportError::id()` have the bank's id of what was made if the answer had it.

`ApiError`: branch on `status()` and `code()`, not on `description()` (the bank's text, often
Ukrainian). Helpers: `is_unauthorized`, `is_forbidden`, `is_not_found`, `is_rate_limited` (429 or
code `TMR`), `is_edge_block` (a 403 that is a page: `text/html`, or a body neither
blank nor JSON; the bank's edge blocked the IP for about a day; never retry it),
`retry_after`.

<!-- example: monobank/errors#next_step -->
```rust
/// What a program should do after a call that only reads failed, once the SDK has done its
/// own retries. A call that changes something may have been done: look first (`refund_next`).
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

## The bank's error codes

`ApiError::code()` is the bank's code: acquiring's `errCode` (constants in
`monobank::acquiring::error_code`, such as `WRONG_CANCEL_AMOUNT`, `CANCEL_NOT_AVAILABLE`,
`TOO_MANY_REQUESTS` = `TMR`), corp-api's `errorCode` (`monobank::business::error_code`,
such as `REGISTRY_NOT_PROCESSED`, `WEBHOOK_TOKEN_UNREACHABLE`), the first
`apiClientMessages` code of Open Banking (all of them: `client_messages(&api)`; the one
named code is `CURRENCY_MISMATCH`). The personal and corporate APIs and installment send
text only: branch on the status, the helpers above, and for corporate on
`AccessDenied::of(&error)` (401/404 of client calls) and `KeyRefused::of(&error)` (403).
Installment's `trace_id()` is for the bank's support; the error's text has it too. The code lists are open: keep a
wildcard arm. Branch on status and code in a plain function you can test:

<!-- example: monobank/errors#acquiring_codes -->
```rust
use monobank::acquiring::error_code as acquiring_code;

/// What a shop does after a refund (`cancel_invoice`) failed.
#[derive(Debug, PartialEq, Eq)]
enum RefundNext {
    /// The refund may have been done. Read the invoice before repeating.
    ReadInvoiceFirst,
    /// A wrong amount, or the payment is refunded already: the code does not say which. Read
    /// the invoice's `cancel_list`; never take this answer for a refund.
    CheckAmount,
    /// The bank does not refund this payment.
    NotRefundable,
    /// Too many requests: wait, then try again.
    Wait,
    /// The merchant token is wrong.
    FixToken,
    /// Anything else: show the bank's description to a person.
    Report,
}

/// The decision from whether the refund may have been done, the status and the bank's
/// `errCode`, the parts worth branching on.
fn refund_next(may_be_done: bool, status: u16, code: Option<&str>) -> RefundNext {
    match code {
        // The one 5xx that says that nothing was refunded.
        Some(acquiring_code::CANCEL_NOT_AVAILABLE) if status == 500 => RefundNext::NotRefundable,
        // Whatever the code says: an `errCode` in a 2xx leaves the refund open too.
        _ if may_be_done => RefundNext::ReadInvoiceFirst,
        Some(acquiring_code::WRONG_CANCEL_AMOUNT) => RefundNext::CheckAmount,
        Some(acquiring_code::TOO_MANY_REQUESTS) => RefundNext::Wait,
        Some(acquiring_code::FORBIDDEN) => RefundNext::FixToken,
        // The list of codes is open: the status alone still says enough here.
        _ if status == 429 => RefundNext::Wait,
        _ if status == 403 => RefundNext::FixToken,
        _ => RefundNext::Report,
    }
}

fn after_refund(error: &Error) -> RefundNext {
    let may_be_done = error.may_have_been_done();
    match error {
        Error::Api(api) => refund_next(may_be_done, api.status().as_u16(), api.code()),
        // No answer, or one that could not be read.
        _ if may_be_done => RefundNext::ReadInvoiceFirst,
        _ => RefundNext::Report,
    }
}
```

## What the SDK retries

Only a request that cannot do the work twice (`GET`/`HEAD`, a call with an `IdempotencyKey`, or a
call its crate marks idempotent) and only after a temporary failure (no answer, 429, any
5xx but 501 and 505). A `POST` that creates something is never repeated: a 502 can come after the bank did the work.
The acquiring crate sends its `POST` calls once, so after `Error::Transport` read the invoice's state
before trying again. A read whose answer broke off is repeated too, a call that changes something never.
Waits: the bank's `Retry-After` (at least 50 ms) if at most `max_delay`, else exponential backoff
with full jitter (base 500 ms, cap 30 s, 3 attempts). A longer wait than the cap is not waited out:
the error comes back with `retry_after()` (at most 24 h). The personal API sends no `Retry-After`, so its 429 is
retried after about 0.5 s and 1 s, which does not outwait its 60 s window: use a limiter, and the
retries wait for it too.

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

## Naming your application

`user_agent("myshop/2.1")` on any client builder makes the header
`myshop/2.1 monobank-rs/<version>`, so the bank's support can tell your calls apart. Visible
ASCII and spaces only: `build()` refuses anything else, or an empty value, with
`InvalidRequest`. It goes to the bank: no secrets or personal data. The personal webhook
receiver fetches the bank's key with its own client: to name the application there too, give
`Receiver::builder().key_client(..)` a `PublicClient` built with `user_agent`.

## Bank limits

| Call | Limit | Source |
|---|---|---|
| Rates | updated at most once in 5 minutes; 1 request per minute per IP; more calls get 429 | spec; per minute: corporate spec v261113 |
| `client_info` | one call per 60 s | spec |
| `statement` | one call per 60 s, per token | spec; per token: monobank's support (2026-12-23); not enforced in a live check on 2026-12-24 |
| Jars | not published; 429 `TMR` seen once (2026-12-16); `send.monobank.ua` is tighter | observed |
| Too many calls from one IP | blocked for about a day (`is_edge_block`) | observed |
| Acquiring | not published, 429 `TMR`; T2P payment status: one call in 5 s per payment (limiter key: the payment id) | acquiring docs |
| corp-api | per company; 429 with `X-Rate-Limit-Retry-After-Seconds`, honoured like `Retry-After` | corp-api docs |
| Corporate | `grants`: 10 requests a minute per key, invalid ones and the SDK's retries included; none documented for statements, only 429 for too many calls from one IP; statement limiter key: opaque, one per access and account | spec v261113 and SDK |
| Installment | not published; 429 among the answers | installment docs |
| Open Banking | a consent's `frequencyPerDay`; account calls give the consent id as limiter key | spec 2026.11.10 |

An unlisted limit is unknown, not absent.

## The limiter

`IntervalLimiter::new(interval)` spaces all calls of a client; `IntervalLimiter::per_key(interval)`
spaces each key separately. Corporate statements use the access and account together. Personal statements
share a key across accounts. Jars use the jar id. Calls without
a key share one interval. It is asked before every attempt, retries included: a retry waits for its
pause and then for the limiter (the longer one decides, they do not add up). So a retried call takes
longer, up to (attempts - 1) × interval: turn retries off with `RetryPolicy::none()` when the interval is
long. Webhook receivers fetch the bank's key past the client's limiter. If
your own limiter fails before the first attempt, the call returns `Error::RateLimiter` and nothing was
sent; before a retry it returns the failure that caused the retry. Make one client per token and share it:
clones share the limiter. To share a limit between different clients of one token, wrap the limiter in an `Arc`; never share
a `per_key` limiter between tokens, or their statements wait for each other.
For several processes implement `RateLimiter` over Redis or a database.

<!-- example: monobank/rates#limiter -->
```rust
// A safety net on top of the cache: if some loop asks too often, the client waits
// instead of the bank answering HTTP 429 (and, for a flood, blocking the address).
// No repeats: they would wait for the limiter too, 5 minutes each.
let client = PublicClient::builder()
    .retry(RetryPolicy::none())
    .rate_limiter(IntervalLimiter::new(Duration::from_secs(5 * 60)))
    .build()?;
```
