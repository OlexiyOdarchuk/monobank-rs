# Embedded (ESP32, embassy) and blocking mode

Status: draft for the maintainer, 2026-12-17. Both are in scope for 1.0.0 (maintainer,
2026-12-17). This note replaces the design sketches of #17 (blocking) and #67 (embedded)
and changes one decision of ARCHITECTURE.md: "Blocking API. Async only, on tokio" leaves
"Out of scope". Why: the same refactor that a device needs (request building and parsing
without I/O) makes a blocking client a thin layer, so it stops being "a copy of every
call to maintain".

Facts below were checked on 2026-12-17 (crates.io, the bank's hosts, spikes in a
throwaway folder). Spike results are marked "spike".

## 1. What a device can do, and what it should do

| Use | On an ESP32 | How |
|---|---|---|
| Public rates (`/bank/currency`) | Yes | 8.5 KB answer, 107 rows today; the bank updates it at most every 5 min, so poll at most that often. |
| Jar progress (`/bank/jar/{id}`) | Yes, no token | Balance and goal only, not who paid. Limit unknown (one 429 observed): poll every few minutes. |
| Payment tracker on a jar or card | Yes, with the owner's token | Poll `GET /personal/statement/{account}/{from}` once per 60 s per account (the bank's limit), match the comment code that `JarPayLink` puts in the link, dedupe by row id. |
| `client-info` | Yes | Small answer; 1 call per 60 s. |
| Long statements (500 rows) | Yes, streamed | See "Memory". |
| Receive webhooks on the device | No (1.0) | Needs a public HTTPS server on the device behind NAT. See section 6. |
| Verify webhook signatures | Yes | Personal events are **secp256k1** (`k256`), not P-256; acquiring is P-256 (`p256`). Both build `no_std` (spike). Useful once events reach the device (relay pull, 1.x). |
| Acquiring invoice status, create invoice | Yes | A vending machine shows a QR and polls `invoice/status`. Token risk below. |
| Installment order state | Possible | Same pattern as acquiring; not a priority. |
| Corporate, corp-api, Open Banking | Not promised | Provider keys, salary registries and QWAC certificates do not belong on a device. |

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
statement call per 60 s per account. Several devices on one token share that limit. No
HTTP/2, one connection at a time.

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

Decision: sans-IO. Core gets `Call<T>`: an `ApiRequest` (own `Method`, status as `u16`,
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
  `monobank-embassy` keeps its own 0.x version and does not bind the 1.0 facade (open
  question 2).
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
| Webhooks behind NAT | The bank cannot reach the device, and the relay (`plans/webhook-relay.md`) only pushes, so it cannot either. 1.0: the device polls. 1.x: a pull endpoint on the relay (`GET /relay/v1/events` with a cursor and a long wait), events still signed by the bank and verified on the device. That is a change to `relay/1` and needs the maintainer. A relay is a server, so it helps people who already run one; for "no server at all", polling is the answer. |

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
4. After 3: **facade features, example firmware, CI jobs** (M); **site pages uk/en
   "On a device" and "Blocking", ARCHITECTURE, skill** (M).

Could slip to 1.x without blocking 1.0: blocking webhook receivers; the business blocking
stream; xtensa on every pull request; device backfill over 31 days; relay pull mode;
an mbedtls-rs connector; device support for business, corporate and Open Banking.

## 8. Open questions

1. **Sans-IO with the `endpoints!` macro** instead of `maybe-async`, `bisync` or a
   runtime-owning wrapper. Recommendation: yes; it is the only option that reaches a
   device.
2. **`monobank-embassy` on its own 0.x version**, against "all crates share one version".
   Recommendation: yes; its public API carries embassy and embedded-io types that break
   every few months, and 1.0 should not.
3. **`calls` public in 1.0** (bring your own HTTP client: ESP-IDF `std`, WASM, other
   runtimes). Recommendation: yes, with `#[non_exhaustive]` types read through methods.
4. **ureq 3 for blocking.** Recommendation: yes, not reqwest's blocking client.
5. **Device scope in 1.0**: public calls, jars, personal API with row streaming,
   acquiring, installment; events by polling; webhooks on the device not planned; relay
   pull mode in 1.x. Recommendation: yes.
6. **Ship the TLS connector** (embedded-tls, both Amazon anchors, 256-bit seed) instead of
   leaving TLS to each user. Recommendation: yes; it is the part users get wrong, and the
   anchors can be updated in a patch release.
7. **Tokens on devices**: allowed and documented (encrypted NVS, flash encryption,
   secure boot), never in examples' source. Recommendation: yes.
8. **Close #17 and #67** in favour of the issues of section 7. Recommendation: yes.
