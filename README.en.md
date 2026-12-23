# monobank-rs

[🇺🇦 Українська](README.md) · 🇬🇧 English

Unofficial async Rust SDK for every public [monobank](https://monobank.ua) API. Not
affiliated with or endorsed by monobank / Universal Bank.

Documentation: <https://monobank.ishawyha.dev/rust/en/> (guides with working code, the bank's
real limits, an Agent Skill and `llms.txt` for AI assistants), in Ukrainian and English. The
Go SDK has a site too: <https://monobank.ishawyha.dev/go/en/>.

> **Status: in development.** Nothing is published on crates.io yet. The design is in
> [ARCHITECTURE.md](ARCHITECTURE.md), the plan in [plans/roadmap.md](plans/roadmap.md).

## Requirements

Async calls need a Tokio runtime. Building the default `rustls` TLS backend requires
a C compiler for `aws-lc-sys`.

## Coverage (planned for 0.1.0)

| API | Crate | Feature of `monobank` |
|---|---|---|
| Public: currency rates, bank key, jars | `monobank-personal` | `personal` (default) |
| Personal Open API (X-Token) + webhooks | `monobank-personal` | `personal` (default) |
| Open API for providers (corporate, ECDSA) + monoКЕП | `monobank-corporate` | `corporate` |
| corp-api for legal entities | `monobank-business` | `business` |
| Acquiring + webhooks | `monobank-acquiring` | `acquiring` |
| Покупка частинами (installments) | `monobank-installment` | `installment` |
| Open Banking (PSD2, mTLS) | `monobank-openbanking` | `openbanking` |

Beyond the endpoints: webhook signature verification with key rotation and
deduplication (framework-agnostic, ready `axum` handlers behind a feature), retries that
never repeat a non-idempotent payment, rate limiting, statement streams over long
periods, typed `Money`, ISO 4217 currencies and MCC categories.

For apps on [Laravel for Rust](https://laravel.com/rust/docs) there is the
[`monobank-laravel`](crates/monobank-laravel) package: one service provider gives the clients
from `.env`, the bank's webhooks as events, and startup checks. Read the
[guide](https://monobank.ishawyha.dev/rust/en/guides/laravel/monobank-laravel/).

## Why another SDK

monobank's APIs are simple until you put them in production. Then you find out that a
statement call returns at most 500 rows and has no cursor, that a 502 can arrive after
the bank has already created your payment, that webhooks come again after 60 and 600
seconds, and that the documentation is sometimes silent about all of it.

This SDK handles those things for you, and its documentation says plainly where the
official docs are wrong or incomplete. Under the hood: async on tokio, `reqwest` with
rustls, `tracing` for observability (so OpenTelemetry works through
`tracing-opentelemetry`), no `unsafe`, and no tokens or personal data in logs.

It grew out of [go-monobank-sdk](https://github.com/OlexiyOdarchuk/go-monobank-sdk): the
experience gathered there, rewritten the way Rust code should look rather than ported
line by line.

## Contributing

Read [CONTRIBUTING.md](CONTRIBUTING.md) (and [AGENTS.md](AGENTS.md) if you work with an AI
agent). Issues labelled `good first issue` are a good start.

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or
[MIT license](LICENSE-MIT) at your option. Unless you explicitly state otherwise, any
contribution intentionally submitted for inclusion in this project by you, as defined in
the Apache-2.0 license, shall be dual licensed as above, without any additional terms or
conditions.
