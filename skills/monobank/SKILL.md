---
name: monobank
description: "Write correct Rust code for the monobank (Ukraine) APIs with the unofficial monobank-rs SDK: exchange rates, public jars, personal accounts, statements and payments, acquiring, corp-api for companies (payments, payroll, payslips), the providers API and monoКЕП signing, installments (Покупка частинами), Open Banking, webhooks, errors, rate limits and money. Use when code has `use monobank::` or a monobank_* crate, calls api.monobank.ua or the acquiring, corp-api, installment or Open Banking API, handles a monobank webhook or X-Token, or uses the monobank-laravel package in a Laravel for Rust app."
---

# monobank-rs

An unofficial async Rust SDK for the monobank APIs. Not made by monobank. Docs:
<https://monobank.ishawyha.dev/rust/en/> (<https://monobank.ishawyha.dev/rust/llms.txt> has every page as text).
The API reference of each item is `cargo doc` / docs.rs. **Do not guess names: look them up.**

Add **one** crate, `monobank`; each API is a module behind a feature:

```sh
cargo add monobank                        # personal (default): rates, jars, accounts, statements
cargo add monobank --features acquiring   # also acquiring
```

Write `use monobank::personal::...` / `use monobank::acquiring::...`. Items every API shares are at
the root: `monobank::{Error, Result, Money, Currency, Mcc, Secret, RetryPolicy, IntervalLimiter}`,
plus `monobank::types` and `monobank::webhook` (the parts of a webhook receiver). Do not add the smaller `monobank-*` crates it is built from. Reference:
<https://docs.rs/monobank>.

## Which module

