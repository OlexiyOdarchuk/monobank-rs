---
title: "monobank Rust SDK: what it covers"
description: "What the monobank-rs Rust SDK covers: one crate with a feature per monobank API, shared money types, retries, rate limiting, and how it relates to the Go SDK."
sidebar:
  order: 1
  label: "Introduction"
counterpart: start/introduction
---

monobank-rs is an async Rust SDK for the public [monobank](https://monobank.ua) APIs. It
is **unofficial**: monobank did not make it and does not endorse it.

The bank's APIs look simple until they meet production. A statement call returns at most
500 rows and has no cursor. A `502` can arrive after the bank has already created your
payment. Webhooks come again after 60 and 600 seconds. Most limits are one call per
minute per token, and too many calls get an address blocked for about a day. The
documentation is sometimes silent about this and sometimes wrong. The SDK handles these
things for you, and this site says plainly where the bank's own documentation is
incomplete.

## What to add

One crate, `monobank`. Each of the bank's APIs is a module of it, behind a feature:

```sh
cargo add monobank                        # the personal API: rates, jars, accounts, statements
cargo add monobank --features acquiring   # the same, plus acquiring
```

| Feature | Module | What it covers |
|---|---|---|
| `personal` (default) | `monobank::personal` | Public endpoints without a token (rates, the bank's key, jars) and the personal API with a token (accounts, statements, setting the webhook). |
| `acquiring` | `monobank::acquiring` | Acquiring: invoices, holds, refunds, receipts, saved cards, subscriptions and more. |
| `corporate`, `business`, `installment`, `openbanking` | `monobank::corporate`, `monobank::business`, `monobank::installment`, `monobank::openbanking` | The providers API, corp-api for legal entities, Покупка частинами, Open Banking. |
| `rustls` (default), `native-tls` | | The TLS library of the HTTP client. |
| `axum` | | Ready webhook handlers for axum. |

What every API shares is at the root of the crate: `monobank::{Error, Result, Money,
Currency, Mcc, Secret, RetryPolicy, IntervalLimiter, ...}`, and the whole money module as
`monobank::types`. Every module also re-exports what its own calls need, so
`use monobank::personal::...` is enough for a program that uses one API. Rust 1.88 or newer
is required.

The guides on this site cover the public endpoints and the personal API. For the other APIs
start from the reference on [docs.rs](https://docs.rs/monobank); their guides are added as they
are written.

Start with [Choosing an API](/monobank-rs/en/start/choosing-an-api/) if you are not sure
which of the bank's APIs you need.

## What the SDK handles for you

- **One error type** for every call, and helpers that say what to do about it:
  `is_rate_limited()`, `is_unauthorized()`, `is_edge_block()`.
  See [Errors and retries](/monobank-rs/en/solutions/errors-and-retries/).
- **Retries that never repeat a payment.** A request is repeated only when repeating it
  cannot do the work twice.
- **Rate limiting on your side**, so you wait instead of meeting `429`.
  See [Rate limits](/monobank-rs/en/solutions/rate-limits/).
- **Money as integers.** `Money` holds minor units and a currency, with checked
  arithmetic and no floats. See [Money and currencies](/monobank-rs/en/solutions/money-and-currencies/).
- **No secrets in logs.** Tokens are kept in a `Secret`; names, IBANs and card numbers are
  masked in `Debug`; error messages never hold a body or a query string.
- **Unknown values do not fail.** A status or a field the bank adds tomorrow reaches you
  as `Unknown(..)`, not as a decoding error at 3 a.m.

## API reference on docs.rs

This site explains how to do things. The reference of every type and method is generated
from the code, so it cannot drift from it, and it is not copied here. It lives on
[docs.rs](https://docs.rs/monobank); offline, `cargo doc --open` builds the same.

## Go version: go-monobank-sdk

The same project exists for Go: [go-monobank-sdk](https://github.com/OlexiyOdarchuk/go-monobank-sdk).
The Rust SDK is a rewrite of it, not a port. [Rust and Go](/monobank-rs/en/rust-and-go/) says how
they relate.

## For AI assistants

If an assistant writes your integration, give it the rules. [Use with AI](/monobank-rs/en/use-with-ai/)
has the Agent Skill, a snippet for `AGENTS.md`, and the `llms.txt` links.
