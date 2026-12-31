# Embedded (ESP32, embassy) and blocking mode

Status: decided by the maintainer on 2026-12-17 (list below), the relay pull endpoint
(section 9) included. Both parts are in scope for 1.0.0. This
note replaces the design sketches of #17 (blocking) and #67 (embedded); both are closed
when the issues of section 7 are opened. ARCHITECTURE.md no longer lists "Blocking API" as
out of scope. Why: the same refactor that a device needs (request building and parsing
without I/O) makes a blocking client a thin layer, so it stops being "a copy of every
call to maintain".

Issues opened on 2026-12-23: #161, #162, #163, #164, #165, #166, #167, #168, #169,
#170, #171, #172, #174.

Decided (maintainer, 2026-12-17):

- A pure calls layer plus the `endpoints!` macro list (section 2); the `calls` layer is
  public in 1.0.
- A separate crate `monobank-embassy` on its own 0.x version line, released together
  with `monobank` 1.0.
- Blocking on ureq 3 behind a `blocking` feature, with a new default feature `tokio` for
  the async client.
- The SDK ships the device TLS connector (embedded-tls, both Amazon anchors, a 32-byte
  RNG seed).
- Device scope: every API whose calls build `no_std`, plus polling; tokens on devices
  allowed under the rules of section 1.
- Relay pull (section 9) ships in 1.0 as its own issue right after #56; the mailbox is
  memory-only in 1.0; if #56 slips, devices poll.

Facts below were checked on 2026-12-17 (crates.io, the bank's hosts, spikes in a
throwaway folder). Spike results are marked "spike".

## 1. What a device can do, and what it should do

| Use | On an ESP32 | How |
|---|---|---|
| Public rates (`/bank/currency`) | Yes | 8.5 KB answer, 107 rows today; the bank updates it at most every 5 min, so poll at most that often. |
| Jar progress (`/bank/jar/{id}`) | Yes, no token | Balance and goal only, not who paid. Limit unknown (one 429 observed): poll every few minutes. |
| Payment tracker on a jar or card | Yes, with the owner's token | Poll `GET /personal/statement/{account}/{from}` once per 60 s (the spec's limit, per token according to monobank's support), match the comment code that `JarPayLink` puts in the link, dedupe by row id. |
| `client-info` | Yes | Small answer; 1 call per 60 s. |
| Long statements (500 rows) | Yes, streamed | See "Memory". |
| Receive webhooks on the device | No (1.0) | Needs a public HTTPS server on the device behind NAT. See section 6. |
| Verify webhook signatures | Yes | Personal events are **secp256k1** (`k256`), not P-256; acquiring is P-256 (`p256`). Both build `no_std` (spike). Useful once events reach the device (relay pull, 1.x). |
| Acquiring invoice status, create invoice | Yes | A vending machine shows a QR and polls `invoice/status`. Token risk below. |
| Installment order state | Possible | Same pattern as acquiring; not a priority. |
| Corporate, corp-api, Open Banking | Yes, through `calls` | In scope (maintainer, 2026-12-17): their calls build `no_std` and CI checks it. The docs warn that a provider's signing key or a corp-api token on a device carries the same risk as a personal token, or worse. Open Banking needs mTLS with the QWAC: the user's connector must present the client certificate; the SDK's connector does not in 1.0. |

