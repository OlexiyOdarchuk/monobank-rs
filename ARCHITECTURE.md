# Architecture

How `monobank-rs` is built and why. This is a living document: it describes the code as
it is. When code or a live check shows something else, update this file in the same
branch. Changing a *decision* here (public API shape, wire behaviour, security, scope)
needs the maintainer first.

Status: approved by the maintainer on 2026-12-16. Implemented: the transport of
`monobank-core` (#3), its webhook building blocks (#4); the public endpoints and jars
of `monobank-personal` (#5), its personal API and statement stream (#6), its webhook
receiver (#7) and the first steps of its webhook relay (#55: static targets, the source
option; #56: the HTTP API's credentials and keys); the whole of `monobank-corporate` (#8); the `/api/merchant` endpoints
and models of `monobank-acquiring` (#10), its webhook receiver, polling, basket and
reconciliation (#11); the whole of `monobank-installment` (#12), its webhook receiver
(#103); the corp-api calls of
`monobank-business` (#9) and its webhook receiver (#65); the whole of `monobank-openbanking` (#13); the provider,
config and client singletons of `monobank-laravel` (#85), its webhook routes and events
(#86).

## What this is

An unofficial Rust SDK for every public monobank API, async with a blocking client
beside it. It is a rewrite of
[go-monobank-sdk](https://github.com/OlexiyOdarchuk/go-monobank-sdk) (v2.3.0), not a port:
the Go code is the source of domain knowledge (what the API really does, where the
spec is wrong or silent), the Rust code follows Rust idioms. The Go code also has bugs:
each one found is fixed in Rust, not carried over, and the pull request lists it.

| API | Spec (pinned in `specs/checksums.json`) | Crate |
|---|---|---|
| Public: rates, bank key, jars (no token) | api.monobank.ua/docs (`v261218`); jars: no spec, go-monobank-sdk and observed behaviour | `monobank-personal` |
| Personal Open API (X-Token) + webhooks | api.monobank.ua/docs (`v261218`) | `monobank-personal` |
| Corporate / providers (ECDSA secp256k1) + monoКЕП | api.monobank.ua/docs/corporate.html (**`v261113`**, Go covers `v260831`) | `monobank-corporate` |
| corp-api for legal entities | corp-api.monobank.ua (`1.0.2`, revised after Go's check) | `monobank-business` |
| Acquiring `/api/merchant/*` + webhooks (ECDSA P-256) | monobank.ua/api-docs/acquiring (portal, pinned page by page; ReDoc `v2410` lags) | `monobank-acquiring` |
| Покупка частинами (HMAC-SHA256) | monobank.ua/api-docs/chast (`1`) | `monobank-installment` |
| Open Banking PSD2 (mTLS, QWAC) | ob.mono.bank (`2026.11.10`) | `monobank-openbanking` |

Spec drift found on 2026-12-16 against the Go SDK's last check (2026-11-16):

- corporate `v261113` adds `POST /personal/auth/registration/cancel`,
  `POST /personal/corp/grants/revoke`, `POST /personal/corp/rename`,
  `POST /personal/corp/rename/cancel`, `POST /personal/corp/update`.
- corp-api adds `POST /ext/v1/webhooks` and
  `POST /ext/v2/payments/salary/registries/recipients/search`; other fields may have
  changed (the file hash changed), so `monobank-business` is checked field by field.
- personal, acquiring, installment, open banking: unchanged.

Planned for 1.0.0 (maintainer, 2026-12-17): a blocking client (ureq 3, feature
`blocking`) and a device front-end for ESP32 with embassy (`monobank-embassy`), both on
a public layer of calls that build requests and parse answers without I/O. Built so far:
the calls layer (#162), core's blocking transport (#163), and the calls, blocking
clients and `no_std` builds of every API crate: personal (#164), acquiring (#165),
installment (#166), corporate (#167), business (#168) and Open Banking (#174); "Per-API
notes" says what each has. The facade forwards their `std`, `tokio` and `blocking`
features (#171; "Crates"). The device front-end is not built yet. Design:
`plans/embedded-and-blocking.md`.

### Out of scope (each has an issue for votes and pull requests)

- Request/response hooks and a separate OpenTelemetry crate: replaced by `tracing`
  spans (OpenTelemetry through `tracing-opentelemetry`) and by passing your own
  `reqwest::Client`.

## Crates

```
monobank                facade: re-exports the crates below behind features
├── monobank-types      Money, Currency (ISO 4217), Mcc + Category. No I/O.
├── monobank-core       errors, the pure calls layer (Call, endpoints!), auth trait,
│                       retry, rate limits, HTTP transport, webhook building blocks
│                       (key cache, dedup), serde helpers
├── monobank-personal   public endpoints (rates, bank key, jars), personal API, webhooks
├── monobank-corporate  providers API, request signing, monoКЕП   (→ personal models)
├── monobank-business   corp-api
├── monobank-acquiring  acquiring, webhooks, polling, basket, reconciliation
├── monobank-installment Покупка частинами, HMAC, callbacks
├── monobank-openbanking PSD2 over mTLS
└── monobank-testkit    test support: mock server helpers, webhook signers, fixtures

monobank-laravel        Laravel for Rust package: provider, config, client singletons,
                        webhook routes and events
                        (→ the facade; its own version line, see below)
```

Rules:

- Dependencies point down only: API crates depend on `monobank-core` and
  `monobank-types`, never on each other, with one exception: `monobank-corporate` uses
  the ids, jars and statement rows of `monobank-personal` and its statement stream (the
  same endpoints with another auth; the stream through the hidden
  `monobank_personal::__private`). Its client info is its own type: balances depend on
  the permissions and there is `isAdult`. No cycles, no shared "utils" crate.
- `monobank-types` has no I/O and no async; `serde` is an optional feature there (on in
  every API crate). Everything else needs serde anyway. It is `no_std` + `alloc`, for
  devices (`plans/embedded-and-blocking.md`): its default `std` feature only turns on
  `std` of its dependencies, and the API is the same without it.
- `monobank-core` has two default features (#162): `std` (the operating system's random
  numbers and clock, `IntervalLimiter`, conversions to and from the `http` crate) and
  `tokio` (implies `std`: the async `Transport` on reqwest, the `RateLimiter` trait,
  webhook building blocks, reports of undocumented behaviour). With both off it is
  `no_std` + `alloc`: `Error`, the wire types, `ApiRequest`, `Call`, `endpoints!`, the
  retry decisions, `Secret`, the serde helpers. `cargo build -p monobank-core
  --no-default-features --target riscv32imc-unknown-none-elf` builds on Rust 1.89 with
  `RUSTFLAGS="--cfg portable_atomic_unsafe_assume_single_core"`: `jiff` needs
  `portable-atomic`'s CAS on a chip without atomics, and only the firmware can choose
  single-core or critical-section mode (esp-hal turns one on). An API crate has
  the same `std`/`tokio`/`blocking` features, passed on to core (`monobank-personal`,
  #164; `monobank-acquiring`, #165; `monobank-installment`, #166; `monobank-corporate`,
  #167; `monobank-business`, #168; `monobank-openbanking`, #174).
  A third feature, `blocking` (off by default, implies `std`; #163), is the blocking
  front-end on ureq 3: `blocking::Transport`, the `BlockingRateLimiter` trait. It pulls
  no tokio and no reqwest: `cargo tree -p monobank-core --no-default-features
  --features blocking,rustls` shows neither (the `features` CI job checks it, and the
  same for each API crate that has the feature).
- The facade has a feature per API (`personal`, `corporate`, `business`, `acquiring`,
  `installment`, `openbanking`), `axum` and `actix-web` for webhook handlers, `rustls` (default) or
  `native-tls`, and `reqwest-0_13` (see "Public dependencies"). Default features:
  `personal` + `tokio` + `rustls`. It passes `std`, `tokio` and `blocking` to core and to
  the APIs that are on (both clients imply `std`). No other feature chooses a client,
  except those only the async one has (`axum`, `actix-web`, `reqwest-0_13`,
  `autoreport`), which turn `tokio` on. So `default-features = false` with
  `personal,blocking,rustls` builds neither tokio nor reqwest
  (`scripts/test_facade_graph.py`, run by the `facade-features` CI job), and with only API
  features the facade is their models and `calls`, `no_std` + `alloc` (built for riscv32imc
  by the `msrv` job). Users write
  `cargo add monobank --features acquiring` and `use monobank::acquiring::Client`.
  The facade is wired from the start (2026-12-16): a crate's own pull request adds its
  feature and re-export to `crates/monobank/` (and its `rustls`/`native-tls`/`axum`/`actix-web`
  passthrough with `?`), so the docs and examples always use `monobank`.
- All crates share one version and are released together (workspace version), except
  `monobank-laravel` (maintainer, 2026-12-17; `plans/laravel.md`). It sits on top of
  the facade, with the facade's API features forwarded, so `Inject<monobank::x::Client>`
  in an app is the type it registers. Its version follows `laravel-rust`'s minor,
  because each 0.x minor of the framework may break the traits
  its types implement; it is published by the same release run, right after the facade.
  It is not a facade feature while `laravel-rust` is 0.x: a `cargo update` that moved
  the feature to the next framework minor would break apps on the previous one. Its
  `rust-version` is the framework's (1.99), so the `msrv` CI job leaves it out.
- `monobank-testkit` is a dev-dependency of the API crates and a public crate for users.

## Dependencies

Policy: a dependency must be worth more than the code it replaces. A few lines we can
test well are written by hand; parsers of untrusted input and cryptography are not.

| Dependency | Why |
|---|---|
| `reqwest` 0.13 (rustls, json) | HTTP/1.1+2, pooling, TLS, mTLS identity for Open Banking. Only `monobank-core` depends on it (the personal webhook relay reaches it through core's hidden path), and no reqwest type is public unless the user turns on `reqwest-0_13` (see "Public dependencies"). The TLS backend is a feature of each crate that makes HTTP calls (`rustls` by default, `native-tls`), not of the workspace entry, so it can be switched. reqwest 0.13's `rustls` uses aws-lc-rs (aws-lc-sys), which builds C code: it needs a C compiler on the build machine (CMake only for special builds such as FIPS). Also a dev-dependency of the facade, with no features of its own: the HTTP client of the `relay_pull` example, which pulls events from a relay (TLS comes from the SDK's `rustls` or `native-tls` feature). |
| `ureq` `~3.6` (no default features) | (core: with its `blocking` feature) The blocking client: HTTP/1.1, pooling, TLS, proxies. The environment's proxy is picked by the SDK (`proxy_env`, a port of hyper-util 0.1.22's `Matcher`, which reqwest uses, checked against it in a test: the variable by the base URL's scheme, `ALL_PROXY` when that value is not a proxy, the first name set wins even when empty, nothing at all in a CGI script, `NO_PROXY`; none for a base URL on this machine), not by ureq's `Proxy::try_from_env`, which takes the first of `ALL_PROXY`, `HTTPS_PROXY`, `HTTP_PROXY` for every scheme and panics on every request with a SOCKS one (no `socks-proxy` feature). If the environment names a SOCKS proxy for the base URL, `build` fails and says what to do (maintainer, 2026-12-30): someone who set one does not expect a direct connection. The name lookup and the connecting go through ureq's `unversioned::resolver` and `unversioned::transport`, to tell their errors (nothing was sent) from an I/O error of a connection in use, which may have the same kind; any ureq minor may break those modules (and the `unversioned_rustls_crypto_provider` that `tls.rs` calls), so the requirement is `~3.6`: a published SDK keeps compiling when the next minor comes out. The price: cargo keeps one 3.x in a tree, so a program that needs a newer ureq minor next to the `blocking` feature does not resolve until our release that takes it. A new minor therefore gets a prompt release (Dependabot proposes it in its next weekly run, without the week of waiting other crates get). Chosen over reqwest's blocking client, which runs a tokio runtime on a thread (a crate on ureq with rustls is 21 crates, reqwest's blocking 90). Core's `rustls` turns on ureq's `rustls` (aws-lc-rs, as reqwest's) and `platform-verifier` (the system's roots, as reqwest's rustls backend), `native-tls` its `native-tls-no-default` (the system's roots, no bundled ones). Redirects off, statuses not errors, no gzip. Not public: `blocking::Transport` is hidden and names no ureq type. |
| `tokio` (`time`, `sync`, `rt`) | (core: with its `tokio` feature, as are `reqwest`, `bytes`, `url`, `tracing`, `h2` and `sha2`; `url` and `tracing` also with `blocking`) Sleeping for retries/limits, locks for the key cache. No runtime is started by the SDK. `monobank-personal` also takes `rt`: the webhook relay's delivery tasks, the one place the SDK runs work in the background (see "Webhooks"), and, with the relay's HTTP API, the tasks that finish a key change or the owner's client-info read when the request that started it is dropped. It also takes `net`: the relay resolves a registered target's host itself (`tokio::net::lookup_host`), so that every address is checked before reqwest connects to it. `monobank-acquiring`, `monobank-business` and `monobank-installment` take `rt` only with their `axum` or `actix-web` feature, for the router's `tokio::spawn` of each POST (installment has no other use of tokio at run time: its receiver fetches no key); `monobank-core` takes it always (reqwest brings it anyway): for the hidden `run_detached` both routers run a delivery with, and for the timer that lets go of a `Pending` from `receive` when its lease ends. Under actix-web the task runs on the worker thread's tokio runtime. The facade's dev-dependency also takes `signal`: the `web_axum` example stops on Ctrl+C and SIGTERM (signal-hook-registry is already in the tree through actix-web). |
| `serde`, `serde_json` | JSON from the network, including webhooks from anyone on the internet: a hand-written parser is a security risk, and users' code interoperates with serde types. `monobank-types` has `serde_json` only as a dev-dependency, for its serde tests. The workspace entry of `serde` has no default features, so that `monobank-types` builds `no_std` + `alloc`; the other crates turn on `std`. `monobank-installment` turns on its `raw_value` feature to read a decimal's digits as sent (`arbitrary_precision` would change number handling for the whole tree). `monobank-business` turns it on too: corp-api sends balances as decimal JSON numbers, and reading their text keeps every digit, where `f64` would not. `monobank-personal` and `monobank-acquiring` turn on `float_roundtrip`, so what the SDK writes reads back unchanged: a number in an unknown webhook event's `data` (personal) or in a statement's `metadata` (acquiring), kept as `serde_json::Value`, reads to the same `f64` from the bank's text and from the shortest text of that `f64` the SDK writes; with the default reading an unknown event or a cached statement could come back unequal after a queue or a cache (found by the `personal_parse` fuzz target). Cargo turns features on for the whole build, so every crate of the user's build that reads floats with `serde_json` gets the exact reading too, at a small cost in float parsing speed. The other crates read a `Value` only on the way to a string or a model, never keep one, and leave it off. |
| `jiff` 1.x | Time in the public API: `Timestamp` for unix times, `civil::Date` for dates, `Europe/Kyiv` where the API speaks local time. Also a dev-dependency of the facade: today's date in Kyiv in the business, installment and Open Banking examples, with the time-zone database features (`tzdb-zoneinfo`, `tzdb-bundle-platform`, whose crates are already in the tree). The same for `monobank-laravel`, as a dev-dependency of its examples: the installment one dates the order in Kyiv, which needs the time-zone database. |
| `thiserror` 2 | Error enums. The workspace entry has no default features (so `monobank-core` builds `no_std`); the crates that need `std` turn it on. |
| `http` 1 | `HeaderMap` and `StatusCode` in the framework-agnostic webhook APIs, and the types reqwest speaks. Not in core's pure layer (`http` 1.6 does not build `no_std`): errors, `ApiRequest` and `Call` use core's own `Method`, `StatusCode` and `Headers`, which convert to and from `http`'s with the `std` feature (#162). |
| `futures-util` | `Stream` for paginators (in the API crates: with their `tokio` feature). |
| `h2` 0.4 (core) | Only to recognise the HTTP/2 refusals (`REFUSED_STREAM`, graceful `GOAWAY`) in reqwest's error chain, for the retry rule forced after `configure_reqwest_0_13`. Already in the tree through reqwest's `http2`. Not public. |
| `tracing` | One span per request; no tokens or bodies at any level. The webhook receivers log a rejected delivery by its variant and status only. |
| `k256` | secp256k1: corporate request signing, personal webhook verification. |
| `p256` | P-256: acquiring webhook verification, and signing the orders of the monopay button (`MonopaySigningKey`; no p256 type is public). |
| `sha1`, `sha2`, `hmac` | Corporate key id (SHA-1 of the public key, the bank's choice), SHA-256 (also the opaque corporate statement limiter key, the dedup key of personal webhook events of an unknown type, over their raw `data`, read with `serde_json`'s `raw_value` feature, the dedup key of acquiring webhooks without `modifiedDate`, over the verified body, and the SHA-256 fingerprint by which Open Banking's `Debug` names the client certificate, and the digests the personal relay keeps of its keys, its admin secret and the account tokens it checked; in monobank-core, the signature of a report of undocumented behaviour), installment and business HMAC with constant-time compare, and the dedup key of business webhook bodies the SDK cannot read. In `monobank-laravel`, SHA-256 names the cache entries of `CacheDeduper`, so ids in a webhook's key do not reach the cache or its logs. |
| `subtle`, `uuid` | Constant-time comparison of Bearer token bytes, and parsing the signed UUID headers on business webhooks. `subtle` also compares the personal relay's key and admin-secret digests and the account's `clientId`: a hand-written loop can be turned back into an early exit by the optimizer. |
| `tower` (dev) | Exercise the business webhook router with in-process HTTP requests, and the personal one where a test runs on tokio's paused clock (real sockets would let that clock jump); in the facade, the router of the `web_axum` example; in `monobank-laravel`, send the app's router a body that breaks off (with `futures-util`), which Laravel's test requests cannot. |
| `laravel-rust` with `database-sqlite` (dev) | `monobank-laravel`'s deduper tests run `CacheDeduper` on the database cache store, on SQLite: a store that several app instances share, with real locks, and no server to run. |
| `base64` | Already in the tree through reqwest, so it costs nothing to use. The installment signature (with `alloc` only in the `no_std` build). Open Banking's test-certificate desk takes the CSR as base64 of its PEM; the business token endpoint writes its tokens in base64url. |
| `idna`, `icu_normalizer`, `icu_properties` | (core, internal `__url-check`, on with the `std` of the crates that send such a URL) The check of a webhook URL sent as written: which characters of an international host name are letters, digits or marks, and whether the URL parser would read the name as written. All three are in the tree through `url`, whose parser is what the check must agree with. Not public. |
| `url` | (core: with `tokio` or `blocking`; acquiring: with `std`, as `url` does not build on riscv32imc, which has no atomic read-modify-write for its `Origin` counter, so a `no_std` build shows a URL's origin in `Debug` only when it is already in the parser's form, else its scheme or `***`; business, corporate, installment and Open Banking: with `std`; personal: with `std`, to check webhook and callback URLs and for `Debug` of them, which without `std` are checked as text and show as `***`) `Url` and its `Host` (loopback check of base URLs, the proxy URL, links the API crates parse, the origin a URL shows in `Debug` in acquiring, business, corporate, installment and Open Banking; in `monobank-laravel`, the origin the `monobank:webhook` command shows, read as the bank reads the URL, not by scanning the string); reqwest is built on it, so it costs nothing. Not public. |
| `getrandom` | (core: with `std`; a device passes its own random numbers to `IdempotencyKey::from_random_bytes` and `RetryPolicy::next_delay`) Randomness for UUIDs, jitter, webhook claim tokens (`ClaimToken::random`) and the personal relay's keys and state-file temp names (already in the tree through the crypto crates). Corporate and monopay signatures need none: they are deterministic (RFC 6979). Also a dev-dependency of the facade: the order codes of the `jar_payments` example. |
| `sec1` | Reads the SEC1 structure of the corporate key and of the monopay key, to say why a key is refused (wrong curve, public key not matching). Already in the tree through `k256`. |
| `laravel-rust` (`monobank-laravel` only, no default features) | The framework that crate plugs into (`ServiceProvider`, `Section`, the container). Default features off, so the package does not force Inertia and MiniJinja on apps. Needs Rust 1.99, hence the crate's own `rust-version`. |
| `axum` 0.8 (optional) | Ready webhook handlers. In `monobank-core` only for `impl IntoResponse for WebhookError` (the orphan rule puts it next to the type). Optional in `monobank-personal`, `monobank-acquiring`, `monobank-business` and `monobank-installment` for `Receiver::into_router` (and personal's `Receiver::relay_api_router`, which turns on axum's `tokio` feature: the client address comes in `ConnectInfo`, which exists only with it; an app that serves with `axum::serve` has it on anyway); a dev-dependency of personal, acquiring and installment (the router tests serve it) and of the facade, whose `jar_payments` and `acquiring_axum` examples serve the webhook with it. |
| `actix-web` 4 (optional, no default features; 4.24.2 or newer) | Ready webhook resources for actix-web apps (#18; maintainer, 2026-12-24: in 1.0, feature `actix-web`). In `monobank-core` for `impl ResponseError for WebhookError` (orphan rule) and the hidden glue the API crates share (`__actix`: headers from `http` 0.2 to `http` 1 value by value with `append`, so a repeated header reaches the receiver as it came; the body read up to the limit; the answers); optional in `monobank-personal` (`into_actix_resource`, `relay_api_actix_service`), `monobank-acquiring`, `monobank-business` and `monobank-installment` (`into_actix_resource`), passed through by corporate and the facade; a dev-dependency of the facade, whose `webhooks_actix` example serves every receiver and `web_actix` a whole app (a client in the state, the personal receiver, the relay's API, the business webhook with its token endpoint). With no default features it adds 18 packages to the lock file (the `actix-*` crates, `http` 0.2, `bytestring`, `derive_more`, `regex-lite`, `language-tags` and a few small ones) and none to a build without the feature. actix-http 3.19, which the MSRV-aware resolver locked for 1.88, has RUSTSEC-2026-0446, -0447, -0448, -0455, -0552, -0553 and -0554 (request smuggling and early body ends among them); actix-web 4.21 is the first to require an actix-http with all their fixes (3.22). The floor is 4.24.2, which requires 3.23.2: 3.23.1 and 3.23.2 add fixes so far published only as GHSA advisories (GHSA-whjw-r68g-gpmf, chunked size lines and trailers; GHSA-89wv-w357-6wpv, a panic on a huge header name; GHSA-h336-38jf-xhjx). Every fixed actix-http needs Rust 1.89, so the workspace's `rust-version` is 1.89 (decided by recommendation while the maintainer was away, 2026-12-24: MSRV the lowest the dependencies allow, rather than a vulnerable actix-http locked for 1.88 or a feature with its own Rust). Its HTTP/2, TLS, compression and macros stay off: the app that runs the server turns on what it uses. |
| `wiremock` (testkit, dev) | Mock HTTP server for tests. |
| `percent-encoding` (testkit) | Decode the statement account as one path segment, including escaped slashes. Already in the tree through url. |
| `proptest` (dev) | Property tests for money, parsing and signatures. |
| `hyper-util` 0.1.22 (core, dev, `client-proxy`) | The reference for the blocking client's proxy rules: a test compares `proxy_env` with hyper-util's `Matcher`, which reqwest uses. Already in the tree through reqwest. |
| `libfuzzer-sys` 0.4, `arbitrary` 1 (`fuzz/` only) | The fuzz targets (see "Tests"). `fuzz/` is its own package and workspace, never published, so no crate of the SDK depends on them. |
| `criterion` 0.8 (`monobank-personal`, dev, no default features) | The decoding benchmark of a 500-row statement page, a row and a webhook event (`cargo bench -p monobank-personal`). A dev-dependency only, so no user's build sees it; without its default features there are no plots and no rayon. Not run in CI: a shared runner's numbers say nothing. |
| `zeroize` (core, with `rustls`; `monobank-laravel`, with `corporate` or `openbanking`) | Wipes the temporary certificate-plus-key buffer `tls::backend_identity` builds for reqwest (not `Secret`, and not reqwest's own copy); already in the tree through rustls. `monobank-laravel` wipes the buffer a key or certificate file is read into, before the key goes into its `Secret`. |
| `rustls` 0.23 (core, optional: only with its `rustls` feature) | Check a blocking mTLS identity with the same provider ureq uses before it opens a connection, and tell a failed handshake from a broken connection. |
| `native-tls` 0.2 (core, optional: only with its `native-tls` feature) | Only its error type, to tell a failed handshake from a broken connection (`TransportError::is_permanent`, for the invoice poll). Already in the tree through reqwest and ureq. Not public. |
| `rcgen`, `tokio-rustls` (openbanking, dev) | A test CA, server and client certificates made in the test, and a local TLS server that requires a client certificate: the mTLS identity is checked over real TLS with each backend, with no key committed. Both use aws-lc-rs, already in the tree through reqwest's rustls. |

TLS features: the workspace entries of `reqwest`, `monobank-core` and the API crates
have no TLS backend and no default features. Every crate that depends on `monobank-core`, and the
facade, declares:

```toml
[features]
default = ["rustls"]
rustls = ["monobank-core/rustls"]
native-tls = ["monobank-core/native-tls"]
```

so `default-features = false, features = ["native-tls"]` on the facade really drops
rustls.

A crate that reqwest or the crypto crates already pull in costs nothing extra and is used
as is. Written by hand: generation of UUID v4 (corp-api recommends v4 for `Idempotency-Key`), retry
backoff with jitter, interval rate limiter, bounded dedup set, string-or-number serde
helpers, the redacting `Secret` type.

## Public dependencies

A type of another crate in a public signature makes that crate's version part of ours:
its breaking release would be ours too. So the public API names only crates that are
1.x (or as stable), decided by the maintainer on 2026-12-17 (#72):

| Crate | Where it is public | Why it may be |
|---|---|---|
| `http` 1 | `HeaderMap` and `StatusCode` in webhook receivers; `http::Response<Vec<u8>>` from the business `IssuedToken::response`; with core's `std` feature, `From`/`PartialEq` between core's `Method`, `StatusCode`, `HeaderName`, `HeaderValue`, `Headers` and `http`'s. Errors, `ApiRequest` and `Call` use core's own types since #162, so the pure layer builds `no_std` | The common vocabulary of Rust HTTP; 1.x since 2023. |
| `bytes` 1 | `Bytes` of the installment PDF documents (async client only, `tokio` feature) and of the personal relay API's answers (`http::Response<Bytes>`) | 1.x; what HTTP bodies are made of. |
| `serde` 1, `serde_json` 1 | `Serialize`/`Deserialize` of the models, `Value` in a few | 1.x; users interoperate with serde anyway. |
| `jiff` 1 | `Timestamp`, `civil::Date`, `civil::DateTime` (installment); each API crate re-exports the ones its API uses (#297) | 1.x; time in the API. |
| `futures-core` 0.3 | `Stream` of the paginators | 0.x, but the ecosystem's stream trait, unchanged since 2019; there is no 1.x to use instead. |
| `axum` 0.8 | `Router`, `IntoResponse`, only with the `axum` feature | Opt-in; the feature is what the user asks for. |
| `actix-web` 4 | `Resource`, `Route`, `ResponseError`, only with the `actix-web` feature | Opt-in, as `axum`; 4.x since 2022. actix-web 4 is built on `http` 0.2, so `ResponseError::status_code` in the impl for `WebhookError` returns an `http` 0.2 `StatusCode`. rustdoc names that crate `http` like the 1.x one, so `scripts/public-deps.py`, which checks crate names, cannot tell them apart: the `http` 0.2 type is public only through actix-web's trait, with the feature on. |
| `k256` 0.14 (`k256-0_14`) | `From` both ways between `PublicKey` and `k256::PublicKey`, only with the `k256-0_14` feature | Opt-in, versioned like `reqwest-0_13` (below). |
| `laravel-rust` (`laravel`) | `monobank-laravel` only: `ServiceProvider`, `Inject`, `Router`, `Config` | It is a package for laravel-rust, and its own version line follows laravel-rust's minor, so a laravel-rust break is a new minor of `monobank-laravel`, not of the SDK. It names no reqwest type. |

reqwest is 0.x, so it is not public: `Error::Transport` holds `TransportError` (opaque,
`#[non_exhaustive]`, with `is_timeout`, `is_connect`, `is_request`, `is_body`; reqwest's
error only as `source()`), and the client builders take timeouts, a proxy URL and PEM
roots, not reqwest types. The feature `reqwest-0_13` adds `configure_reqwest_0_13` to
every builder: a closure over reqwest 0.13's `ClientBuilder`. A later reqwest gets a
feature of its own (`reqwest-0_14`), so upgrading reqwest is not a breaking change of
the SDK. The same shape fits the blocking (ureq) and device transports of
`plans/embedded-and-blocking.md`: their failures become a `TransportError` too.

k256 is 0.x too (maintainer, 2026-12-23, #100): the secp256k1 keys of the API (the
bank's webhook key, `ServerKey::public_key`, and the company's, `CorporateKey::public_key`)
are one opaque `monobank_personal::PublicKey`, re-exported by `monobank-corporate`, with
SEC1 bytes in (`from_sec1_bytes`: uncompressed or compressed, checked to lie on the
curve, not the identity) and out (`to_sec1_bytes`: the 65-byte uncompressed point the
bank sends); `Debug` shows no bytes, and the error is the opaque `InvalidPublicKey`. The
feature `k256-0_14` of personal, corporate and the facade adds `From` both ways with
`k256::PublicKey`. The feature is named after the k256 in the tree, 0.14 (maintainer,
2026-12-24; the first note said `k256-0_13`), and a later k256 gets a feature of its own.
Corporate builds its key's `PublicKey` once, through `from_sec1_bytes`, and keeps it
(decided by recommendation while the owner was away, 2026-12-24: no hidden function that
names a k256 type).

`scripts/public-deps.py` checks it: it builds rustdoc's JSON of every crate with all
features but the versioned `reqwest-*` and `k256-*` ones (nightly), reads every path
the public items name, and fails on a crate outside its list; the `public-deps` CI job
runs it. Hidden items (`#[doc(hidden)]`, the glue between our crates) are not public API
and are not read:
an API crate that sends requests of its own (the personal webhook relay) reaches reqwest
through core's hidden `__private::reqwest` and wraps its errors with the hidden
`TransportError::from_reqwest`, so the URL is removed the same way.

## monobank-core

### Clients

Each API crate has its own `Client`: cheap to clone (`Arc` inside), `Send + Sync`, one
connection pool per client and its clones.

```rust
let client = monobank::personal::Client::new(token);            // defaults
let client = monobank::personal::Client::builder(token)
    .timeout(Duration::from_secs(20))      // default 60 s; connect_timeout: 10 s
    .proxy("http://proxy.internal:3128")   // else the environment's HTTPS_PROXY etc.
    .root_certificate(pem)                 // extra trusted CA, PEM
    .base_url("http://127.0.0.1:9000")     // tests; plain http only for loopback
    .retry(RetryPolicy::default())
    .rate_limiter(IntervalLimiter::per_key(Duration::from_secs(60)))
    .user_agent("myshop/2.1")              // User-Agent: myshop/2.1 monobank-rs/<version>
    .build()?;
```

Every request carries `User-Agent: monobank-rs/<version>`, so the bank can tell calls
from this SDK. `user_agent(app)` of every client builder (#361) puts the
application's part before it; the SDK's part always stays, so the bank sees which version
sent a call. Spaces and tabs around the part are dropped; `build` refuses an empty part
or one with anything but visible ASCII and spaces (0x20 to 0x7E) with
`Error::InvalidRequest`, without quoting it, and it is never logged. A `User-Agent` a
single request sets still wins. go-monobank-sdk's `WithUserAgentPrefix(app)` follows the
same rules. Two differences remain: Go also appends `(<os>; <go version>)`, and Go keeps
`WithUserAgent(ua)` as an explicit replacement of the whole header. Rust has neither. The
bank needs the SDK's name and version; the compiler's would need a build script, and a
full replacement would drop the SDK's part (decided by recommendation, 2026-12-24).
Reports of undocumented behaviour keep the SDK's own `User-Agent`: they go to the SDK's
maintainers, not to the bank.

`Client::new` never fails, never panics and does no I/O (maintainer, 2026-12-16): the
SDK's HTTP client is built on the first request, once, and shared by all clones; if that
build fails (TLS start-up), the call returns `Error::Transport` and the next call tries
again. Anything else `new` could reject (a token a header cannot carry) is likewise that
call's `Error::InvalidRequest`. `builder()...build()` returns `Result` only for what the
user configured explicitly (an invalid or insecure base URL). Setters never fail:
`base_url` stores the text and `build` checks it, as in reqwest, so a builder chain has
one `?` (maintainer, 2026-12-16); `build` also parses the proxy URL and the roots. No
runtime is needed to make a client.

With the `reqwest-0_13` feature, `configure_reqwest_0_13(|b| ..)` adjusts the reqwest
client for what the builder does not offer. It takes a builder, not a finished client
(maintainer, 2026-12-17): the SDK applies its own settings first (timeouts, TLS backend,
proxy, roots, Open Banking's identity), then the closure, then forces back what the
closure may not change (maintainer, 2026-12-17):

- certificate and host name checks on (`tls_danger_accept_invalid_certs(false)`,
  `tls_danger_accept_invalid_hostnames(false)`);
- reqwest's own retries limited to its default rule: resend only an HTTP/2 request the
  server refused before processing it (`REFUSED_STREAM`, graceful `GOAWAY`). reqwest
  0.13 has no public constructor for that rule, so core builds it by hand
  (`protocol_nacks_only`, with `h2` to read the error); the SDK's `RetryPolicy` decides
  everything else, so a payment is not resent by the HTTP library;
- redirects off, last: a redirect would carry the credential headers (`X-Token`,
  `X-Sign`, `PSU-*`...) to another host.

Everything else the closure sets is used as given, and the docs name the settings that
weaken the connection (`tls_certs_only`, `tls_version_min`, `tls_sslkeylogfile`,
`connection_verbose`, which logs raw bytes with the token at trace level). What cannot be
forced back is a whole TLS configuration passed with reqwest's
`tls_backend_preconfigured`: it is used as is, and the docs say the app owns that risk.
The price of a builder: the SDK's clients cannot share a connection pool with the
app's own reqwest client. With the closure the client is built by `build`, so a TLS
start-up failure shows up when the app starts (`Error::Transport`). Whatever the
client, the transport refuses an answer whose URL is not the request's
(`TransportError`, not read, not repeated).

```rust
let client = monobank::personal::Client::builder(token)
    .configure_reqwest_0_13(|http| http.pool_max_idle_per_host(4))
    .build()?;                                  // the client is built here
```

Internally every API crate calls one transport. A request is built from the route, the
path template of the spec, which also names it in logs:

```rust
let request = ApiRequest::get("/personal/statement/{account}/{from}/{to}")
    .param("account", account.as_str())     // percent-encoded; "", "." and ".." refused
    .param("from", from).param("to", to)
    .query_opt("cursor", cursor)
    .limiter_key(account.as_str());         // default: none
// POST: .json(&body)?, .expect(&[StatusCode::CREATED]), .idempotency_key(key)
// (RetryClass::Idempotent); GET/HEAD are RetryClass::Safe, others (DELETE too) Never;
// .retry(RetryClass::Safe) opts a DELETE in. .max_body(n) raises the answer limit.
transport.execute::<T>(request, &authorizer).await      // -> ApiResponse { status, headers, body }
transport.execute_bytes(request, &authorizer).await     // PDFs
transport.execute_call(call, &authorizer).await         // a Call<T> -> T (below)
```

### The calls layer (sans-IO)

Decided (maintainer, 2026-12-17; `plans/embedded-and-blocking.md`, section 2), built in
#162: request building and answer parsing are pure, and front-ends do the I/O. Public in
1.0.

- `ApiRequest` is pure: core's own `Method`, `StatusCode` (a `u16` from 100 to 999 with
  `http`'s constant names and `Display`) and `Headers` (name/value pairs, names
  lowercased; a name that is not a `token` or a value with a line break is left out and
  reported by `Headers::check`, so the request fails with `InvalidRequest` before it is
  sent), a `Vec<u8>` body. A front-end reads it through `method()`, `path()`,
  `query_string()` (form-encoded by hand, as the WHATWG serializer that `url` used),
  `headers()` (with `Idempotency-Key`), `body_bytes()`, `read_limit(status)`.
- `Call<T>` is an `ApiRequest` plus the step that reads an answer with an expected
  status: `Call::json` (an empty body is `null`), `Call::bytes`, `Call::new` for anything
  else, `map`/`and_then`. `call.finish(&Answer, now)` turns an unexpected status into
  `Error::Api` and runs the step; `now` reads a `Retry-After` given as a date (`None` on
  a device without a clock: only seconds count). `Call::new_at` gives the step that
  `now` too, for an API that answers some errors with an expected status
  (send.monobank.ua's 200 with `errCode`).
- `endpoints!` writes each endpoint once: `calls::x(args) -> Result<Call<T>>` and
  `Client::x(&self, args) -> Result<T>` (async), which runs the call through the
  client's own method (`impl Client via send;`). Each endpoint starts with its docs and a
  required `#[doc(alias = "<wire path>")]`; both forms carry them. The body is today's
  code minus its last line; `?` in it reaches the caller of both forms before anything is
  sent. A second line, `impl blocking::Client via send;`, also writes the blocking form
  `fn x(&self, args) -> Result<T>` (#163), with the same docs and alias and a "Blocking"
  section, built with the calling crate's `blocking` feature (the macro writes that
  `cfg`; macro_rules cannot tell attributes of that line from an endpoint's docs).
- Retry decisions are pure and shared: `ApiRequest::should_retry(&ApiError)` (replay-safe,
  429 or a 5xx but 501 and 505, not an edge block), `TransportError::is_retryable` (hidden: the
  front-ends' own rule for transport failures, free to change), and
  `RetryPolicy::next_delay(attempt, hint, random)`. The loop's steps are one
  crate-private type (`retry::Retries`) that the async loop runs with tokio's sleep and
  the blocking loop with `std::thread::sleep`; a test runs the same scenarios through
  both and compares attempts, waits and results. What an answer means (expected, too
  large, repeat with the bank's `Retry-After`, final error) is one function too
  (`front::judge`), shared by both transports with the base URL checks and the headers
  every request gets. `IntervalLimiter`'s decisions take `now` (`ask`, `look`); its
  clock is tokio's with `tokio`, else the standard library's. It implements both
  `RateLimiter` and `BlockingRateLimiter` over the same queue, so one limiter in an
  `Arc` paces an async and a blocking client together.
- The blocking `Transport` (`blocking` feature, #163) runs calls on the calling thread:
  the same base URL rules, retries, limits, body limits (it reads at most the limit
  plus one byte) and `TransportError`s as the async one. Not there: reports of
  undocumented behaviour (they need the async client), and `configure_reqwest_0_13`. Its `root_certificate` trusts the given roots
  instead of the system's, since ureq cannot add a root to the platform's verifier.
- The async `Transport` executes calls and still takes a bare `ApiRequest`; every API
  crate runs its calls as `Call`s, with the async signatures it had before. Reports of
  undocumented behaviour stay in the async front-end: `Call::json` keeps the report check
  of the model it decodes, so `map` does not lose it.

The `Client::builder` of each crate holds a `TransportBuilder` and gets `base_url`,
`allow_insecure_base_url`, `retry`, `rate_limiter`, `timeout`, `connect_timeout`,
`proxy`, `root_certificate` (and `configure_reqwest_0_13` with the feature) from the
`transport_builder_methods!` macro; its `new` uses the infallible `Transport::new`.
Whether that last method exists is decided by `monobank-core`'s feature (the macro calls
a helper macro of core defined per feature), not by the API crate's, which only passes
the feature on. Open Banking takes the macro's `only_roots` form: its
`trust_only_root_certificate` replaces the system's roots in both clients (the maintainer,
2026-12-30), where the other crates' `root_certificate` adds to them in the async client. Inside core, settings of the HTTP client are `Fn` adjustments of
reqwest's builder, run at the lazy build and again after a failed one; redirects are
turned off after all of them. Open Banking's mTLS identity goes through
`TransportBuilder::client_identity` and `trust_only_root_certificate`, which build the
`reqwest::Identity` and roots in `monobank-core`, where the features are known after
unification. Whenever `rustls` is compiled in, the client with an identity uses rustls
(`client_identity`'s adjustment calls `tls_backend_rustls()` after the default client
picked native-tls), also next to `native-tls`: native-tls cannot present a PEM identity
on Windows (schannel: "The credentials supplied to the package were not recognized")
and reads only RSA keys on macOS (maintainer, 2026-12-17). With native-tls alone the key
must be PKCS#8, RSA on macOS, and Windows refuses the identity at `build()`. Extra roots
are parsed at once (a trial rustls client), so a bad one fails at `build()`. Only the
temporary certificate-plus-key buffer that `tls::backend_identity` hands to reqwest is
zeroized; `Secret` (a `Box<str>`) is not wiped on drop, and reqwest and rustls keep
their own copy as long as the client lives. Errors never quote the key; without a TLS
backend these calls always fail, saying which feature to turn on. These pieces are
`#[doc(hidden)]`: users of the SDK never call them.

### Authentication

```rust
pub trait Authorizer: Send + Sync {
    fn authorize(&self, req: &mut SignableRequest<'_>) -> Result<(), Error>;
}
```

`SignableRequest` exposes method, path (percent-encoded, without the query and without a
base URL prefix), query, body bytes and mutable headers (core's `Headers`, which take
`http`'s names and values too with `std`): enough for every scheme. It has no `http`
types, so a device signs with the same authorizer. X-Token
(personal, business, acquiring), corporate ECDSA over
`X-Time | X-Request-Id or X-Permissions | path`, installment HMAC over the body. It is
synchronous: signing is CPU work, and it runs again on each retry, so a retried corporate
request gets a fresh `X-Time`. A header that must stay the same across retries (Open
Banking's `X-Request-ID`, which go-monobank-sdk keeps per call) goes into the request's
own headers, not into the authorizer.

Secrets live in `Secret` (`Debug` prints `***`, no `Display`). Types with personal data
have a hand-written `Debug` that masks it, so `tracing::debug!(?info)` does not write it
to a log; request types count too, since callers log what they send. One rule for every
API crate (#339; the stricter of this SDK and go-monobank-sdk, decided by recommendation
while the owner was away, 2026-12-24):

- Hidden as `***` (`Some(***)` for an optional value): free text a person wrote
  (comments, destinations, descriptions, purposes, titles and names of goods, key and
  registry names), e-mails, phones, tax numbers, ЄДРПОУ codes, document numbers,
  addresses, signatures. Images, logos and seals show only whether they are set (or
  their size).
- A name shows at most its first letter (`Ш***`). A one-character name is `***`.
  An IBAN shows at most the country and last four (`UA***6001`), a card mask at most
  the last four (`***1111`). Hide non-ASCII IBANs and card masks entirely. The same
  applies to IBANs of eight characters or fewer and card masks of six or fewer.
  Business hides both `CardNumber` and `MaskedPan` entirely.
- Hide account ids (including Open Banking's `AccountId`) and private jar ids.
  The exceptions are the public `ShortJarId` of a share link and `LongJarId` of a
  widget. Both identify a public jar and remain visible in `Debug`.
- A URL shows at most its origin (`https://host:port/***`), an app URL only its
  scheme (`myshop://***`). Require an explicit `scheme://` followed by a non-slash
  character in the original text. A parser can turn a path into a host (`https:///x`)
  or take an origin from a nested URL (`blob:https://h/x`). Both are `***`, as are
  `mailto:`, `myapp:done` and a mistyped `ivan:secret@host`. An empty URL is `""`.
  The same rules apply to the bank's payment pages and deep links.
- Unless an API has stricter rules below, show ids the bank or the SDK makes
  (invoice, order, payment ids, references), amounts, currencies, statuses,
  timestamps, booleans, kinds, counts and the bank's own texts (failure reasons). An
  operator's comment on an application (corporate's `cause`, Open Banking's
  `rejectReason`) is hidden: it is free text about the applicant. A few ids that name one
  person's grant (corporate's `RequestId` and `SignatureRequestId`) show only their last
  four.

Each crate's `redact_tests` (in acquiring, `redact.rs`) formats every such type with
`{:?}` and `{:#?}` over fake values and checks that none of them comes out. An id
type's `Display` and `as_str` give the value: that is how a caller reads it.

### Errors

One error type for the whole family, re-exported by each crate as `monobank_x::Error`:

```rust
#[non_exhaustive]
pub enum Error {
    Api(ApiError),               // the bank answered with an unexpected status
    Transport(TransportError),   // connect, TLS, timeout, a success whose body was lost (opaque)
    Decode(DecodeError),         // success status, body of another shape
    ResponseTooLarge(ResponseTooLarge), // answer past the size limit; rest not read
    InvalidRequest(InvalidRequest), // rejected locally before sending
    InsecureUrl(String),
    Signature(SignatureError),   // webhook or callback did not verify
    RateLimiter(Box<dyn std::error::Error + Send + Sync>), // own limiter failed; nothing sent
    Deduper(Box<dyn std::error::Error + Send + Sync>),     // own webhook deduper failed
    PageOverflow(PageOverflow),  // a page's worth of rows in one second: some may be missing
    MissingData(&'static str),   // readable answer without the data the call is for
    Row(RowError),               // one row of a list cannot be read; a walk goes on after it
    StateFileInUse,              // another relay has the state file
}
```

`ApiError` has status, method, route (the path template, shown by `Display`/`Debug`),
path (filled in, no query; only through `path()`, as ids can identify a person), `description`
(`errorDescription` / `errText` / `message`), `code` (the first of `errorCode` and `errCode`
that is not empty; a value that is neither text nor a number is told by its field's name only),
`trace_id` (the `Trace-Id` header; installment sends it), `retry_after`, `id` (the bank's id
of what a call made, from a success that is a refusal or has a status the call does not
expect; only for the calls that name its field with `Call::with_answer_id`, by the rules and
in the words of `DecodeError::id`; never `tokenRequestId` or monoКЕП's `requestId`, which
must not get into a log and are in the body only; a consent's id is in the body only too), and the raw body
truncated to 4 KiB (the error also keeps a longer body short of 64 KiB whole, behind a
hidden accessor, for Open Banking's `client_messages`). `Display` shows `description`,
`code` and `trace_id` (at most 128 characters; no other header) with control characters,
line and paragraph separators, every Unicode `Default_Ignorable_Code_Point`
(bidirectional and zero-width marks, the soft hyphen, variation selectors, tag
characters...), the interlinear annotation characters (U+FFF9 to U+FFFB) and the backslash
escaped (`\n`, `\u{202e}`, `\\`), so the bank's text stays one log line and an escape
cannot be faked; the accessors return it as sent. Both are kept to 512 characters: a longer
description ends with `…` (not counted), a code is cut with no mark (#362; the set, the
form and the mark are go-monobank-sdk's too). Open Banking's spec (`2026.11.10`) sends `apiClientMessages`
(`category`, `code`, `text`), not the Berlin Group `tppMessages`; both are read (first
message). Helpers: `is_unauthorized()`, `is_forbidden()`, `is_not_found()`,
`is_rate_limited()` (429, or code `TMR`), `is_vpn_blocked()` (400 with `VPN_BLOCKED`;
which field carries it is not confirmed, so the code and the description are both
checked) and `is_edge_block()` (a 403 that is a page, not an API answer: `Content-Type`
`text/html` with any case and parameters, or a body neither blank nor JSON; the Go SDK's
rule since 2026-12-23; a possible IP block). Neither block is retried. `Display` and `Debug` of the errors leave out the
body and the query string, so logging an error is safe; the body is reachable through
`ApiError::body()` and `DecodeError::body()`. `DecodeError` is opaque like `ApiError`:
method, route template, status, serde's category, line and column; serde's own message
quotes the offending value (an IBAN, a name), so it is only behind
`DecodeError::serde_error()` and not in the `source()` chain. `DecodeError::row()` is the row
that failed a list (`RowError`, below), if one did.

`RowError` says which row of a list cannot be read and why, and nothing of what is in it: the
row's number (from 1), the list (its field, `None` when the whole answer is the list), the
route, `kind()` (`NotAnObject`, `MissingField`, `RepeatedField`, `Unreadable`), the field (a
dotted path, only of names that the model has) and, in acquiring, the bank's id of the row
(`invoiceId`, `rrn` or `subscriptionId`, by the rules of `DecodeError::id`). For the walks it
keeps, hidden, the row's time if that can be read and a 128-bit mark of its text (not the text),
by which the same row is known when it comes again.

`Error::may_have_been_done()` (agreed with go-monobank-sdk, `MayHaveBeenDone`, 2026-12-31) tells
a program what the text tells a person: a call that changes something may have done it. One
place sets both (`ApiRequest`'s note and `left_open` of the errors), so they cannot differ, and
the tables of `tests/write_answers.rs` check it. Always false for a read and when nothing was
sent.

Values the bank may extend (statuses, types) are enums with an `Unknown(String)` variant
from a small `string_enum!` macro, so a new value from the bank is not a decode error.
Response structs are `#[non_exhaustive]` so new fields are not a breaking change.
Request types have a constructor that takes the required fields and chained setters
for the optional ones, written by hand (no builder crate; maintainer, 2026-12-16).

### Response size

The transport never holds more of an answer than it is told to. The body is read piece
by piece (`reqwest::Response::chunk`), not whole, and the read stops at a limit chosen
from the status: an expected status gets the client's `max_response_size` (a setting of
every builder, 8 MiB by default, 0 refused; maintainer, 2026-12-30), or the request's own
`max_body(n)` (a
hidden setting for the crates whose endpoints return documents, such as the installment
PDFs); any other status gets 64 KiB, whatever `max_body` says. A proxy, a captive portal
or a wrong base URL can stream a body without end; the 60 s timeout limits time, not
size, and the limit also counts what a user's HTTP client decompresses.

- Past the limit of an expected answer: `Error::ResponseTooLarge` (method, route
  template, status and limit; nothing of the body), not retried (a repeat meets the same
  answer). A `Content-Length` over the limit fails at once without reading; without one
  (chunked, or a host that lies) the count decides.
- Past 64 KiB of an error answer: the first 64 KiB are kept (of which `ApiError::body`
  shows 4 KiB), and the answer is classified by its status as always, so a 502 behind a
  huge page is still retried. No message is parsed from a body of 64 KiB or more (the
  transport cannot tell exactly 64 KiB from a cut one, and no bank writes one so large).
- In both cases the rest is not read, and the response is dropped, which discards it:
  on HTTP/1.1 hyper closes a connection whose body was not read to its end, so it does
  not go back to the pool; on HTTP/2 the stream is reset (`RST_STREAM`) and the
  connection stays pooled. Memory stays bounded either way: flow control limits what
  the host can send before the reset arrives.

### Retries and rate limits

- Retried: transport errors before a response, 429, and every 5xx but 501 and 505, which a repeat
  does not change (maintainer, 2026-12-31; before that only 500, 502, 503 and 504, so a
  gateway's 520 to 526 was not). Never 4xx
  otherwise. Once the status is known it decides, whatever became of the body (#453,
  2026-12-30, as go-monobank-sdk does): an error answer whose body breaks off or times out
  is an `ApiError` with what was read, repeated by the same rule as a whole one. A success
  whose body breaks off is `Error::Transport` (`TransportError::is_body`). A read (GET, HEAD)
  is then retried by the usual rule, as a second one does nothing twice; anything else
  never is, whatever its key or class: the host has the request (maintainer, 2026-12-30;
  before that nothing was). If what came of a write's answer is one complete JSON value
  that the model reads, the call succeeds: the data is whole and only the end of the
  transfer is missing (agreed with go-monobank-sdk, 2026-12-30). A bare number, `true` or
  `null` does not count, as it does not show its end. The same holds for a
  write that reads no answer (`Call::empty`). Otherwise the whole values in the part that came
  (`read_start`: at the top and one object deep; a number at the very end may be cut and does not
  count) still give the error the bank's code and the id of what was made (`TransportError::id`),
  never the result. As such a write is not repeated, no later attempt can lose that id. Without a
  complete value, also when nothing of an announced body came, it is the error: what is lost
  could have been an `errCode`. A body that is really empty (`Content-Length: 0`, a finished chunked
  one, 204) is a success. An answer past the size limit is not asked again; to a write its
  error says that the operation may have been done.
- A refusal the bank sends with a success status (`ApiError::is_refusal`; one rule for reads
  and writes, whole bodies and ones that broke off after it, #453, 2026-12-31): an object
  with an `errCode`, `errorCode` or `errorDescription` that is not empty is an `ApiError` with
  that status, whatever stands beside it. Empty is `null`, a blank text, `false`, and a list or
  an object with nothing but these in it; a number never is, 0 included. The rule is the default, so no new call can forget it: a model whose fields may
  all be missing would read `{"errCode":"X","message":"no"}` as an empty answer, such as an
  access without an end. Only a call whose answer has an `errCode` of its own opts out with
  `Call::with_code_in_data`: acquiring's `invoice_status`, `sync_payment`, `payment_direct`
  and `wallet_payment`, whose answers explain a payment by the code (agreed with
  go-monobank-sdk, 2026-12-31; before that every write that makes something did, and the code
  beside a readable answer was lost); that is for `errCode` only. The other writes keep the id of what was made in the
  error, `ApiError::id`. An `errCode` in a success to a write leaves open whether it was done, and the
  text says so, unless the answer itself says that nothing was done
  (`Call::with_nothing_done`): a company registration with the status `FAILED`. For the four it is a refusal if no other
  key holds something (`errText`, a trace id, `null`, an empty text, list or object hold
  nothing; a number or a bool does) or if the model cannot read the answer and its error
  names no id of what was made (`DecodeError::id`; its text then has the code too). The strict rule is
  for success statuses: the 401 that `access_status` expects goes to its step. Each API
  crate's `tests/refusals.rs` gives that body to every pure call and finds the calls in the
  source, so a new one must join the table. A refusal is never repeated. The front-ends and
  `Call::finish` ask the
  same function, and all of core reads the bank's JSON through `read_json`, which puts U+FFFD
  for a broken character, so one cannot hide a refusal. The jars of `send.monobank.ua` have a
  check of their own, as strict.
- Only a closed connection ends a body that has no length. ureq takes a reset or aborted one,
  and TLS closed without `close_notify`, for that end; the blocking client's connector
  (`blocking::ConnectErrors`) wraps the connection so that they are errors, as in reqwest. The
  one difference left: ureq takes a chunked body that ends after `0\r\n`, without the last
  empty line, as whole, and reqwest does not. The data is complete there. On Windows with
  `native-tls` neither client can tell: both take TLS closed without `close_notify` for the end.
- A success to a write whose body is lost must not look like an ordinary failure to a retry
  loop around the SDK: its text names the status and says that the operation may have been
  done, and `is_timeout()` is false for it even when the time ran out. A timeout before the status stays
  `is_timeout()`: whether the bank got the request is then not known.
- A write without any answer (a connection that broke, or a timeout, after the request may
  have been sent) says so in its text too (`front::transport_failure`). A failed connect does
  not, as nothing was sent, unless an earlier attempt of the call may have arrived; then
  `is_connect()` is false as well, since it promises that nothing was sent. In the blocking
  client only the errors of ureq's resolver and connector count as a failed connect, never
  the kind of an I/O error alone.
- Every retry class, including `Never`, can retry a connection failure before sending
  (DNS, connection refused, TLS handshake). This requires `is_connect()` and excludes
  `is_timeout()`. The usual attempt limit and backoff apply.
- For timeouts and failures after sending, only `Safe` requests (GET/HEAD by default),
  a request with an `Idempotency-Key`, or one marked idempotent by its crate may be
  retried. A POST without a key is not resent: a 502 can come after the bank already
  did the work. Nor is a DELETE, unless its crate opts in per endpoint
  (`.retry(RetryClass::Safe)`, with a comment why a repeat is harmless and a test): when
  the bank applied a DELETE and a proxy answered 502, the retry gets 404 ("already
  cancelled") and the caller sees an error for something that worked (go-monobank-sdk
  repeats every DELETE and shows it). An endpoint that answers success for an object
  already gone may opt in, and so may one whose crate says what a repeated 404 means
  (`gone_if_repeated`, one object; `unknown_if_repeated`, a list). Repeated today: corp-api's
  four deletes and Open Banking's consent revoke and payment cancel. Sent once, as in
  go-monobank-sdk: acquiring's `delete_card` and corporate's `cancel_signature`, where a
  repeat's answer cannot be told from the one to a wrong id.
- A 4xx on a repeat of a call with an `Idempotency-Key`, after an attempt that may have
  reached the bank (as below), says that attempt may have been carried out and to repeat
  only with the same key: read as a clean refusal it could be paid again with a new one. A
  4xx (429 too) on a repeat of any other change says so in the call's own words. A 3xx is told
  so here too.
- What a repeat of such a DELETE is told. An earlier attempt counts if it may have reached
  the bank: a lost or broken answer, a timeout after sending, any status but a 4xx other than 408; a refused
  connection and a 429 do not (the SDK does not repeat a 408 itself). After one:
  a 404 with an empty body or a JSON object is success for one object and stays an error with the
  crate's note for a list; a 404 with any other body (a gateway's page, one that breaks
  off) is `Error::Api` 404 saying the outcome is unknown; another 4xx keeps its status and
  says the earlier attempt may have been carried out. A first answer is never changed.
- An outcome left unknown is said in the error's text and by `Error::may_have_been_done`: for a request whose class is not
  `Safe`, or marked with `ApiRequest::changes_state` (and not marked with `only_reads`: a read
  sent once, such as the relay's client-info; a `GET` alone does not tell, as acquiring
  mails a receipt with one), when the answer breaks off, times
  out, is past the size limit or cannot be read, and on a status the request does not expect,
  unless it is a 4xx other than 408 (so on a 3xx, a 5xx and a 101 or 600 too). A 3xx is not followed and does not say that nothing was done: a 303 is
  often the answer to a `POST` that was (agreed with go-monobank-sdk, its #700, 2026-12-31); it is
  never repeated. A 429 is a refusal, as any other 4xx: the bank did not carry
  the request out, so its error says nothing of the kind, unless an earlier attempt of the
  call may have reached the bank. With an idempotency key it says to repeat with the same key.
  So does a connection lost before any answer, after the request may have been sent.
- Backoff: exponential with full jitter (base 500 ms), honours `Retry-After` and
  corp-api's `X-Rate-Limit-Retry-After-Seconds`, each wait capped (default 30 s), default
  3 attempts. A wait the bank names is at least 50 ms (`0`, or a date in the past, would
  spend the attempts at once), and one is read in seconds, with any number of digits, or
  as a date in any of the three forms of RFC 9110. A date is measured from the `Date` of the
  same answer, so a wrong clock here does not matter; from our clock only without a readable
  `Date`. `retry_after` tells at most 24 hours.
  If the bank asks for a longer wait than the cap, the SDK does not wait a
  shorter time (it would only get another 429): it returns the `ApiError` with
  `retry_after`. `RetryPolicy::none()` turns retries off.
- Rate limiter: `trait RateLimiter { fn acquire(&self, call: RateLimitContext<'_>) -> BoxFuture<Result<()>> }`
  (maintainer, 2026-12-16): the context (`#[non_exhaustive]`, read through methods) has
  the method, the route template and the optional key, and can grow; a limiter that
  cannot decide (a shared store is down) returns `Error::RateLimiter` and nothing is
  sent. Built in: `IntervalLimiter` (minimum
  interval, optionally per key, no background task).
- `IntervalLimiter`'s invariants (#453, 2026-12-30): two calls let through are never closer
  than the interval, counted from when they really went and not from planned slots; waiting
  calls go in the order they asked; a dropped wait leaves nothing behind (the calls after it
  move up, and with none after it the next call waits no longer). A waiting call that nobody
  polls does not stop the others: a later one passes it once its own turn has come. Quiet
  keys are looked for once an interval, not on every call.
- The limiter is asked before every attempt, repeats included (#437, 2026-12-30; before
  that once per call): the bank counts every request, and go-monobank-sdk does the same. A
  repeat waits for its pause (backoff or `Retry-After`) first and then asks, with the same
  key, so `IntervalLimiter` and the pause overlap instead of adding up. The credentials
  come after the limiter, so a signature is fresh however long the wait was. If the limiter
  fails before a repeat, the call returns the failure that caused the repeat and logs the
  limiter's error (`warn`, without its source, which is the user's): `Error::RateLimiter`
  always means that nothing was sent. A repeated call takes up to (attempts - 1) × interval
  more; `RetryPolicy::none()` avoids it (advised for long intervals, as Open Banking's).
- The personal and acquiring webhook receivers fetch the bank's key with the user's client
  but without its limiter (`Transport::without_rate_limiter`; #437, 2026-12-30): after a
  failed fetch the repeat would wait for a slot an interval away, `KeyCache` gives a fetch up
  after 45 s, and the next one would wait again, so with an interval of 45 s or more no key
  might come. `KeyCache` limits these calls itself: one fetch in 30 s, 5 s after a failed one.
- Personal statements: the bank allows one call per 60 s. Range iterators wait between
  their own pages (`statement_pacing`, default 60 s, `Duration::ZERO` turns it off). The
  wait counts from the end of the call before, and a limiter's interval from that call's
  last attempt, so with a limiter of the same interval the pages stay one interval apart.

### Why the SDK does not fan out requests on its own

Most monobank limits are per token and tight (personal: 1 call per 60 s). Parallel
requests from inside the SDK would only turn into 429s. Concurrency belongs to the
caller (`join!` over several clients or merchants), and the SDK is built for it: clients
are `Clone + Send + Sync`, the limiter and the key cache are shared and safe under
concurrent use. Inside the SDK concurrency appears where it helps: coalescing key
refreshes, and webhook handlers serving requests in parallel.

### Pagination

Paginators return `impl Stream<Item = Result<T, Error>>` (lazy, stop on drop, no
background task). Personal and corporate statements: 31-day windows, at most 500 rows per
answer, newest first, no cursor; the stream re-anchors `to` at the oldest row and drops
the rows it gave at that second (observed by the Go SDK and now in the personal spec, which
says to drop duplicates by id; transaction ids are unique, also across a client's accounts,
monobank's support said on 2026-12-23). corp-api statements
have no cursor either: the stream narrows the period past each full answer (see
`monobank-business` below). Salary contacts follow offsets and `hasMore`.
Subscriptions and their charges (`monobank-acquiring`, `pages.rs`) follow `page` up to the
last `totalPages` the bank gave. An empty page before it does not end the list; an empty page
with `totalPages: 0` does, whatever its `currentPage`, and a 0 beside rows counts as absent.
`currentPage` must be the page asked for, counted from 1, or from 0 if the first page says
one less. One exception: when `totalPages` is less than the page asked for (the list got
shorter, or the walk started beyond it) and the answer is the last page, its new rows are
given and the walk ends; rows on any other page past the end are an error, as the pages after
them would be lost silently, and an empty page there is the end. Without `currentPage` such
an answer is the last page repeated if it equals the page before it, or has no row not given
before (compared whole when nothing else tells them apart): the end. With a new row it is the same error. The walk ends with `Error::Decode` after rows without any known
`totalPages`, another `currentPage`, and, while more pages are promised, three empty pages in
a row, three times the same page without a `currentPage` (with one, equal charges are other
charges), or ten pages in a row without a new row, which the caller could not stop (#454; the
same rules in go-monobank-sdk). A charge without a time and a row that cannot be read are new only
if no page had one alike, though each is given every time it comes. A known limit: without a `currentPage`, two
whole pages of new rows added between the requests look like the same page three times. A subscription
that comes on two pages is given once by its id, a charge by the instant of its `chargedAt`
and all else; a charge whose time is no instant is given every time it comes, as nothing
tells it from another (agreed with go-monobank-sdk).
Corporate grants follow `nextCursor` and stop when a cursor repeats (see "Per-API notes").

**A row that cannot be read** (`rows.rs` in core; `null`, a list or a plain value in its place, a
field that is missing, repeated or of another form where the model needs it). A page call is all
or nothing: it is `Error::Decode`, which names the row and the field
(`Call::naming_rows`). A walk gives the row as an `Err(Error::Row)` item, and then the other rows
and pages: one odd row must not hide the rest of a year, and a missing one must not go unseen.
Any other error is a walk's last item. So whoever sums, reconciles or decides from a walk stops
at the first error of any kind, as `?` and `try_collect` do, and nobody moves a mark of what is
read past a lost row; the docs of every walk say so. `daily_report_rows` (installment) gives a
day the same way, beside the strict `daily_report`. A list inside an object
(`cancelList`, the accounts of client info, signers) stays an error of the whole object.
A good answer is read once, as before; only one that fails, or has a list where a row should be,
is read again: the bad rows are cut out of its text and the rest is read as the page. The
calls of the public pagers answer with `Rows<Page>` (the page of the rows that can be read, and
the lost ones), and `take` gives `Vec<Result<T>>`; a device gives `StatementPager::row` what
`calls::statement_row` read of one row.

- **A lost row counts** as any other: towards a full answer, an offset, an empty page. With the
  mark of its text it also counts for "the same page again" and "nothing new", so a page that
  repeats with a lost row in it ends every walk.
- **In a statement** it is placed by its time if that can be read (inside the period asked; in
  corp-api it must also fit the order of the rows around it, and a run of lost rows that is not in
  order has no times). So whole pages of lost rows with a time move the walk on. A full answer
  that does not say where the next would start (no row has a time that can be read; or nothing is
  new and some rows have none; in corp-api, all times are of one second and a row without one is
  at an end of the page) gives its rows and row errors, then ends the walk with `Error::Decode`
  from `next_call`. A lost row at the second where an answer was cut is given once for each time
  the bank has it; one without a time may come twice.
- **Where the item stands**: in the row's place, but in the personal and corporate statements,
  whose rows are sorted, before the rows of its answer: who stops there has passed over nothing.

go-monobank-sdk's walks (its #704) follow the same rules; there a page call returns the rows it
could read together with the error, row numbers count from 0 and a list in a row's place is lost
too.

The personal statement stream (`monobank-personal`, `pages.rs`) works in whole Unix
seconds, both ends included, and walks windows of at most 31 days (an hour under the
spec's maximum of 31 days and 1 hour, which monobank's support said on 2026-12-23 is
exact, whatever daylight saving time does) from the newest to the
oldest, so it yields newest first throughout (each answer is sorted by time). It
relies on one observed behaviour: an answer with more matches than it holds keeps the
**newest** 500 rows. A lone second `s` (the bank refuses `to == from`) is asked as
`(s - 1, s)`, so the extra second is the older one and is the one cut from a full
answer; an answer that reaches below the window's `from` is complete whatever its
length. The oldest row of a full answer is found by time, not by position. A full
answer with nothing new (500 or more rows in one second, so some may be missing) ends
the stream with `Error::PageOverflow`, instead of looping, after the rows that did come
(the pagers of all APIs give it from `next_call`, not in place of an answer's rows); older rows can be fetched
with a range ending a second before it. `to = None` is resolved when the stream is
first polled. The walk starts at `to` (or now), cut to now + 1 h (#233, as
go-monobank-sdk): a window that starts in the future gets the corporate spec's 400
`Value 'from' must be before current time`, and the hour covers a client clock that is
behind. With `to = None` no second yet to come is asked for. A row may still come in the
last second of a walk, and more rows before a `to` that was still ahead, so a later walk
goes on from `to`, or from the time of the first poll if that is earlier, and not from the
second after it: the docs of every stream say so, and `StatementPager::resume_from` gives
the time in all three crates. If your clock may be ahead of the bank's, start a little earlier: you skip the rows you already have anyway. In the personal and corporate walks a `from` at or before the Unix epoch is `InvalidRequest` before any call, and a 400 `Value field 'to' out of bounds` after the rows means that the walk reached the time before the account was opened. A `from` after that end is `InvalidRequest` (`walk_end`, in `monobank-core` as
`statement_walk_end` since #276, shared with `monobank-business`). At most one answer
and what tells apart the rows of one second are held. A property test against a fake bank
(any answer order, another one in each answer, bursts of rows at window edges, ids shared
and missing) checks that every row comes as often as the bank has it, or the overflow is
real.

Which rows of the next answer are the ones already given (#450; the personal, corporate and
corp-api streams alike): only rows at the second where the full answer was cut, since only
that second is asked again. Each row given drops at most one row there, matched in
passes, each over what the pass before left: an equal row; the same id and amount; the same id
and sign of the amount (a hold may close with another amount between two answers); the same id
with an amount of 0 on one side (it may close with nothing to pay). The last two leave alone an
id (and sign) of which the answer has more rows than were given: one is new, and nothing says
which. corp-api
matches an equal row, then the same id, `reverse` flag and sign of the amount, then the same
with an amount of 0 on one side (a hold may close with nothing to pay; a reversal is never
dropped by it, as its flag or its sign differs). Before the last two it counts: if the answer
has more rows with an id, second and flag than were given, one is new and nothing says which
(a hold that closed may have a new receipt number, and the new row the old amount), so all of
them are given: a row twice rather than a row lost (agreed with
go-monobank-sdk). The personal API has no such flag, but a reversal's
amount has the other sign. A row with an empty id matches only an equal one. An id alone is
not enough: nothing says which id a reversal has, and an id seen at another second would drop
a row without an error. Whole rows alone are not enough either: `hold`, a balance or a receipt
number may change between two answers, and one row would come twice. Fed one row at a time,
`row` holds back a row that needs a later pass, and `end_answer` returns those that are new.

### Webhooks

Framework-agnostic pieces in `monobank-core::webhook`, used by personal and acquiring:

- `KeyCache<K>`: holds the bank's public key (`BankKey<K>`: the parsed key and its
  optional id), fetched by a closure the receiver gives it. `get()`, `refresh_if(key_id)`
  when `X-Key-Id` names another key, `refresh_after_failure(&key)` when a signature
  failed (acquiring has no key id); one fetch at a time (others wait for it, a
  `tokio::sync::Mutex`), at most one started per 30 s (configurable), so a flood of
  forged requests cannot amplify into calls to the bank. A failed fetch keeps the old
  key; with no key at all the caller gets `KeyUnavailable` (answered 503). The running
  fetch is kept in the cache, not in the caller's future: a dropped caller leaves it for
  the next one to carry on, so requests that disconnect can neither start extra fetches
  nor keep the key from being fetched (no background task needed). After a fetch that
  failed the next may start 5 s later, not 30 (or after the interval, if shorter): while the
  key is missing every webhook is refused (#456). One fetch gets 45 s, counted from its
  start whoever waits for it, and is then a failure: the bank sends a webhook again after
  60 s, so a fetch that hangs from the first delivery must end, with the 5 s after it, before
  that repeat, or it costs two of the three attempts. Nothing adds to the 45 s: the client's
  timeout (60 s) and its repeats run inside it, its rate limiter is left out, and those who
  wait for a running fetch share its limit. A fetch that panicked is cleared, so the next
  allowed refresh starts anew.
- `trait Deduper { fn claim(&self, key: &str, lease: Duration) -> BoxFuture<Result<Claim>>;
  fn confirm(&self, key: &str) -> BoxFuture<Result<()>>; fn release(&self, key: &str,
  token: &ClaimToken) -> BoxFuture<Result<()>> }` (maintainer, 2026-12-16 and
  2026-12-17, #61). A claim is a lease: a free key (absent, released, or its lease ran
  out) becomes "in progress" until now + lease and `claim` returns
  `Claim::Claimed(ClaimToken)`, in one step, so two concurrent deliveries are not both
  processed. An unexpired claim returns `Claim::InProgress` (answered 503, the bank
  retries); a confirmed key returns `Claim::Done` (a `Duplicate`, answered 200). `Claim`
  is `#[non_exhaustive]`. On success the receiver `confirm`s (no token: a confirm from a
  holder whose lease ran out is still right, the event was processed; the key is done
  for the deduper's window). On failure it `release`s with the claim's token, which
  frees the key only if it still holds that claim, so a late release never frees a
  redelivery's claim and never undoes a confirm. A claim nobody confirms or releases
  (crash, dropped future) runs out with its lease, so the bank's redelivery is
  processed and the event is not lost. Tokens: `MemoryDeduper` counts (`u64`); a store
  shared by instances uses `ClaimToken::random()` (128 bits from the OS, made by the
  implementor's `claim`, since only it knows whether a counter is unique) and keeps it
  as the key's value while in progress (Redis `SET key <token> NX PX lease`, release by
  a compare-and-delete Lua script, confirm `SET key done PX window`; SQL: delete
  expired rows of the key, `INSERT ... ON CONFLICT DO NOTHING`, release by `DELETE ...
  WHERE key = ? AND token = ?`, plus a cleanup of expired rows). The lease is the
  receiver's (`DEFAULT_LEASE` 30 s, `dedup_lease` on the builder), within
  `MIN_LEASE`..=`MAX_LEASE` (1 to 59 s, checked by `check_lease` in `build()`): under
  1 s a store's expiry cannot hold it, at 60 s or more a claim left by a crash still
  blocks the bank's redelivery 60 s later. Since the claim is made after the key fetch,
  `build()` also refuses `lease + key_timeout >= 60 s` (maintainer, 2026-12-17). The bound
  leaves out the wait for another delivery in the process and the store's 2 s. The dedup
  window is the deduper's: `MemoryDeduper` is bounded by count (default 100 000 keys,
  maintainer, 2026-12-30, #429; about 200 bytes plus the key each; the key least recently
  asked about evicted first, a claim in force never, so it can go over its capacity while
  that many handlers run; a `warn`, once a minute at most, counts keys evicted within
  20 minutes of their first claim, the longest redelivery window of the banks; leases
  measured on tokio's clock, expired ones found on access, no background task); a persistent one
  keeps done keys for a time, which is how the relay's 24 h `max_event_age` window fits
  (#55). A store failure is `Error::Deduper`, answered 503. Documented: in-memory loses
  state on restart; use a persistent one in production.
- `Deliveries` (hidden; one per receiver, shared by its clones; #456): what the process
  knows on top of the deduper, below under "One delivery, one run".
- Body limit: `DEFAULT_MAX_BODY_BYTES` (1 MiB), `check_body_size`.
- `Delivery<T, S = Infallible, O = Infallible>` (`New(T)`, `Duplicate`, `Stale(S)` for
  an event past a receiver's age limit, and `OtherAccount(O)` for an event of an account
  the receiver was not told to handle; the deduper records neither) and `WebhookError` with
  `status()`: signature 401, invalid body 400, too large 413, key unavailable or
  deduper failed 503, handler failed 500; for the business receiver (#177) no access
  token 503, a signed time outside the window 503 and an unknown signature version 503;
  for every receiver's ready router and resource, and its `refuse_incomplete_body`, a
  body that did not arrive whole 408 (#334). `log_level()` is `debug` for what anyone
  can cause, `error` for an unknown signature version, `warn` for the rest. `InvalidBody` never quotes the body in `Display`/`Debug`.
  `KeyUnavailable::new()` lets a receiver answer 503 itself: for a webhook that names a
  key it could not fetch yet, or when it stopped waiting for the fetch.
  `WebhookError::InProgress` (503): another process holds the event's claim, or the claim
  of a delivery cut short has not run out.

- `trait DedupKey { fn dedup_key(&self) -> Option<Cow<str>> }`, implemented by each
  API crate's event (no key: always new, never recorded); `claim(dedup, event, lease)`
  (ends `receive`) returns `Delivery<Pending<T, D>>`, where `Pending` (`#[must_use]`)
  owns the event, the key, the token and the deduper: `event()`, `into_event()`,
  `confirm(self)` (returns `()`), `release(self) -> Result`; dropped, its claim runs out
  with the lease (no async work in `Drop`). `handle_with(&dedup, event, lease,
  handler)` ends `handle`: claim, run, `confirm` on success, `release` by token on
  error. A failed confirm only logs a `warn` (no key, no body), in `Pending::confirm`
  and in `handle_with` alike, because an error answer would make the bank deliver
  again and, after the lease, process the event twice (maintainer, 2026-12-17). An empty key counts as no key.
  `Pending::handle(handler)` is the rest of `handle_with` after the claim (run,
  confirm or release), for a receiver that does something in between: the personal
  receiver queues the event for its relay targets there (#55).
  `WebhookError::ShuttingDown` (503): the receiver takes no more events (the personal
  relay after its `shutdown`). Whether the bank delivers again is up to its API: the
  personal spec promises that only when no answer came.

Each API crate adds `verify(key, body, x_sign)`, `parse(body)` and a `Receiver` that
combines them. Its main way in is the closure form (maintainer, 2026-12-16):
`receiver.handle(&headers, &body, |event| async { .. }).await -> Result<(), WebhookError>`
claims the dedup key, runs the closure, confirms the key on success, and on an error
releases the claim and answers 500, so the bank's redelivery is processed; the user
never sees a token (the recommended path). `receiver.receive(&headers, &body).await ->
Result<Delivery<Pending<Event>, Event>, WebhookError>` is for full control: `Delivery` is
`New(pending)`, `Duplicate` or `Stale(event)`: an event older than the receiver's age
limit (acquiring's `max_age`; personal's `max_event_age`, on by default with relaying
or a relay source), the bare event, never claimed. `Stale`'s type is `Infallible` by
default, so a receiver without an age limit needs no arm for it. The caller then calls `pending.confirm()` after its
processing succeeded or `pending.release()` after it failed; without either, the claim
holds until the lease runs out (deliveries until then get 503, the next one is
processed). `WebhookError::status()` gives the
HTTP status to answer; 503 for an unavailable key, an event in progress or a failed
deduper (maintainer, 2026-12-16). With the `axum` feature,
`receiver.into_router(handler)` gives a ready `axum::Router`; it runs each POST in a
`tokio::spawn` task, so a bank that hangs up does not stop the handler halfway, and
runs the handler (the call that makes its future, and the future) in a spawned task of
its own, so a panic comes back as a `JoinError`, a handler error, and the claim is
released by its token like any failure. Both tasks are core's hidden `run_detached`, which
the routers of every API crate share. With the `actix-web` feature (#18; maintainer,
2026-12-24), `receiver.into_actix_resource(path, handler)` gives an `actix_web::Resource`
with the same answers: the same methods, the same body limit (a `Content-Length` over it is
413 before any of the body is read, on both, #456; whatever the app's `PayloadConfig`,
since the resource reads the `Payload` itself), the same statuses and texts
(`ResponseError` for `WebhookError` shares axum's text table), the same reports to
`on_rejected`, and `run_detached` for each POST. `GET` and `HEAD` are 200 on the personal
webhook alone, whose spec describes a `GET` before the URL is accepted; corporate,
acquiring, installment, business and its token endpoint answer them 405 with `Allow: POST`
(#446, #456). A request with two `Content-Type` headers is taken like any other, as the
signature covers the body, not its type; on a real socket actix-web's parser (actix-http)
refuses it with 400 before the receiver sees it, which the SDK cannot change. One difference is the framework's own:
actix-web does not drop a request whose client closes its side (it notices only when it
writes), where axum drops it; the task finishes the delivery either way. A stopping server
may cancel it: an actix-web worker ends as soon as it has no connections, and at the shutdown
timeout in any case, and its runtime is dropped with its tasks. A sender that hung up normally
keeps its connection there until the answer; one whose connection was reset does not, so its
handler is cut at once. Hence the order `ServerHandle::pause`, `wait_for_handlers`,
`ServerHandle::stop(true)` (`crates/monobank/tests/webhook_shutdown.rs`, real servers). axum's
tasks are on the app's own runtime and outlive the server. The tests of each axum router run
unchanged against the actix-web resource on a real server (business: in process, as its
axum tests). Each receiver keeps a private `deliver` the two share, so only the reading of
the request differs between them.

**Headers before the body.** The ready routes, and the Laravel ones, check the signature
header first and then read the body: one that is missing, or that cannot be a signature
(`X-Sign` that is not base64 of a possible length, `signature` that is not base64 of 32
bytes), is 401 at once, reported like any refusal, whatever the body is (so not 408 or 413).
Each receiver has a hidden `__check_head` for it, from the same function `handle` uses.
The empty POST of the personal API's address test has no signature and stays 200: without
one, `Content-Length: 0` is that test, another length is 401, and with no length (chunked,
or none given) the body is read up to its first byte, for 1 s at most. corp-api's receiver
checks its headers and token there (its bullet under "Per-API notes").

A request refused while its body is read (too large, broken off, too slow) is not verified,
so nothing of it goes anywhere: the answer, the log and `on_rejected` hold the SDK's fixed
texts only, never those of axum's or actix-web's error, which quote the error of the
connection. `crates/monobank/tests/webhook_refused_body.rs` checks it for every receiver on
both frameworks with a marker in the headers, the body and that error.

**One delivery, one run (#456).** The deduper's claim ends with its lease, so alone it lets
a repeat start a second run while a slow handler still works. Every receiver therefore
holds in its process, from after the signature until the event is dealt with (the count of
running deliveries alone begins on arrival, before the signature, and holds nothing of the
request):

- the event, by its dedup key. A repeat waits for it and gets its result: `Duplicate` (200)
  after a success, a run of its own after a failure. It waits as long as its request lives
  (ready routes: `run_detached` keeps a sender in the request's future; dropped, the waiting ends with
  `InProgress` and nothing is claimed): a repeat nobody waits for is not needed, the bank
  sends another. The claim in the store, and so its lease, starts only when the waiting is
  over.
- the payment, order or invoice, by `DedupKey::serial_key` (business payment id, installment
  order id, acquiring invoice id; `None` for personal, so transactions of one account run at
  the same time). Two states of one object run one after the other. In the ready routes a
  waiting state goes on waiting when its request ends, unlike a repeat: it is another event, and the bank may have
  spent its last attempt on it (go-monobank-sdk gives it up there). This orders nothing.
- the last 1024 events that were handled but not recorded (`confirm` failed, timed out,
  panicked or was dropped halfway): their repeats are `Duplicate`. Without it, a repeat after
  the lease would run the handler again.
- the number of deliveries running: `wait_for_handlers(timeout)` waits for zero and returns
  how many did not finish: those left, and those cut with the runtime of their task since the
  receiver was built (with a `warn` each). A detached handler outlives its request, and a
  stopped axum server does not wait for it. It stops nothing itself. The order of a stop: the
  relay (its receiver answers 503 from then on, and waiting pulls end), then with axum the
  server and this, with actix-web `pause`, this and the server.

A direct `handle` or `receive` (a receiver mounted by hand, monobank-laravel's routes) cannot
see its request end, so there a repeat and another state wait only until 3 s after their own
arrival, and are then `InProgress` (503; go-monobank-sdk's number too). The fetch of the
bank's key (`key_timeout`, 3 s) runs inside the same 3 s, so the waits do not add up: with the
2 s the claim in the store may take, a delivery reaches its handler or its 503 within the 5 s
the personal API waits, the shortest of the APIs. Two things come on top: a longer
`key_timeout` set by the app, and, once an event is queued for relay targets, 1 s at least for
the relay's record to confirm it. The calls to the stores before the handler
share a limit (`StoreTime`, 2026-12-31): one may last until 4 s after the arrival or until they
have used 2 s together, whichever is later, and 2 s at most. So a slow store has 4 s when the
key is at hand, and 2 s after a 3 s wait for the key. A record that does not answer in it makes
a new event 503, not handled, with a `warn`, and a repeat 200. The confirm or release after the handler has 2 s of
its own. While a `Pending` from `receive` is held longer, the bank's few attempts at the
next state may all get that 503. A `Pending` holds its event and object for its lease at most,
since nothing tells one that is slow from one that was lost, and the claim in the store ends
then too. So "one run" holds for a `Pending` only until its lease ends: after it the event can
be processed a second time, in the same process too, also when `Pending::handle` begins only
then. Begun within the lease, `Pending::handle`, `confirm` and `release` hold the event until
they are done.

The event's lock is always taken before the object's, so two deliveries cannot wait for each
other. None of it is reached before the signature (business: token and HMAC): a forged
delivery neither waits nor leaves a key. `tests/webhook_once.rs` of each API crate checks
all of it on axum and actix-web (the tests are core's `tests/support/webhook_once.rs`), with
a missing, a wrong and a foreign signature.

The places where something can stop:

| What stops | What the process does | What another process, or this one restarted, does |
|---|---|---|
| The sender hangs up while the handler runs | The handler goes on; its result is recorded | 503 while the lease holds |
| The sender of a waiting repeat hangs up | The repeat is given up, nothing claimed | - |
| The handler outlives its lease | Repeats wait, one run; one `warn` when the lease ends | Claims the event: a second run beside the first. Only a longer lease or a shorter handler prevents it |
| The handler never ends | Repeats and later states of the object wait for ever (a direct call: 503 after 3 s), unless `handler_timeout` is set (off by default: stopping a handler at an `await` can leave its work half done) | Runs it after the lease |
| The handler fails or panics (ready routes) | Released; a waiting repeat runs it | The next delivery runs it |
| The future of `handle` is dropped mid-handler (no task of its own) | The hold ends, the claim stays until its lease ends: 503, then a new run | The same |
| A `Pending` from `receive` is lost, or kept past its lease | Its event and object are free again when its lease ends: the next delivery is new | The same |
| The worker's runtime ends (actix-web) | Its handlers are cut, and `wait_for_handlers` counts them | A run after the lease |
| The store does not answer a claim (2 s) | 503, no run. If the store did set the key, 503 until its lease ends | The same |
| The store does not take a confirm (2 s) | Still 200; remembered, so repeats are duplicates | A second run after the lease |
| The store does not take a release (2 s) | Still 500; 503 until the lease ends, then a run | The same |
| The process stops | `wait_for_handlers` first; what is cut short leaves its claim | A run after the lease |

**A signed body that is no whole event (#456).** It never reaches the handler as a payment.
Personal, acquiring and business hand it on as `WebhookEvent::Unparsed` (200 once the handler
succeeded, 500 if it failed) with the body, a reason that names the field and a report;
installment, whose callback is a hint to ask the bank, answers 400. That is a body that is not
JSON, one without its id, status, amount or currency, one where a field that is needed is
empty or of another type, and one where an object, at any depth, has a key twice, also a key
the SDK does not read (business: `version` too): what the bank meant is not known, so the SDK
does not vouch for the rest. One check in core does it for all receivers and their free
`parse` functions (`refuse_repeated_keys`, keys compared after unescaping); it reads only the
strings of the body, so a number no type holds, deep nesting or bytes that are not UTF-8 in a
field nobody reads still refuse nothing. The exception is `corporate::signature::parse_callback`:
that callback is unsigned and only says which request to ask the bank about, so it is not
checked for repeated keys. In the personal and corporate receivers, a repeated
`data`, `statementItem`, `time` or `account` leaves the event's age or account unknown: it goes to
the handler, never aside as stale or as another account's on one of two values. Any other
repeated key changes neither check. The relay passes the bytes on as they came. All of it runs after the
signature, so a forged odd body is a plain 401 with no line about the body and no key;
`an_odd_body_is_no_payment` in `webhook_once.rs` holds every receiver to that on both
frameworks, with a missing, a wrong and a foreign signature. `webhook_report.rs` holds them to
the report: nothing kept of a forged body, and of a signed one the answer it got.

**Keys (#456).** `Deliveries` puts the API's name before the key of every event, so receivers
of several APIs can share one store: `personal|`, `corporate|`, `acquiring|`, `business|`,
`installment|`. `DedupKey::dedup_key` itself is without it, and so are the free `claim` and
`handle_with`. The relay's record keeps its own keys (`relay|`, `relay-body|`, `relay-hops|`), and
go-monobank-sdk's keys have no such prefix, so the two SDKs do not share a store. The first
deliveries after an update that brings the prefix are new to a store that has the old keys.

**Notices (#456).** `on_rejected` hears what a delivery was refused for. `on_notice(|&WebhookNotice|
..)`, on every builder, hears what went wrong without a refusal: `NotRecorded` (handled, 200,
and `confirm` failed), `NotReleased` (the handler failed and the claim stays until its lease
ends) and `Stale { age }` (older than acquiring's `max_age` or personal's `max_event_age`).
Apart, because each comes with an answer of its own, a 200 among them, and an app that counts
refusals must not count them. Each is logged as before; a panic in the hook is caught. The
free `claim` has no hook.

The free `claim` and `handle_with`, for receivers of one's own, have no such memory; they do
have the 2 s limit and the `warn` past the lease.

The ready axum and actix-web routes give the whole body 10 seconds from the first
read (#389). Webhooks are small JSON messages sent at once and the personal API
allows only 5 seconds for the exchange. Each `ReceiverBuilder` and the business
`TokenEndpointBuilder` takes `body_timeout(Duration)`. `Duration::ZERO` turns it off.
Core's `within_timeout` wraps the whole read, including axum's extractor, so each
chunk spends the same budget. Expiry is an incomplete body (408), logged and
reported to `on_rejected`. The personal relay API uses its receiver's limit and
also refuses broken streams, so it never processes a partial request. Its 408 is a
`relay/1` refusal (`BAD_REQUEST` as JSON, with `X-Mono-Relay`), not the webhook's text. The timer
ends before verification, the handler or a relay long poll. Hosts reading the
body themselves set their own limits. This includes `monobank-laravel`, which
keeps the framework's `SERVER_BODY_TIMEOUT` (60 seconds per 16 KB on average by
default). A route sees a request only after its headers, so the time to read those is the
server's to limit; the axum docs say so.

What a router, a resource or a host refuses while it reads the body, before `handle` sees
it, goes through two public methods that every receiver has (#334), the shape #328 gave
`TokenEndpoint`: `refuse_too_large()` (413, `TooLarge` with the receiver's `max_body`) and
`refuse_incomplete_body()` (408, `IncompleteBody`). Each logs the refusal, gives it to
`on_rejected` (a panicking hook caught) and returns the error to answer with. The routers,
the resources and the Laravel routes (which read the body themselves) call them. A body
that breaks off is 408 on every receiver: personal, acquiring and installment answered the
framework's own 400 and reported nothing, where business already had 408. Decided by
recommendation while the owner was away (2026-12-24); the owner may reverse it. Why: one
behaviour on every receiver, the refusal is reported, and a 400 gains nothing, since the
banks deliver again after an answer that is not 200 (personal: the spec asks for exactly
200 and retries after 60 and 600 s, written for no answer and taken to hold for any
other; acquiring: the docs, up to 3 attempts in all until a 200; installment: the docs do
not say). The personal receiver's `on_rejected` no longer needs the `axum` or `actix-web`
feature, so a host without them can report.

Installment's receiver (`monobank_installment::webhook::Receiver`, #103; moved there from
`monobank-laravel`'s `InstallmentReceiver`, which now re-exports it) has the same shape
with less in it: no bank key (the store's own HMAC secret signs the callback, so it does
no I/O and needs no `KeyCache`), no age limit (a callback carries no time), so its
`receive` returns `Delivery<Pending<OrderStateInfo>>`. The builder has `deduper`,
`dedup_lease` (1 to 59 s, `build()` checks it), `max_body_bytes` (default 1 MiB, applied by
`Client::receive_callback_within`, which `receive_callback` calls with the default) and
`on_rejected`. The dedup key is `OrderStateInfo`'s `order_id|state|order_sub_state`; a
callback whose `order_id` or state is missing, empty or blank is refused (400, #459), so
only a value changed in code has none.

The personal receiver (and corporate's, the same type) can hand the handler only some
accounts: `ReceiverBuilder::accounts(ids)` (maintainer, 2026-12-17, #96; the same rules as
go-monobank-sdk's `Options.Accounts`). Unset means every account; an empty list or an
empty id fails `build()`. After the signature, parsing and the age check, and before the
deduper, an event whose `account` is not in the set is answered 200 (never an error status:
the bank switches the webhook off after three failed deliveries), never claimed and never
handled: `handle` returns `Ok`, `receive` returns `Delivery::OtherAccount(event)` (so its
type is `Delivery<Pending<WebhookEvent>, WebhookEvent, WebhookEvent>`), and
`on_other_account(hook)` sees it from `handle` and `into_router` only, as with
`on_rejected` (a panic in the hook is caught). It is logged at debug with no ids. Events of a type the SDK does not know yet are not checked, as in Go.
The check is a separate rule from the relay's (`relay_accounts`, a bank source,
`relay_any_account`): the relay decides what targets get, `accounts` what the handler gets,
so an event left out here is still relayed when the relay's rule wants it; a relay failure
then answers 503/500 as it does for any event (as in Go), the one exception to the 200.
A variant of `Delivery`, not only a hook, because `receive` must say what it got; a third type parameter defaulting to `Infallible`, so
acquiring's `Delivery<Pending<Invoice>, Invoice>` and every `match` on it are unchanged.
monoКЕП callbacks (corporate) come through `parse_callback`, carry no account and are not
filtered.

A POST with an empty body is the bank's test of a new corporate webhook URL (spec
`v261113`; the personal spec describes a GET check, which monobank's support said on
2026-12-23 the bank does not send), unsigned, with 5 s. The receiver
answers it 200 before the signature, the key fetch, the deduper, the relay and the
handler (after the shutdown check, so a receiver shutting down still answers 503): `handle`
returns `Ok`, and `receive` returns `Delivery::Duplicate`, no new variant (maintainer,
2026-12-18: a variant would change every exhaustive `match` of acquiring's `Delivery` too;
`Duplicate`'s docs say it also stands for a request with no event, answered 200). An empty body is never an
event, so this lets through nothing that the signature check would stop; only a body of
exactly zero bytes counts. It is logged at debug with no data, and `on_rejected` is not
called. Docs and examples serve the webhook at `/webhooks/monobank/personal/<secret>`
(`MONOBANK_PERSONAL_WEBHOOK_PATH_SECRET`) and `/webhooks/monobank/acquiring/<secret>`
(`MONOBANK_ACQUIRING_WEBHOOK_PATH_SECRET`), the names of the Laravel packages; the secret
is at least 32 characters of `A-Z a-z 0-9 - _`, in the path, not the query.

### Fitting into applications and frameworks

The SDK is a library, not a framework: it must drop into axum, [Laravel for
Rust](https://laravel.com/rust/docs) (`laravel-rust`, built on axum 0.8, http 1 and
tokio 1, the same stack as ours), actix-web or a plain tokio program without glue code.
Rules that make this so:

- Clients and receivers are `Clone + Send + Sync + 'static`, hold no global state, and
  are built from plain values (`Client::new(token)`), so any configuration system and
  any service container can make them: in Laravel for Rust,
  `app.singleton(async |app| Ok(monobank::acquiring::Client::new(&config.token)))`
  and `Inject<monobank::acquiring::Client>` in a handler.
- Receivers take `(&http::HeaderMap, &[u8])`: what every framework gives (Laravel for
  Rust: the handler's `HeaderMap` and `Bytes` arguments, the body as sent whatever its
  `Content-Type`; Laravel's `Request` parses a JSON body and answers 400 when it is not
  JSON, before the receiver could take a signed body it cannot read, #227). No receiver
  needs a framework type.
- With the `axum` feature, `WebhookError` implements `axum::response::IntoResponse`, and
  with the `actix-web` feature `actix_web::ResponseError`, so a handler of either returns
  it as is; the ready axum `Router` (and actix-web `Resource`) is an extra for plain axum
  apps. Laravel for Rust does not take it: its `IntoResponse` is its own trait
  (`laravel::http::IntoResponse`) over a fixed list of types, so `Result<_,
  WebhookError>` is not a valid handler return type there. A Laravel handler returns
  `laravel::Result<StatusCode>` and maps the error: a 4xx to
  `laravel::abort_with(error.status(), "invalid request")` (Laravel shows a client error's
  message to the sender and does not report it), a 5xx to `laravel::Error::new(error.status(),
  ..)` with the variant's name only (`WebhookError::log_name`), which is reported as a
  failure without its source: Laravel logs the whole cause chain, and the source of a failed
  key fetch or deduper may name a host or a store (#227; `monobank-laravel`'s routes do the
  same, #226). A panic in the handler comes out of `laravel::task::spawn` as a `JoinError`
  carrying the panic's message, so the examples turn it into `WebhookError::handler` and
  map it the same way: the message stays out of the Laravel log, while Rust's panic hook
  still prints it to stderr, as for any panic. The examples are compiled as `monobank-laravel`'s
  `examples/*_by_hand.rs`, and `tests/doc_examples.rs` checks that the API crates' docs show
  the same text.
- Errors implement `std::error::Error + Send + Sync + 'static`, so they pass through
  `anyhow`, `thiserror` wrappers and frameworks' own error types.
- No tokio runtime is started by the SDK and nothing runs in the background, so it
  behaves the same inside any runtime the application owns. The one exception, opted
  into by adding relay targets to the personal receiver, is the relay's delivery
  tasks: spawned on the runtime the receiver is called from, bounded, and stopped by
  `shutdown(timeout)` (see the relay under "Per-API notes"). With the relay's HTTP API,
  a key change and the owner's client-info read also run in a task of their own, so a
  dropped request does not cut them short; each ends with its change or read (without
  a runtime, a key change runs inline).

The tests use the `laravel-rust` version in `Cargo.lock`. Each 0.x
minor may break these notes, so a new minor is a re-check of them and of
`monobank-laravel`'s tests (`tests/manual_pattern.rs` runs the same pattern as the
by-hand handlers of the receivers' docs). Laravel's own rules for a webhook handler, by hand:

- Run the receiver in `laravel::task::spawn`, not `tokio::spawn`: it keeps the app's
  context (`resolve`, `event::dispatch`, logging). Shutdown does not wait for such a task
  by itself, only while the handler is awaiting it.
- Put a body limit on the route (`monobank-laravel` uses 1 MiB,
  `LimitBody::bytes(DEFAULT_MAX_BODY_BYTES)`); the by-hand samples set none.
- Mount the route in a route file without a group (`routing.routes(..)`: no session, no
  CSRF check, none of the app's own `api` middleware), or in `routes/api.rs` (served
  under `/api`, with the `api` middleware). In the `web` group the CSRF check answers
  the bank 403 (`TokenMismatch`, since 0.3.0), unless the route has
  `.without_middleware::<PreventRequestForgery>()`.

The facade's guide shows the rules above with complete examples (#15). `monobank-laravel`
is the ready Laravel for Rust package (`plans/laravel.md`): a `MonobankServiceProvider`
(every API a feature, none on by default: maintainer, 2026-12-17)
that reads a `#[derive(Section)]` config from `MONOBANK_*` variables (one per
credential, no fallback between them; secrets parse into `Secret` through its
infallible `FromStr`), registers each API's client as a singleton only when all its
variables are set, puts the optional `MONOBANK_USER_AGENT` (#383; never taken from
`APP_NAME`) into every client it makes with `user_agent`, maps `monobank::Error` to 502,
and fails the app's boot (no network) on a `MONOBANK_USER_AGENT` the builders would
refuse, a blank credential, half of the installment pair, half of the Open Banking config, an
Open Banking environment that is neither `production` nor `stage`,
`MONOBANK_ACQUIRING_TOKEN` and `MONOBANK_ACQUIRING_TEST_TOKEN` both set, or
`MONOBANK_ACQUIRING_TOKEN` equal to `MONOBANK_PERSONAL_TOKEN` (a test token in the
production slot), naming the variables. It also fails on a `MONOBANK_*` variable of the
process that is not valid UTF-8, which laravel-rust would leave out without a word (#440);
not looked at under `APP_ENV=testing`. When the app's `Env` lacks any of the process's other
variables (`replace_env`, or one overridden with no value) it only logs a warning with the
names, so a test does not depend on the machine and the check never goes off in silence.
`MONOBANK_ACQUIRING_TEST_TOKEN` gives the
acquiring client built with `Mode::Test` (the mode travels with the credential, so no
flag can be left on in production; a test token equal to the personal token is what it
is, and allowed); the app starts, but logs a warning, when it is set while `APP_ENV` is
`production` (maintainer, 2026-12-17). The corporate client (`MONOBANK_CORPORATE_KEY_FILE`,
a PEM path) and the Open Banking client (`MONOBANK_OPENBANKING_CERT_FILE`,
`MONOBANK_OPENBANKING_KEY_FILE`, optional `MONOBANK_OPENBANKING_ENVIRONMENT` and
`MONOBANK_OPENBANKING_ROOT_CERT_FILE`) come from files, read relative to the app's base
path (`app.config().app.base_path`) unless absolute: the boot asks the container for
each one that is set, which reads its files, and a file that is missing, not UTF-8 or
not a usable key or certificate stops the start with the variable and the path in the
message and none of the file. On Unix, a private key file that the group or others can
read (mode `& 0o044`, read from the open file) logs a warning naming the variable and the
mode, and the app still starts (maintainer, 2026-12-23); certificates are public and are
not checked.
The provider's webhook receivers take `CacheDeduper`, a `Deduper` on Laravel's cache
(#89; maintainer, 2026-12-23), when the default store is shared, that is not `memory` or
`discard`. A failover store is resolved to its first store by name, and the deduper takes
that store: the failover repository keeps locks there but lets values fall over to the next
one, so done keys would not be where the claim is. The claim is
a cache lock for the lease whose owner is the token, the done key is read under it and
kept 24 h, key names are SHA-256 hashes, a store failure is 503. A failure also logs a
`warn` of the deduper's (#228): the operation (`claim`, `confirm`, `release`), the store's
name and the error's class (its Rust type and, when an I/O error is anywhere in the chain,
its kind), never its text. For confirm and release it sits beside core's own `warn`, which
says what happens to a redelivery but not which store failed or why. The routes keep the
source out of the Laravel log (#226) and the provider's receivers have no `on_rejected`, so
these lines are what an operator sees. A body the route stops reading (over the limit with
no `Content-Length` to refuse it by, cut off, or slower than `body_timeout`) is refused
through the receiver's `refuse_too_large` or `refuse_incomplete_body` (#334): 413 or 408,
logged, and seen by the `on_rejected` of a receiver the app registers. Laravel refuses a
`Content-Length` over the limit before the handler runs, so that 413 is Laravel's alone. Otherwise they keep their
`MemoryDeduper`. A claim cut off by a deploy or a kill runs out with its lease.
The corp-api route (#91), `business_routes`, is `POST /webhooks/monobank/business` with no
secret segment (each event carries a Bearer token and an HMAC). Its receiver needs the
`signingSecret`, `MONOBANK_BUSINESS_WEBHOOK_SIGNING_SECRET` (and an optional
`..._PREVIOUS_SIGNING_SECRET` while it is replaced, only beside the current one and different
from it), and the tokens of the token
endpoint. The package serves that endpoint too (#248): with
`MONOBANK_BUSINESS_WEBHOOK_LOGIN` and `MONOBANK_BUSINESS_WEBHOOK_TOKEN_SECRET` (and an
optional `..._PREVIOUS_LOGIN`/`..._PREVIOUS_TOKEN_SECRET` pair while the secret is
replaced) the provider registers `monobank::business::webhook::TokenEndpoint`,
`business_token_routes` serves it at `POST /webhooks/monobank/business/token` with a
64 KiB `LimitBody`, and the provider's `BusinessWebhookTokens` is the endpoint's
`active_tokens()` (the tokens are computed, so instances need no shared store). An app
with a token endpoint of its own registers `BusinessWebhookTokens`, a synchronous lookup,
which replaces the provider's; an app's own `TokenEndpoint` replaces the provider's for
both. The default-then-replace of #186: the provider registers defaults, the app's later
registration wins. One previous pair, not a list: two pairs cover a rotation, and an app
that needs more registers its own endpoint (decided by recommendation while the owner was
away, 2026-12-24). The provider builds the receiver (with `CacheDeduper` as the others)
and dispatches `BusinessWebhook`.
`webhooks` turns this route on only in an app that set it up (maintainer, 2026-12-23):
with neither the secret nor the tokens it answers 404 and the provider logs one `info`
line; with one of the two the start fails; an app's own receiver turns it on. A route file
gets only the `Router` in laravel-rust, so the route is in the table either way, with
its own handler, and the provider decides at boot. "No tokens" is the provider's placeholder
`BusinessWebhookTokens` still being there (no token credentials either): the app's
registration comes later and replaces it. `business_routes` asks for both. The token route
follows the same rule under `webhooks`: off (404, one `info` line) when the provider's
`TokenEndpoint` found no credentials, a failure otherwise; `business_token_routes` asks
for them. A token secret shorter than 32 bytes or a half-set pair stops the start, as a
malformed path secret does.
`webhook::personal_routes`, `acquiring_routes` and `installment_routes` (or
`monobank_laravel::webhooks`, every enabled API's) mount the webhook routes outside the
`web` and `api` groups (`web`'s CSRF check would answer the bank 403), with a 1 MiB
`LimitBody` on each route so nothing reads more before the signature check. The personal
and acquiring routes end in a secret segment (`/webhooks/monobank/personal/<secret>`,
`/webhooks/monobank/acquiring/<secret>`, from `MONOBANK_PERSONAL_WEBHOOK_PATH_SECRET` and
`MONOBANK_ACQUIRING_WEBHOOK_PATH_SECRET`, at least 32 characters of `A-Z a-z 0-9 - _`),
so the address is one outsiders cannot guess: mounted as a `{secret}` parameter that a
route middleware compares (time set by the expected length only), answering the same 404
for every wrong segment, so route listings show no value; `personal_path` and
`acquiring_path` return the full path as a `Secret`; laravel-rust still records the
request's path in every log line of the request (5xx error reports included), the
access line and the OTel span; boot fails, naming the variable, when it is missing for a mounted route or not
of that form. A handler the app mounts at its own path has the address the app chose.
Installment's route has no secret segment (the store's secret signs the callback). The
receivers are singletons whenever their feature is on, built from the client in the
container, so an app's own client serves the routes too; the personal receiver's is the
key client, `monobank::personal::PublicClient`, which the provider registers with the
`personal` feature (no token needed). Installment's is
`monobank::installment::webhook::Receiver`, exported by the package as
`InstallmentReceiver`; to share a deduper, register one built with
`Receiver::builder(client).deduper(..)` in `with_services`. An app replaces the
personal key client with its own `PublicClient` in `with_services` or in a provider added
after this one (#186; maintainer, 2026-12-24: a container service rather than a provider
option or a newtype). Handlers can inject it for exchange rates; the key fetch shares its
retries, and goes past its rate limiter.
Each handler gives the raw body to the API's receiver and, for a new
delivery, dispatches `PersonalWebhook`, `AcquiringWebhook` or `InstallmentCallback`
inside `laravel::task::spawn`, so a bank that hangs up does not cut the listeners off. A
listener's error or panic answers 500 and releases the delivery for the redelivery. Boot
fails for a mounted route (at any path, one or more) whose receiver cannot be built or
whose event has no listener (the deliveries would be confirmed and lost). laravel-rust
gives a provider no route table, so "mounted" is read from `url::route`: only its "no
route" error means unmounted. With the `personal` feature the provider also registers
the command `monobank:webhook [url]`, a command struct added with `app.commands().add`
(not found by `app.discover`, which rests on linker sections: a linker may drop the
object file of a command nothing refers to, with no error). It calls `set_webhook` of the
personal client with `url`, or with `APP_URL` plus `personal_path` of the mounted route
(or the path of a handler the app mounted itself); a built URL that is not `https`
(`APP_URL` is `http://localhost` unless set) is refused, naming `APP_URL`, before
anything is sent. It fails with exit status 1, sending nothing, when the client or the
route is missing, and prints only the origin (`url::Url`, so a backslash or user info is
read as the bank's side reads it) of the address: the path holds the secret, and is
removed from the bank's own messages too. The README advises the form without `url`: an
argument lands in shell history and `ps`.

### Undocumented behaviour reports

`monobank_core::report` (#127; the plan is `plans/autoreport.md`, the rules are shared
with go-monobank-sdk's `internal/undoc`, maintainer 2026-12-18) notices when the bank does
something the SDK does not describe. Four kinds: `unknown-value` (a string enum got a value
it does not list: `Unknown(String)`), `unparsed` (a body the model refuses: the call
returns the decode error, a webhook goes on as the receiver says), `unexpected-status` (an
error status the spec does not list for the endpoint, or a listed one whose body is not in
a known error format) and `new-field` (a key the model does not have).

- Detection. The transport decodes as before, inside a thread-local watch that
  `string_enum!` marks when it makes an `Unknown`. Only when the decode failed, or the
  watch saw an unknown value, or (with `autoreport`) on the first success per endpoint and
  model, and again on the first one an hour or more after the last such look, so that a
  service which runs for weeks notices a field added later (lock-free slots per route: `client_info` and `mono_id` share an
  endpoint and are each checked; a body over 256 KiB, or one that cannot be read into the
  tree, takes no look), the body is read again into a tree and the model's own `Deserialize` is
  driven over it by a probe deserializer, which records the field names the model asks
  for, the first mismatch (path of names, expected and found JSON type), unknown enum
  values and keys the model lacks. So the models need no list or derive of their own.
  An answer the call's step turns into another error than `Decode` is not checked: it is
  not the model (an error `send.monobank.ua` sends with a 200, an answer the bank
  documents for another call, `MissingData`). A call may name top-level keys its
  endpoint documents and its model does not read, which are then not new: the other
  answer of `GET /personal/client-info`, what the jar page sends besides `JarPage`.
  `errCode` and `errText` at the top of a body are never new, on any endpoint or webhook;
  deeper they are keys like any other. One answer or delivery reports at most 4 new
  fields, not counting those the process has already reported; the rest at the next look.
  An access end that is not a time (`AccessEnd::Unknown`) and an unreadable
  `GrantInfo::granted_at` are reported as `unknown-value` without the value; `got.type` is
  the JSON type it came as (`integer` for a number), with the class and length of its
  JSON text. So are unknown values of `gender` and `documentType`, without its
  class and length too: these fields describe a person, so nothing about their value is
  sent, and their `got` is `{"type":"string"}` in the payload, the log line, the issue
  link and the signature. The list is `HIDDEN_VALUE_FIELDS` in the crate and
  `edge/report/hidden.json` in the Worker (a test keeps them equal), matched against
  every name of the path, a map's key included: nothing about what is inside a hidden
  field is told; the Worker refuses a class or a length for them. A hidden field
  always shows as a string, whatever JSON type it came as: in `got` of every kind and in
  every shape of a body (responses, requests, webhooks), without keys or elements.
  Before sending, the SDK and the Worker refuse a report whose `got` or body shape shows
  anything else at a hidden field. They know the field by its name: the key in a shape and
  any name of the path. Not covered: a value under `?` (a key the model does not
  name, a map's key, every key of an error body), whose name the report no longer has, and
  in the Worker a path cut at a map, which names the map (the SDK still knows the field of
  an `unparsed` report there).
  The names are compared without letter case. The path ends at a hidden field (with the
  `[]` of its lists); a decode failure inside one is told as the field itself, with its
  type in the model.
  A body that ends in the middle of a JSON value broke off on the way and gives no report.
  A new key whose value is `null` is not counted, as it has no type to tell; in a list it
  counts if any row has a value.
  A report already given is recognised by its signature and shown value before the
  answer's shape and the payload are built. The reason of an `unparsed` report on a hidden
  field says "was a value, which the SDK could not read". After a failed decode for which
  no field can be named, the bodies of that place, action and model are not read for a
  minute (Go's `unplacedEvery`); a failure with a place there waits that minute too, as
  telling them apart takes the reading.
  The statuses are those of the specs; for acquiring, of the ReDoc spec and the docs
  portal's together (`scripts/report-vocab.py`).
  `unexpected-status` leaves out 401, 403, 404 on a path with an id, 429, every 5xx,
  empty and non-JSON bodies, and endpoints with no statuses in the vocabulary (jars:
  `POST /api/handler`, `GET /bank/jar/{longJarId}`). It also leaves out a 400 with a known
  error format on a route whose list has no 4xx at all (the same rule in Go, #457): the
  spec says nothing there about mistakes in a request, and that is the ordinary answer
  to one.
  An empty or blank string (white space only) in an enum field (or in a statement event's
  `type`) is not reported: the bank documents empty fields. In a field the call can't do
  without (an id, a status, a link), a blank one did not come: the warn says it was
  missing, and nothing is sent, as for a field that is not there.
  Acquiring's `ccy` is an integer to a report, whatever form the SDK reads: a code as text
  (`"980"`, `"UAH"`) is read and not reported, anything else that is no code is
  `unparsed` with that expected type and the JSON type that came. A required `ccy` that is
  `null`, blank or 0 did not come.
  An answer to a call with the bank's `errCode` that lacks a field gives the error only,
  no warn: the code says why. One answer or delivery
  reports at most 4 unknown values, not counting those the process has already reported;
  no more than its first 256 are looked at.
  A value that comes in a header (`ASPSP-SCA-Approach`) has no path and is left out, as
  in Go.
  Webhook receivers (statement, acquiring, installment, business) report a signed body
  they cannot read and a value they do not know; the statement receiver also an event of
  an unknown type. A report names the answer the bank got, so the receiver keeps what it
  saw (`report::Sighting`, made after the signature check, never before) and gives it once
  the handler's result is known: 200 or 500; 400 for an installment callback at once.
  A panic in a handler of the ready routes is a 500 like any failure and is reported;
  nothing for a direct `handle` whose future panicked or was dropped. Nothing is reported
  for a stale event, a repeat that ran no handler, or a 503 either.
  An `X-Bank-Event-Type` the business receiver does not know makes no report.
  With `receive` the application answers, so `confirm` reports
  200 and `release` nothing: an unreadable event an application always releases is never
  reported. `installment::Client::receive_callback` returns the state and hears no more of
  it, so it reports only the 400. The report is made on a blocking thread of the runtime;
  the answer does not wait for it.
- The report holds names and JSON types only: where (an endpoint template from the spec,
  or `webhook:statement`, `webhook:acquiring`, `webhook:installment`,
  `webhook:business`), the client crate,
  the names of the options set (from the list shared with Go and the Worker, which refuses
  an unknown one; never a value), query names, header names
  from a short list, the body
  shapes (JSON type names as leaves, a model's keys in its order, any other key `?`),
  expected and got. For `unknown-value` the payload has the value's class and length (but for the fields
  above),
  never the value; the local link shows it only when it is a short plain word. The
  signature is the hex SHA-256 of `v1|kind|where|expected|got|action` with canonical
  JSON, equal to Go's for the same behaviour (`tests/fixtures/reports/` are Go's goldens,
  checked byte for byte).
- Always: one `warn` (target `monobank::report`) per signature per process, with the
  reason and a link that opens the issue form filled in, and a line on what `autoreport`
  does. There is no switch to silence it other than the logger's filter.
- `autoreport` (a feature of monobank-core, forwarded by every API crate and the facade;
  off by default): the feature is the application's consent, and without it the crate has
  no code that sends. With it, a report that passes the vocabulary check (the Worker's
  rules, ported) is posted once per signature, at most 20 an hour, in the background
  (the running tokio runtime, or a thread of its own), with a 5 s timeout, to
  `https://monobank.ishawyha.dev/report/v1`, through the client's proxy; a failure is
  logged at `debug` only. Nothing is sent, and the warn says why, from a version that is
  not a plain release (a pre-release tag, or `0.0.0`, the workspace's version between
  releases), a debug build, a process cargo started (`CARGO` or `CARGO_MANIFEST_DIR`
  set: `cargo test --release`), a client with an overridden base URL (a mock server) or one
  whose HTTP client the app adjusts (its proxy is unseen), nor from business webhooks and
  installment callbacks (their secret comes from the application). Only the final application
  should turn it on: Cargo unifies features across the build.
- Every part comes from a closed vocabulary: `src/report/vocabulary.json` (endpoints with
  their client and documented statuses, and the JSON names) is the crate's copy of
  `edge/report/where.json` and `fields.json`, which the Worker uses; a test keeps them
  equal and another that every endpoint the API crates document is listed. Each API
  crate's `report_names_tests` walks every `Deserialize` model with an explorer
  deserializer and checks each field name it asks for is in `fields.json`, and that
  every top-level model deriving `Deserialize` is walked or left out with a reason (the
  explorer's blind spots are listed in `report/names.rs`; it is behind the internal
  `__report-names` feature that only the API crates' dev-dependencies turn on).
  `scripts/report-vocab.py` rebuilds them from the specs, Go's `json` tags and the crates.
- Limits, written down: integers past 64 bits are read as `number`; a body over 256 KiB
  is reported without its shape; a model with `flatten` or an internally tagged enum shows
  `?` keys where the probe cannot see names; a missing required field has no found type,
  so its report is warned about but not sent.

### Security rules

- Plain `http://` base URLs only for loopback, unless `allow_insecure_base_url(true)`.
  Same for the corporate callback URL (`ensure_secure_url`). Base URLs with a user name,
  password (empty ones too, `https://@host`), port 0, query or fragment are refused.
- A URL the user gives must have `//` and a host right after the scheme in its own text
  (`ensure_explicit_host`, called before parsing): `https:/x`, `https:///x`, `https:x`
  and `https:\x` are `InvalidRequest`, unquoted. The parser would read `x` as the host,
  so the token would go there and errors would name it. Base and proxy URLs, webhook and
  callback URLs, relay targets and Laravel's `monobank:webhook` all go through it.
- A webhook URL of corp-api and of the personal API, a payment's callback URL and
  installment's `result_callback` are sent
  to the bank as written, and a relay's target is stored and compared as written, so they
  must also have nothing the parser would correct or drop
  (`ensure_url_as_written`): no user name or password, fragment, backslash, space, line
  break or other control character, no `%` without two hex digits after it, no short
  or look-alike host and no dot segments. Without `std` there are no Unicode tables: its
  text part (`ensure_url_text_as_written`) runs, and only plain ASCII hosts pass.
- Plain `http` for installment's `result_callback` is refused, except to this machine;
  `allow_insecure_result_callback(true)` on the request (the order's or the QR cart's) allows
  it for development (the maintainer, 2026-12-31). It lifts only that rule, and the error, an
  `InvalidRequest`, does not hold the address: `InsecureUrl` would.
- The SDK's own HTTP client does not follow redirects: a redirect would carry `X-Token`
  and signatures to wherever it points. A 3xx comes back as `ApiError`.
- Signature checks are mandatory in receivers; HMAC compared in constant time; ECDSA
  in the encodings the bank uses: personal webhooks raw `r||s` and DER, acquiring
  webhooks DER only.
- No `unsafe` (`#![forbid(unsafe_code)]` in every crate).
- Logs: no tokens, no bodies, no query strings, no personal data. One span per call,
  `monobank.request`, with the method, the route template (no ids), status, attempt, outcome
  (`ok` or the kind of the error) and `otel.status_code`; a new attempt sets the status to 0,
  as `tracing` cannot empty a field. A `debug` event per retry. The HTTP library's error inside `TransportError` has its
  URL removed, and is replaced by its text, cut, when that is past 1 KiB, or by a fixed text
  when it quotes a `Location`; `Display` and `Debug` of `TransportError` never show a URL.

### Money and time

- `Money { minor: i64, currency: Currency }`: checked `add`/`sub`/`mul` (overflow and
  currency mismatch are errors), `Display` uses the currency's decimals (UAH 2, JPY 0,
  BHD 3), `parse_major("0.10", UAH)` in integer maths.
- `parse_major` takes extra decimal digits only when they are zeros (`"1.500"` UAH is
  1.50); `"1.505"` is an error, because it would lose a value.
- A `Currency` is a number from 1 to 999, as ISO 4217's three digits allow (maintainer,
  2026-12-31; the same in go-monobank-sdk). One rule for `Currency::new` (an `Option`, still
  `const`), `TryFrom<u16>`, text and JSON, so no other number can be read or sent; a code in
  the range that the table does not know is read and kept. What needs its currency (a row of
  money, a rate, an amount of acquiring, a webhook's payment) is refused with any other
  number, as with none. Elsewhere it is an `Option`: `None` for a number that is no code, 0
  among them, and reported as an `unknown-value` with the field's name and JSON type
  (`serde_helpers::readable_or_noted`). No spec or fixture has 0 or a number above 999.
- `Currency` constants never disappear in a minor release. A code ISO withdraws keeps its
  row and constant, marked `#[deprecated]` ("withdrawn from ISO 4217 on <date>; kept so
  old statements still decode; may be removed in a major release"), so `alpha3` and
  `decimals` keep working on old data. The table has the codes withdrawn since 2017-01
  (monobank's first year). A change of a currency's minor units is a CHANGELOG entry.
- Wire structs keep the bank's fields (`amount: i64`, `currency_code: Currency`) and have
  `fn amount(&self) -> Money` accessors.
- Installment sends money as JSON decimals (`2499.99`): its fields are `Money` with a
  serde adapter that reads the number's digits (`serde_json::value::RawValue`), never
  through `f64`, and writes exactly two decimals. A non-zero digit past the kopecks is a
  decode error, not rounded. The adapter works only when `serde_json` reads or writes
  JSON text (what the SDK does), not through `serde_json::Value`. Guarantee-letter
  amounts keep the text as received too (`LetterAmount`), because the bank's signature
  covers it.
- Unix seconds → `jiff::Timestamp`; dates → `jiff::civil::Date`.

## Developer chat observations

Reports from monobank's developer chat (#71), separate from the API contracts:

- Personal tokens are for the owner's accounts only. Bank staff warned around
  2026-07-25 and on 2026-10-21 of sanctions against services using other people's
  tokens. Services should use the providers API with consent.
- Personal webhook registration (2026-08-01 and 2026-09-29/30): developers saw
  HTTP 200 without the documented validation GET or a saved URL. Check
  `client_info().web_hook_url` afterwards. monobank's support said on 2026-12-23 that a
  200 means the address is accepted and saved, and that the bank sends no validation
  GET; the docs give both, and keep the advice to check.
- Personal `client_info` (2026-10-22 to 2026-10-26): staff acknowledged a bank bug
  affecting one client (`ibus.DealsDepo 500`).
- Shared cards (2026-11-11 to 2026-12-16): staff confirmed events for accounts
  missing from client info. Handler and relay allowlists may need explicit ids.
  Developers reported no new events for later edits or hold settlement (2026-08-14
  to 2026-11-06), and auxiliary jar events despite empty `sendId` and statement
  errors (`400 invalid 'account'`, 2026-08-09 to 2026-10-24).
- Personal client info, statements and acquiring (2026-11-27 to 2026-12-11):
  developers reported HTTP 400 `VPN_BLOCKED` for proxy or hosting IPs. Switch
  networks. For corp-api one developer linked a 403 HTML page to a missing
  `User-Agent` (2026-09-18). An HTML 403 alone cannot establish the cause.
- Unofficial reports reviewed 2026-12-17: the provider agreement required a
  Ukrainian sole proprietor or legal entity and had no connection, monthly or
  per-call fee. Its form refers to the Corporate API. Acquiring excludes the
  physical POS terminal protocol.

## Per-API notes (details belong to each crate's issue)

- **personal**: `/bank/currency` + `Rates::convert` (direct pair or cross through UAH,
  buy/sell side by direction, rounded once; a rate below zero is
  `ConvertError::NegativeRate`, not a reason to take the cross rate; a row without a readable
  `date` has `None`, so it does not fail the table (#450); rates are per major unit, so the decimals
  of both currencies count: JPY has none); `/bank/sync` server key (secp256k1,
  uncompressed point). Public jars in their own module `monobank_personal::jar` with
  their own `JarClient` that needs no token: by long id (`/bank/jar/{id}`) and by short
  share link (`send.monobank.ua`, tighter limits: cache the long id). Rates and the bank
  key need no token either (`PublicClient`). Observed on 2026-12-16: an unknown long id
  answers 400 `{"errCode":"DEFAULT_ERROR","errText":"invalid alias"}` (not 404);
  `/bank/jar`'s `jarId` is the short id of the share link; `send.monobank.ua` sends the
  long id as `extJarId` and the currency as text (`"980"`), and some errors with
  HTTP 200 (read as `ApiError` with status 200, for either id: an answer with a non-empty
  `errCode` is an error whatever else it has). A page without a field only a jar has
  (`jarAmount`, `jarGoal`, `jarStatus`, a long id) is `Error::MissingData`: `{}`, or the
  page of a person, whose link looks the same (#450). `JarClient` holds two transports
  made from one `TransportBuilder`: the clone shares the rate limiter; each transport
  builds its own HTTP client (two hosts, two pools).
  Jar calls give the jar's id as the limiter key. `/bank/jar` answered 429 `TMR` once
  on 2026-12-16, after two other `/bank/jar` calls about 12 minutes earlier (one for
  another id); its real limit is not measured yet.
  Jar pay link (`jar::JarPayLink`, made by `ShortJarId::pay_link()`; no call to the
  bank): `https://send.monobank.ua/jar/<id>?a=<amount>&t=<comment>`, the amount in
  hryvnias as `250` or `250.50` (from kopiyky, no float). `a` and `t` are not in any
  bank document: they are known from a production service that puts an order code in
  the comment, and from the page (observed 2026-12-17, its script and a headless
  browser): it lowercases the whole address (`window.location.href.toLowerCase()`)
  before it reads a parameter by name, turns `+` into a space and calls
  `decodeURIComponent`. So a capital written bare in the comment would reach the
  payer's form lowercase (`K7QF3M9T` becomes `k7qf3m9t`), while a letter written as
  `%4B` keeps its case through the lowercasing (`%4b` decodes to `K`; checked in a
  headless browser). Hence **every byte of the comment's UTF-8 is written as `%XX`**,
  letters and digits too (a space is `%20`, not `+`), by hand, no dependency, and
  capitals survive. The docs and the example still use lowercase codes from an
  alphabet without lookalikes (`abcdefghijkmnpqrstuvwxyz23456789`, easy to retype) and
  match without regard to case, because the payer may retype the code. The page ignores an amount outside 10 to 29 999 UAH (the field stays
  empty; the page data names it `config.minAmount`/`config.maxAmount`, 1000 and
  2999900 kopiyky); the link does not check that. The comment field has
  `maxlength="160"` (its HTML, 2026-12-17) and a longer value may be cut silently, so
  `to_url()` refuses more than 160 UTF-16 units (`str::encode_utf16().count()`, counted
  before encoding; relaxing it later breaks no caller). `to_url()` returns
  `InvalidRequest` (never a link with the bad part left out) for an amount that is not
  UAH or not above zero, a comment that is blank (whitespace, or only zero-width
  characters: the order code that went missing), has a control character (a text field
  drops line breaks) or is too long, and an id that is not letters and digits (the rule
  of `from_link`, so a link leads back to its id). `Debug` hides the comment. The docs
  tell the reader what a server must check for each transaction: that the event is
  signed (taken from the `Receiver`, never from a body only parsed), the jar, money in,
  the amount, the code, that the order is still open; late, partial or
  changed-price payments go to a person; the confirmation is one atomic step of the
  store, deduplicated by `statementItem.id`. Jars are for fundraising: goods and
  services go through acquiring.
  The `calls` layer (#164, step 3 of `plans/embedded-and-blocking.md`): every endpoint
  of `Client`, `PublicClient` and `JarClient` is written once in an `endpoints!` list
  next to its client, which makes the async method and a pure `calls::x` returning a
  `Call`; the three lists are gathered into one public `calls` module. Each client runs
  calls through its own `send` (`JarClient` picks the host by the call's route).
  `calls::statement` is written by hand, since it takes the clock as `now` (the async
  method passes `Timestamp::now()`). `by_short_id` reads its answer with its own step,
  as send.monobank.ua answers some errors with 200. The statement walk is a pure
  machine, `calls::StatementPager` (`next_call`, then `take` for a whole answer or
  `row` and `end_answer` for one row at a time, so a device never holds an answer);
  `statement_stream` and corporate's are a small async loop around it that paces and
  fetches, and the property test checks that the machine, fed either way, gives the
  stream's rows and calls. Features (#164): `std`
  (default), `tokio` (default: the async clients, `statement_stream`, the webhook
  receiver and the relay), `blocking` (`blocking::{Client, PublicClient, JarClient}` on
  core's ureq transport, each endpoint's blocking form written by `endpoints!`, and
  `statement`/`statement_iter` by hand). Without `std` the crate builds `no_std` +
  `alloc` (checked on `riscv32imc-unknown-none-elf`, Rust 1.89): the models, the calls
  with `StatementPager`, `webhook::verify`, `webhook::parse` and `UnparsedEvent` (its
  `reason`; `report()` and the "seen" flag need the receiver, so `tokio`). The async
  stream and the blocking `statement_iter` share one step machine around the walk
  (`RowLoop` in `pages.rs`: "give this row", "send this call", "stop"), so they differ
  only in how they wait and fetch; the property test runs both and compares rows and
  calls. Without `std` three things change. `set_webhook` and a payment's
  `callbackUrl` are checked as text, not by the `url` crate, which needs atomic
  read-modify-write that riscv32imc lacks: the text check accepts only what the parsed
  check accepts (a property test against the parser) and refuses more (an upper-case or
  non-ASCII host, `http://127.1`, a backslash); with `std` the check is the parser's, as
  before. `Debug` of a webhook URL is `***` instead of its origin. The field names
  `UnparsedEvent::reason` keeps are probed again for each key instead of once
  (`OnceLock` needs `std`). `f64::round` (rates) is written out for `core`, tested
  against `f64::round` on every float. `monobank_personal::__private` keeps
  `check_window` and, with `tokio`, `statement_rows` for corporate; with `blocking` it
  adds `statement_rows_blocking` for corporate's blocking client. `tests/blocking.rs`
  runs every method through both kinds of client against one mock and compares the
  requests and the results.
  Personal API (`Client`, X-Token): every statement call has one limiter key,
  its route without parameters (`/personal/statement`), whatever the account. The
  spec allows one statement call per 60 s; monobank's support said on 2026-12-23 that
  it counts per token. A live check on 2026-12-24 (a token with 4
  accounts: three accounts 5 s apart, the same account again after 20 s, eight
  31-day calls for one account within 1.1 s, then the other accounts) got 200 every
  time, no 429 and no rate-limit or `Retry-After` header: the limit was not enforced
  then, neither per token nor per account. The key follows the bank's answer
  (maintainer, 2026-12-24; #384; until then it was the account id): with the suggested
  `IntervalLimiter::per_key` of 60 s a token's statements are 60 s apart, and
  `client-info` does not wait for them. The key does not name the token, so clients of
  different tokens must not share a `per_key` limiter: their statements would wait for
  each other.
  `client-info` and the webhook have no key. Each payment call's key is its route
  (`/personal/payment/create`, `/status`, `/cancel`; #261), so with `per_key` a status
  poll in the 3-minute confirmation window waits neither behind `client-info` nor
  behind the create; a route has slashes, which no jar id (the key of the jar calls) has.
  `statement_stream` paces its own calls
  (`statement_pacing`, measured from the end of the previous call) and also goes
  through the limiter. Statement money: `currencyCode` is the operation's currency
  (checked live 2026-12-16; the spec says account currency): on the one row of 82
  whose `currencyCode` differed from the account's, `amount != operationAmount`. So
  only `operationAmount` gets it (`operation_amount()`); `amount` and `balance` take
  the account's currency from the caller (`amount_in`), and cashback has no currency
  attached. `managedClients[].tin` is read as
  a string or a number (the spec's example is a number), and so is a row's `counterEdrpou`.
  Which fields an answer must have (maintainer, 2026-12-30, for all APIs; #450): an answer to
  a write its id and status, a statement row its `id`, `time`, `amount` and `currencyCode`,
  and in the other models the id (a rate's two currencies, the bank key's id and key). Any
  other field may be absent, `null` or of another form, and is then `None` (a text or a list of
  cards empty): `crate::wire::readable`. What cannot be read must not look like real data:
  `closed` of a public jar is `None`, not `false`; a payment's `legs` are `None` when one
  debit cannot be read, not a shorter list; a card mask that cannot be read is left out,
  since the others are still right. The lists of accounts,
  jars and managed clients read `null` as empty, but fail on another form, which would hide
  accounts. `create_payment` goes further: a missing `status` does not lose the id. An
  unreadable field, except a currency ("Money and time"), is not reported as undocumented
  behaviour: a report of kind `unparsed` says that the answer failed, and the format has no action for one that did not. An unknown
  value or a new field inside such a field (`payer`, `receiver`, `legs`) is reported with
  its place: under the probe `readable` reads the value itself, not a copy
  (`__private::leniently`). `Debug` masks client,
  account, jar and send ids, IBANs (country + last 4), card masks (last 4), names
  (first letter), the webhook URL's path, the TIN, a statement row's description,
  comment, receipt number, invoice id, balance and counterparty, and a jar's title
  and description. `ClientInfo` hides permissions and shows only counts of accounts,
  jars and managed clients. `Account` hides credit limit and cashback type (#265,
  #388). `ManagedClient` shows how many accounts it has. Corporate's types of the same names
  have the same masks and reuse this `Jar`. The public
  jar reads (`jar::Jar`, `JarPage`) hide the title, the description (only whether there
  is one), the owner's name and the pictures (`ownerIcon`, `avatar`) (#323). `set_webhook` requires an `https` URL
  (the base-URL rule with a query allowed: absolute, a host, no user info or fragment,
  plain `http` only to loopback), because every transaction travels to it, so it
  refuses an empty URL; `delete_webhook` sends the empty `webHookUrl` the spec
  documents for turning the webhook off (#158; the same name as corporate's). A
  token has one webhook, so that turns delivery off for every program on the token,
  a relay included. `ClientInfo::is_adult` is present with grant `A` and redacted in
  `Debug`.
  Client payments require separate activation for the token. `create_payment` never loses the
  `paymentId` of a payment that was made (#450): it is the only field of the answer that must
  be readable, the others are `None` when missing or odd (`status` too), and an answer
  without a usable id is `Error::Decode` whose text says that the action may have been done.
  `Debug` of payments hides card masks and the amounts of `legs`. Creation, status
  and cancellation are POSTs; creation and cancellation are not replayed once sent,
  status is retried as a read (#262). An empty `PaymentId` is refused before
  sending, as go-monobank-sdk's `ErrEmptyID`, and an answer about another payment is
  `Error::Decode`. `Payee` and its variants are `#[non_exhaustive]`, made with
  `Payee::iban`, `card` and `phone`, so a new kind of receiver breaks nobody. The callback
  URL follows webhook URL rules. Its payload is a payment status, distinct from
  statement events. Confirm it with `payment_status` before acting.
  `create_payment` checks the receiver formats of `ClientPaymentReceiver` before
  sending (#263; `payee_check.rs`, pure): iban `UA` + 27 digits, code 1 to 20 digits,
  card 13 to 19 digits with Luhn, phone `0XXXXXXXXX` or `380XXXXXXXXX`, ASCII digits
  only, the value as given. The spec's own example card (`4441111111111111`) fails
  its Luhn rule.
  Webhook signatures: the personal spec (`v261218`) documents no signature on webhook
  events, but a live check (2026-12-16, issue #7) showed every event signed: `X-Key-Id`
  equals `/bank/sync`'s `serverKeyId`, and `X-Sign` is base64 of a raw 64-byte `r||s`
  ECDSA signature (secp256k1, SHA-256 of the exact body). The receiver does not check a
  GET (the spec's validation GET, which monobank's support said on 2026-12-23 is not sent).
  So the receiver requires the signature; its docs say this comes from observation.
  Receiver (`monobank_personal::webhook`): `verify` takes raw `r||s` and DER and either
  `s` (k256 alone accepts only the low one, a generic signer gives the high one half the
  time); `parse` keeps an unknown `type` as `WebhookEvent::Unknown`; the dedup key is
  `account|id` after the API's name (see "Webhooks"; one transfer between own accounts gives two events, and nothing then
  said their ids differ; monobank's support said on 2026-12-23 that transaction ids are
  unique, also across a client's accounts, and the account stays in the key so that the
  keys a persistent deduper recorded still match), and for an unknown type `unknown|<type>|<hex SHA-256 of the raw
  data>`, so replays of future types are not processed again (none without data or
  with an empty part). Order: body limit (413), `X-Sign` present and well-formed
  (401, before any key fetch), the key named by `X-Key-Id` through `KeyCache` (waited
  for at most 3 s, `key_timeout`; then 503), the signature (401), the body, the age
  check, `accounts`, the deduper. A signed body the typed parse refuses is not 400
  (the bank would bring it back twice and then switch the webhook off, maintainer
  2026-12-17, #109): it goes on as `WebhookEvent::Unparsed` (`webhook/unparsed.rs`)
  with the raw bytes and a reason, its time and account read from the body as the
  relay reads them, its dedup key `body|<hex SHA-256 of the body>`; the handler's
  error is 500, as for any event. The final state of a payment made without
  `callbackUrl` (`v261218`) comes to the same URL with the body of
  `/personal/payment/status` and no envelope: an object with a `paymentId` and no `type`
  is `WebhookEvent::Payment(PaymentEvent)` (#456), whose `amount()` is there although every
  field of `PaymentStatus` but the id may be missing. It keeps the body as sent, for
  `Serialize` and for its key `payment|<hex SHA-256 of the body>`; without its id, status,
  amount or currency it is `Unparsed`. It names no account, so `accounts` does not leave it
  out and the relay passes it on only under `relay_any_account`; it has no time to check
  the age by. With `accounts`, an unparsed body whose
  `data.account` the relay's reader reads and that is not in the list is
  `OtherAccount`; one whose account cannot be read reaches the handler (maintainer,
  2026-12-18, as in go-monobank-sdk: nothing tells whose it is, and leaving it out
  would lose it). `UnparsedEvent::from_body` builds one for an app's tests.
  `WebhookEvent` has `Serialize`/`Deserialize` (#102, maintainer 2026-12-24), so an
  event can go through a queue (monobank-laravel's `PersonalWebhook` is `Queueable`):
  the bank's envelope for `StatementItem` and an unknown type (its `data` written as
  sent, kept as raw JSON next to the parsed value), read back as `parse` reads it; an
  unparsed event as the SDK's own `{"unparsed": "<base64 of the body>"}`, rebuilt by
  `from_body` (the body may not be JSON at all); serializing it marks it as seen, as
  `body()` does, since the body goes to whoever stores the form (decided while the
  maintainer was away, 2026-12-24). The form is JSON, for `serde_json`.
  `UnknownEvent` compares type and data, not its dedup key: the key is the
  delivery's, made before the event is handed on, and a trip through
  `serde_json::Value` loses the spacing of `data` it is the hash of. The
  reason and `UnparsedEvent::report()` (a message and a link to the issue form
  `.github/ISSUE_TEMPLATE/undocumented.yml`, "Undocumented API behaviour", built by
  `monobank_core::report` for every kind of undocumented behaviour (#127), with the
  report rules shared with Go (maintainer, 2026-12-18): fields `sdk`
  (`monobank-rs <version>`), `platform`, `kind` (`unparsed`), `where`
  (`webhook:statement`, personal and corporate alike, as the receiver cannot tell
  them apart), `reason`, `shape`, the same ids as in Go; the link at most 6144
  bytes, the shape cut first, then other text, the reason last) hold no value from
  the body: the body is read again into a tree of its own and decoded from it with a
  deserializer whose error keeps only the kind, the path of known field names (it
  stops before an unknown key) and the JSON types expected and found, never
  `serde_json`'s message, a custom error's text or a model's type name. The shape is
  JSON with JSON type names as leaves (`{"amount":"number"}`), keys only when they
  are field names the models' derived `Deserialize` asks for (read once by a probe
  deserializer, so no list to keep up; any other key is `"?"`, as a key can be an
  account id) and the top-level `type` only when it is a type the SDK knows
  (`StatementItem`), as in Go. The title names the path only when it is known names
  joined by `.` (no positions). `handle` logs the report at `warn` when the handler
  returned `Ok` without looking at the event, once per body in the process (a short
  line after that). Only the bank's current key is accepted, with no grace period for a retired
  one (maintainer, 2026-12-16). A signature that fails while `X-Key-Id` names a key
  other than the one held is 401 if the key came from a fetch that started after the
  delivery arrived (each key is stamped with its fetch's start, as in acquiring), and
  503 otherwise (throttled, failed, timed out, or a fetch that started before the
  delivery arrived, which may predate a change of key), so the bank's redelivery a minute later is
  verified with the new key (go-monobank-sdk answers 401 in both cases). monobank's
  support said on 2026-12-23 that the key has changed once so far, recently, and
  advised planning for it (the answer did not name the API), which the fetch again is for. The key
  client is the receiver's own `PublicClient` (default `https://api.monobank.ua`,
  replaceable only explicitly with `key_client`), never derived from the client the
  webhook is set with, so a relay (plans/webhook-relay.md) cannot supply the key. The
  receiver only borrows the headers and body, so after verification they are still the
  bank's exact bytes, `X-Sign` and `X-Key-Id`, for a relay to forward. The
  `axum` feature adds `into_router(handler)`: GET 200, POST `handle`, body limit set on
  the router. Every POST it answers with an error (axum's 413 for a body over the limit,
  the 408 for one that breaks off (#334) and a panic outside the handler included, as in
  acquiring; #156) is logged with its
  kind only, at `WebhookError::log_level` (`debug` for a bad signature, a body over the
  limit, no key, in progress and shutting down; `warn` for a signed body it cannot read,
  the deduper and the handler), and passed once to the optional
  `ReceiverBuilder::on_rejected` hook (a panic in it is caught with `catch_unwind` and
  logged; the answer stays as it was). The `actix-web` resource does the same. Each POST
  runs `handle` in `tokio::spawn`: when the bank hangs up after
  5 s, axum drops the request future, and a handler dropped after the claim would
  leave its claim until the lease runs out. A panicking handler answers 500 and the
  claim is released by its token. The docs tell users of `handle` and `receive` in
  their own handlers to spawn too.
  Relay (`monobank_personal::webhook::relay`, protocol `relay/1` of
  plans/webhook-relay.md, #55; the HTTP API's credentials and keys, #56, are below;
  targets over HTTP, the bank-compatible endpoints and `adopt_existing`, #180, are not built
  yet). Options on the same
  receiver builder: `relay_to(url, Filter)` and `relay_to_with(url, predicate)` for
  static targets, `allow_insecure_relay_targets`, `relay_record(deduper)`,
  `max_event_age`, `source(Source::Bank(client) | Source::Relay { api_url, key })`;
  `Receiver::register(url)` and `register_filtered(url, &filter)` post
  `/personal/webhook` to the source (the relay's filter in the protocol's `"filter"`
  field). For each new verified event, after the receiver's claim and before the
  user's handler, the relay queues a delivery for every target whose filter matches;
  a failure there releases the claim. Filters read the bank's body (`relay/raw.rs`:
  only the keys of relay/1, a key missing, mistyped or repeated fails only the filters
  that test it), not the typed event, so a signed body the typed parse refuses
  (`Unparsed`) is relayed by its body, with the record key `relay-body|<SHA-256>`.
  Forwarding is byte-exact: the bank's body,
  `X-Sign` and `X-Key-Id`, plus `X-Mono-Relay-Hops` (incoming + 1; malformed or 4 and
  up: processed, not relayed; at most nine digits), `Content-Type: application/json` and `User-Agent:
  monobank-relay/<version>`; reqwest adds `Accept: */*`. Its own reqwest client: no
  redirects, `no_proxy()`, 5 s for connect, TLS and the status line, then up to 4 KiB
  of the answer read in what is left of the 5 s. `2xx` delivered; network error,
  timeout, 408, 429, 5xx retried at +60 s and +600 s after the previous attempt ended
  (per event); other answers and the third failure drop the event for that target
  (`warn` with the host only). Per target: one tokio task, at most 4 attempts in
  flight (a `FuturesUnordered` inside the task, so a dead runtime takes them with it),
  at most 1024 waiting (oldest dropped). The task is spawned with
  `Handle::try_current()` by the first event for the target, and again when its
  `JoinHandle` is finished (its runtime went away); without a runtime the receiver
  returns `WebhookError::Handler` (500), never panics. `Relay::shutdown(timeout)` (one
  at a time, behind a `tokio::sync::Mutex`) sets the deadline and a flag (the receiver
  then answers `ShuttingDown`, 503), takes the write side of a `tokio::sync::RwLock`
  whose read side each delivery holds from its stop check to its last enqueue, after
  the record's claim and with no await inside (so no event lands in a queue nobody
  drains, and a hung record store cannot hold `shutdown` past its timeout; a delivery
  that finds the flag set there releases its record claim and answers 503), wakes the tasks, waits for them until the
  deadline (a task ends only once `shutdown` holds the gate, so nothing more can be queued to it, and early when what is left is due after the deadline; a multi-threaded stress test races deliveries against `shutdown`), aborts the rest (and
  awaits the abort) and counts what was left as dropped. The record is replay protection, not
  at-least-once delivery: an event is recorded once queued and the queue is in
  memory, so a crash before the targets got it loses it for them (a persistent record
  keeps the redelivery from being relayed).
  `Relay::targets()` reports host, queued, in flight, delivered, dropped. The record
  of relayed events is a core `Deduper` (default a `MemoryDeduper`; may share the
  receiver's store) claimed with the event's dedup key prefixed `relay|` and confirmed
  once queued, so a redelivery after a failed handler (`handle`, or `receive` +
  `release`) is processed but not relayed again. While the record is claimed and not
  confirmed, the delivery is 503: the one that claimed it may have been cut off before it
  queued anything (the store set the key, and answered past its 2 s). An event that is not
  passed on because of its hop count (`X-Mono-Relay-Hops`) is kept in
  the same record under `relay-hops|` and the receiver's dedup key (a prefix nothing else
  reads, so the entry never stands for an event passed on or handled), before the receiver
  confirms it, and logged at `warn` once. A duplicate of it with fewer hops than the limit
  runs the relay step alone, not the handler; the `relay|` key then keeps it from a second
  time, so a real loop still ends. The process also remembers what became of each event (the
  last 10 000, 24 h: queued or found recorded, or waiting for fewer hops), whatever its
  handler said, so a repeat of one that is done is 200 while the record's
  store cannot be reached. Only an event known to wait is 503 then; one this process knows
  nothing of is taken as done, with a `warn`, so one held back by another instance is not
  passed on when a shared record cannot be reached at that moment. After a restart this needs
  both the deduper and the record persistent; with both in memory the event is new again.
  With targets or a relay source, an
  event whose `statementItem.time` is older than `max_event_age` (24 h) is answered
  200 and neither processed nor relayed (`receive` gives `Delivery::Stale` with the
  event; a type the SDK does not know yet is checked by `data.statementItem.time` or
  `data.time` if it has one). Static targets
  are trusted: `https`, `http` to loopback, or any `http` with
  `allow_insecure_relay_targets`; written as the parser reads them
  (`ensure_url_as_written`); `Debug` shows only the
  origin. `Filter` follows the note's table and rules
  (unknown field, `null`, wrong type, out of range, an amount above `i64::MAX`,
  unknown category, a list with no values, `mcc` range with `from > to`, `minAmount >
  maxAmount`, a key repeated in any object: `FilterError`, `BAD_FILTER`, whose message
  names the field and never a value; an unknown name is quoted as a JSON string, cut to 64
  characters, with the bank-error text's hidden set (`is_hidden_char` in core) written as
  `\uXXXX`, #368). Text is read through a `Deserialize` that
  builds the `serde_json::Value` and refuses a repeated key (serde_json keeps the
  last); there is no public way in from a `serde_json::Value`, which has already lost
  them (#56's HTTP API deserializes `Filter` directly). Filters built in code are
  checked by the same `check` when the receiver is built; `is_disjoint` for the scope check of
  #56. Only the owner's accounts are relayed (maintainer, 2026-12-17): the account
  and jar ids of client-info, read with the `Source::Bank` client when an event names an
  unknown account and the 60 s limit allows. What is known sits behind a lock of its own
  and is asked first, with no time limit, so a known account's event waits for no read. An
  unknown one waits until 3 s after the delivery arrived (one read at a time, none started
  with under 100 ms left). The read runs in a task of its own for at most 5 s, so it fills
  the list even when its event gave up; `shutdown` does not wait for it. An event whose
  account could not be told (time over, the read failed, the last one under a minute ago)
  is not relayed, still 200, with one `warn` for each event (`Notice::Untold`: the reason,
  no id); when the relay is stopping by then, it is 503 (`ShuttingDown`) and no `warn`.
  A read is one request (no retries). An answer without a single account counts as a failed
  read for this rule; the ids of jars and the `clientId` in it are kept. Reads only add
  ids: an account that a later answer leaves out stays known. The reads share the token's
  client-info limit with the app; ids a read that
  started after their event did not list are remembered as not the owner's (at most 1024)
  and give no `warn`. Relayed too:
  `relay_accounts`; `relay_any_account` turns
  it off. Other accounts' events, and event types without an account, are processed and
  answered 200 but not relayed (`debug`, no ids); targets with neither a bank source, a
  list nor the opt-out do not build. `Source`'s `Debug` shows only the origin of a
  relay's `api_url`. The bank's key always comes from the receiver's `key_client`, whatever the
  source; a test checks the relay API is never asked for `/bank/sync`.
  The relay's HTTP API (#56, `relay/api/`), its wire behaviour matched with
  go-monobank-sdk #231: `relay_api(RelayApi)` on the builder (the ingress URL, its host and port in the
  form of a target added over HTTP (`check_ingress_url`), an
  optional admin secret of at least 32 characters not in the key form, of what `TokenAuth`
  sends, kept only as its SHA-256; `account_token_check(client)` with `account_client_id` or a bank source,
  where a value that cannot be a monobank token (over 128 bytes, or a byte outside
  `A-Z a-z 0-9 - _ . ~ + / =`) is refused without asking the bank, a rule shared with
  go-monobank-sdk (2026-12-23);
  `state_file`, `trusted_proxies` as IPs or CIDR text, `max_keys`, 256 by default);
  `Relay::serve(method, path_and_query, &headers, &body, client_addr) ->
  http::Response<Bytes>`, framework-free, and with `axum` `Receiver::relay_api_router`
  (the peer from `ConnectInfo`; the credential and the route are checked first, then
  64 KiB + 1 of the body is read, through the crate's `Relay::serve_reading`), with `actix-web`
  `Receiver::relay_api_actix_service`, a `Route` for `App::default_service` (the same
  read; the peer from the connection, which actix-web always has); in code
  `Relay::issue_key`, `keys`, `update_key`, `revoke_key`, with their own `KeyError`
  (like `FilterError`, a value the caller acts on: `code()` is the protocol's
  `errCode`; kept apart from core's `Error` by the maintainer, 2026-12-23). Routes `/relay/v1/info`, `whoami`, `keys`, `keys/<id>`, in the order of
  plans/webhook-relay.md ("Serving"); every answer `X-Mono-Relay: 1`, `Cache-Control:
  no-store`. Credentials (`credentials.rs`): a key by position (`mrk_` + 10 of
  `[a-z2-7]` + `_` + 43 of base64url), looked up by id and compared by SHA-256 in
  constant time; then the admin secret's digest; then the account check. Failed
  credentials (only `403 FORBIDDEN` counts) are limited per address, 10 a minute, at
  most 10,000 addresses (the oldest last failure forgotten, scanning at most 16), IPv6
  by /64, `X-Forwarded-For` only from a trusted peer and then its right-most untrusted
  hop (one it cannot read counts as `unknown@<proxy>`); an attempt is a guard that
  counts as not failed when dropped, so a request cancelled before the bank is asked
  holds no place. The account check's bank call runs on a spawned task that holds the
  token's turn and the attempt: a server drops the request's future when its client
  goes away, and the answer (kept, the token's wait, the pause, a refusal counted as a
  failed credential) must count as if the client had stayed (#223, as go-monobank-sdk
  #365); a request gone before the call starts none and takes no turn. The account
  check calls `GET /personal/client-info` through the check client's transport without
  its rate limiter (core's `Transport::without_rate_limiter`: the relay's own limit is
  enough, and the app's budget and queue are not touched; maintainer, 2026-12-23) with
  the value as a raw `X-Token`, no retries, 5 s; only 401 and the bank's JSON or blank
  403 refuse, its page 403 (an edge block, `ApiError::is_edge_block`: `text/html`, or a
  body neither blank nor JSON) is an outage like a
  5xx and also pauses every bank check of the relay for its wait (overlapping blocks:
  the later end wins), every account check that would call the bank answering 503
  meanwhile with the longer of the token's own hold and the pause's time left, while
  kept answers still hold (maintainer, 2026-12-23, agreed with Go);
  answers cached by
  digest (accepted 10 min, refused 1 min, a bank failure for its wait of max(`Retry-After`,
  5 s), at most 5 min: `503 BANK_UNAVAILABLE`); one check per token at a time, one bank
  call per 5 s for the relay except for tokens accepted within 24 h (at most 1024, in
  memory); by design a few addresses under the failure limit can keep that slot, so new
  tokens get 503 while known ones, the admin and keys work. A missing client address
  (`serve(.., None)`, a router without `ConnectInfo`) is reported once at `warn`. Trusted
  proxies are IPs or CIDRs; an IPv4-mapped one is its IPv4 network (`/96 + n` is `/n`,
  under `/96` refused). The owner's `clientId` is read on a spawned task holding the owner's lock,
  with a 5 s timeout, so a dropped request does not cancel it. The body is read after
  the credential and the right to manage keys: one JSON object, no repeated key, no
  unknown field (`unknown field "<name>"`, cut to 64 characters, then escaped as a JSON
  string, as filter errors and go-monobank-sdk name it), `scope` by the strict
  `Filter` reader on its own bytes, `maxTargets` 1..=2^31−1 as digits, `expiresAt`
  digits up to 253402207200 (`jiff::Timestamp::MAX`) or `null`, `name` up to 256 bytes. Keys (`keys.rs`): only
  their SHA-256 is kept, in memory or in the state file (`state_file(path)` as in Go, no
  store trait: maintainer, 2026-12-23; `state.rs`, `0600`, temp file,
  fsync, rename, fsync of the directory; loading tidies temps, refuses unknown fields
  and drops expired keys; a stored target whose URL the relay cannot use, or that the
  options no longer allow, is held back with a `warn` and stays in the file, #450).
  One relay per state file (`lock.rs`; maintainer, 2026-12-31, the same in go-monobank-sdk):
  each process saves its own copy, so changes made in one would be lost. The system's lock
  (`File::try_lock`) on `<state file>.lock`, a neighbour because the state file is replaced
  on every save, is held from before the file is read until `Relay::shutdown` has seen the
  last save, or until the last task that may save drops the `KeyStore` (a dropped `Relay`
  lets its idle target tasks end). `build` is synchronous, so it tries once; `build_async`
  checks the options, then tries every 250 ms for 30 s (one `warn`, then one `info`); both
  end in `Error::StateFileInUse`. Two receivers of one process follow the same rule: `flock`
  and `LockFileEx` belong to the open file, not to the process. The lock file's permissions
  (0600) are set when it is created, a symlink at it is followed, and it is never deleted (a
  third relay could lock a new file while the second holds the old one). It is opened for
  reading and writing, else for writing, else for reading; one that is there and cannot be
  opened is an error; one that may not be created (no rights, a read-only file system) is
  one `warn` and a start without the lock, but a missing directory is an error. Of the
  errors of `try_lock` "not supported" and `ENOLCK` (NFS without a lock service) are that
  `warn` too; `EACCES` (SMB on Linux) and a sharing violation of the opening (Windows) are a
  busy file; any other, such as `EBADF` (NFS, a file opened read-only), stops the start at
  once. These answers of network file systems are from the kernel's code and flock(2), not
  tried on a real disk. The path is made absolute once, when the receiver is built, with
  `..` kept (after a symlink it is another directory).
  Key and target
  changes are one at a time behind a tokio mutex held over
  the file write, run in a spawned task on the blocking pool so a dropped request
  cannot stop between the write and the change in memory; issue and update write
  first, revoke takes effect at once and comes back if the write fails (`500
  INTERNAL_ERROR`, the cause only in a `warn` after the lock is released). While a
  revocation or a target removal is being written, the targets and mailbox concerned
  are held (#352): they queue but start no delivery and hand out no event (a pull
  already waiting waits on), and after a failed write they deliver what came, so a
  failed write loses no event. A target whose slot gets another URL is not held: it
  gets events until the write is done. The
  receiver's `Debug` and `RelayApi`'s show no secret, URL path or client id; `KeyInfo`
  and the requests mask the key's name; `IssuedKey` holds the key in `Secret`.
  Targets over HTTP (#180, `relay/registry.rs`, `relay/address.rs`,
  `relay/api/targets.rs`, `adopt.rs`, `checklimit.rs`), the wire of go-monobank-sdk
  #246: `POST /personal/webhook` and `GET /personal/client-info` at the API host's
  root, `/relay/v1/targets` and `targets/<id>`. Keys and targets live in one map under
  one lock and change one at a time behind the same mutex (a target change is written
  first, then published to the delivery side; a revocation takes the key's targets
  with it). A target is a `Registration` (owner as `TargetOwner`, slot, paused, held
  back, created, filter, a revision for `adopt_existing`'s rollback) around the
  delivery side's `Target`. Static targets are registrations too, kept by the `Relay`
  and copied into the API's map, never saved. URLs are parsed as Go's `net/url` parses
  them, then checked by `ensure_url_as_written`, the text kept as sent (`TargetUrl::raw`),
  compared after lowercasing scheme and
  host and dropping the default port. Targets of keys use a reqwest client whose DNS
  resolver (`CheckingResolver`) refuses a name with any address the relay/1 list
  forbids; the account and admin get another that allows private addresses with
  `allow_private_targets`. reqwest does not resolve IP literals, so they are checked
  by the URL rules alone, at registration and at load. The validation `GET` counts as
  failed past 64 KiB of answer headers (summed after the answer, and HTTP/2's
  `max_header_list_size`); limits per owner and relay-wide in `checklimit.rs`. Before
  each attempt, a delivery asks whether the target still gets the event (not removed,
  not paused, its key's scope as it is now); health (`lastSuccessAt`,
  `failingSince`) is saved after a delivery changes it. A target is removed when it has
  had no success for longer than `failure_ttl` since `failingSince` and at least three
  different events (by the SHA-256 of the body) were given up for it since then: attempts
  used up or an answer that is not retried, not what a pause, a full queue or `shutdown`
  dropped. A success, the end of a pause and a new validation `GET` reset both, and an
  attempt that ends after a pause began adds to neither. The count
  is only in memory: a restart starts it again and keeps `failingSince`. The account's client-info answer is the bank's body
  kept 60 s next to the token's accepted answer, cleared by a task when it ends.
  `adopt_existing` runs one at a time; its rollback after a definite refusal runs on
  the change task, so a caller that stops waiting does not stop it.
  Pull (#169, `relay/mailbox.rs`, `api/pull.rs`; the wire agreed with go-monobank-sdk
  on 2026-12-24): one mailbox per key, kept in the key map so a revocation or expiry
  removes it; the event's `Arc<Forward>` is shared with the push queues, and the byte
  cap counts each body once (by its `Arc`'s address). The mailbox's state machine
  takes the time as input; a pull holds the key's place through a guard dropped with
  the request, and waits on the mailbox's `Notify` until its deadline. Lock order:
  the key map before the mailboxes (a pull reads the key's scope before it locks its
  mailbox).
- **corporate**: statement limiter keys group all windows by access and account.
  Different accesses can share a client even when using account `"0"`. The key
  hashes the length-prefixed access id and the account id with SHA-256.
  When an access ends (`Grant::valid_until`, `GrantInfo::expires_at`) is an `AccessEnd`:
  `Never` only for a null field (or a missing `validUntil`; a missing `expiresAt` of a
  grant is `Unknown("")`, as the spec gives `null` alone for no end), and `Unknown(String)` for an end that is not
  RFC 3339, so it cannot look like a permanent access (go-monobank-sdk returns an error
  there). `mono_id` on an answer with no identity field (an access without permission
  `d`) is `Error::MissingData`, as go-monobank-sdk's `ErrNoMonoIDData`. `grants` has a
  documented limit of 10 requests a minute per key; the SDK does not pace it.
  Corporate key from PEM, SEC1 (`EC PRIVATE KEY`) or PKCS#8 (`PRIVATE KEY`),
  secp256k1 only (a P-256 key is refused, go-monobank-sdk loads it silently); its
  `Debug` shows only the key id. Key files, here and for the monopay key (#298): a
  PKCS#8 of version 1 (v2) without the outer public key loads, as Python `ecdsa`
  writes it and OpenSSL and go-monobank-sdk read it (the `pkcs8` crate refuses it; the
  loader reads it as version 0, so every other check stays the crate's). Version 0
  with an outer public key stays refused, as by OpenSSL (go-monobank-sdk loads it). A
  stored public point in the hybrid form (0x06/0x07, `openssl ec -conv_form hybrid`)
  is refused with its own error, `HybridPublicKey`, that says to export the key again;
  go-monobank-sdk reads it. The form is deprecated, and reading it would be more
  parsing for a value that only has to match the private key.
  `X-Key-Id` = hex(SHA-1(uncompressed public point)); `X-Sign` =
  base64(DER ECDSA(SHA-256(`X-Time` + `X-Request-Id` or `X-Permissions` + path))),
  the path as sent, never the query; pinned with vectors signed and verified by
  go-monobank-sdk. Signatures are deterministic (RFC 6979). Which form of the path
  the bank checks (as sent or decoded, as go-monobank-sdk signs) is not known, so path
  parameters keep every RFC 3986 `pchar` as it is (`monobank-core`'s
  `encode_segment`): the two forms differ only for ids with `/ ? # %`, a space,
  controls or non-ASCII, which real ids do not have. A base URL with a path is
  refused (a proxy must serve the API at its root): the signed path must be the one
  the bank sees. A request id with spaces at its ends or control characters is
  refused before sending (the bank trims the header). The monoКЕП callback comes as
  `SignatureCallback`: its request id, and the rest only as `unverified_status()`.
  The registration calls go without `X-Key-Id` and carry `pubkey` (base64 of the
  public key's PEM text), as the spec says. `FAILED` from registration is an error.
  Auth pending is HTTP 401 `X-Request-Id unauthorized` (the spec) or `Request is
  unauthorized yet` (go-monobank-sdk): `AuthStatus::Pending`, not an error; every
  other 401 is one, read with `AccessDenied::of`. `KeyRefused::of` reads 403s,
  including `Key is not active: agreement is not signed`, which monobank staff
  described in the API developer chat (December 2026): since 2026-12-05 a key of a
  provider who has not signed the new agreement is refused although its application
  shows `Approved`, and signing it revives the key. Reads (grants, settings, access status,
  client info, statements, registration status, signature status) are `Safe`;
  everything that changes something is `Never`. The statement stream is personal's,
  with no pacing by default (no documented limit). The company webhook is personal's
  receiver re-exported (same body and signature; the bank's test when it is set is a
  POST without a body, which the receiver answers 200, see "Webhooks"), built with
  `Receiver::builder().corporate()` (#456): `GET` and `HEAD` are then 405, and the keys
  begin with `corporate|`. The company's
  own calls (`grants`, `settings`, `set_webhook`, `delete_webhook`) send no `X-Request-Id`: the
  spec lists only `X-Key-Id`, `X-Time` and `X-Sign` for them, and `X-Sign` covers
  `X-Time` and the path (its error examples still name `X-Request-Id` among the
  missing headers, copied from the client calls; the tests assert the header is
  absent). `delete_webhook` sends `{"webHookUrl": ""}`, which the spec documents as
  removal (`v261113`); `set_webhook` keeps refusing a URL that is not `https`.
  `AccountType` has the eleven values of the spec's `Account.type`.
  Where the bank may send another form than the spec's: `null` in a list or a text that
  may be missing reads as missing (not ids, statuses or amounts, and not a document of a
  signing status); a numeric signer `tin` is text; the two pending texts are matched
  whole but whatever their case and outer or repeated spaces, every other 401 text
  exactly; an access status is an object with a readable `validUntil` or an empty one (`{}`, or
  `null` in the place of the two documented fields), and an access status whose fields
  can't be read is an error, as is one with an `errorDescription` that is not blank; the
  crate has no clock there, so a past `validUntil` is `Granted` and the docs say to compare
  it; a blank id, link or status in the answer to a create is a decode error;
  `client_info` on a monoID answer (identity fields and no `permissions`, name, accounts
  or jars) is `Error::MissingData`. `SignatureStatus::is_finished` counts only signed,
  canceled and expired; a document without a status has `DocumentStatus::Unknown("")`,
  so one does not hide the others. A missing `permissions` of `client_info` is `None`
  (not "none given") and the rest is kept; the answer for permission `c` is not in the
  spec. A document's hash is hex, of 64 digits for `Dstu256` and `Gost`, of any length
  but none for another type; a blank type or one with spaces at its ends is refused (the
  bank takes a missing one for Gost), and the two known ones are matched in any case. A
  signing request id is checked as an access id. `client_info`, a page of grants, a signing
  status and an access status must be JSON objects.
  An optional field that is missing or of another form is `None` (a text such as a name or
  the logo is empty), as in the personal crate, and is reported as an `unknown-value` with
  the field's name and the JSON type it came as (its class and length are always those of
  an empty text: `__private::note_misfit`): `canRename`, an
  account's currency, balance, type and cashback, `requested` and `granted` of a permission
  request, a signer's `certSerial`, a document's `hash`, `permission` of the settings (not an empty
  set: the company would look like one that may ask for nothing), a signer's `tin` and
  signature. `is_signed` is false while a listed signer lacks either of the last two. Ids
  and a document's status that is not a text stay errors.
  The writes succeed only if the answer shows it (`endpoints.rs`): `revoke_grant` needs the
  `requestId` it asked about, `update` a readable field of `ProviderInfo`, `cancel_rename` a
  `renameRequest` that is `canceled`, `rename` one for the name asked for (spaces aside; the
  field holds the last request, which may be an old one) with a status. The spec says that `rename`
  answers with an open request, so a declined, unsigned, cancelled, expired or failed one is
  `Error::Decode` whose text names that state, whatever its letter case, and an unknown one
  is `RenameStatus::Unknown`; any other of these errors says that the action
  may have been done. `signature_status` needs the `requestId` asked for. No request id goes
  into an error's text.
  A grant needs only `requestIdMask` (another odd field reads as missing, an end as
  `Unknown`). A row without it, `null` or unreadable is never dropped: one page fails
  with `Error::Decode` naming the row (`DecodeError::row`), the walk
  gives an `Error::Row` in its place and goes on; an answer without `grants` is an
  error.
  Grants are walked by `calls::GrantsPager` (`grants_stream`, blocking `grants_iter`):
  no pacing, and a `nextCursor` seen before ends the walk after that page's grants with
  `Error::Decode`, as the Open Banking statement does. It keeps a SHA-256 of each cursor
  and reads at most 100 000 pages, so it is bounded. Key files may have spaces at the
  ends of lines; explicit curve parameters (`ExplicitParameters`) and scalars that are
  not 24 to 32 bytes are refused, as `k256` does not read them, with the `openssl`
  command that converts the key.
  URLs the bank gets as written (webhook, callback, document link) must pass core's
  `ensure_url_as_written` and be `https` (`http` only to this machine). `redirectUrl`,
  where the client's browser goes, may also use an application's own scheme (maintainer,
  2026-12-30; the spec says only "URL"): `http`, `javascript`, `data`, `file`, `blob`,
  `vbscript`, `about`, `filesystem`, `view-source`, `jar`, `feed`, `content` and `intent`
  are refused, also right after an application's own scheme, and spaces, control and
  invisible characters (`is_hidden_char`) and backslashes in every scheme. Another application can register the same
  scheme, so the docs say to ask the bank and not to trust the redirect.
  The monoКЕП callback is parsed only: monobank staff said in the developer chat on
  2026-12-14 that it carries no `X-Key-Id`/`X-Sign`, as now reflected in the spec,
  so it is unauthenticated and the docs say to confirm with
  `GET /personal/signature/status`. Five new endpoints of `v261113`.
  Calls layer (#167): every endpoint is written once in `endpoints!`, giving
  `calls::x`, `Client::x` and `blocking::Client::x`. The three registration calls and
  `statement` are written by hand, since their pure forms take the key
  (`calls::register(&registration, &key)`) or the clock (`now`). Signing is pure:
  `calls::signature_headers(key, request, time)` gives `X-Key-Id`, `X-Time` and
  `X-Sign` for a front-end of its own, and both clients' authorizer calls the same
  function with the system clock. Whether `X-Key-Id` goes out is read from the path
  (the three registration paths), so one authorizer serves every call. Signatures
  through `calls` equal the old ones byte for byte at the same time and key
  (`tests/calls.rs`). `access_status` expects 200 and 401, and its parse step
  (`Call::new_at`) tells the documented pending 401 from the others, which stay
  errors; the call names its model for the 200 (`Call::with_model_on`), so the async
  client still reports what the grant does not read. The statement walk is personal's machine (`__private::StatementWalk`)
  inside `calls::StatementPager`, with `X-Request-Id` on every call. The clients run
  personal's loops around it: `statement_stream` through `__private::statement_rows`,
  the blocking `statement_iter` through `__private::statement_rows_blocking`, both
  paced by `statement_pacing`. Features: `std` and `tokio` (default), `blocking`.
  Without `std`, URLs are checked on the text
  (`check::url_text`). It is stricter than the parser: spaces are refused, `//` is
  required, the host is plain ASCII labels, a dotted-decimal IPv4 or an IPv6 literal
  (punycode is refused, as it cannot be verified here), and a test over about 2,800
  URLs shows it accepts nothing the parser refuses. Without `std`,
  `Debug` hides a whole URL, and `url` is optional because it does not build for
  riscv32imc. The `no_std` build uses personal’s models and statement walk with `alloc`.
- **business**: all 27 calls of spec `1.0.2`. The async and blocking clients
  offer `execute_with_metadata` for callers that need `X-Rate-Limit-Remaining`.
  `calls::with_metadata` pairs the parsed value with the successful attempt's
  remaining count. A shared client keeps no last-seen value, so concurrent
  responses cannot overwrite each other's metadata. Ordinary calls keep their
  return types. Missing, repeated or invalid counts give `None`. A failed answer
  carries no count, and the statement and contact streams give none: a caller who needs
  them runs the pager's calls with `execute_with_metadata`.
  Idempotency (maintainer, 2026-12-17): an
  `IdempotencyKey` is required only on the three operations whose spec declares
  `idempotency-key`: `POST /ext/v1/payment/prepare` (any 3 to 256 characters),
  `POST /ext/v1/payments/salary/registries` and `POST /ext/v2/payments/salary/registries`
  (`format: uuid`, checked before sending). Those are repeated with the same key; after
  a transport error, a 5xx that outlived the retries or an unreadable answer the
  caller calls again with the same key. No other changing call has a key. Once sent,
  these calls are never repeated, even where the spec calls a repeat harmless (payslip upload,
  webhook settings). The deletes are the exception (maintainer, 2026-12-30): contacts, imports
  and payslips are repeated after a lost connection, 429 and a temporary 5xx. Where the path
  names one object (`/salary-contacts/{id}`, a month's `/payslip-imports`), a 404 on an attempt
  after one that may have reached the bank is success (`ApiRequest::gone_if_repeated`; see
  "Retries and rate limits" for what counts and which 404). For a
  list (`/salary-contacts/batch`, `/payslips/batch`) it stays an error, since it may mean that
  nothing was deleted, and its text says the outcome is unknown
  (`ApiRequest::unknown_if_repeated`). A 404 on the first attempt is always an error; the
  recipient search is a `POST` that only reads and is
  repeated like a `GET`.
  Balances are decimal JSON numbers kept as their exact text (`DecimalAmount`, read
  through `serde_json`'s `RawValue`), never `f64`; requests take `Money` and refuse
  amounts outside 1..=10 000 000 000 minor units and amounts not in UAH. `prepare_payment`
  checks the spec's text lengths in characters (`destination` 6–420, `payCode` 3,
  `additionalInfo` 6–130 with no line break: its pattern `.{6,130}` excludes LF, CR, U+2028
  and U+2029 only, so every other control character passes; `externalReference` 3–256,
  `ultimateDebit.name` 3–240; #193). An empty or
  `{}` 200 answer to a call that returns an id is a decode error, and so is a blank id,
  payment state or registry status; for a call that changes something the error's text
  says it may have been done (core does it for every call that is not a read). Ids that the spec
  types as UUIDs are checked, so a value like `search` cannot turn
  `/salary-contacts/{id}` into another endpoint. A statement row needs only `id`,
  `time` and `amount` (an empty id is given: see "Pagination"); an unknown or missing
  `currencyCode` or `status` is `None`, so
  one odd row cannot fail a page. In every answer an optional field nothing hangs on (a
  text, a time, a side state) is absent when it is blank, `null` or of another form
  (`common::lenient`), so a created registry's id outlives a `state: 5`; if an answer to a
  registry upload cannot be read at all, `DecodeError::id` names the registry. Strict stay
  ids, amounts, `reverse`, `hasMore`, `registryState`, a recipient's `status` and a registry's
  or an import's. `contacts` and `recipients` must be lists: a missing one is an error, not
  "nobody". `payslip_pdf` gives only a body that begins with `%PDF-`.
  Before sending, an account must have the form of an IBAN (`monobank_core::is_iban`, shared
  with Open Banking; 29 characters for `UA`; the check digits are not verified), an `inn` 10
  digits (the spec's recipient search), a year 1 to 9999, and no text that
  makes something may have a control character (a payment's purpose and the lines of a payslip
  may have line breaks and tabs; `additionalInfo` goes by its pattern). A lookup, a finalize
  or a delete takes any id that is not blank, encoded: what exists may have been made under an
  odd one. A batch upload does not, as its first call makes the registry. A blank `payCode` (if its
  length fits), contact's name or card number is left to the bank. The spec gives the receiver's code and name no form, so only the
  two swapped are refused: a name of 8 to 10 digits, or a code without a digit that is not all
  Latin letters (a passport number may be).
  `statement_stream` has no cursor to follow: it narrows the period past each full
  page of 500, re-asks the boundary second and drops the rows it has yielded there (the
  rule is under "Pagination"), and reads the
  order (oldest or newest first) from the answers rather than from `direction`
  (deprecated). No call spans more than 31 days, the two extra seconds included (the
  spec gives no limit; personal's is 31 days and 1 hour); a longer period is read in
  parts, oldest first. The walk ends at `to` (or now) but at most an hour after now
  (#276, `monobank_core::statement_walk_end`, shared with personal): corp-api documents
  no 400 for a future window, but oldest first a far `to` cost one empty call per 31
  days. Whether `{from}` and `{to}` are included is
  not documented (the spec's example suggests `{to}` is), so the stream sends
  `from - 1` (0 stays 0) and `to + 1` and drops rows outside the period; `to + 1` is left
  out when it is yet to come (`to` is now or later), unless a single second is asked for.
  Only `to` itself is treated so: a window that a page or the 31 days cut before a `to`
  ahead of a slow clock still goes out with its next second. So a bank that leaves `{to}` out gives the rows of the current second only to a later
  walk (#450, as go-monobank-sdk); a row at
  such a second shows the bank includes that bound, and from then on it is sent
  exactly (a full answer with such rows is asked again). It never sends `from == to`
  (go-monobank-sdk's B8: the bank answers 400; `statement` refuses it before sending,
  #272): one second goes out with a
  neighbouring second whose rows are dropped; when a full answer holds only the
  neighbour and the bank's order is not known yet, the other neighbour is tried, and
  if that one fills the answer too the second is empty. A full answer within one
  second (500 or more rows there) makes it read both sides of that second and end
  with `PageOverflow` naming the first such second; later ones may be incomplete too.
  Not checked: an answer short of 500 is taken as all the bank has, and a bank that
  left out `{from}` would never return second 0. A property test against fake banks
  (either order, each bound included or not, rows of a second shuffled) checks that
  every row comes once, rows are missing only at seconds holding a page, and then
  the stream ends with `PageOverflow`.
  The `calls` layer (#168, step 3 of `plans/embedded-and-blocking.md`): the 27 calls
  are written once in an `endpoints!` list per module, which makes the async method
  and a pure `calls::x` returning a `Call`; the six lists are gathered into one public
  `calls` module, and `Client::send` runs a call through the transport. Calls whose
  answer the spec documents as empty or `{}` read nothing of a success (`Call::bytes`
  mapped to `()`); payslip answers wrapped in `result` are unwrapped by a `map`. The
  statement walk is a pure machine, `calls::StatementPager` (`new(account, from, to,
  now)`, then `next_call` and `take` for each answer); `statement_stream` is a small
  async loop around it, and the property test checks that the machine fed directly
  gives the stream's rows, calls and error. Unlike personal's, its `next_call` gives
  `Some(Err(PageOverflow))` once after the last call, since the overflow is reported
  after every other row, and there too the `Error::Decode` of an answer that is not sorted or has
  a row outside the period. Seen ids are a `BTreeSet`, in the contact streams too, whose
  offsets are a pure machine as well (`ContactWalk`: a contact without an id is given each
  time, but counts as new only if an equal one has not come). Features: `std`, `tokio` (both
  default) and `blocking`. Without `std` the crate is `no_std` + `alloc` (checked with
  `cargo +1.89 build -p monobank-business --no-default-features --target
  riscv32imc-unknown-none-elf` and core's single-core `portable_atomic` cfg): the
  models, the calls and the pager. `save_webhook` and `webhooks` need `std`: url does
  not build on riscv32imc, and setting webhook URLs is a server's job. The webhook
  receiver and the token endpoint need `tokio`, as core's webhook building blocks do.
  `blocking::Client` runs the same calls on ureq; its `statement_stream` and the two
  contact streams are iterators over the same machines. It does not report undocumented
  behaviour (only the async transport does). `tests/blocking.rs` runs every
  endpoint and stream through both clients against one mock and compares the requests
  and results. Docs shared by every build link the client's methods through a private
  `LinkClient` alias (the async client, else the blocking one, else `calls`), so no
  link breaks with a feature off.
  Contact streams follow `hasMore`, or without it go on while pages are full, and
  yield each contact id once. While more are promised, an empty page, the third equal page
  in a row and the tenth page in a row without a new contact are `Error::Decode`: the stream
  never ends as if the list were whole.
  `Debug` masks IBANs (country + last 4), tax numbers, documents, names (first
  letter), card numbers, salary amounts, payment purposes and codes, statement receipt
  ids, registry names, decline reasons and the webhook URLs' paths and secrets.
  `RecipientSearch` is `***` and `RegistryRecipient` shows only status
  and the number of errors. Payslip calls send
  `X-Token` though the spec lists none for them. Webhook URLs must be `https` (the
  bank calls them; no loopback exception). The separate `webhook::Receiver` checks the Bearer token against
  the unexpired access tokens supplied by the company's token endpoint, the
  form of the other headers, then the HMAC-SHA256 over the four headers and raw body,
  then the time (±5 min), before parsing JSON. The ready routes and the Laravel route do what needs no
  body before they read it (#456), so a stranger's body is not read at all: the checks are
  `check_head` and, after the body, `signed_event`. `handle` and `receive`, which get a body
  that was read, look at its size first. corp-api retries only timeouts and connection
  errors, 3xx, 408, 429 and 5xx, so the answers follow the maintainer's decisions of
  2026-12-23 (#177, agreed for both SDKs with go-monobank-sdk): `active_tokens` returns `impl ActiveTokens` (`Option<Secret>`,
  `Vec<Secret>`, `[Secret; N]` or a `Result` of them), and a failed lookup or no
  token that is not blank is 503 (`WebhookError::TokensUnavailable`), while an
  unknown token with a nonempty list stays 401; tokens are compared as SHA-256
  digests. `Receiver::builder_async` takes an asynchronous lookup (#456); it has 3 s, then
  503. The signature comes first: a bad MAC is 401 whatever the time says, for a time no MAC
  covers proves nothing. A valid MAC with a time more than 300 s off the clock at the
  delivery's arrival is 503 (`OutsideWindow`, with how far the clock is off). The
  ready routes answer a refusal with the spec's `{"error":"…"}`, a fixed text for each
  variant (`webhook::refusal`). `X-Bank-Signature-Version`
  missing or not made of letters, digits, `.`, `_`, `-` is 401; any version but `1` is
  503 (`UnsupportedVersion`, logged at `error`), told only to a delivery with a known
  token, and then nothing is said of the other headers. The presence and form of all the
  headers are checked before `active_tokens` is asked, so a malformed one is 401 even while
  the lookup fails. Several signing secrets (`ReceiverBuilder::add_signing_secret`)
  are all tried, for rotation while `save_webhook` replaces the secret. `Content-Type`
  refuses nothing (a `debug` line). In `into_router`, a body that does not arrive
  whole is 408 (`IncompleteBody`), not axum's 400. Every failure of `handle`,
  `receive` and the router (axum's 413, the 408 and a panic outside the handler
  included) is logged by variant and status at `WebhookError::log_level` and goes to
  `on_rejected`, as in acquiring (#145). Docs say the bank waits 15 s and does not
  follow redirects. A signed `payment.<kind>` the spec does not list (the suffix a
  nonempty sequence of ASCII letters, digits, hyphens or underscores, to keep the
  signed field boundaries unambiguous) is `WebhookEvent::Unparsed` whatever the body,
  with an `unknown-value` report (reason `X-Bank-Event-Type: a value the SDK does not
  know (class other, length N)`, N at most 64, never the value); other malformed
  types are 401.
  The token endpoint (#230, maintainer 2026-12-24: a port of go-monobank-sdk's
  `NewTokenHandler`, named `webhook::TokenEndpoint` because "handler" here is the
  user's event closure) computes tokens instead of storing them:
  base64url(HMAC-SHA256(token secret, `monobank/business/token/1\n` + Unix minute +
  `\n` + login)) without padding, `expires_in` 600; `active_tokens` gives 13 per pair
  (the next minute, the current one and 11 before it), so a token lives 11 to 12
  minutes and survives a clock a minute behind. The wire is Go's, byte for byte
  (statuses, `{"error":"…"}` texts with Go's line feed, `Cache-Control: no-store`),
  so both SDKs issue and accept the same tokens. Several pairs side by side for
  rotation; token secrets of at least 32 bytes; credentials compared as SHA-256
  digests over every pair and both fields; a repeated `client_id` or `client_secret`
  is 400. `issue(headers, body)` is the framework-free core; `into_router` (axum) and
  `into_actix_resource` (actix-web, #299) add 405, 413 and 408 (and actix-web a JSON
  400, reported, for a header it gives that `http` 1 refuses), and both build their
  answers with the same private functions (`answer`, `method_not_allowed`), so the
  statuses, headers and bodies cannot drift; the same tests run on both.
  `IssuedToken::response()` is the only place the 200 is built: axum, actix-web and the
  Laravel route all answer with it, and so can a user's handler.
  `TokenCredentials::problem()` says why a pair would be refused, as a non-exhaustive
  `CredentialsProblem` (`EmptyLogin`, `EmptySecret`, `ShortSecret`; blank counts as empty, as in
  `WebhookSettings`); `build` and Laravel's
  start both use it, so the rules are in one place. The build error itself carries only
  text (#345): typed data in it needed a boxed detail in core's `InvalidRequest`, which
  cost that type its `Clone` and printed the reason twice in an error chain, while the
  caller already holds each pair next to its variable names and needs no index. A host that
  reads the body itself (the axum router, the Laravel route, the actix-web resource, a
  user's handler) reports the 413 and 408 it makes before `issue` runs with
  `refuse_too_large` and `refuse_incomplete_body` (#322), so `on_rejected` and the log
  see every refusal; each returns the `TokenError` to answer with
  (`TokenError::TooLarge` cannot be built outside the crate, as its fields are
  `#[non_exhaustive]`).
  Payment amounts retain their decimal digits and `currencyCode` is kept as sent;
  a blank one makes the event `Unparsed` (`payment.currencyCode: empty`, named after an empty
  id and before an empty status; agreed with go-monobank-sdk, 2026-12-31), and so does a
  number that is no code (`payment.currencyCode: an integer out of range`, named after the
  empty fields); a name the table does not know stays, as in Go.
  `version` is not read (the spec says to ignore unknown fields of later compatible
  versions). A signed body the SDK cannot read (a field of another JSON type, a
  missing field, an empty id, currency or status, not JSON) is answered 200 and handed over as
  `WebhookEvent::Unparsed` with the body, a reason and a report
  (`where=webhook:business`), as in every receiver (#109/#130). The reasons and what
  is refused are go-monobank-sdk's, held by its fixtures; the four cases the two read
  differently were settled on 2026-12-23 (the maintainer may overrule): an amount
  written as a string must be a JSON number by RFC 8259 (`"007"` is refused, as in
  Go); a time `-0` is the integer 0 (read, as in Go); a string with a lone surrogate
  escape names its field (`expected a string, got a string that is not valid
  Unicode`, as in Go); a field nested deeper than any reader goes is named with the
  JSON type that came (`an array`), where Go says `a value of another kind` past
  10 000 levels (Go should follow). Retries may change both UUIDs. The
  claim key is `payment.id|status|reverse|X-Bank-Event-Type` (escape `%` and `|` in
  each part; the maintainer, 2026-12-23), so a final status after `PENDING`, a
  reversal with the same id and status and the incoming leg of a transfer between
  the company's own accounts are each delivered; an unparsed body's key is
  `body|<X-Bank-Event-Type>|<hex SHA-256>`, so the two legs of a transfer with
  byte-identical unreadable bodies both get through. Both keys are Go's. The optional
  axum router and actix-web resource serve POST at the hook URL (a body that breaks off
  is 408 in both).
  Verified against the 1.0.2 spec and HMAC vector only, pending a live check.
- **acquiring**: invoices, holds, QR, wallet/tokens, subscriptions, monopay keys and the
  signature of the button's orders (`MonopaySigningKey::sign_order`: ECDSA P-256 over
  SHA-256 of the order followed by `requestId`, DER, base64; the same bytes as Go's
  `SignMonoPayOrder`, not yet checked against the live bank), split,
  T2P, POS, statement, receipts. `poll_invoice` (for a missed webhook, and for `expired`:
  the `invoice/create` docs promise an `expired` webhook only for a hold not finalized in
  time, after a `processing` one, and for an unpaid invoice created with `saveCardData`, up
  to 30 s late; those for `payment-direct` and `wallet/payment` promise none; decision of
  2026-12-23, the owner may overrule), basket
  builder with sum checks, statement reconciliation, subscription health
  classification.
  What an answer must have (#454, the same rule in go-monobank-sdk): the answer to a write
  its id and status, a row of money also amount and currency, none of them blank; without
  one it is `Error::Decode`, whose text says that the operation may have been done and names
  the id if the answer had one (`DecodeError::id`). Everything else is an `Option`, `None`
  for missing, `null` and unreadable (dates among them: maintainer, 2026-12-30), and a code
  sent as a number is read as text. An answer that is `[]` instead of an object is an error;
  a nested part that is (`paymentInfo`, `summary`, `pagination`) is `None`, so an odd detail
  does not lose the id of a payment. `src/answer.rs` has the readers.
  An `errCode` in a 200 follows core's rule ("Failure behaviour"); the calls that read an
  answer beside it are `invoice_status` and the three that charge a card
  (`answer::of_payment`), whose results have an `err_code`. For a write without an answer a 204 is a success too. An empty text
  is no data, 0 is no currency (`None` in a refund; any other number that is no code fails
  the invoice, as the refund is money), and a date in the year 1 is no date (a precaution: some
  servers write "no date" so, the bank was not seen to; two such payments would be one for
  `reconcile`).
  Requests: a basket given without the builder is refused only for a line that
  cannot be right (the bank does not say that it compares the lines with the amount), a `webHookUrl`,
  `chargeUrl` or `statusUrl` goes through `ensure_url_as_written`, and an address the
  browser opens (`redirectUrl`, `successUrl`, `failUrl`) too, but may have a fragment or an
  application's own scheme.
  `subscriptions_stream` and `subscription_payments_stream` read every page: see
  "Pagination".
  Tips and employees (`EmployeeId`, `Employee`, `employees()`,
  `InvoiceRequest::tips_employee`, `TipsInfo`, `Invoice::tips_info` and `tips()`) are
  `#[deprecated]` and kept (owner, 2026-12-23, #201): they are gone from the bank's
  current docs (spec `v2412` and the portal), the bank still answered
  `GET /api/merchant/employee/list` on 2026-12-23, and they may stop working.
  The portal's QR intro (`specs/acquiring-portal/index.txt`, `methods/qr.txt`) still
  mentions the employee list for tips, though no method page documents it.
  `payment_direct` and `wallet_payment` refuse `paymentType: verification` before sending:
  spec `v2412` gives `debit` and `hold` there (#198).
  Webhook receiver (`monobank_acquiring::webhook`, #11): `WebhookKey` reads the
  `/api/merchant/pubkey` key (base64 of a PEM SPKI, P-256 only; a key the SDK cannot
  read is `Error::Decode` of that call); `verify` takes base64 DER only, as the portal's
  samples, both values of `s`; the body is verified as received and those same bytes
  are parsed. `Receiver::new(client)` fetches the key with the merchant's client.
  Order: body limit (413), `X-Sign` present and DER (401, before any key fetch), the
  key (`KeyCache`, waited for at most 3 s, `key_timeout`; then 503), the signature, the
  body (one that cannot be read is `WebhookEvent::Unparsed`, 200, as in personal and
  business; before #456 it was 400, which the bank only repeats), the optional `max_age` (200 with `Delivery::Stale`, off by default),
  the deduper (claimed for `dedup_lease`, 30 s; another delivery meanwhile is 503
  `InProgress`; `build` refuses a lease outside 1–59 s or lease plus `key_timeout` of
  60 s or more, the personal API's bound, as acquiring documents no retry timing).
  No key id exists, so a failed signature triggers `refresh_after_failure`
  (throttled, 30 s; 5 s after a failed fetch).
  Each cached key carries the time its fetch started: a signature that fails with a
  key fetched after the request arrived is 401; one that fails while no such key can
  be had (throttled, fetch failed, timed out) is 503, so a forged request that armed
  the throttle just before a real rotation cannot make the bank's webhooks count as
  forged (go-monobank-sdk answered 401). Forged floods therefore mostly get 503 and
  cause at most one fetch per interval. The dedup key is
  `invoiceId|<hex SHA-256 of the verified body>` (#456, as go-monobank-sdk's), made by
  `parse` and kept in a field of `Invoice` that is not serialized and not compared: a
  redelivery repeats the body, another state changes it, and a list of fields always
  misses one (`modifiedDate` has whole seconds, and a refund may not change it). An
  invoice read any other way has no key (always new). That a redelivery is
  byte-identical is an assumption the bank does not document: one written in other bytes
  is processed again, so handlers must tolerate a repeat. The body is read by the rules
  for every answer above ("What an answer must have"), and more strictly in one thing: a key
  that comes twice at any depth makes it `Unparsed`. An invoice
  older than `max_age` (by `modifiedDate`) is answered 200, not recorded by the deduper, and
  comes out of `receive` as `Delivery::Stale` for the app to reconcile or ignore
  (`handle` does not run its handler for it); one without `modifiedDate` is let
  through as new; both are logged as `warn`, age only (maintainer, 2026-12-17). The
  `axum` feature adds
  `into_router(handler)`: POST only (other methods, GET and HEAD too, 405 with
  `Allow: POST`, as the docs name no other; #446), `handle` in `tokio::spawn`, with the handler
  in a task of its own, as personal: a panicking handler answers 500 and its claim is
  released by token; body limit on the router. Every failure of `handle`, `receive`
  and the router (the router's own 413 and 408 included) is a `tracing` event with the variant
  and status only: `debug` for 401, 413 and the 503s of the key and of a claim in
  progress (anyone can cause them), `warn` for a failed deduper and a failed
  handler; then it goes to the optional `on_rejected(|&WebhookError| ..)` hook of the
  builder, for metrics and alerts. A panic in the hook is caught and logged (no
  payload), so the answer stays and the hook runs once per failure.
  `Debug` of requests and responses shows a URL as its origin (`UrlOrigin`; the
  payment page and app links too), hides `reference`, `destination`, `comment`,
  `extRef`, the goods' `name`, `header` and `footer` (an icon as set or not), the
  values of `metadata`, a MonoPay key's name and the merchant's code (its name as the
  first letter: a merchant can be a sole trader), shows a card number as its last four
  and a receipt's PDF as its size.
  `poll_invoice(id, PollOptions)`: a deadline from the call (at most 30 days), reads
  through the client (limiter and retries count against it), a read still running at
  the deadline is dropped and the result is `PollOutcome::TimedOut(PollTimeout)`, never an
  error: the last state read and the error of the last read, if that one failed. A 408 or
  429 is waited out (`Retry-After`, or twice the interval), a transport error that may pass
  or a 5xx other than 501 and 505 is read again after one interval, any other error ends the poll with `PollError`
  (the error and the last state; `?` turns it into `Error`). A transport error that no wait
  cures (core's hidden `TransportError::is_permanent`: a refused certificate, a failed TLS
  handshake, a request that cannot be built, an answer from another URL; with native-tls only
  the OpenSSL reasons and system codes listed there, as an unknown one may pass) ends it too; a
  name that does not resolve and a refused connection are waited out. A pause past
  the deadline (or past what `Instant` holds) ends it with `TimedOut`. An answer that names
  another object than the one asked for is a decode error (`invoice_status`,
  `subscription_status`, `split_receiver`; T2P and POS when their optional id came; two UUIDs
  are one in any letter case, core's hidden `is_same_id`), and so
  is a T2P or POS state with no status, id or amount, and a list that did not come (a
  `null` one is empty; a page of subscriptions or charges may leave it out beside
  `totalItems: 0`, and the T2P terminals always, as the docs say). `qr/list` and the submerchants keep a row without `amountType`,
  `pageUrl` or `iban`, though the spec requires them.
  Before sending: card number, expiry, CVV (3 or 4 digits) and ECI (empty passes) by shape, never shown in the error; the
  goods of a refund and a capture as basket lines; `webHookUrl`, `chargeUrl` and `statusUrl`
  only `http` or `https`. `Basket::build`
  computes totals in i128 from thousandths, fills a missing one half up, accepts a
  given one rounded either way, and compares the sum with the amount unless a
  discount is present. `reconcile` compares amount with currency, status (`reversed`
  matches a fully refunded `success`; required in `LocalPayment::new`) and the summed `cancelList`. Of several rows of one
  invoice (#454) exact copies count once; a `success` explains every `failure` and each
  `hold` or `processing` with an earlier `date`, which are then not compared; all other rows
  are, the refunds of all of them summed; of several `success` rows the one that fits the
  record best is compared and each other is `MismatchKind::Extra`. A refund that stands only
  on an explained row is a `Refunded` mismatch even when the sums agree. The verdict does not
  depend on the order of the rows: a property test compares it with a second implementation.
  Observed in monobank's developer chat (noted 2026-12-17) and written in the crate
  docs: EUR and USD invoices are settled, reported and refunded in UAH; split mode on
  a test token cannot be switched off; the bank answers 400 `VPN_BLOCKED` from hosts
  it takes for proxies or VPS, so there the receiver's key fetch fails and webhooks
  get 503; no webhook for `expired` (the `invoice/create` portal page now names two
  cases that send one), and after the 2026-11-25 key change the bank's
  repeated deliveries were signed with the new key. monobank's support said on
  2026-12-23 that the key has changed once so far, recently, and advised planning for
  it (the answer did not name the API; so `refresh_after_failure` stays).
  Test mode (`plans/acquiring-test-mode.md`, #105): `Client::builder(token).mode(Mode::Test)`
  declares that the token is a test token (from api.monobank.ua); `client.mode()` reads it
  back, `Mode::Production` is the default. The SDK cannot see the difference (nothing in
  the API marks a test merchant, and it does not guess from the token's length), so
  nothing on the wire changes: the same request goes out byte for byte in both modes. The
  mode is kept visible: `Debug` of the client and the builder shows `mode`, and every
  call runs in a `monobank.acquiring` span with a `mode` field (production or test),
  the parent of the transport's `monobank.request` span, so `monobank-core` needed no
  change. Never the token. A test client refuses with `Error::InvalidRequest`, before
  any other check and before sending, `split_receivers`, `split_receiver`, and
  `create_invoice`, `payment_direct` and `wallet_payment` when a line of
  `basketOrder` has a `split_receiver` (a blank id counts: it would be sent), unless
  the builder says `allow_split_on_test_token()` (any order of the two calls), and
  `receipt` and `send_receipt`, with no opt-out. The guards live in
  `monobank-acquiring/src/mode.rs`; the texts (what was refused and why, then
  `To test this: ...` and the guide link with `#split-payments` or `#receipts`) are the
  plan's. `sync_payment` is not guarded: its request has no basket, so it cannot name a
  split receiver (go-monobank-sdk's `SyncPayment` takes a `MerchantPaymInfo` and is
  guarded). `cancel_invoice` and `finalize_invoice` with split `items` are not guarded
  either: they act on an invoice that exists already. A production client has no
  guards, and the guards refuse on any mode but `Production`, so a mode added later is
  guarded until a change says otherwise. Live tests (`tests/live.rs`): two read
  `MONO_ACQUIRING_TEST_TOKEN` with a test client (`merchant_details`, one invoice, nothing
  else: the bank lists `statement` in its split section); `live_statement_and_qr_list`
  (read only) and `live_receipt` read `MONO_ACQUIRING_TOKEN`; `live_receipt` takes a real
  payment of 1 UAH and refunds it, and needs `MONO_ALLOW_REFUND=yes-refund-real-money`.
  The facade's `acquiring_split_live` example switches split mode on for a test token for
  good, and runs only with `MONO_ALLOW_SPLIT=yes-switch-split-on-for-good`. The
  `personal_payment` example asks the token's owner to pay 1 UAH to `MONO_PAYEE_IBAN`, and
  runs only with `MONO_ALLOW_PAYMENT=yes-ask-to-pay-real-money`. Changing a real order
  (`installment_lifecycle`) or putting a cart at a real store's QR code
  (`installment_qr_cart`) needs `MONO_ALLOW_INSTALLMENT=yes-change-real-orders`. The
  `acquiring_receipt` example's `send` has the bank mail a real receipt, and runs only with
  `MONO_ALLOW_RECEIPT_EMAIL=yes-email-a-real-receipt`. The `acquiring_direct` example
  (`payment_direct`, `sync_payment` with card data) reads only `MONO_ACQUIRING_TEST_TOKEN`
  and builds its client with `Mode::Test`.
  An amount never means "all" by being 0: a full refund is `CancelRequest::full`, and a
  partial refund, a hold capture, a POS refund or a subscription refund of 0 or less is
  refused before sending. `GET invoice/receipt` with `email` is never resent (each
  request mails the buyer); the other GETs are `Safe`, every POST `Never`. Basket
  quantities and percents are `Decimal` (thousandths, sent as a JSON number), not `f64`.
  The `calls` layer and the blocking client (#165, step 3 of
  `plans/embedded-and-blocking.md`): every endpoint is written once in an `endpoints!`
  list next to its models, which makes the async method, the blocking one
  (`blocking::Client`, `blocking` feature) and a pure `calls::x`; the lists are gathered
  into one public `calls` module. Features: `std` (default), `tokio` (default: the async
  `Client` and the webhook receiver), `blocking`. Without `std` the crate builds
  `no_std` + `alloc` (checked on `riscv32imc-unknown-none-elf`): the models, the calls,
  `webhook::verify` and `WebhookEvent::parse`, `MonopaySigningKey` (not
  `from_pem_file`), `InvoicePoll`; `reconcile` needs `std` (its `HashMap`). What a
  client adds from its settings (`settings.rs`, shared by both clients): the test-mode
  refusals, as guards that each guarded endpoint names with `#[guard(..)]` (core's
  `endpoints!` runs them in both client forms before the endpoint's body, so a refused
  call says it is refused, not that its amount or id is wrong), and the `X-Cms` headers,
  added in `send` by method and route. The pure calls have neither. The invoice poll is a pure machine, `poll::InvoicePoll` (`time_left`,
  `take`, `timed_out`, time passed in as the time since the start); the async
  `poll_invoice` runs it on tokio's clock and drops a read at the deadline, the blocking
  one sleeps the thread and lets a read that started before the deadline finish. The
  client's timeout bounds one attempt of that read, not the read: retries, their pauses
  and the rate limiter before each attempt come on top, so a short poll can hold the thread for minutes
  (`RetryPolicy::none()` or a shorter timeout for tight polls). `tests/blocking.rs` runs every endpoint through both
  clients against one mock and compares the requests and the results.
- **installment**: `store-id` + HMAC-SHA256 `signature` header over the exact body bytes
  (computed in the `Authorizer`, so a repeat carries the same bytes and signature); an
  empty secret is refused, before sending and when verifying. An order's `total_sum` and
  a return's `sum` below 1 UAH are refused too: the spec's schema says `total_sum` is at
  least 2 and its text says 1, so 1 to 2 UAH is left to the bank (#194; decision of
  2026-12-23, the owner may overrule). Environments: production
  `u2.monobank.com.ua`, sandbox and stage hosts of the docs. Every call is a POST: the
  reads (state, data, check paid, client validation, guarantee letters, report) are
  `Safe`, create/confirm/reject/return/QR `Never`. Callbacks: constant-time
  `verify_callback` (wrong length `Malformed`, wrong MAC `Mismatch`) and
  `receive_callback` over core's `WebhookError`; `OrderStateInfo` is a `DedupKey`
  (`order_id|state|sub_state`). Guarantee-letter signed string per the docs; checking
  the bank's ДСТУ 4145 signature itself is out of scope. The PDF is `Bytes`, up to
  50 MiB, with `Accept: application/pdf, application/json`. An answer is a letter if
  its body begins with `%PDF` or is CMS `SignedData` (`Content-Type` decides nothing);
  `guarantee::extract_pdf` takes the PDF out without verifying anything (#446). Its BER
  reader is the crate's own, for untrusted bytes: lengths checked, no recursion, chunks
  nested at most 16 deep; fuzzed (`installment_letter`). Timestamps without an
  offset (`2024-01-16T16:49:51`) are `Option<BankTime<jiff::civil::DateTime>>` (Kyiv
  time, not converted), read leniently: a `Z`/offset or unreadable value is
  `BankTime::Unread` with its text, so one odd row does not fail a report and nothing is
  lost; an empty one is `None`; dates likewise. Money stays strict. A callback is a
  hint (its signature covers only the body, so it can be replayed): the crate docs tell
  stores to confirm with the bank before handing over goods. `webhook::Receiver` (see
  "Webhooks") is `receive_callback` plus a `Deduper`: size 413, `signature` 401, empty
  secret 500, not an order state 400, a state another delivery holds 503, a failed
  handler 500 (claim released, so the redelivery runs again). `monobank_installment::webhook`
  is the crate's own module, with the core items a receiver's user needs re-exported
  (as acquiring's); the rest of core's webhook module stays at `monobank::webhook`. The
  `axum` feature adds `into_router(handler)`: POST only (other methods, GET and HEAD
  too, 405 with `Allow: POST`, as the docs name no other; #446), `handle` in
  `tokio::spawn`, the body limit
  set on the router (a body that breaks off 408), a handler panic answered 500 with the
  claim released, every failure
  logged by variant and status only (`debug` for 401, 413 and in progress, `warn` for the
  rest) and passed once to `on_rejected` (a panic in the hook is caught). `create_order` takes 201
  or 200 (a repeat of a `store_order_id`). What an answer must have, or it is a decode
  error (#446): order ids, states and a return's status, not blank (also in a callback:
  400); `orders` in the daily report (up to 32 MiB) and an id in each row; at least one
  field of an order in `data` and `info`; in the answers of `order_state`, confirm and reject the id of the
  order asked about (two UUIDs without letter case, any other id exactly; core's `is_same_id`,
  agreed with the Go SDK, 2026-12-31). In the report sums and ids are strict, and a row needs at least one
  of its three sums; the decode error names the row (so does one of
  `reverse_list`), and `daily_report_rows` gives the other rows. Any other field that cannot be
  read is `None`, a number in a string or the reverse is read. An `order_sub_state` or a
  `message` that is no text is `None`, so it does not refuse a callback. `OrderStateInfo::is_paid`
  (`SUCCESS` with `ACTIVE` or `DONE`, as Go's `IsPaid`) is false for a sub-state that is missing or
  not known. A guarantee letter
  without any field of one is a decode error, and a document whose signed fields are all
  blank is passed over in `signed_string`. A return whose status is not
  exactly `OK` is an `ApiError` with status 200 and that status as its `code` (unless the
  bank sent a code), with the note that it may have been accepted. A decode error of create, QR cart, confirm,
  reject and return says the action may have been done, and so does their `ApiError` for
  a 3xx, 408, a 5xx or an unexpected 2xx (not for any other 4xx, a refusal; a 429 is one). The QR cart's cancel has a note of its own
  for the same statuses. `result_callback` follows the rule of the other callback URLs (see
  "Security rules"). A blank or invalid store id is
  refused by `build()`; an empty `result_callback`, store name or IBAN is not sent.
  Requests are checked before sending (phone `+` and 1 to 15 digits, positive UAH
  amounts, 3 to 25 parts, field lengths of the spec).
  The 16 calls are written once in `endpoints!` lists (#166): `calls::x` is pure and
  public, the async `Client` and `blocking::Client` run the same `Call`. The PDF is the
  one call outside the lists: the async client keeps returning `Bytes`, while
  `calls::guarantee_letter_pdf` and the blocking client return `Vec<u8>`; whether an
  answer is a PDF is decided in its parse step. Features: `std`, `tokio` (both default)
  and `blocking`. Without `std` the crate is `no_std` + `alloc` (checked with
  `cargo +1.89 build -p monobank-installment --no-default-features --target
  riscv32imc-unknown-none-elf` and core's single-core `portable_atomic` cfg): the
  models, the calls and the signing. `StoreAuth`, the `Authorizer` both clients use, is
  public so that a front-end of your own can sign the pure calls, and has
  `verify_callback`. `STORE_ID_HEADER` and `SIGNATURE_HEADER` are core's `HeaderName`
  (as `TokenAuth::HEADER` since #162), not `http`'s. The callback checks
  (`receive_callback`, `parse_callback`) and the receiver need `tokio`, as core's
  webhook building blocks do; `blocking::Client` has `verify_callback`, and does not
  report undocumented behaviour (only the async transport does).
  `tests/blocking.rs` runs every endpoint through both clients against one mock and
  compares the requests and results. Docs shared by every build link the client's
  methods through a private `LinkClient` alias, as in business.
- **openbanking**: the pure `calls` and `TransactionsPager` use `no_std` + `alloc`.
  A device must supply its own mTLS connector. The blocking client uses ureq with
  a QWAC. With rustls both clients check in `build` that the key belongs to the
  certificate, with one function in core (ureq would panic on a mismatch, reqwest
  would fail the first request); with native-tls alone it cannot be checked and the
  first request fails. The async client uses mTLS via `reqwest::Identity` (QWAC PEM, given to
  `ClientBuilder::identity`); there is no `Client::new`: `build` needs a certificate or
  the user's own `reqwest::Client`. `Debug` shows the certificate's SHA-256
  fingerprint. Base URLs include `/ext` (the spec's servers), routes are the spec's
  paths. `X-Request-ID` is a fresh UUID v4 per call, set before the retry loop so
  repeats carry the same id; `Client::with_request_id` pins one (must be a UUID).
  `Debug` of a statement query and of the pager hides the page cursor.
  The `PSU-*` headers are a typed `Psu` (address required where the spec requires it;
  `Client::with_psu_ip_address` adds it to account calls). Response headers
  (`ASPSP-SCA-Approach`, `Location`) are returned in the typed response structs, not
  through hooks. Once sent, create calls are never repeated (the spec has no
  idempotency key); `GET`s and the desk's status `POST` are. Revoking a consent and
  cancelling a payment are repeated too, and a 404 on a repeat that follows an attempt
  which may have reached the bank is success (`gone_if_repeated`; the maintainer,
  2026-12-30). Each create, revoke and
  cancel is marked with core's `changes_state` and a note of its own, so an error that
  leaves the outcome open says what to check; so is the desk's application. Its `approved` without a certificate is a decode error. A link the SDK
  does not need (`startAuthorisation`, an authorisation's `scaStatus`) is `None` when it
  cannot be read, so it does not fail a create; `scaRedirect` stays strict (also about a blank
  `href`), as without it the customer cannot confirm; an absent one is allowed. A decode error of `create_payment` and of a started authorisation
  names its id (`DecodeError::id`), and so does their `ApiError::id` for an `errCode` in a
  success; a consent's id is in the body only. An authorisation's id is taken for payments
  only, and `Debug` masks it. A payment read by its id must have that id. Account calls give the
  consent id to the rate limiter as its key (`frequencyPerDay` is per consent).
  An amount is a string in the spec; a JSON number is read through `serde_json::Value`, so
  also with `arbitrary_precision` on: a whole one of up to 64 bits exactly, another only
  below 10^12 and with at most 15 significant digits, else a decode error. Values outside
  the spec's pattern (such as `100.0000000000000001`) may lose digits.
  Statement pages follow `_links.next` by its `pageId`, each page with its own
  `X-Request-ID`; a cursor seen before (the starting one included), or a `next` link
  without a `pageId`, ends the stream, after that page's rows, with `Error::Decode`
  (a bank-side fault: the statement is not complete). An empty or `null` `href` is the
  end of the statement, as a last page may look like that. `PSU-IP-Address`
  is IPv4 (`format: ipv4`; IPv4-mapped IPv6 is sent as IPv4, other IPv6 refused; whether
  the bank takes IPv6 is an open question to it). Request values are checked against the
  spec before sending: IBANs fit its pattern as a whole, `rights` and `creditorIdType`
  are closed enums (an `Unknown` is refused), and `TPP-Redirect-URI`, sent as given, is
  checked as text, not as the WHATWG parser reads it (ASCII, none of the characters RFC
  3986 forbids, whole `%` escapes; `http(s)` needs `//`, a host without `%` and one `@`
  at most; other schemes, app redirects included, may have no host). The test-certificate desk is its own client, `CertificateDesk`, on its own host and
  without a certificate. The TLS backend of a client with a certificate: see "Clients".

## Failure behaviour

| What fails | What happens |
|---|---|
| Network / TLS | `Error::Transport`. Every method can retry a failed connection before sending. Timeouts and other failures before an answer require a request that is safe to repeat. |
| An error answer's body breaks off or times out | Judged by its status, as a whole one: `Error::Api` with what was read, retried if a whole one would be. Not reported as undocumented; a 403 is an edge block only if what came is a page. |
| A success's body breaks off or times out | A write succeeds if its answer came as one complete JSON value before the break, or is `Error::Api` if that value is a refusal (next row). Else `Error::Transport` with `is_body()`; a read (GET, HEAD) is retried first, a write never. For a write the text says that the operation may have been done, and `is_timeout()` is false. |
| A 2xx whose body is a refusal: a non-empty `errCode`, `errorCode` or `errorDescription`, whatever stands beside it; an `errCode` for an acquiring invoice and the three calls that charge a card (`Call::with_code_in_data`) one beside no data, or in an answer the model cannot read and that has no id | `Error::Api` with that status, for reads and writes, whether the body came whole or broke off after it; not repeated. For a call that returns nothing (`Call::empty`) an empty body and any other whole JSON value are a success: `{}`, an `errCode` that is `null` or empty. Anything else (a page, plain text) is `Error::Decode` that says that the action may have been done. |
| The connection is reset, or TLS closed without `close_notify`, in a body | As a body that breaks off, in both clients, also when the body has no length. Except on Windows with `native-tls`: there both take TLS closed without `close_notify` for the end of a body without a length. |
| An environment that names a SOCKS proxy | The blocking client: `Error::InvalidRequest` from `build`, or from the first call of a client made with `new`; nothing sent. |
| A token that is blank or has whitespace at an end | `Error::InvalidRequest` from `build`, or from the first call of a client made with `new`; nothing sent (the bank answers 403 with no hint). |
| 429 | Retried with backoff if allowed, after the client's rate limiter if it has one; else `ApiError` with `retry_after`. A refusal: the bank did not carry the request out, so a write's error does not say that it may have been done, unless an earlier attempt may have reached the bank. |
| Own rate limiter's store down | Before the first attempt `Error::RateLimiter`, nothing sent; before a repeat the failure that caused the repeat, and a `warn` event. |
| A repeat cannot be signed or built | The failure that caused the repeat, with what it says of the outcome, and a `warn` event; before the first attempt the error itself, nothing sent. |
| 403 with HTML, or a body neither blank nor JSON | `is_edge_block()`, never retried. Check for an IP block or missing `User-Agent`. |
| 400 `VPN_BLOCKED` | `is_vpn_blocked()`, never retried. Try another network. |
| Response not JSON / new shape | `Error::Decode` with the truncated body; unknown enum values never fail. |
| A field that the SDK reads comes twice in one object of a success, at any depth, also with equal values and in a field that is read leniently (`AnyJson` in core) | `Error::Decode` whose text names the field: it can't be known which value is right. The error has the bank's id only if that came once. In a row of a list it is an unreadable row (below). Names are compared exactly. A field that the SDK does not read, or a key of data such as `metadata`, may come twice. |
| `errCode`, `errorCode` or `errorDescription` twice at the top of a success | A refusal (`Error::Api`) if any of its values is not blank, in any order; the last such value is the code, or none if it is no text and no number. Else the row above. The code of a 4xx or 5xx is taken the same way. Where an `errCode` is data (`Call::with_code_in_data`), one that came twice is a refusal only with no data beside it (`errText`, `message` and a trace id are none); beside data, `failureReason` and any field the SDK does not know included, it is the row above. |
| Success body past the limit (`max_response_size`, 8 MiB by default, or the request's `max_body`) | `Error::ResponseTooLarge`; reading stops and the rest is discarded (HTTP/1.1 closes the connection, HTTP/2 resets the stream), not retried. |
| Error body past 64 KiB | The first 64 KiB are kept, no message is parsed; classified by status as usual (a 5xx is still retried if allowed). |
| DELETE sent, then 502, 504 or no answer | No resend by default. The caller gets `Error::Api` or `Error::Transport` and checks the object. A crate may opt an endpoint into retries (corp-api's deletes are, and Open Banking's consent revoke and payment cancel; acquiring's `delete_card` and corporate's `cancel_signature` are not; a 404 on the repeat means done only where the path names one object). |
| Bank key rotated | Key cache refreshes once, then verifies again; inside the 30 s throttle a webhook naming the new key gets 503 and is verified on redelivery. A webhook signed with the retired key gets 401 once a fetch shows the bank's current key (no grace period). |
| Forged webhook flood | Verification fails (401); key refresh throttled to one per 30 s, and forged requests naming unknown key ids inside the throttle get 503. |
| Key fetch fails | The old key stays (`warn` event); with no key yet, 503 and the bank redelivers. The next fetch may start 5 s later. One that hangs is given up after 45 s, so the bank's repeat at 60 s gets a new one. |
| Own deduper's store down | `Error::Deduper`; the receiver answers 503 and the bank redelivers. A store has 2 s for an answer. A failed confirm still answers 200 (the event was processed), and the process remembers the event; a failed release leaves the claim until its lease runs out. |
| Two deliveries of one webhook at once | In one process the second waits for the first: a duplicate if it succeeded, processed if it failed. In two processes the second gets 503 (`InProgress`) while the first's lease holds. |
| Webhook handler dropped or process crashed mid-handler | Nothing is confirmed or released; the claim's lease (30 s) runs out and the bank's redelivery (60 s) is processed. |
| Webhook handler takes longer than its lease | A `warn` event. In the same process a redelivery waits for it; another process runs the event again at the same time, and the slow one's release (failure or panic) carries its own token and leaves the new claim alone. |
| Caller drops the future | Request cancelled; no background work left behind (a webhook claim expires with its lease). A relay's read of client-info goes on for at most 5 s. Relay deliveries already queued are sent by their target's task. |
| A relay target is down | Each event retried at +60 s and +600 s, then dropped for that target (`warn`, host only); at most 1024 waiting per target. |
| The app stops with relay deliveries queued | `Relay::shutdown(timeout)`: the receiver answers 503, the queue gets until the timeout, the rest is dropped and counted. Without it, they are lost with the process. |
| Another relay uses the state file (a restart where the old process still stops) | `build_async` waits up to 30 s, then `Error::StateFileInUse`; `build` returns it at once. A killed process holds nothing. |
| A relayed event comes back (handler failed, bank redelivers) | Processed again, not relayed again (the relay's record). |
| An old signed event replayed to a relaying receiver | Older than `max_event_age` (24 h): 200, not processed, not relayed. |
| A row of a list cannot be read | A page call: `Error::Decode` that names the row (`DecodeError::row`). A walk and `daily_report_rows`: `Err(Error::Row)` for it, and the other rows come; the list is then not complete ("Pagination"). `may_have_been_done()` is false. |
| A full statement page whose rows have no time that can be read | Its row errors, then `Error::Decode` as the walk's last item: nothing says where the next page starts. |
| A statement call fails mid-stream | The error is the stream's last item; the rows before it are correct, and a new stream can go on from the last row's time. |
| The bank repeats a grants cursor, or gives 100 000 pages | `Error::Decode` ends the walk after the grants before it; no endless loop. |
| 500 or more rows in one second | `Error::PageOverflow` ends the stream (some rows of that second may be missing); no endless loop. |
| A payment was created, but the answer has no readable `paymentId` | `Error::Decode` whose text says that the action may have been done; not sent again. |
| A readable answer without the data the call is for (`mono_id` on an access without permission `d`, `by_short_id` on a person's page) | `Error::MissingData`, not retried and not reported as undocumented behaviour. |
| Process restarts | Memory dedup state lost (documented); persistent `Deduper` is the user's (in `monobank-laravel`, `CacheDeduper` on a shared cache store), and its unfinished claims run out with their leases. |

## Tests

- Unit and property tests in each crate (money, currency, UUID, backoff,
  signatures round-trip).
- Every call that changes something: `tests/write_answers.rs` of its crate runs it through
  both clients against each kind of answer and checks the kind of the error, whether it says
  that the action may have been done (in its text and by `may_have_been_done`), the number of requests and the idempotency key. The
  rules are written once, in core's hidden `write_answers` (feature `__report-names`); a call
  of the source that is not in the table or among the reads fails the test.
- Every endpoint: a `wiremock` test that checks method, path, query, headers, body JSON
  and decoding of the spec's example answer.
- Cross-language vectors: the Go SDK (available locally) produces signatures, key ids,
  HMACs and decoded examples; the Rust tests pin them.
- Webhook receivers: valid, forged, rotated key, duplicate, oversized, stale.
- Live tests behind `#[ignore]` and env vars (`MONO_TOKEN`; acquiring:
  `MONO_ACQUIRING_TEST_TOKEN`, a test token, with the client in `Mode::Test`, and
  `MONO_ACQUIRING_TOKEN` for `live_statement_and_qr_list` and `live_receipt`; the latter
  also needs the opt-in `MONO_ALLOW_REFUND=yes-refund-real-money` because it takes a real
  payment and refunds it, and the `acquiring_split_live` example needs
  `MONO_ALLOW_SPLIT=yes-switch-split-on-for-good`, the `personal_payment` example
  `MONO_PAYEE_IBAN` and `MONO_ALLOW_PAYMENT=yes-ask-to-pay-real-money`, the installment examples
  `MONO_ALLOW_INSTALLMENT=yes-change-real-orders`, the `acquiring_receipt` example's `send`
  `MONO_ALLOW_RECEIPT_EMAIL=yes-email-a-real-receipt`; Open Banking: `MONO_OB_CERT`, `MONO_OB_KEY`, `MONO_OB_PSU_IP`),
  run by hand; never in CI, never committed. The `acquiring_axum` example is run by hand too: it
  needs `MONOBANK_ACQUIRING_TEST_TOKEN` (it reads no other token), the address of a tunnel in
  `MONOBANK_PUBLIC_URL` and `MONOBANK_ACQUIRING_WEBHOOK_PATH_SECRET`.
- Benchmarks (`criterion`): `cargo bench -p monobank-personal` decodes a generated 500-row
  statement page, one row and a webhook event (`crates/monobank-personal/benches/decode.rs`).
  Run by hand, on a quiet machine, before and after a change to a model; never in CI, whose
  shared runners make the numbers meaningless. CI only compiles them (`clippy --all-targets`).
- Fuzz targets (`fuzz/`, cargo-fuzz, nightly; plan in `plans/fuzz.md`): webhook and
  callback parsing and verification of every API, the corp-api token endpoint and receiver
  check, the relay's filter, request bodies and pull query, and the bank's answers as
  `Call::finish` reads them. Each target checks a property, not only "no panic" (a serde
  round trip, a report's size bound, no forged signature taken, a signed delivery always
  taken, no line break in a refusal, the pull query's fixed error order, a cursor round
  trip). The internals a target needs are reached through hidden hooks that only
  `cfg(fuzzing)` builds (`monobank_personal::__fuzz`, `Receiver::__fuzz_verify` of
  business). `.github/workflows/fuzz.yml` runs each target 30 s on pull requests that touch
  `crates/` or `fuzz/`, and 5 min weekly; a crash uploads its input. A crash is fixed in the
  crate with a regression unit test on that input, and the input joins
  `fuzz/corpus/<target>/`.

## Documentation

People and AI assistants learn the SDK from its docs (docs.rs, the source, this
repository), often without running anything. So the docs are part of the API, checked
like code.

Types that explain themselves:

- Newtypes for identifiers (`AccountId`, `InvoiceId`, `OrderId`, ...), made with
  core's `id_type!` (`#[no_debug]` for an id that is personal data, with a masking
  `Debug` written by hand), so a wrong id does not compile; enums instead of strings and `bool` flags; `Money` instead of bare
  `i64`; `jiff` types instead of integers for time.
- Required parameters are arguments or required builder fields: a request that the bank
  would reject for a missing field does not compile.
- Names follow the bank's concepts, in English (`Invoice`, `Hold`, `Statement`), and
  each item names its wire form.

What every public item's doc comment has:

- One summary line, then what it does in the bank's terms.
- For an API call: the HTTP method and path, a link to the official docs section, the
  rate limit if one is documented, and whether it is retried.
- `# Errors`: which `Error` variants, and which `ApiError` statuses/codes the spec
  lists, with what they mean.
- `#[doc(alias = "...")]` with the wire path and the bank's field or operation name
  (`"/api/merchant/invoice/create"`, `"invoiceId"`), so a search by what the bank's
  docs say finds the Rust item.
- Quirks found in practice (where the spec is wrong or silent), with where they come
  from ("observed", "community docs", "go-monobank-sdk").
- An example for each entry point (client constructors, the main call of each API,
  webhook receivers): a doc test that compiles (`no_run` where it needs the network).

Above the items:

- Each crate's root docs are a guide: what the API is for, how to get credentials, a
  complete first call, the typical flows (for acquiring: create, pay, webhook, refund),
  limits, and links to the items.
- The guides (webhooks, retries, rate limits, errors, money, testing) are on the
  documentation site (see "Site and Agent Skill"), not in the facade's rustdoc, so there is
  one place to keep right. The facade's root docs list the features and link to the site.
- `crates/monobank/examples/`: runnable programs, one per guide (see "Site and Agent
  Skill" below). They use the facade, as users do, and CI compiles them with everything
  else.
- `llms.txt`, `llms-full.txt` and `llms-small.txt`: generated by the documentation site
  from its English pages (see below), so they cannot drift from the guides. They link to
  docs.rs for the reference.

Examples in the docs of an endpoint written with `endpoints!` are copied into its pure,
async and blocking forms, so they must compile in each form and in each build (a build
with `blocking` alone has no async client, so an example that awaits it breaks there).
They go through the pure form (`calls::x(..)?` and what it sends), or keep the lines that
need a front-end behind hidden `# #[cfg(feature = "tokio")]` lines (not `ignore`, for
the reason given for the facade below).

Checked in CI: `missing_docs` and `clippy::missing_errors_doc` are warnings and CI denies
warnings; `cargo doc` runs with `-D warnings` (broken intra-doc links fail); doc tests
run with the tests.

The facade's modules exist only with their features, so its docs must hold for every
build of it, not only for `--all-features`. An example that names `monobank::personal`
carries hidden `# #[cfg(feature = "personal")]` lines, which compile it to nothing without
the feature (not `ignore`, which shows readers a warning mark and checks nothing). The
crate docs name modules in code font, not as links: a link to a module that is not
compiled in fails `cargo doc`. The `facade-features` CI job (`scripts/facade-features.py`)
runs `cargo test --doc` and `cargo doc` with the defaults, with no features, with each
feature alone, with the defaults plus each feature, and with all features (the one set that
compiles the examples needing two optional features, such as `acquiring` and `axum`, or
`webhooks_actix`); it
reads the features from the manifest, so a new one is covered.

`monobank-laravel` has the same rule (#191): its events, routes, receivers and
`CacheDeduper` exist only with their API's feature, so the crate docs, the `webhook`
module docs and the docs of items every build has (the config fields, the path
constants) name them in code font; an item behind a feature links freely to items of the
same feature. The `laravel-features` CI job runs the same script on it
(`facade-features.py monobank-laravel`).

### Languages

The bank is Ukrainian, so the project's front doors are Ukrainian by default, with English
alongside (decided 2026-12-16):

- **Ukrainian first, English next to it:** the documentation site (Ukrainian at the root,
  English under `en/`), the root `README.md` (Ukrainian) and `README.en.md`, and the same
  pair in every `crates/*/README.md`, which crates.io shows. Each file starts with a language
  line (`🇺🇦 Українська · [🇬🇧 English](README.en.md)` and the reverse), as in
  go-monobank-sdk.
- **English only:** rustdoc (doc comments, so docs.rs), `llms.txt` and its siblings, the Agent
  Skill, `AGENTS.md`, `CONTRIBUTING.md`, `ARCHITECTURE.md` and the plans. docs.rs has
  one language, and Rust users and AI assistants expect English there; the assistants read
  the English files best.
- Code in the examples (identifiers and comments) stays English on every page.

## Site and Agent Skill

The guides live in a documentation site, `site/` (decisions and reasons: `plans/docs-site.md`).

| Path | What it is |
|---|---|
| `site/` | A Starlight (Astro) site with its own `package.json` and lock file; Node 22 (`site/.nvmrc`). Cargo does not see it. |
| `site/src/content/docs/` and `…/en/` | The pages: Ukrainian is the root locale (default, served at the site root), English is under `en/`, with the same file names. Interface strings are in `site/src/content/i18n/{en,uk}.json`. |
| `site/theme/` | The theme: CSS custom properties (one accent variable), `locales.mjs` (the two languages, shared by both sites), `sites.mjs` (the two sites: addresses, repositories, which one is a rewrite of which; the Go copy changes only `current`), the Rust \| Go header switch, the language link, the theme button (`ThemeToggle.astro`, in place of Starlight's theme menu), and `route-data.ts` (head tags that depend on the language and on `sites.mjs`: `og:locale`, the link-preview picture, JSON-LD). It copies into the Go SDK's site as it is. |
| `site/scripts/endpoints.mjs` | Scans Rust method aliases and rustdoc before a site build, writes `site/src/data/endpoints-rust.json` (and a copy in `site/public/`, served at `/rust/endpoints-rust.json`) and joins the Go snapshot for the bilingual endpoint map and the English text files. Matches on API, HTTP method and path. Missing peers produce CI warnings. |
| `site/scripts/build-llms.mjs` | Writes `llms.txt`, `llms-full.txt` and `llms-small.txt` from the English pages (before every build, into `site/public/`). |
| `site/scripts/check-translations.mjs` | Lists pages where one language was changed in git after the other, and pages that exist in one language only. A warning, not a failure. |
| `site/scripts/check-llms-cyrillic.mjs` | Fails the site job when a page of the English `llms-full.txt` has 10 or more lines with Cyrillic: Ukrainian text leaked into an `en/` page. Counted per page, so the limit stays put as guides are added. |
| `crates/monobank/examples/` | The code of the guides. A page never holds typed-in code: it names a region, `<Example example="monobank/rates#convert" />`, and the build copies the lines between `// region: convert` and `// endregion` (nested regions allowed, markers stripped). A missing example or region fails the build. |
| `skills/monobank/` | The Agent Skill (`SKILL.md` and `references/`): which module for which task, the rules that are easy to get wrong, and short examples taken from the same regions. |
| `scripts/check-skill.mjs` | Fails when the skill names a type or method that is not in `crates/*/src`, or when a code block in it differs from the example it says it came from (`--fix` rewrites it). A grep, not a compiler: it catches invented names; the compiled examples catch misplaced ones. |

The endpoint map groups helpers with the call they wrap. Keep the full wire path as
the first path alias, and put the method, path and official link first in the call's
rustdoc. Check the generated docs.rs URLs against `target/doc` when adding a client
type. Until the crates are on docs.rs, `rustLink` in `site/lib/endpoints.mjs` links
to the source. At the first release change it to use `entry.docs` for published calls
and update both endpoint pages.

`site/src/data/endpoints-go.json` is a vendored snapshot of
[go-monobank-sdk v2.3.0](https://github.com/OlexiyOdarchuk/go-monobank-sdk/tree/v2.3.0)
(commit `7470f05e8a213c975ed92d89b45d3520153ff42d`). That release has no generated
map. To refresh it, compare the exported client methods and request builders of each
package with the new tag. Keep `api`, `method`, `path` (template without query),
`package` and `item` (the pkg.go.dev anchor). Include Go-only routes. Update
`goVersion` in `site/lib/endpoints.mjs`. Once Go publishes its own JSON,
use that snapshot instead. Run `npm run build` in `site/` and check the warnings and
pkg.go.dev anchors against the new tag.

Why the examples are in `crates/monobank/examples/`: they use the same crate as users,
`cargo clippy --all-targets` and `cargo test` compile them with no CI change, and the
facade's `[[example]]` entries with `required-features` skip an example whose feature is
off. Live examples read `MONO_TOKEN` from the environment and print no personal data, with one
exception: `statement_csv` writes the descriptions of a statement to stdout, because an export
is for that. Nothing else leaves it: no token, no account id, no description in stderr or in
an error message.

One exception: the Laravel for Rust guide shows `crates/monobank-laravel/examples/guide.rs`
(`<Example example="monobank-laravel/guide#app" />`), because its code needs the `laravel`
crate, which the facade does not depend on. It is compiled the same way and never run (it
would start a web server). The guide names the tested `laravel-rust` version, as
the by-hand handlers in the receivers' docs do; a new minor of `laravel-rust` is a re-check
of all of them (`scripts/laravel-watch.py`, below).

`.github/workflows/site.yml` builds the site and runs the checks on pull requests that
touch the site, the examples, the skill or the code (the site build checks every internal
link). Deployment to GitHub Pages is in the same file but runs only when the repository
variable `DEPLOY_SITE` is `true` (and Pages' source is "GitHub Actions"): off until 0.1.0.

Address (decided 2026-12-16): one host for both SDKs, `https://monobank.ishawyha.dev`, with
this site under `/rust/` and the Go site under `/go/`. A Cloudflare Worker on the host serves
a shared hub page and `robots.txt` at `/` and proxies each path to the GitHub Pages build of
its repository. The pages reference `/rust/...`, so the GitHub Pages address alone does not
work, by design. Every address the site writes comes from `site/theme/sites.mjs`; the links
inside the pages are written with the base (`/rust/...`) because the link validator wants
absolute paths. The Worker is described under "Address and edge" below.

npm packages (all build-time; the published site ships no JavaScript of its own beyond
Starlight's):

| Package | Why |
|---|---|
| `astro`, `@astrojs/starlight` | The site generator and the documentation theme: sidebar, search (Pagefind, in the browser), i18n, dark mode, code blocks. |
| `starlight-links-validator` | Fails the build on a broken internal link or anchor. |

The pictures are the SVGs of `assets/brand/` (credits in `assets/brand/CREDITS.md`, shown
on the About page); `site/scripts/prepare.mjs` copies them on every build, so the site
holds no second copy. The pages use the `*-bare-light.svg` and `*-bare-dark.svg` variants,
with no plate behind the characters: a black card on the light theme, a white one on the
dark theme (the header logo through Starlight's `logo: { light, dark }`, the home page
through the hero's `image: { light, dark }`, other pages through
`site/src/components/Picture.astro`). The favicon is written by the same script from
`<sdk>-courier-bare.svg`: cut to a square around the character so it reads at 16 px, with
a `prefers-color-scheme: dark` rule that makes the card white. The link-preview pictures (1200x630) are rendered from the same SVGs
with headless Chrome by `npm run make-og` and committed, because chats and social networks do
not read SVG: `site/public/og-rust.png` and `og-go.png` (the courier with its signal and
motion lines, the name, one line; the site picks `og-<sites.current>.png`) and
`og-pair-uk.png` and `og-pair-en.png` for the "Rust and Go" page (`ogImage: pair` in its front
matter), the same on both sites.

Type (maintainer, 2026-12-17): Geologica for headings, text and interface, Roboto Mono for
code. Geologica is the family monobank.ua sets its own pages in, so the SDK's pages feel
familiar to people who know the bank. They do not pass as the bank's site: the palette, the
couriers and the "unofficial" line in the footer say whose they are. Geologica has full
Cyrillic (`ґ є і ї` and both apostrophes), and Roboto Mono has Cyrillic, a slashed zero
and a clear 1, l and I, which matters for ids, order codes and tokens. Geologica is wide and
heavy in running text, so the hub sets text and headings in 400 and small labels and links in
500; nothing is 600. Both are SIL OFL 1.1 without a Reserved Font Name and self-hosted from
`assets/fonts/` (sources, versions, hashes and how the files were cut in its README); the
Worker serves their licence texts next to them at `/fonts/`. No page loads a font from
another host. Only the hub uses them today; the two docs sites are still to take the same
files at build time.

`llms.txt` and its siblings are English whatever the default language is, so they are built
by `site/scripts/build-llms.mjs` from the English page sources, not by the
`starlight-llms-txt` plugin, which takes the default language's pages. The script understands
a small subset of MDX and fails on anything else (see its header), and the text says that the
pages are not the bank's documentation.

### Address and edge

The documentation lives at one host, `https://monobank.ishawyha.dev` (decided
2026-12-16): the Rust site under `/rust/`, the Go site (go-monobank-sdk) under `/go/`, and
a small shared hub page at `/` (Ukrainian) and `/en/` (English).

- Each site is built with base `/rust/` or `/go/` and published to its repository's GitHub
  Pages (`olexiyodarchuk.github.io/monobank-rs/`, `…/go-monobank-sdk/`). Opened there
  directly, its links point at the host above.
- A Cloudflare Worker, `monobank-docs` (`edge/`, plain JavaScript, no dependencies), owns
  the host through a Workers custom domain. It proxies `/rust/*` and `/go/*` to GitHub
  Pages (GET and HEAD only; no cookies or `Authorization` upstream; redirects rewritten so
  a visitor never lands on github.io; the sites' own 404 pages pass through), serves the hub
  from Workers static assets, and writes `/robots.txt` and `/llms.txt`, which only the root
  of a host can serve. Every response carries HSTS, `nosniff`, `Referrer-Policy`,
  `Permissions-Policy`, `X-Frame-Options: DENY` and a CSP that Starlight and Pagefind work
  under. Caching: `/_astro/` a year, pages five minutes, the hub's `/fonts/` a week, the rest
  as GitHub Pages says;
  upstream requests carry no query, `Range` or conditional headers, so the edge caches whole
  responses only and a random query cannot bypass it.
- The hub has a theme button like the docs': one round button in the header that shows
  a sun on the light theme and a moon on the dark one, and a click switches to the other
  theme (maintainer, 2026-12-17; there is no menu and no "Auto" entry). `edge/hub/theme.js`, a
  blocking script of the page's own origin, applies the theme before the first paint, so
  the CSP stays as it is. The choice is kept in `localStorage` under Starlight's key
  `starlight-theme` (`light` or `dark`; an empty string or nothing means follow the system,
  and the page follows the system as it changes until a click) and `data-theme` on
  `<html>` holds the resolved theme, so a choice made on the hub also applies under `/rust/`
  and the other way round. The docs' `site/theme/ThemeToggle.astro` replaces Starlight's
  `ThemeSelect` with the same button and the same rules. Without script the page follows the
  system theme and offers no button; with it, the button keeps its place in the header but
  is shown only once `hub.js` has wired it. The favicons tell the three places apart
  (maintainer, 2026-12-17): the hub shows the passing picture
  (Ferris, the card, the gopher; `assets/brand/passing-air-favicon.svg`, the black card in
  every browser theme), the Rust site Ferris, the Go site the gopher.
- The switch `GO_SITE_LIVE` (a variable in `edge/wrangler.toml`, `"false"` until the Go
  site is published) decides whether `/go/` is proxied or redirects to the Go repository's
  README, and whether robots.txt and llms.txt name the Go site.
- `mono.ishawyha.dev` (maintainer, 2026-12-17) is a second custom domain of the same
  Worker: every request there, whatever the method, gets a 301 to the same path and query on
  `monobank.ishawyha.dev`, so nothing is served twice.
- `POST /report/v1` (`edge/src/report.js`, #127) takes the SDKs' reports of
  undocumented behaviour: every part checked against the closed vocabulary (400
  otherwise), the signature computed by the Worker, no IP or other identifier stored, a
  per-sender limit in the memory of each running instance. A request only stores the report;
  an hourly cron is the only place that asks GitHub for anything, because KV has no atomic
  counter. It opens one issue per signature with a fine-grained token (Issues: write on the
  two repositories only, a Worker secret), labels `undocumented behaviour` and `autoreport`,
  title and body written from the checked parts, at most 5 new issues a UTC day; repeats
  rewrite the days and versions in the body, never a comment. When a run cannot tell whether
  an issue was opened, it leaves the report for a person rather than ask twice. At most 100
  reports wait; past that, and without the token or the KV binding, the answer is 503. The
  steps and the failures are in `plans/autoreport.md`.
- The maintainer deploys the Worker by hand from `edge/` with wrangler. CI runs only its
  tests (`.github/workflows/edge.yml`); no Cloudflare token or other secret is in either
  repository (the report endpoint's GitHub token lives only in the Worker's secrets). Deploy, the Go switch and rollback: `edge/README.md`.

### Search and link previews

- Every page has its own title and description (120 to 160 characters, written for what a
  person searches: the API and the task), one `h1`, and headings that say what the section
  covers. The sidebar keeps the short names (`sidebar.label`).
- Starlight writes the canonical URL, the `hreflang` alternates for `uk` and `en` with
  `x-default` (the Ukrainian root), `og:title`, `og:description`, `og:site_name` and the
  sitemap link from `site`, `locales` and the front matter; `sitemap-index.xml` is built in
  `dist/`. `site/theme/route-data.ts` adds `og:locale` as `uk_UA`/`en_US` with the other as
  `og:locale:alternate`; `og:image`, `twitter:image` and their alt texts (the site's picture,
  or the pair picture on a page with `ogImage: pair`; the alt texts are strings of the i18n
  files). Each documentation page has one JSON-LD block with a `TechArticle` from
  its title, description, language and site. On both home pages the same graph includes
  `SoftwareSourceCode` with `relatedLink` to the other SDK's home page. The two SDKs are
  equals (maintainer, 2026-12-17). The site build checks the rendered JSON-LD.
  `<title>` is "page | monobank-rs", without the site's name when the page title
  already holds it or when it would make the title longer than 60 characters.
- The Worker serves `/sitemap.xml` with both hub pages and their language alternates.
  `/robots.txt` lists that sitemap, `/rust/sitemap-index.xml` and, once `GO_SITE_LIVE`
  is on, `/go/sitemap-index.xml` separately. Google rejects nested sitemap indexes.
  The sitemaps can also be submitted by hand in Google Search Console.
  To prove ownership there, set
  the repository variable `GOOGLE_SITE_VERIFICATION` to the token Search Console gives;
  `site.yml` passes it into the build and the pages then carry
  `<meta name="google-site-verification">`. Unset or empty, nothing is written.

## Tooling

- Editors: `.editorconfig` (UTF-8, LF, a final newline, no trailing spaces; 4 spaces for Rust,
  Python and TOML, 2 elsewhere), as `rustfmt` and the files already have it. Markdown, SVG and
  the vendored font licences keep their trailing spaces.
- Rust edition 2024; MSRV the lowest the dependencies allow, checked in CI.
- Coverage: `.github/workflows/coverage.yml` runs the workspace tests under `cargo llvm-cov` and
  writes the coverage per crate, and the files with the most uncovered lines, to the job summary
  (`scripts/coverage-summary.py`). No secret or outside service; not a required check, no minimum
  yet. Doc examples are not counted.
- Lints for every crate (workspace `[lints]`): `unwrap_used`, `expect_used`,
  `clone_on_ref_ptr` warn; `unsafe_code` forbid; `missing_docs` warn on public items. CI
  runs clippy with `-D warnings`.
- Spelling: `typos` (`_typos.toml`, `.github/workflows/typos.yml`) checks code, docs and the site
  on every pull request. A misspelling is fixed; an exception is only for a real word the
  dictionary lacks (a name from the bank's API or a standard) and carries a comment.
- CI: fmt, clippy (all features and no default features), tests (Linux, macOS, Windows),
  `cargo doc` with `-D warnings`, the facade's doc tests and docs under each feature set,
  MSRV, `cargo deny` (licences, advisories), weekly spec drift job. `scripts/spec-drift.py`
  downloads the specs into `specs/` (git-ignored, for reading while working) and compares
  their hashes with `specs/checksums.json` (committed).
  The acquiring pages of the portal are pinned one by one as `acquiring-portal/<page>`:
  their text (not the markup around it) is saved in `specs/acquiring-portal/`, and a page
  that appears or disappears in the portal's navigation counts as a change. The pages for
  AI tools (`dev/ai-tools`) are not API documentation and are left out. The Покупка
  частинами pages (monobank.ua/api-docs/chast) are pinned the same way, as
  `chast-portal/<page>`, and saved in `specs/chast-portal/`. `scripts/endpoints.py`
  (CI's endpoints job) checks that every link to a page of the acquiring or chast section
  (in the crates, the site, the skill, the plans and the top-level documents) names a
  page pinned in `specs/checksums.json`, so a dead "Official docs" link fails CI. The
  check reads only the pins; the job downloads the specs for its other checks. The page text
  leaves out response schemas, samples and nested request objects, so the spec the pages
  are rendered from (`v2412`, which the portal ships inside its JavaScript as
  `openapi-data-*.js`, reached by following the imports from the page) is pinned too, as
  `acquiring-portal`, and saved in `specs/acquiring-portal.json`. It is picked by
  `info.title` and one path, never by file name or version, read as data by a small
  literal parser (the bundle is never run), and hashed canonically with whole numbers as
  integers, as go-monobank-sdk does, so both SDKs pin the same hash. The portal's
  `monobank` section (monobank.ua/api-docs/monobank; today only `GET /bank/currency`, the
  place the personal API's docs would appear if the bank moved them) is pinned the same
  way, as `monobank-portal` (`info.title` "Monobank open API" and the path
  `/bank/currency`), saved in `specs/monobank-portal.json`. The script's tests
  (`scripts/test_spec_drift.py`) run in the spec drift workflow.
  A weekly `laravel-rust` watch job
  (`scripts/laravel-watch.py`, `.github/workflows/laravel-watch.yml`) asks crates.io for a
  stable version in a newer line than the one `monobank-laravel` depends on (a 0.N minor
  while `laravel-rust` is 0.x, a major from 1.0) and opens one issue per line, titled
  "laravel-rust 0.N is out: check monobank-laravel", that links the new version's
  `docs/upgrade.md`. An issue of that title, open or closed, stops a second one. A pull
  request or a manual run only reports, unless the manual run has `open_issue` set
  (`--open-issue` is what opens). The workflow's `check` job (`contents: read`) runs the
  script's tests (`scripts/test_laravel_watch.py`) and a dry run on every trigger; the
  `open` job (`issues: write`) runs only on the schedule or such a manual run.
- Licence: MIT OR Apache-2.0; LICENSE-MIT keeps the Go SDK's copyright lines.
- Workflow security: `zizmor` (`.github/workflows/actions-audit.yml`) audits the workflows and
  `dependabot.yml` when they change and weekly, and fails on a finding. Every action is pinned
  to a commit that is on a branch or tag of its repository, with the version in a comment; every
  checkout sets `persist-credentials: false`.

### Release checks

The SDK crates pin internal dependencies to exact versions. The corporate client uses
the personal crate's hidden statement pager, which may change in a minor release.
Laravel keeps its own version and uses only the facade's public API, so it has an
ordinary caret requirement on the facade's release line (`1.0` once that is released),
and a later SDK minor reaches its users without a new Laravel release. A release
collects one fragment per pull request. [RELEASING.md](RELEASING.md) covers manual first publication and
the protected `release` environment for GitHub OIDC on later tags.

The CI job `required` checks the results of every other job in `ci.yml`. Those include
a workspace publish dry run, `cargo hack` for isolated facade features, a native TLS
dependency check, and a stable docs.rs-style build. A weekly workflow updates the
lockfile in a disposable checkout, runs tests and opens an issue on failure.

`scripts/endpoints.py` compares the paths of the six specs, of the acquiring spec the
portal ships in its JavaScript (`acquiring-portal.json`; `monobank-portal.json` for
personal) and the acquiring portal slugs
with path aliases per API crate. A spec is checked only while the downloaded copy
matches its pin in `specs/checksums.json`, and the portal slugs come from the pinned page
names. A changed or unreachable spec gives a warning, not a failure: drift belongs to the
spec drift workflow. A path the SDK leaves out on purpose is listed in `EXCLUDED` with
the reason. The two public paths also in the corporate spec are checked in personal.
This covers paths, not verbs or query parameters. PyYAML
(`python3 -m pip install PyYAML==6.0.3`, CI and local tooling only) reads the
corp-api spec with `safe_load`. Run `python3 scripts/test_release.py` and
`python3 scripts/endpoints.py` after downloading the specs.

## How the work is done

Issues first (template: What and why / Design / Acceptance criteria / Where to look /
Dependencies), then one branch and pull request per issue, one independent review per
branch, merge when every CI job is green. See `plans/roadmap.md` for the issue list.
