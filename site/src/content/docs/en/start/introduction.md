---
title: "monobank Rust SDK: what is in it"
description: "What monobank-rs does: one crate with a feature per monobank API, guides for each API and a Laravel for Rust package, money as integers, retries that never repeat a payment and a rate limiter."
sidebar:
  order: 1
  label: "Introduction"
counterpart: start/introduction
---

monobank-rs is a Rust SDK for the public [monobank](https://monobank.ua) APIs, with async
and blocking clients. It is **unofficial**: monobank did not make it and does not endorse it.

The bank's APIs are easy to start with; the details show up in production. In the personal
API a statement call returns at most 500 rows and has no cursor, statements can be asked for
once a minute per token, and a webhook you did not answer in time comes again after 60 and
600 seconds. In any API a `502` can arrive after the bank has already created your payment,
and too many calls can get your address blocked for about a day. The documentation is sometimes silent about this and
sometimes wrong. The SDK handles these things for you, and this site says plainly where
the bank's documentation is incomplete.

## Install

One crate, `monobank`. Each of the bank's APIs is a module of it, behind a feature:

```sh
cargo add monobank                        # the personal API: rates, jars, accounts, statements
cargo add monobank --features acquiring   # the same and acquiring
```

| Feature | Module | What it covers |
|---|---|---|
| `personal` (default) | `monobank::personal` | Public endpoints without a token (rates, the bank's key, jars) and the personal API with a token (accounts, statements, setting the webhook). |
| `acquiring` | `monobank::acquiring` | Acquiring: invoices, holds, refunds, receipts, saved cards, subscriptions and more. |
| `corporate`, `business`, `installment` | `monobank::corporate`, `monobank::business`, `monobank::installment` | The providers API, corp-api for legal entities, installments (Покупка частинами). |
| `openbanking` | `monobank::openbanking` | Open Banking (PSD2, mutual TLS). |
| `tokio` (default) | | The async clients, on Tokio and reqwest, and the webhook receivers. |
| `blocking` | `blocking` in each API module | [Blocking clients](/rust/en/solutions/blocking/) without Tokio. |
| `std` | | Comes with either client. Without the clients and without it, the models and `calls` (requests and answers without the network) remain, for `no_std` + `alloc`. |
| `rustls` (default), `native-tls` | | The TLS library of the HTTP client. |
| `axum` | | A ready webhook router for axum. |
| `actix-web` | | A ready webhook resource for actix-web 4. |
| `reqwest-0_13` | | `configure_reqwest_0_13` on every client builder: adjust the reqwest 0.13 client the SDK builds. Async client only. |
| `k256-0_14` | | Converts the `PublicKey` of `personal` and `corporate` to and from `k256::PublicKey` (k256 0.14). |
| `autoreport` | | Release builds send reports of undocumented API behaviour (names and JSON types, no values) to the SDK's issue tracker. Without it the SDK only logs a warning with a link for reporting it yourself. Async client only. |

With the default features off, name a client yourself, `tokio` or `blocking`: a feature of an
API or of TLS alone gives none.

What every API shares is at the root of the crate: `monobank::{Error, Result, Money,
Currency, Mcc, Secret, RetryPolicy, IntervalLimiter, ...}`, and the whole money module as
`monobank::types`. Every module also re-exports what its own calls need, so
`use monobank::personal::...` is enough for a program that uses one API. Rust 1.89 or newer
is required.

For an app on [Laravel for Rust](https://laravel.com/rust/docs) there is a separate crate,
`monobank-laravel`: it builds the clients from `MONOBANK_*` variables and hands webhooks to
listeners as events. It needs Rust 1.99 or newer; see
[monobank in Laravel for Rust](/rust/en/guides/laravel/monobank-laravel/).

Not sure which of the bank's APIs you need? See [Choosing an API](/rust/en/start/choosing-an-api/).

## Guides

Each guide solves one task, and its main code comes from an example that CI builds.

| API | Guides |
|---|---|
| Personal API and public endpoints | [Exchange rates](/rust/en/guides/personal/rates/), [accounts and balance](/rust/en/guides/personal/client-info/), [statements for any period](/rust/en/guides/personal/statements/), [a month by category](/rust/en/guides/personal/month-by-mcc/), [the transaction webhook](/rust/en/guides/personal/webhooks/), [one webhook for several programs](/rust/en/guides/personal/webhook-relay/), [payments from a card](/rust/en/guides/personal/payments/), [jars](/rust/en/guides/personal/jars/), [payments into a jar](/rust/en/guides/personal/jar-payments/) |
| Acquiring | [Accept a payment](/rust/en/guides/acquiring/accept-payment/), [wait for the status](/rust/en/guides/acquiring/wait-for-status/), [holds](/rust/en/guides/acquiring/holds/), [refunds](/rust/en/guides/acquiring/refunds/), [saved cards](/rust/en/guides/acquiring/saved-cards/), [subscriptions](/rust/en/guides/acquiring/subscriptions/), [a QR cash desk](/rust/en/guides/acquiring/qr-desk/), [split payments](/rust/en/guides/acquiring/split/), [receipts](/rust/en/guides/acquiring/receipts/), [reconciliation](/rust/en/guides/acquiring/reconcile/), [merchant and terminals](/rust/en/guides/acquiring/merchant/), [the monopay button](/rust/en/guides/acquiring/monopay-button/), [testing](/rust/en/guides/acquiring/testing/) |
| Business (corp-api) | [Accounts and statement](/rust/en/guides/business/statement/), [payments](/rust/en/guides/business/payments/), [payroll](/rust/en/guides/business/salary/), [payslips](/rust/en/guides/business/payslips/), [the payment webhook](/rust/en/guides/business/webhook/) |
| Providers API | [The company](/rust/en/guides/corporate/provider/), [client access](/rust/en/guides/corporate/client-access/), [document signing (monoКЕП)](/rust/en/guides/corporate/signature/) |
| Installments | [The order](/rust/en/guides/installment/order/), [after creation](/rust/en/guides/installment/lifecycle/), [a QR code at the till](/rust/en/guides/installment/qr-cart/), [guarantee letters and the report](/rust/en/guides/installment/guarantee/) |
| Open Banking | [Consent and balances](/rust/en/guides/openbanking/accounts/), [a payment](/rust/en/guides/openbanking/payment/) |
| Laravel for Rust | [monobank in Laravel for Rust](/rust/en/guides/laravel/monobank-laravel/), [balance and transactions](/rust/en/guides/laravel/personal/), [card payments](/rust/en/guides/laravel/acquiring/), [corp-api webhooks](/rust/en/guides/laravel/business/), [installments](/rust/en/guides/laravel/installment/), [providers and Open Banking](/rust/en/guides/laravel/corporate-and-openbanking/), [your own clients](/rust/en/guides/laravel/own-services/) |

The "In production" section is about what matters for every API:
[errors and retries](/rust/en/solutions/errors-and-retries/),
[rate limits](/rust/en/solutions/rate-limits/),
[money and currencies](/rust/en/solutions/money-and-currencies/),
[error codes](/rust/en/solutions/error-codes/),
[webhooks](/rust/en/solutions/webhooks-in-production/),
[security and privacy](/rust/en/solutions/security/),
[HTTP client and TLS](/rust/en/solutions/http-and-tls/),
[blocking calls](/rust/en/solutions/blocking/) and
[the SDK in a web app](/rust/en/solutions/web-frameworks/).
[Offline tests](/rust/en/start/testkit/) shows how to test your code without the bank. The
[endpoint map](/rust/en/endpoints/) lists the bank's endpoints with the SDK method for each
and a link to the bank's documentation.

## What the SDK does for you

- **One error type** for every call, and helpers that say what to do about it:
  `is_rate_limited()`, `is_unauthorized()`, `is_edge_block()`.
  See [Errors and retries](/rust/en/solutions/errors-and-retries/).
- **Retries that never repeat a payment.** A request is repeated only when repeating it
  cannot do the work twice.
- **A rate limiter on your side**, so a call waits its turn instead of meeting `429`.
  See [Rate limits](/rust/en/solutions/rate-limits/).
- **Money as integers.** `Money` holds minor units and a currency, with checked
  arithmetic and no floats. See [Money and currencies](/rust/en/solutions/money-and-currencies/).
- **No secrets in logs.** Tokens are kept in a `Secret`; names, IBANs and card numbers are
  masked in `Debug`; error messages never hold a body or a query string.
- **New values from the bank do not break decoding.** A status the bank adds tomorrow
  reaches you as `Unknown(..)`, and a new field is skipped: neither is a decoding error.

## API reference on docs.rs

This site explains how to get a task done. The reference of every type and method is
generated from the code, so it always matches it, and it is not on this site. It lives on
[docs.rs](https://docs.rs/monobank); offline, `cargo doc --open` builds the same.

## The same for Go

For Go there is [go-monobank-sdk](https://github.com/OlexiyOdarchuk/go-monobank-sdk), which
covers the same APIs. [Rust and Go](/rust/en/rust-and-go/) says what they share and where
they differ.

## If an AI assistant writes the code

Give the assistant the rules, and it will not make up methods. [AI assistants](/rust/en/use-with-ai/)
has the Agent Skill, a snippet for `AGENTS.md`, and the `llms.txt` links.