**Memory.** A statement row is 300 to 500 bytes of JSON; a full answer of 500 rows is
about 200 KB (spike: 201 891 bytes for 500 rows like the spec's example). An ESP32-C3 has
about 400 KB of SRAM before Wi-Fi takes its share, so the device never holds a whole
answer. The plan: a small splitter finds where each array element ends (strings, escapes,
nesting) and hands each row's bytes to `serde_json::from_slice`. Spike: fed in pieces of 1
to 4096 bytes, it gives the same 500 rows as parsing the whole body, holding at most one
row (403 bytes). It frames, it does not parse, but it reads untrusted input, so it gets a
fuzz target and a property test against `serde_json`. A tracker rarely needs it: polling
from the last seen row returns a few rows.

**TLS.** `api.monobank.ua` and `send.monobank.ua` speak TLS 1.3 with an RSA-2048 chain:
leaf, Amazon RSA 2048 M01/M04, then "Amazon Root CA 1" cross-signed by "Starfield
Services Root Certificate Authority - G2". Spike (host, tokio) with `embedded-tls` 0.19
and its `rsa` feature: pinned to Starfield Services G2, the handshake verifies chain and
host name and `GET /bank/currency` returns 200; pinned to Amazon Root CA 1 it fails with
`InvalidCertificate`, because embedded-tls checks the whole chain the server sends
against one CA. So the connector needs a verifier that accepts either anchor (a small
wrapper over two `CertVerifier`s), or a change on AWS's side breaks every device. Options:

- `embedded-tls` 0.19 (pure Rust, TLS 1.3 only, `rsa` needs `alloc`). Chosen. It pulls
  its own `p256` 0.13 next to our 0.14 (more flash, no conflict).
- `mbedtls-rs` 0.4 (esp-rs, the successor of esp-mbedtls; C code, needs `alloc`). It
  skips certificate dates unless the `hook-wall-clock` feature and a clock are given.
  Kept as an alternative the user can plug in.
- `reqwless` 0.14 is not used as is: it seeds its TLS RNG from a 64-bit number
  (`ChaCha8Rng::seed_from_u64`) and uses embedded-tls 0.18 without RSA by default. Our
  connector seeds ChaCha20 with 32 bytes from the chip's RNG (Wi-Fi on, so the RNG is
  fed by RF noise).

Buffers: 16 640 bytes to read (one full TLS record) and 4 KiB to write worked in the spike.

