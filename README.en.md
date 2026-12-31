# monobank-rs

[🇺🇦 Українська](README.md) · 🇬🇧 English

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/animations/hero-dark.svg">
    <img src="assets/animations/hero-light.svg" alt="Ferris the crab and the Go gopher pass a payment card back and forth" width="520">
  </picture>
  <br>
  <sub>Ferris: Karen Rustad Tölva (CC0); gopher: MariaLetta (CC0), after Renée French (CC BY 4.0). <a href="assets/brand/CREDITS.md">Artwork credits</a>.</sub>
</p>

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

Without Tokio, the blocking client makes the calls, feature `blocking`
([guide](https://monobank.ishawyha.dev/rust/en/solutions/blocking/)):
`cargo add monobank --no-default-features --features personal,blocking,rustls`.

## Coverage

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
deduplication (framework-agnostic, ready `axum` and `actix-web` handlers behind features), retries that
never repeat a non-idempotent payment, rate limiting, statement streams over long
periods, typed `Money`, ISO 4217 currencies and MCC categories.

For apps on [Laravel for Rust](https://laravel.com/rust/docs) there is the
[`monobank-laravel`](crates/monobank-laravel) package: one service provider gives the clients
from `.env`, the bank's webhooks as events, and startup checks. Read the
[guide](https://monobank.ishawyha.dev/rust/en/guides/laravel/monobank-laravel/).

## Quick start

```toml
[dependencies]
monobank = "1"   # personal; e.g. features = ["acquiring"] for more
tokio = { version = "1", features = ["macros", "rt-multi-thread"] }
```

Each API below is a feature of `monobank` (the table above). The snippets go inside an
`async fn` that returns `Result<(), Box<dyn std::error::Error>>`, like the first one. The full
programs are in [`crates/monobank/examples`](https://github.com/OlexiyOdarchuk/monobank-rs/blob/main/crates/monobank/examples): credentials from environment variables, and
read-only unless the file says otherwise.

### Exchange rates, no token (`personal`)

```rust
#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let rates = monobank::personal::PublicClient::new().rates().await?;
    println!("{} currency pairs", rates.len());
    Ok(())
}
```

### Your accounts (`personal`)

With a personal token from <https://api.monobank.ua>. The bank allows one `client_info` call a
minute.

```rust
let client = monobank::personal::Client::new(std::env::var("MONO_TOKEN")?);
let info = client.client_info().await?;
println!("{} accounts", info.accounts.len());
```

### Card payments (`acquiring`)

With a merchant token. A test token takes no real money: see
[testing acquiring](https://monobank.ishawyha.dev/rust/en/guides/acquiring/testing/).

```rust
use monobank::acquiring::invoice::InvoiceRequest;
use monobank::{Currency, Money};

let client = monobank::acquiring::Client::new(std::env::var("MONO_ACQUIRING_TOKEN")?);
let invoice = client
    .create_invoice(&InvoiceRequest::new(Money::new(42_00, Currency::UAH)))
    .await?;
println!("pay at {}", invoice.page_url);
```

### A client's data with their consent (`corporate`)

With the company's key, registered with monobank. Full program:
[`corporate_access`](https://github.com/OlexiyOdarchuk/monobank-rs/blob/main/crates/monobank/examples/corporate_access.rs).

```rust
use monobank::corporate::{AccessRequest, Client, CorporateKey, Permission};

let client = Client::new(CorporateKey::from_pem_file("private.pem")?);
let access = client
    .request_access(&AccessRequest::new().permissions([Permission::PersonalAccounts]))
    .await?;
println!("ask the client to open {}", access.accept_url);
```

### A company's accounts (`business`)

With a corp-api token. Full program: [`business_statement`](https://github.com/OlexiyOdarchuk/monobank-rs/blob/main/crates/monobank/examples/business_statement.rs).

```rust
let client = monobank::business::Client::new(std::env::var("MONO_BUSINESS_TOKEN")?);
for account in client.accounts().await? {
    match account.currency {
        Some(currency) => println!("{} {currency}", account.balance),
        None => println!("{} (unknown currency)", account.balance),
    }
}
```

### Покупка частинами (`installment`)

An order in the bank's sandbox, which needs no credentials; the date comes from the `jiff`
crate (`cargo add jiff`). Full program:
[`installment_order`](https://github.com/OlexiyOdarchuk/monobank-rs/blob/main/crates/monobank/examples/installment_order.rs).

```rust
use jiff::civil::date;
use monobank::installment::order::{CreateOrderRequest, OrderInvoice, Product, SalesChannel};
use monobank::installment::{Client, Currency, Environment, Money, Phone, StoreOrderId};

// The sandbox's public test store; a phone ending in 4 waits for the store to confirm.
let client = Client::builder("test_store_with_confirm", "secret_98765432--123-123")
    .environment(Environment::Sandbox)
    .build()?;
let price = Money::parse_major("2499.99", Currency::UAH)?;
let order = CreateOrderRequest::new(
    StoreOrderId::new("ORD-1042"),
    Phone::new("+380501234564"),
    price,
    OrderInvoice::new("INV-1042", date(2024, 1, 15), SalesChannel::Internet),
    [3, 6, 10],
    [Product::new("Телевізор", 1, price)],
);
let created = client.create_order(&order).await?;
let state = client.order_state(&created.order_id).await?;
println!("{}", state.state);
```

### Open Banking (`openbanking`)

With a qualified certificate (QWAC); the stage has a desk that issues test ones. Full program:
[`openbanking_accounts`](https://github.com/OlexiyOdarchuk/monobank-rs/blob/main/crates/monobank/examples/openbanking_accounts.rs).

```rust
use monobank::openbanking::{Client, ConsentId, Environment};

let client = Client::builder(Environment::Stage)
    .identity(std::fs::read_to_string("qwac.pem")?, std::fs::read_to_string("qwac.key")?)
    .build()?;
let status = client.consent_status(&ConsentId::new("consent id")).await?;
println!("{status}");
```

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

## Undocumented behaviour reports

When the bank does something the SDK does not describe (an enum value it does not
list, a body it cannot read, an error status the spec does not give for the endpoint,
a field the model does not have), the SDK logs it once at `warn` (target
`monobank::report`) with one sentence on what happened and a link that opens a
prefilled issue in this repository. The sentence and the link hold the endpoint, the
names of the fields and their JSON types; for an unknown enum value they show the value
itself only when it is a short plain word (letters, digits and `_`, at most 32 bytes,
fewer than 5 digits), otherwise `?`. For the hidden fields (`gender`, `documentType`) and a
time the SDK cannot read, no value is shown at all. Read the link before you submit it: opening it
sends nothing. The warn cannot be switched off other than through your logger's filter.

With the `autoreport` feature (off by default) the SDK also sends such a report to
`https://monobank.ishawyha.dev/report/v1`, which opens or updates the issue by itself:

```toml
monobank = { version = "1", features = ["autoreport"] }
```

Turn it on in the final application only, not in a library: Cargo unifies features, so
one crate that turns it on turns it on for the whole build.

A report holds names and JSON types only, never a value: no token, amount, IBAN, name,
id or body. An unknown enum value is sent as its character class and length. The fields
`gender` and `documentType` are hidden: a hidden field always shows as a string. Each
behaviour is sent once per process, at most 20 reports an hour, in the background with a
5 s timeout, through the same proxy as the client's (`.proxy(..)`); a failure is never
your error. Nothing is sent, and the warn says why, from:

- a version with a pre-release tag, or `0.0.0` (a build from git);
- a debug build (`debug_assertions` on, as in `cargo test` and `cargo run`);
- a process cargo started (`CARGO` or `CARGO_MANIFEST_DIR` set), as `cargo test --release`
  and `cargo run --release`;
- a client whose base URL is overridden (`base_url`, `allow_insecure_base_url`), as
  against a mock server;
- a client whose HTTP client the app adjusts (`configure_reqwest_0_13`), as it may hold a
  proxy the SDK cannot see;
- business webhooks and installment callbacks: the secret they are checked with comes from
  the application, so the event may not be the bank's.

This is the whole of what goes out: a `POST` with `Content-Type: application/json`,
`User-Agent: monobank-rs/<version>` and this body, for a new account type the SDK does
not know:

```json
{
  "v": 1,
  "sdk": "monobank-rs 1.0.0",
  "platform": { "os": "linux", "arch": "x86_64" },
  "date": "2026-12-18",
  "kind": "unknown-value",
  "where": "GET /personal/client-info",
  "options": ["rate-limiter", "retry"],
  "request": { "client": "personal", "query": [], "body": null, "attempt": 1 },
  "webhook": null,
  "response": {
    "status": 200,
    "contentType": "application/json",
    "headers": ["Content-Type", "Date"],
    "otherHeaders": 1,
    "rateLimitHeaders": false,
    "retryAfter": false,
    "body": {
      "clientId": "string",
      "name": "string",
      "accounts": [{ "id": "string", "type": "string", "balance": "integer",
                     "currencyCode": "integer", "iban": "string", "?": ["string"] }],
      "?": "string"
    },
    "bodyCut": false
  },
  "expected": { "enum": true, "path": "accounts[].type", "type": "string" },
  "got": { "class": "camelCase", "length": 7, "type": "string" },
  "action": "decoded-as-unknown"
}
```

The server checks every part against a closed list (endpoints, the SDKs' JSON names,
type names) and rejects anything else, stores no IP, and writes the issue text itself.
The rules are in [#127](https://github.com/OlexiyOdarchuk/monobank-rs/issues/127) and
`ARCHITECTURE.md`.

## Contributing

Read [CONTRIBUTING.md](CONTRIBUTING.md) (and [AGENTS.md](AGENTS.md) if you work with an AI
agent). Issues labelled `good first issue` are a good start.

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or
[MIT license](LICENSE-MIT) at your option. Unless you explicitly state otherwise, any
contribution intentionally submitted for inclusion in this project by you, as defined in
the Apache-2.0 license, shall be dual licensed as above, without any additional terms or
conditions.
