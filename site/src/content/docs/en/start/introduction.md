---
title: "monobank Rust SDK: what is in it"
description: "What monobank-rs does: one crate with a feature per monobank API, money as integers, retries that never repeat a payment, a rate limiter, a Go twin."
sidebar:
  order: 1
  label: "Introduction"
counterpart: start/introduction
---

monobank-rs is an async Rust SDK for the public [monobank](https://monobank.ua) APIs. It
is **unofficial**: monobank did not make it and does not endorse it.

The bank's APIs are easy to start with; the details show up in production. A statement
call returns at most 500 rows and has no cursor. A `502` can arrive after the bank has
already created your payment. A webhook you did not answer in time comes again after 60
and 600 seconds. Most limits are one call per minute per token, and too many calls get an
address blocked for about a day. The documentation is sometimes silent about this and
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
| `corporate`, `business`, `installment` | `monobank::corporate`, `monobank::business`, `monobank::installment` | The providers API, corp-api for legal entities, Покупка частинами. |
| `openbanking` | `monobank::openbanking` | Open Banking (PSD2, mutual TLS). |
| `tokio` (default) | | The async clients, on Tokio and reqwest, and the webhook receivers. |
| `blocking` | `blocking` in each API module | [Blocking clients](/rust/en/solutions/blocking/) without Tokio. |
| `std` | | Comes with either client. Without the clients and without it, the models and `calls` (requests and answers without the network) remain, for `no_std` + `alloc`. |
| `rustls` (default), `native-tls` | | The TLS library of the HTTP client. |
| `axum` | | A ready webhook router for axum. |
| `actix-web` | | A ready webhook resource for actix-web 4. |

What every API shares is at the root of the crate: `monobank::{Error, Result, Money,
Currency, Mcc, Secret, RetryPolicy, IntervalLimiter, ...}`, and the whole money module as
`monobank::types`. Every module also re-exports what its own calls need, so
`use monobank::personal::...` is enough for a program that uses one API. Rust 1.89 or newer
is required.

The guides on this site cover the public endpoints and the personal API so far. For the
other APIs, start from the reference on [docs.rs](https://docs.rs/monobank); their guides
will follow here.

Not sure which of the bank's APIs you need? See [Choosing an API](/rust/en/start/choosing-an-api/).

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
- **New values from the bank do not break decoding.** A status or a field the bank adds tomorrow reaches you
  as `Unknown(..)`, not as a decoding error at 3 a.m.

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