**Clock.** The tracker needs no wall clock: `from` comes from the bank's own rows. Time
matters only for certificate dates. Sources, in order: the `Date` header of a verified
answer (TLS protects it), `/bank/sync` (it returns the bank's time), SNTP (`sntpc` 0.11,
or esp-hal's `embassy_sntp` example). Until a time is known, the connector checks chain
and host name but not dates, and says so in the docs.

**Token on a device.** A personal token reads every account and statement and can move
the webhook; it cannot move money. An acquiring token can create invoices and refund
payments (to the payer's card, still harmful). Flash is readable over UART or JTAG unless
flash encryption and secure boot are on. The docs say: prefer the jar endpoint (no
token) when a balance is enough; put a token only into an encrypted NVS partition,
never into the firmware image or git; turn on flash encryption and secure boot v2; revoke
at api.monobank.ua if the device is lost. The bank's rule (#71) still holds: your own
token, your own accounts. One upside: a device on a home network does not meet
`VPN_BLOCKED`, which hits VPS addresses.

**Limits.** No server-side webhooks, so events arrive with up to a minute's delay. One
statement call per 60 s, per token (monobank's support). Several devices on one token
share that limit. No HTTP/2, one connection at a time.

## 2. Architecture: share the code

What the code already separates. Every API method today is "check arguments, build an
`ApiRequest`, `transport.execute`, map the body". `ApiRequest` is a pure description;
`RetryPolicy::delay`, `is_retryable_status`, `retry_after` and
`IntervalLimiter::reserve` are pure. Acquiring, business and installment already funnel
through a crate-private `send` helper (2 or 3 call sites each).

What is welded to tokio or reqwest: `ApiRequest`, `Error` and `SignableRequest` use
`http` types (`http` 1.6 still refuses `no_std`); `Transport` and `read_capped` are
reqwest; `run_with_retries` sleeps with tokio; `IntervalLimiter` uses `tokio::time::Instant`;
`KeyCache` uses `tokio::sync::Mutex`; `Deduper` and `RateLimiter` return `BoxFuture`;
the statement streams (personal `pages.rs`, business `pages.rs`) mix paging logic with
tokio sleeps; `poll_invoice` likewise; receivers take `http::HeaderMap`.

Options compared:

| Option | Shares | Problem |
|---|---|---|
| **Sans-IO calls + thin front-ends** | models, validation, request building, parsing, retry decisions, paging logic | One mechanical pass over every method. |
| `maybe-async` (`is_sync` feature) | everything | The feature switches the whole crate: async and blocking cannot both exist in one build, and one dependency turning it on breaks the others. No `no_std`. |
| `bisync` / `maybe-async-cfg` (two modules from one source) | client code | A proc macro rewrites `.await`; core still needs sync twins of transport, limiter and key cache; nothing for embassy, where I/O traits and types differ. |
| Blocking wrapper owning a tokio runtime (#17's sketch) | everything, for blocking | Pulls tokio and reqwest into blocking builds, panics inside a runtime, does nothing for a device. |
| Duplicated thin clients | nothing | Two or three copies drift. |

Decision: sans-IO. Core gets `Call<T>`: an `ApiRequest` (own `Method`, own `StatusCode`,
headers as name/value pairs, body bytes) plus the answer type and its parse step. Each
API crate writes its endpoints once inside a `macro_rules!` list:

```rust
endpoints! {
    /// The invoice's status. `GET /api/merchant/invoice/status`. ...
    #[doc(alias = "/api/merchant/invoice/status")]
    pub fn invoice_status(&self, invoice: &InvoiceId) -> Invoice {
        require_id(invoice.as_str(), "the invoice id is empty")?;
        ApiRequest::get(STATUS).query("invoiceId", invoice.as_str())
    }
}
```

The macro writes `calls::invoice_status(..) -> Result<Call<Invoice>>` (pure, public),
`Client::invoice_status` (async, with the docs) and, with the `blocking` feature,
`blocking::Client::invoice_status` (docs: "Blocking form of ...", `# Errors` links back).
The body is today's code minus its last line. Spike: the macro builds and documents on
Rust 1.88, the three forms return the same result, and `?` in the body reaches the caller.
Streams, polling and receivers do not fit the macro: their logic becomes a pure state
machine ("next call", "take this answer") with a small loop per front-end (`Stream`,
`Iterator`, embassy loop). The existing property tests then test the pure machine.

Built in #162 (core). What the code showed, beyond the sketch above:

- The status is core's own `StatusCode`, a `u16` newtype (100 to 999) with `http`'s
  constant names, reason phrases and `Display`, rather than a bare `u16`: the errors'
  `status()` keeps `is_server_error()` and `StatusCode::NOT_FOUND`, and with `std` it
  compares equal to `http::StatusCode`. The errors' `method()` and `status()` return
  core's `Method` and `StatusCode`, not `http`'s, so they exist without `std`; code that
  passes them where `http`'s types are wanted adds `.into()`. Maintainer's decisions,
  2026-12-24: core's own types in the errors, and the newtype over a bare `u16` (this
  amends "status as `u16`" above). Headers are core's `Headers` (name/value pairs);
  `insert` never fails, a bad pair is left out and `Headers::check` reports it before
  sending, as `http`'s panicking `insert` could not.
- The macro's head names the module and the client's runner:
  `pub mod calls; impl Client via send;` (attributes before `impl`, such as
  `#[cfg(feature = "tokio")]`, go onto the generated block). The body may end in an
  `ApiRequest` (JSON answer) or a `Call<T>` (another parse step). Each endpoint is
  written docs first, then `#[doc(alias = "<wire path>")]` (required: it does not
  compile without one), then other attributes. Both forms carry the docs and the alias;
  the pure form adds a "Sending" section and names the async method in plain text, since
  that method is not built without `tokio`.
- The answer a front-end hands over is `Answer { status, headers, body }`;
  `Call::finish(&answer, now)` takes the clock as `Option<Timestamp>` for a
  `Retry-After` given as a date.
- Reports of undocumented behaviour and the webhook building blocks are behind `tokio`
  for now (the report code names `reqwest::Proxy`); the blocking front-end decides
  whether it reports.

The device front-end has no per-endpoint methods: `client.execute(calls::x(..)?).await`
and `client.execute_rows(call, |row| ..)` for arrays. Every endpoint that builds
`no_std` is reachable on a device with no extra code.

Rework, and whether it can be incremental: yes, behind the existing async API. Public
signatures of the async clients do not change; each crate moves its methods into the
macro in its own pull request, and the old and new forms can live side by side in a crate
while it moves. Rough size (lines changed, tests included): core L (over 1500), personal
M (9 methods, pager L), acquiring M (39 methods, mechanical, plus `poll_invoice`),
business L (27 methods, the 1100-line pager), corporate M (17), installment M (16), Open
Banking (PR #75, open) written in the new form or converted right after merging.
"One pass" in the sense the maintainer asked: once core and one crate are done, the rest
is the same edit repeated; adding a fourth front-end later is one transport and one
macro arm.

## 3. `no_std`

Spike: the pure layer builds for `riscv32imc-unknown-none-elf` on Rust 1.88 and 1.100,
and for `xtensa-esp32-none-elf` on the esp toolchain (`-Zbuild-std=core,alloc`), with:
`serde` (alloc), `serde_json` (`alloc`, `raw_value`), `jiff` (`alloc`, `serde`; the SDK
uses no time zone in code, so no tzdb), `thiserror` (no default features), `p256` and `k256`
(`ecdsa`), `sha2`, `hmac`, `base64` (`alloc`). `monobank-types` needed three lines: `#![no_std]`,
`extern crate alloc`, and `alloc::string::String` in `Money`'s padded `Display`. On the
ESP32-C3, `jiff` needs `portable-atomic`'s single-core mode, which esp-hal turns on.
Spike size on riscv32imc, `opt-level = "s"`, LTO: parsing rates and statements about
160 KB of flash, plus about 75 KB for both signature checks.

Building core (#162) showed one more thing: `jiff` depends on `portable-atomic`, which
on a chip without atomics (`riscv32imc`, the ESP32-C3) needs CAS from the firmware's
choice of single-core or critical-section mode. So the check is
`RUSTFLAGS="--cfg portable_atomic_unsafe_assume_single_core" cargo build -p
monobank-core --no-default-features --target riscv32imc-unknown-none-elf`; esp-hal turns
the mode on in a real firmware.

What else has to move: `http` types out of the pure layer (conversions stay behind `std`),
`std::error::Error` to `core::error::Error` (stable since 1.81), `HashMap` in pure code
(acquiring `order.rs`, personal and business pagers) to `BTreeMap`, `Timestamp::now()`
passed in as an argument in pure code, `getrandom` (jitter, UUIDs) behind
`std` with randomness passed in on a device, `bytes::Bytes` replaced by `Vec<u8>` in the
pure layer, `tracing` only in front-ends.

`alloc` or not: **`alloc`**. Without it, the models need a second set of fixed-size
types (the duplication this design avoids); `serde-json-core` 0.7 has no `RawValue`, which
installment and business decimals rely on; and verifying the bank's RSA chain needs
`alloc` in both embedded-tls and mbedtls-rs. Every Wi-Fi ESP32 firmware already has a heap:
`esp-radio` turns on `esp-alloc` by default.

## 4. Blocking mode

Backend: **`ureq` 3** (3.6.0, MSRV 1.85). `cargo tree` of a crate that only depends on
ureq with rustls: 21 crates, no tokio, no hyper; reqwest's blocking client: 90 (it runs a
tokio runtime on a thread); `monobank-personal` today: 135. ureq has `rustls`,
`native-tls` and `platform-verifier` features, so the TLS features of ARCHITECTURE map
onto it; redirects off, timeouts and body limits are settings. HTTP/1.1 only.

Retries: the same `RetryPolicy::delay`, `std::thread::sleep` between attempts. Limits: a
sync trait `BlockingRateLimiter`; `IntervalLimiter` implements both traits (its
`reserve` is already sync), so one limiter can pace an async and a blocking client. With
the `tokio` feature off, it uses `std::time::Instant`.

Built in #163 (core). What the code showed:

- Retries go through `RetryPolicy::next_delay` (the pure decision #162 made of `delay`),
  inside one crate-private stepper shared with the async loop; what an answer means
  (`front::judge`) is shared too. A test runs the same scenarios through both loops,
  and another through both transports against one mock server.
- `IntervalLimiter`'s blocking side is `BlockingRateLimiter::acquire_blocking`: the same
  `reserve`, then `std::thread::sleep` until the slot, so a limiter in an `Arc` paces
  both clients from one queue.
- The `endpoints!` line is `impl blocking::Client via send;` after the async one. The
  macro writes `#[cfg(feature = "blocking")]` itself: macro_rules cannot tell the
  attributes of that line from an endpoint's docs. The blocking form gets the
  endpoint's docs and alias (not only a "Blocking form of ..." line linking back): the
  async method may not be built, as #221 decided for the pure form.
- The environment's proxy is chosen by the SDK with exactly the rules of hyper-util
  0.1.22's `Matcher`, which reqwest uses (a test compares the two): the variable by the
  base URL's scheme, `ALL_PROXY` when that value is not a proxy, the first name set wins
  even when empty, no proxy at all in a CGI script, `NO_PROXY` (`*` only for domain
  names). Not ureq's `Proxy::try_from_env`, which takes the first of `ALL_PROXY`,
  `HTTPS_PROXY`, `HTTP_PROXY` for any scheme. A SOCKS proxy in the environment, or one
  that ureq refuses, fails `build`: ureq without its `socks-proxy` feature panics on every request
  through one. Connect errors whose phase ureq does not tell (refused, host or network
  unreachable) count as connect errors only for a request that is safe to resend. A body-less `POST`, `PUT` or
  `PATCH` goes with `Content-Length: 0`, from both clients and as Go's net/http
  sends it (RFC 9110 §8.6; ureq alone sends an empty chunked body, hyper alone no
  length; #314). `GET` and `DELETE` state no length.
- ureq's TLS: core's `rustls` maps to ureq's `rustls` plus `platform-verifier` (the
  system's roots, as reqwest's rustls backend), `native-tls` to
  `native-tls-no-default`. A root certificate replaces the system's roots in the
  blocking client (ureq has no way to add one to the platform verifier).
- A client certificate in the blocking client came with Open Banking (#174). ureq 3.6
  panics in the handshake on a key that does not match its certificate, so with
  `rustls` core checks the pair when the client is built, with the provider ureq then
  uses. With `native-tls` alone a wrong key fails the first request, and Windows refuses
  the certificate at build.
- Left for later: reports of undocumented behaviour from the blocking client (they need
  the async client).

Scope in 1.0: every API call and the personal statement stream (as an `Iterator`).
Blocking webhook receivers: 1.x; `verify` and `parse` are already public pure functions,
and the guide shows them in a sync handler.

Is a `blocking` feature on the facade enough: yes, passed through to each API crate,
next to a new default feature `tokio` for the async client. `default-features = false,
features = ["personal", "blocking", "rustls"]` builds with no tokio and no reqwest.

## 5. Crates and features

- Existing crates gain `std` (default), `tokio` (default: today's async client),
  `blocking`. With `std` off, a crate is its models plus `calls`. Additive.
- New crate **`monobank-embassy`**: the device front-end (a `Connect` trait over
  `embedded-io-async` 0.7, an HTTP/1.1 writer, `httparse` for the answer's head,
  Content-Length and chunked bodies, the row splitter, retries and a per-call deadline
  with `embassy-time` 0.5, a per-key limiter, and an optional embedded-tls connector
  behind a versioned feature `embedded-tls-0_19`, as #72 does for reqwest). It
  re-exports the device-safe crates' models and `calls`, so it is the device's one
  dependency. Spike: `embassy-time`, `embedded-io-async` and `httparse` build for riscv32imc on
  Rust 1.88.
- Not a facade feature: embassy, embedded-io and esp crates are 0.x and change often, so
  `monobank-embassy` keeps its own 0.x version and does not bind the 1.0 facade (decided
  2026-12-17).
- MSRV: unchanged (1.88) for every published crate. The firmware example needs Rust 1.100
  (esp-hal 1.3.0, esp-rtos 0.5, esp-alloc 0.12 and esp-radio 1.0.0-rc.0 declare it) and is
  not published.
- CI: a job builds the `no_std` crates and `monobank-embassy` for `riscv32imc-unknown-none-elf`
  on 1.88; a job builds the example firmware for the ESP32-C3 (embassy-executor 0.10,
  embassy-net 0.9, esp-radio with `wifi`) on stable, as its own Cargo project outside the
  workspace with its own lock file. Xtensa (ESP32, S3) needs the esp toolchain:
  `esp-rs/xtensa-toolchain` (v1.7.0) installs it in CI and esp-rs ships 1.100.0.0, so it
  works, at the cost of a toolchain download; run it weekly and on changes to
  `monobank-embassy`. Nothing is flashed in CI.

## 6. Failure handling on a device

| What fails | What happens |
|---|---|
| Wi-Fi drops | The call fails with a transport error; GETs are retried by the policy. The example waits for the link (`wait_config_up`) before the next poll. The SDK does not manage Wi-Fi. |
| A call hangs (TLS, half-open socket) | Each call has a deadline (default 30 s, `embassy_time::with_timeout`); it ends with a transport error. |
| Watchdog | The firmware feeds it in its loop and sets it above the call deadline (the example: 60 s). A reset is a reboot. |
| Reboot | The tracker keeps its cursor (last row time and the ids at that second) in flash and asks from that second again, dropping known ids. Writes only when rows arrive (flash wear); `sequential-storage` 8.0 in the example. |
| Offline over 31 days | One statement call covers 31 days. The personal pager's pure state machine is written to take rows one at a time, so it can walk the gap on a device; if that proves hard, device backfill moves to 1.x. |
| No time yet | Calls work; certificate dates are not checked until a time is known (section 1). |
| 429 after a reboot inside 60 s | `Retry-After` is honoured, else the next poll waits 60 s. |
| Webhooks behind NAT | The bank cannot reach the device, and the relay (`plans/webhook-relay.md`) only pushes, so it cannot either. Without a server the device polls. With a relay, the device pulls its events (section 9), still signed by the bank and verified on the device. |

## 7. Order of work

Each issue touches its own files, so agents can work in parallel inside a step.

1. **#72** (hide reqwest), already decided; it rewrites the same `error.rs` and
   `transport.rs`. M.
2. In parallel: **types `no_std`** (S); **core: sans-IO split** (`Call<T>`, own
   `Method`/status, pure `SignableRequest`, `endpoints!` macro, async transport executes
   calls, `IntervalLimiter` clock, `no_std` + `std` feature; L).
3. After 2, in parallel: **core: blocking transport** on ureq (M); **monobank-embassy**
   (L); **personal** (M, pager L); **acquiring** (M); **installment** (M);
   **corporate** (M); **business** (L). The crate issues generate the blocking forms once
   the blocking transport merges; until then their `blocking` feature stays off.
   The `serde`, `serde_json`, `jiff` and `monobank-types` entries of the workspace have no
   default features (#161, #187), so each crate chooses `std` itself.
4. After 3: **facade features, example firmware, CI jobs** (M); **site pages uk/en
   "On a device" and "Blocking", ARCHITECTURE, skill** (M).

5. Relay pull endpoint (section 9): one issue right after #56, in its own file.

Could slip to 1.x without blocking 1.0: blocking webhook receivers; the business blocking
stream; xtensa on every pull request; device backfill over 31 days; a persistent
mailbox store; an mbedtls-rs connector; mTLS in the device connector.

## 8. Open questions

None. The questions of the first draft and the relay pull questions were answered on
2026-12-17 (the list at the top).

## 9. Pulling events from the relay

Decided (maintainer, 2026-12-17): in 1.0, its own issue right after #56, mailbox in
memory only; if #56 slips, devices poll. Asked first: is it a large protocol change? It is
not. It is one
new endpoint under `/relay/v1`, and no existing endpoint, field or rule changes. It
depends on the relay's HTTP API (#56, keys and serving), which is not built yet in Rust,
and go-monobank-sdk has no relay at all yet.

**Endpoint.** `GET /relay/v1/events/next?after=<cursor>&wait=<0..25>`, header `X-Token`
with a relay key. Wire agreed with go-monobank-sdk on 2026-12-24 (every point below;
the ones the first draft left open decided by recommendation while the owner was away).

- Another method: `405 METHOD_NOT_ALLOWED`, `Allow: GET`. The order of checks is the one
  of "Serving" in plans/webhook-relay.md: path, `/bank/*`, shutdown, route, method,
  credential, then the query.
- Only relay keys pull. The account token and the admin secret: `403 FORBIDDEN` ("only a
  relay key can pull events"). Failed credentials count toward `429 RATE_LIMITED` as
  everywhere.
- Query: `after` (optional) is a cursor `<epoch>.<seq>`: `epoch` 16 characters of
  `[a-z2-7]` (80 random bits), `seq` a decimal `u64` with no sign and no leading zeros
  (`0` itself allowed). `wait` (optional, default `0`) is one or two ASCII digits, 0 to 25. A
  malformed `after` is `400 BAD_REQUEST` ("the parameter \"after\" is not a cursor"), a
  bad `wait` `400 BAD_REQUEST` ("the parameter \"wait\" must be 0 to 25"); either given
  twice is `400`; other parameters are ignored. Names and values are decoded as
  `application/x-www-form-urlencoded` as WHATWG defines it, but stricter: `+` is a
  space, `;` an ordinary character, and a broken escape or bytes that are not UTF-8 are
  refused, not replaced. The errors come in this order, whatever the order of the pairs (decided by
  recommendation while the owner was away, 2026-12-24, the same in Go): first every pair
  is decoded, and one that cannot be (a broken `%` escape, or bytes that are not UTF-8
  after decoding, such as `x=%ff`) is `400 BAD_REQUEST` ("the query has a malformed
  escape"); then `after` is checked; then `wait`.
- **Mailbox.** One per key, created on its first pull; events from before are not kept.
  It gets exactly what push targets get (the accounts rule, the hop limit,
  `max_event_age`, the relay's record), then the key's scope (scope only in 1.0). At most
  1024 events; past that the oldest is dropped and counted. An event is checked against
  the scope as it is when pulled; one that no longer passes is skipped and counted. The
  mailbox is removed at once when its key is revoked; when the key expires, at the next
  `drop_expired` or the 24 h tidy, and nothing reaches it meanwhile; and when it has not
  pulled for 24 h (checked on the next event or pull, no timer). In memory only. It is not a
  target: not in `/relay/v1/targets`, not counted in `max_targets`.
- **Memory.** 256 keys × 1024 events bound the count; a byte cap bounds the memory: 64
  MiB in total over every mailbox by default (`max_pull_bytes`, at least the
  receiver's body limit), each distinct body counted once (bodies
  are shared with the push queues and between mailboxes). At the cap, the oldest events
  of the largest mailbox (the most bytes of the bodies it holds) are dropped first, counted as the overflow drop is.
- **Cursor and epoch.** The epoch is per mailbox: a new random one whenever a mailbox is
  created, so after a restart and after the 24 h removal alike. `seq` starts at 1 in each
  mailbox and has no gaps. A device sees that events may be lost by an epoch other than
  the one it sent, or by a gap (the next `seq` above `after + 1`, after a drop), and then
  makes one statement call to catch up. A `204` whose cursor is above the device's
  `after` means the same. Both can also come from events the key's scope no longer
  lets through (skipped at the pull), so they are not always a loss; the statement
  call tells. Every drop (overflow, the byte cap, the scope, and a removed mailbox that
  still held events: 24 h without a pull, or its key revoked or expired) is logged as a
  `warn` with the key id, the count and a fixed reason, never the event.
- **Ack.** `after=<same epoch>.<n>` drops every event with `seq ≤ n` and answers the
  first one above `n`. An `n` above the last `seq` the mailbox issued is `400
  BAD_REQUEST` ("the cursor is ahead of the relay"). No `after`, or another epoch:
  nothing is acknowledged, the answer is the oldest event in the mailbox. A `200` does
  not remove its event; only a later `after` does. So delivery is at least once: the
  device stores the cursor only after it processed the event and drops repeats by the
  event's id (`account|id` of the statement item), as for push.
- `wait` matters only when nothing is left to answer; an event that comes during the
  wait is answered at once. The wait ends at exactly `wait`, with one more look at the
  mailbox at the deadline, so a half-open connection frees the key's place.
- **`200`:** the body is the bank's bytes, exactly; headers `Content-Type:
  application/json`, the bank's `X-Sign`, `X-Key-Id` when the bank sent it, and
  `X-Mono-Relay-Cursor: <epoch>.<seq of this event>`, plus `X-Mono-Relay: 1` and
  `Cache-Control: no-store` as on every answer. No hops header.
- **`204`:** nothing within `wait`. No body; `X-Mono-Relay-Cursor: <epoch>.<last seq
  issued>` (`0` when none), the cursor for the next `after`: since the mailbox is empty
  it acknowledges everything issued so far.
- **`409 PULL_IN_PROGRESS`** ("the key already has a pull waiting"), `Retry-After: 1`:
  the key has a pull waiting; the first one wins. A pull whose client goes away frees
  the place (Rust: the request's future is dropped; Go: its context ends).
- A waiting pull wakes with `200` on a new event. A revocation wakes it at once, after
  the state file is written: `403 FORBIDDEN` ("the credential is not accepted"). A key
  that expires during the wait gets the same `403` when the wait ends (at most `wait`
  seconds, or sooner when expired keys are dropped, a revocation or shutdown wakes it).
  Shutdown answers `503 SHUTTING_DOWN`; after it every pull is `503`, and what the
  mailboxes held is lost and logged as a count.
- `GET /relay/v1/info` answers `{"protocol":"relay/1","features":["pull"]}`. A relay
  without the feature answers the path `404 NOT_FOUND`.
- No rate limit of pulls in 1.0 beyond one waiting pull per key.
- Server timeouts: a write or read timeout under 26 s on the server that serves the API
  cuts a legal wait. Leave hyper's (axum's) defaults, which have none, or set them above
  26 s. actix-web has no timeout on the handler either: its `client_request_timeout`
  (5 s by default) covers only reading the request's head.

**Where events wait (Rust).** A mailbox is a target without a URL in the relay's loop
(`relay/mailbox.rs`): the same `Arc<Forward>` the push queues hold, the same bound and
"drop the oldest, count it" rule, plus a sequence number and a `Notify` that wakes the
waiting pull. No worker task, no retries (the device asks again). Go: a channel in place
of `Notify`.

**Is it `relay/1`.** Yes, additive. `GET /relay/v1/info` gains `"features": ["pull"]`;
a client reads `features` and treats a missing one as "no pull". A relay without the
feature answers the new path with `404 NOT_FOUND`, as it answers `/bank/*` today. Keys,
targets, filters and the bank-compatible endpoints do not change. The plan's rule "new
filter fields come with a protocol version bump" is not touched, since no filter field is
added. `PULL_IN_PROGRESS` is a new `errCode`; clients treat unknown codes by status, as
they do now.

**What Go implements.** The same endpoint, mailbox, cursor format, epoch, `info`
features and `409`, with a channel in place of `Notify`, plus a test in the
cross-language suite: a Go relay and a Rust device client, and the other way round. Go
needs relay steps 1 and 2 first.

**Size (agent days, honest guesses).**

| Part | Rust | Go |
|---|---|---|
| Mailbox, endpoint, long poll, cursor, `info`, tests (paused clock), docs uk/en | 1.5 to 2 | 1.5 to 2 |
| Device side in `monobank-embassy`: pull loop, verification, cursor in flash, example | 1 (part of the embassy work) | none |
| Prerequisite: relay HTTP API with keys and serving | #56, about 4 to 6, not started | relay steps 1 and 2, about 6 to 9, not started |

**Fits 1.0?** Yes, if #56 is in 1.0: the pull endpoint adds about two agent days in
`relay/mailbox.rs`, after #56 and in parallel with the embassy work, plus one Opus review.
It does not delay 1.0 on its own; #56 is the long pole. If #56 slips, pull slips with it
and devices poll.