| Task | Feature | Entry point |
|---|---|---|
| Exchange rates, convert amounts (no token) | `personal` | `monobank::personal::PublicClient::rates`, `Rates::convert` |
| A public jar's balance and goal (no token) | `personal` | `monobank::personal::jar::JarClient::by_long_id` |
| Payments into a jar, confirmed by an order code (owner's token) | `personal` | `monobank::personal::jar::ShortJarId::pay_link`, `webhook::Receiver` |
| My accounts, balances, statements (personal token) | `personal` | `Client::client_info`, `Client::statement_stream` |
| Ask the token's owner to pay from their card | `personal` | `Client::create_payment`, `Client::payment_status` |
| Take card payments (merchant token) | `acquiring` | `monobank::acquiring::Client::create_invoice`, `Client::invoice_status`; no reference file here, read the module docs: `cargo doc -p monobank --features acquiring --open` |
| A company's accounts, payments, payroll, payslips (corp-api token) | `business` | `monobank::business::Client::accounts`, `Client::prepare_payment`, `Client::submit_salary_registry_batch` |
| Other clients' data with their consent, monoКЕП signing (company key) | `corporate` | `monobank::corporate::Client::request_access`, `Client::client_info` |
| Installments, Покупка частинами (store id and secret) | `installment` | `monobank::installment::Client::create_order`, `Client::confirm_order` |
| Open Banking, PSD2 over mutual TLS (QWAC) | `openbanking` | `monobank::openbanking::Client::create_consent`, `Client::create_payment` |
| Money, currencies, merchant categories | always | `monobank::{Money, Currency, Mcc}`, `monobank::types` |
| Errors, retries, limiter, secrets | always | `monobank::{Error, RetryPolicy, IntervalLimiter, Secret}` |

The reference files under "Read next" go deeper. For a name that is not in them, read the docs of
the module (`cargo doc -p monobank --all-features`) and use only names you find: never invent an
API.

In a Laravel for Rust app (`laravel-rust` 0.5) do not wire the clients by hand: add the
`monobank-laravel` crate (`cargo add monobank-laravel --features personal`, one feature per
API). `monobank_laravel::MonobankServiceProvider` builds the clients from `MONOBANK_*`
variables, `monobank_laravel::webhooks` mounts the webhook routes outside the `web` group (its CSRF
check would answer the bank 403), and each verified delivery is an event for a `#[listener]`
(`#[listener(queued)]` for slow work: the bank waits 5 s). The webhook address ends in a secret
segment from `MONOBANK_PERSONAL_WEBHOOK_PATH_SECRET` or `MONOBANK_ACQUIRING_WEBHOOK_PATH_SECRET`:
never print or log it. The corp-api route (`POST /webhooks/monobank/business`, event
`BusinessWebhook`) needs `MONOBANK_BUSINESS_WEBHOOK_SIGNING_SECRET` and the tokens of a token
endpoint: the package serves one at `POST /webhooks/monobank/business/token` from
`MONOBANK_BUSINESS_WEBHOOK_LOGIN` and `MONOBANK_BUSINESS_WEBHOOK_TOKEN_SECRET` (the same login
and token secret as in `save_webhook`), or the app registers a `BusinessWebhookTokens`
singleton for its own; with neither, `monobank_laravel::webhooks` leaves that route off (404),
with one of the two the app does not start. Guide: <https://monobank.ishawyha.dev/rust/en/guides/laravel/monobank-laravel/>.

## Rules that are easy to get wrong

1. **Money is `Money`: whole minor units and a currency. Never `f64`.** Parse typed amounts with
   `Money::parse_major`, add with `checked_add`, keep one total per `Currency`. Not every
   currency has 2 decimals. See `references/money.md`.
2. **Respect the limits.** Personal `client_info` and `statement`: one call per 60 s (the
   statement limit counts per token, says monobank's support). Rates: the bank updates
   them at most once in 5 minutes, so cache them. Too many calls from one IP get it
   blocked for about a day (`is_edge_block`). Give the client `IntervalLimiter::per_key`
   (statements keyed by account) or `IntervalLimiter::new` (one minute per token, with
   one client or one shared limiter per token); do not write sleep loops. See
   `references/errors-and-limits.md`.
3. **A statement is capped at 500 rows and 31 days per call, newest first.** Use
   `statement_stream` for anything longer. In a row, `currencyCode` is the *operation's*
   currency (checked 2026-12-16; the spec says account currency); `amount` and `balance` are in the
   account's. See `references/personal.md`.
4. **Retries.** The SDK repeats only requests that cannot do the work twice (reads, or calls with an
   idempotency key). After a failed payment call, read its state before sending it again. A
   `Decode` error on a mutating call means it succeeded.
5. **Verify every webhook** before acting on it, answer `200` fast (the bank waits 5 s, then retries
   after 60 s and 600 s), and make handling idempotent. Never trust a webhook body without its
   signature. See `references/webhooks.md`.
6. **Never log tokens or personal data**: tokens, names, IBANs, card numbers, statement
   descriptions and comments. Keep tokens in `Secret` and read them from the environment. Printing
   an `Error` is safe; printing `ApiError::body` is not. `Debug` of the SDK's models masks
   personal data, but code that reads the fields and prints them does not.
7. **Match with a wildcard.** `Error`, `Category` and the bank's enums are `#[non_exhaustive]`; new
   values arrive as `Unknown(..)` and must not crash anything.
8. **One client per token, built at start-up, shared.** `Client::new` does no I/O and cannot fail;
   clones share the pool and the limiter. Use `tokio`; the SDK starts no runtime.
9. **The jar endpoints are unofficial** and can change; look up the long id once and poll with it.

## Verify before you answer

- Every name you use exists: `cargo doc -p monobank --all-features --open`, or grep the source. If a
  method is not in the references, check the source before using it.
- Code you show compiles: copy from `crates/monobank/examples/` (the guides' code; each reference
  names its examples) or `crates/monobank-laravel/examples/`, do not rewrite from memory.
- A live example reads its token from the environment (`MONO_TOKEN` for the personal API) and
  prints no personal data. One that moves money or changes data at the bank asks for an opt-in
  variable with an exact value first; keep that in code you write.

## Read next

- [references/personal.md](references/personal.md): public endpoints (rates, the bank's key),
  jars and payments into them, client info, statements, webhook setup.
- [references/business.md](references/business.md): corp-api for companies: accounts, balances,
  statements, payments to sign in the app, salary contacts and registries in batches, payslips.
- [references/corporate.md](references/corporate.md): the providers API: the company's
  application and settings, access to a client's accounts and statements, monoКЕП signing,
  the provider webhook.
- [references/installment.md](references/installment.md): Покупка частинами: orders, confirm,
  reject, return, the callback, a cart behind a QR code, guarantee letters, the daily report.
- [references/openbanking.md](references/openbanking.md): Open Banking: the test certificate,
  consents, accounts, balances, transactions, payments the customer confirms.
- [references/laravel.md](references/laravel.md): the `monobank-laravel` package: clients from
  `MONOBANK_*`, webhook routes and events, card payments, installment callbacks, corp-api webhooks.
- [references/errors-and-limits.md](references/errors-and-limits.md): the `Error` type, what the
  SDK retries, the bank's limits, the limiter.
- [references/webhooks.md](references/webhooks.md): rules for every webhook, signature checks,
  deduplication, the receivers and handlers that exist.
- [references/money.md](references/money.md): `Money`, `Currency`, `Mcc`.
