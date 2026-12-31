# Laravel packages for monobank-rs and go-monobank-sdk

Status: draft for the maintainer, 2026-12-17. Wanted in 1.0.0 (maintainer, 2026-12-17).
Replaces the design part of #38; #69 (docs fixes) stays as it is and comes first.
Checked against the source of `laravel-rust` pinned in `Cargo.lock` (Rust 1.99) and its
bundled docs (`docs/packages.md`, `routing.md`, `csrf.md`, `events.md`, `tasks.md`,
`testing.md`). Laravel Go facts come from `.claude/research/sdk-practices-and-laravel.md`.

## 1. What the app gets

A crate `monobank-laravel` with one `MonobankServiceProvider`. Without it, an app writes
its own config struct, singletons, webhook handlers, status mapping and CSRF exclusion.
With it:

```rust
// src/app.rs
Application::configure()
    .with_providers(|p| { p.add(monobank_laravel::MonobankServiceProvider); })
    .with_routing(|routing, _| { routing.routes(monobank_laravel::webhook::acquiring_routes); })

// a handler and a listener
pub async fn balance(mono: Inject<monobank::personal::Client>) -> laravel::Result<String> { .. }

#[listener]
pub async fn paid(event: Event<monobank_laravel::AcquiringWebhook>) -> laravel::Result<()> { .. }
```

