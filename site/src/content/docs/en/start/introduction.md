---
title: Introduction
description: "What the SDK covers, which crate does what, and how it relates to the Go SDK."
sidebar:
  order: 1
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

## The crates

| Crate | What it does |
|---|---|
| [`monobank-types`](https://docs.rs/monobank-types) | `Money`, `Currency` (ISO 4217), `Mcc` and `Category`. No I/O. |
| [`monobank-core`](https://docs.rs/monobank-core) | HTTP transport, the one `Error` type, retries, rate limiting, `Secret`, webhook building blocks. |
| [`monobank-personal`](https://docs.rs/monobank-personal) | Public endpoints without a token (rates, the bank's key, jars) and the personal API with a token (accounts, statements, setting the webhook). |
| [`monobank-acquiring`](https://docs.rs/monobank-acquiring) | The acquiring API: invoices, holds, refunds, receipts, saved cards, subscriptions and more. |
| [`monobank-corporate`](https://docs.rs/monobank-corporate), [`monobank-business`](https://docs.rs/monobank-business), [`monobank-installment`](https://docs.rs/monobank-installment), [`monobank-openbanking`](https://docs.rs/monobank-openbanking) | Providers API, corp-api for legal entities, Покупка частинами, Open Banking. |
| [`monobank-testkit`](https://docs.rs/monobank-testkit) | Mock-server helpers, webhook signers, fixtures. |
| [`monobank`](https://docs.rs/monobank) | One crate that re-exports the others behind features. |

The guides on this site cover the public endpoints and the personal API. For the other
crates, start from their reference on docs.rs; their guides are added as they are written.
Rust 1.88 or newer is required.

Start with [Choosing an API](/monobank-rs/en/start/choosing-an-api/) if you are not sure
which of the bank's APIs you need.

## What you get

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

## The API reference

This site explains how to do things. The reference of every type and method is generated
from the code, so it cannot drift from it, and it is not copied here. It lives on
[docs.rs](https://docs.rs/monobank-personal); offline, `cargo doc --open` builds the same.

## The Go SDK

The same project exists for Go: [go-monobank-sdk](https://github.com/OlexiyOdarchuk/go-monobank-sdk).
The Rust SDK is a rewrite of it, not a port. [Rust and Go](/monobank-rs/en/rust-and-go/) says how
they relate.

## For AI assistants

If an assistant writes your integration, give it the rules. [Use with AI](/monobank-rs/en/use-with-ai/)
has the Agent Skill, a snippet for `AGENTS.md`, and the `llms.txt` links.