- **Config** (names decided by the maintainer, 2026-12-17). A `#[derive(Section)]`
  struct, every field optional, prefix `MONOBANK_`, one variable per API and credential,
  so one app can use acquiring and the personal API (jars) side by side:

  | API | Variables | Client built with |
  |---|---|---|
  | personal | `MONOBANK_PERSONAL_TOKEN` | `personal::Client::new(token)` (`X-Token`) |
  | acquiring | `MONOBANK_ACQUIRING_TOKEN` | `acquiring::Client::new(token)` |
  | business (corp-api) | `MONOBANK_BUSINESS_TOKEN` | `business::Client::new(token)` (`X-Token`) |
  | installment | `MONOBANK_INSTALLMENT_STORE_ID`, `MONOBANK_INSTALLMENT_SECRET` | `installment::Client::new(store_id, secret)` |
  | corporate | `MONOBANK_CORPORATE_KEY_FILE` (PEM path) | `CorporateKey::from_pem_file`; no key id variable, `key_id()` computes it from the key, so a second variable could only disagree |
  | Open Banking | `MONOBANK_OPENBANKING_CERT_FILE` (QWAC chain PEM, leaf first), `MONOBANK_OPENBANKING_KEY_FILE` (the leaf's unencrypted key), `MONOBANK_OPENBANKING_ENVIRONMENT` (`production` by default, or `stage`), optional `MONOBANK_OPENBANKING_ROOT_CERT_FILE` (a private CA of a test host; production needs none) | `openbanking::Client::builder(environment).identity(cert, key)`, `.trust_only_root_certificate(..)` when set (it replaces the system's roots) (#75). No token: the bank knows the app by its certificate. The test-certificate desk (`CertificateDesk`) takes no credentials and is a one-off step, so it gets no variable |

  No variable falls back to another. The acquiring test token (from api.monobank.ua) is
  the personal API token, but the package never reuses `MONOBANK_PERSONAL_TOKEN` for
  acquiring, and the app refuses to start when `MONOBANK_ACQUIRING_TOKEN` equals it
  (`plans/acquiring-test-mode.md`, decision 3). The test token gets its own
  `MONOBANK_ACQUIRING_TEST_TOKEN` with the acquiring test mode (decision 2, #94): the
  client it gives is built with `Mode::Test`, both acquiring variables set stops the
  start, and the variable set while `APP_ENV` is `production` logs a warning at startup,
  the app still starting (maintainer, 2026-12-17; go-monobank-sdk does the same). Tokens
  are held as `Secret`, so `Debug` stays masked; this needs `impl FromStr for Secret` in
  `monobank-core` (`Section` parses through `FromStr`).
- **Clients** as `app.singleton`s, each only when all its variables are set.
  **Receivers** whenever their feature is on, built from the client in the container
  (review of #97), so an app's own client serves the routes. The personal receiver's
  client is `monobank::personal::PublicClient`, registered with the `personal` feature
  (no token) and fetching the bank's key (#186). The app can replace any of
  them in `with_services` (tests do, see 4).
- **Webhook routes**, one line in `app.rs`: a function per API (`acquiring_routes`
  and the rest; `webhooks` mounts every enabled API's), each route with a 1 MiB
  `LimitBody`: `POST /webhooks/monobank/personal/<secret>`
  (plus `GET`, which the spec says the bank calls before it accepts the URL; monobank's
  support said on 2026-12-23 that it sends none),
  `/acquiring/<secret>`, `/installment`. They go in `routing.routes(..)`, the group-less route file, not in
  `api`: no session, no CSRF, and none of the app's own `api` middleware (Laravel's
  middleware guide adds a bearer-token check to `api` as its example, which would
  answer the bank 401). This is where Laravel's routing guide puts webhooks too.
- **Path secret** (maintainer, 2026-12-17, #107; the same names in go-monobank-sdk).
  The personal and acquiring routes end in a secret segment, so the address is one
  outsiders cannot guess: `MONOBANK_PERSONAL_WEBHOOK_PATH_SECRET` and
  `MONOBANK_ACQUIRING_WEBHOOK_PATH_SECRET`, at least 32 characters of
  `A-Z a-z 0-9 - _`, held as `Secret`. There is no second way to set the address. The
  route is mounted as `.../{secret}` with a route middleware that compares the segment
  (the time depends only on the expected length) and answers 404, the same for every
  wrong segment, before the body is read; so `route:list` and the route pattern show
  `{secret}`. laravel-rust still records the request's path, secret included, in
  every log line written during the request (`request.path`; also 5xx error reports and
  sync listeners' logs), in the `debug` access line and in OTel's `url.path`, as any
  proxy does; the docs name these places. Boot fails
  when the variable is set but not of that form, or missing while the route is mounted,
  naming the variable. A malformed one stops the start even when its route is not
  mounted, as a blank token does (maintainer, 2026-12-17; Go does the same). `webhook::personal_path(&secret)` and `acquiring_path` give the
  full path, as a `Secret`, for `set_webhook` and `webHookUrl`. Installment keeps
  `/webhooks/monobank/installment`: its callback is signed with the store's own secret.
  A handler the app mounts at a path of its own is at the address the app chose: no
  secret is checked there, and the docs recommend a random segment. The mount functions
  use their own handlers (`personal_at_secret_path`), so the boot check tells the two
  apart through `url::route`.
- **Handler.** It takes `webhook::RawDelivery`, not `laravel::http::Request`: Laravel
  answers 400 before the handler for a body that is not JSON while sent as
  `application/json` (#192). The extractor reads the bytes with the `Content-Type` set
  aside, so the route's `LimitBody` still holds (multipart is 400; a body that breaks off is 408
  on the corp-api route, #206, and 400 on the others), `receiver.handle(..)` run in `laravel::task::spawn` (not `tokio::spawn`,
  which loses the app context that `event::dispatch` needs), so a bank that hangs up
  does not stop processing halfway. Errors go out as
  `laravel::Error::new(e.status(), e)`: 401 forged, 400 bad body, 413 too large,
  503 key unavailable or in progress, 500 when a listener failed. The error of a failed key
  fetch, deduper or token lookup goes to Laravel without its source (#202, #209), so its log
  holds no connection details; a receiver's `on_rejected` gets the whole error.
- **Events.** The closure calls `laravel::event::dispatch(AcquiringWebhook(event))`.
  A listener's error releases the claim and answers 500, so the bank's retry runs it
  again. A `#[listener(queued)]` returns as soon as the job is queued, which keeps the
  answer within the bank's 5 s; the guide recommends it for slow work.
- **Errors in controllers.** `errors.status::<monobank::Error>(502)`: a bank failure is
  an upstream failure, not the app's own 500. The app overrides it in `with_errors`.
- **Boot checks**, no network calls. A `MONOBANK_*` variable of the process that is not
  valid UTF-8 stops the start (#440; `vars_os`, since laravel-rust's `Env` leaves it out);
  not under `APP_ENV=testing`, and only a warning when the app's `Env` does not look like the
  process's. The app does not start when a mounted route needs
  a client whose variables are missing (the error names the variable, for example
  `MONOBANK_ACQUIRING_TOKEN is not set`), when no listener takes its event (the events would be confirmed and lost;
  `event::has_listeners` exists, whether it works inside `boot` is still to check), or
  when a token is empty.
- **Command** `monobank:webhook [url]`: calls `set_webhook` for personal; without `url`
  it builds the URL from `APP_URL` and `webhook::personal_path` (with the secret), or the
  path of a handler the app mounted at its own path. As built (#87): a missing client or
  an unmounted route exits with status 1 and a message naming what is missing, sending
  nothing; the output has the address's origin only, never the path (it holds the
  secret), and the path is removed from the bank's refusal text, which may repeat it.
  Registered as a command struct with `app.commands().add`: a `#[command]` function found
  by `app.discover` rests on linker sections, and a build that links differently lost it
  (review of #137). The origin is read with `url::Url`; a built URL that is not `https` is
  refused naming `APP_URL`.
- **The corp-api route** (#91, after the receiver of #65). `POST
  /webhooks/monobank/business`. The `signingSecret` is a variable
  (`MONOBANK_BUSINESS_WEBHOOK_SIGNING_SECRET`, and while it is replaced the old one in
  `MONOBANK_BUSINESS_WEBHOOK_PREVIOUS_SIGNING_SECRET`, which stops the start without the current
  one or equal to it, #438); the access tokens come from a token
  endpoint, the package's (below) or the app's, whose tokens the app registers as
  `BusinessWebhookTokens`, and the provider builds the receiver. Decided by the maintainer,
  2026-12-23: these names and the provider building the receiver with the shared deduper;
  `webhooks` turns the route on only when both the secret and `BusinessWebhookTokens` are
  there, so an app that takes no corp-api webhooks starts as before (404 there, one `info`
  line). One of the two without the other stops the start. An app's own receiver counts as set
  up (2026-12-23, the implementer's extension; the maintainer may overrule).
- **The token endpoint** (#248). `POST /webhooks/monobank/business/token`, served by a
  `monobank::business::webhook::TokenEndpoint` singleton the provider builds from
  `MONOBANK_BUSINESS_WEBHOOK_LOGIN` and `MONOBANK_BUSINESS_WEBHOOK_TOKEN_SECRET` (and a
  previous pair while the secret is replaced); its `active_tokens()` are the default
  `BusinessWebhookTokens`. The start asks each pair for its problem
  (`TokenCredentials::problem`) and names the variable; the endpoint's `build` checks the
  pairs again when the singleton is built.
  Answers as `TokenEndpoint::into_router`, except the 413 for a `Content-Length` over
  64 KiB and the 405, which Laravel gives first; a 413 or 408 from reading the body goes
  through `refuse_too_large` and `refuse_incomplete_body`, so `on_rejected` sees it (#322).
- **Deduper** (#89; in 1.0, maintainer, 2026-12-23). `CacheDeduper` on Laravel's cache:
  the claim is an atomic lock held for the receiver's lease, its owner the claim's token;
  the lock first, then the done key is read under it (a claimant that was refused reads it
  too, since a confirm leaves the lock to run out); `release` is the lock's release by
  owner; `confirm` writes the done key for 24 h (`window`). Keys are named by a SHA-256 of
  the webhook's key, which holds account ids, and the cache logs key names. A store
  failure is `Error::Deduper` (503). The provider's receivers take it when the default
  store is shared: any but `memory` and `discard`. A failover store is resolved to its
  first store by name and the deduper takes that one (the failover repository keeps locks
  in the first store but lets values fall over, so a redelivery could miss the done key;
  review of #183). A window under 12 minutes (the bank's redeliveries span about 11) is
  refused. Otherwise the receivers keep their `MemoryDeduper`. No config switch: an app
  registers its own receiver to choose another store. On a deploy, requests in flight
  finish (`SERVER_SHUTDOWN_TIMEOUT`); a claim cut off anyway runs out with its lease (30
  s), before the personal bank's next delivery (60 s). `laravel-rust` gives no hook that
  would need releasing claims on shutdown: the lease covers it.

Corporate and Open Banking are in the provider too (#90), under the variable names above.
Each client is made from files that the boot reads (no network): a client is registered
when `MONOBANK_CORPORATE_KEY_FILE`, or both `MONOBANK_OPENBANKING_CERT_FILE` and
`MONOBANK_OPENBANKING_KEY_FILE`, are set; the boot asks the container for it, so a file
that is missing, unreadable or not a usable key or certificate stops the start with a
message naming the variable (and the path) and never quoting the file. Setting
`MONOBANK_OPENBANKING_ENVIRONMENT` or `MONOBANK_OPENBANKING_ROOT_CERT_FILE` without the
certificate and key is a half of a config and stops the start like a lone certificate
does; the environment is exactly `production` or `stage`. A relative path is relative to
the app's base path (`app.config().app.base_path`, as laravel-rust reads its own files),
not to the working directory; an absolute one stays. The files are read as UTF-8 into
buffers that are wiped (`zeroize`), and the Open Banking client is built once from the
certificate, key and root certificate together. A private key file readable by the group
or others is a warning at startup, not an error (maintainer). A client the app registers itself in
`with_services` replaces ours, and its files are not read.

## 2. Packaging

- `crates/monobank-laravel`, a workspace member with `rust-version = "1.99"` (the exact
  number `laravel-rust` declares). It depends on `laravel-rust` without default features
  and on the facade `monobank` with its features forwarded
  (`acquiring = ["monobank/acquiring"]`), so `Inject<monobank::acquiring::Client>` is
  the same type in the app.
- **Features: every API opt-in** (maintainer, 2026-12-17). `default = ["rustls"]` only;
  the app lists its APIs (`features = ["acquiring"]`), and gets their clients and webhook
  routes and nothing else.
- **Version.** Its own line that follows `laravel-rust`'s minor. Every 0.x minor of the framework may break (0.2.0,
  0.3.0 and 0.4.0 all did, within 17 days; 0.5.0 needed no code change here), and our public types implement its
  traits, so each new minor is a new minor of ours. Lockstep with the SDK would force
  monobank 2.0 at every Laravel minor. It is published by the same release run, right
  after the facade. A weekly job (like spec-drift, `.github/workflows/laravel-watch.yml`) opens an issue when a new
  `laravel-rust` minor appears, linking its `docs/upgrade.md`.
- **Separate crate, no facade feature** (maintainer, 2026-12-17). The app adds
  `monobank-laravel` directly. While `laravel-rust` is 0.x, a `monobank = { features =
  ["laravel"] }` would put a 0.x framework into monobank's 1.x promise: a `cargo update`
  that moves the feature to a new `laravel-rust` minor breaks an app on the previous minor (two
  `ServiceProvider` traits). Once `laravel-rust` reaches 1.0, the facade can get a
  `laravel` feature that re-exports `monobank-laravel`; adding a feature and a re-export
  breaks nobody, and apps that depend on `monobank-laravel` directly keep working.
- **CI.** Checked on 2026-12-17 in a copy of the workspace with the crate added: the
  lockfile only gained packages (no shared version moved), `cargo deny` licences and
  sources pass, and `cargo +1.88 check --workspace --all-features` fails as expected
  (`laravel-rust` needs 1.99, its dependency `encodify` 1.89). The `msrv` job becomes
  `cargo check --workspace --exclude monobank-laravel --all-features --locked`, which
  passed on 1.88. If the facade ever gets the feature, the job splits: `--exclude
  monobank --exclude monobank-laravel --all-features`, then `-p monobank --features
  "$F"`, where `F` is every facade feature except `default` and `laravel`, read with
  `cargo metadata | jq` so a new feature is never forgotten (also passed on 1.88).
  Stable jobs (clippy, test, doc) build it with `--all-features` as they are; they get
  about 150 more crates to build.

## 3. Go mirror (for go-monobank-sdk; description only)

A separate module like `otelmonobank`: directory `laravelmonobank/`, path
`github.com/OlexiyOdarchuk/go-monobank-sdk/laravelmonobank`, `go 1.27` (Laravel Go
needs it; the main module stays on 1.26, so the new module is not in `go.work` and has
its own CI job with Go 1.27 and `GOWORK=off`). It exports
`Register(*laravel.Registrar) error`, listed by the app in `bootstrap.Options.Packages`,
and does the same as the Rust provider: config from the same `MONOBANK_*` variables (no fallback between them),
clients, `route.Handle("POST /webhooks/monobank/...", handler)` outside CSRF, boot
checks. Bank errors have a `StatusCode` field, not the `StatusCode() int` method Laravel
Go looks for, so the package maps them itself. Tags `laravelmonobank/v0.Y.Z`, `Y`
following Laravel Go's minor, for the same reason as in Rust.

## 4. Tests

In `crates/monobank-laravel/tests/`, with `#[laravel::test(app = create)]` and an app
built by `Application::configure().for_testing(env!("CARGO_MANIFEST_DIR"))`. Each test
replaces the receiver singleton in `with_services` with one whose key comes from a
wiremock server, so no test calls the bank. Laravel's test requests send
`Sec-Fetch-Site: same-origin`, which CSRF lets through, so every webhook test sends
`sec-fetch-site: cross-site` like the bank, or a passing test would prove nothing.

- signed delivery: 200, the listener ran once; the same delivery again: 200, not run;
- unsigned or wrong signature: 401 (not 403, not 500); body over the limit: 413;
- listener error: 500, then the redelivery is processed;
- `GET` on the personal route: 200;
- control: the same handler in the `web` group gets 403, so the 401 above is ours;
- boot fails for a mounted route without config or without a listener.

Signers come from `monobank-testkit` (#14) or, until it lands, a test key in the test.

## 5. Issues, size, order

Sizes are guesses in agent working days, without review rounds.

1. #69, docs fixes (exists). Small.
2. Crate skeleton: provider, config, singletons, boot checks, error status, `FromStr`
   for `Secret`, CI change. 1 to 2 days.
3. Webhook routes and events for personal, acquiring, installment, with the tests.
   2 to 3 days.
4. `monobank:webhook` command. Half a day.
5. Guide page, README, home page line, weekly version watch. 1 day.
6. Deduper on Laravel cache locks. 1 to 2 days.
7. Go module, in go-monobank-sdk. 2 to 3 days.

Order: 1, 2, 3, then 4, 5 and 7 in parallel; 6 last. 1.0.0 needs 1, 2, 3, 5 and 6 (#89). Can
slip to 1.x: 4; corporate and Open Banking in the provider (#90) came after 1, 2
and 3. A new `laravel-rust`
minor during the work costs a port of a few hours; the small surface above keeps it so.

## 6. Open questions

1. **Version line.** Recommendation: follow `laravel-rust`'s minor. Other ways:
   an own 0.x line with a compatibility table, or lockstep 1.x (see section 2).
2. **Routes by one line or by the provider itself?** Recommendation: the explicit line.
   Laravel registers providers explicitly so the startup stays visible; a provider that
   opens public URLs because a token is set would surprise.
3. **Deduper in 1.0.** Decided: the cache-lock deduper is in 1.0 (maintainer,
   2026-12-23; section 4).

## 7. As built (#88)

- **Guide.** One page per language, `site/src/content/docs/guides/laravel/monobank-laravel.mdx` and
  `en/guides/laravel/monobank-laravel.mdx`, in a sidebar group of its own. Its code is
  `crates/monobank-laravel/examples/guide.rs` (regions `app`, `provider`, `routes`, `errors`,
  `handler`, `listener_quick`, `listener_queued`), which CI compiles with the crate (`required-features`
  = personal, acquiring, installment) and never runs. The text names the tested `laravel-rust`
  version. It tells about the acquiring test token as `MONOBANK_ACQUIRING_TEST_TOKEN` (#94), not as
  `MONOBANK_ACQUIRING_TOKEN` as the issue said before that decision.
- **Documentation updates.** After updating the package and both framework requirements in
  `crates/monobank-laravel/Cargo.toml`, refresh `Cargo.lock` and review the upgrade guide.
  Run `python3 scripts/laravel-docs.py` from the workspace root. It copies the package minor
  into installation examples and the locked framework version into the tested version notes.
  CI runs the same command with `--check`.
- **Version watch.** `scripts/laravel-watch.py`, run weekly (Mondays) by `.github/workflows/laravel-watch.yml`: it
  reads the line from the crate's `laravel-rust` requirement, takes the stable, not yanked
  versions from crates.io, and for each newer line (0.N while the major is 0, the major from 1.0) opens one
  issue titled "laravel-rust <line> is out: check monobank-laravel", unless an issue of that title exists,
  open or closed. A pull request or a manual run reports and opens nothing; the schedule, or a manual run
  with `open_issue`, opens. `scripts/test_laravel_watch.py` runs it with a fake `gh` and a crates.io answer
  from a file.
- **Where else.** The two READMEs of the crate and of the repository link the guide; the home page of the
  site has a card for it; the Agent Skill (`SKILL.md`, `references/webhooks.md`) and `llms.txt`
  (`site/llms.config.mjs`, and the page itself, which is in the English pages) name the crate.
