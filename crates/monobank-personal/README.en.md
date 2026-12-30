# monobank-personal

[🇺🇦 Українська](README.md) · 🇬🇧 English

The monobank API for individuals: the public endpoints that need no token (exchange
rates, the bank's public key, jars) and the personal API with a token (accounts,
statements, payments, setting the webhook) with a receiver for its webhook events (feature
`axum` for a ready router, `actix-web` for a ready actix-web resource).

Enable payments for the token at <https://api.monobank.ua/> before calling
`Client::create_payment`. The client has three minutes to confirm in the app.
Check with `payment_status` or call `cancel_payment` before confirmation.
The SDK does not automatically replay a payment request once sent.

Part of [monobank-rs](https://github.com/OlexiyOdarchuk/monobank-rs), an unofficial
Rust SDK for the monobank APIs. Most users depend on the `monobank` crate instead.

Use a personal token only for your own accounts. The bank can block services that
collect other people's tokens. Use the providers API (`monobank-corporate`) to read
clients' accounts with their consent.

```rust,no_run
use monobank_personal::jar::{JarClient, LongJarId};
use monobank_personal::{Currency, Money, PublicClient};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    // Exchange rates: no token needed. The bank updates them at most once in 5 minutes,
    // so keep them that long.
    let rates = PublicClient::new().rates().await?;
    let hryvnias = rates.convert(Money::new(100_00, Currency::USD), Currency::UAH)?;
    println!("100 USD = {hryvnias}");

    // A public jar by its long id (unofficial endpoint).
    let jar = JarClient::new()
        .by_long_id(&LongJarId::new("2zQL6sqnKgTYi7e69271YYWKTXTfMK8g"))
        .await?;
    if let Some(amount) = jar.amount() {
        println!("{}: {amount}", jar.title);
    }
    Ok(())
}
```

| Task | Client | Call |
|---|---|---|
| Exchange rates | `PublicClient` | `rates()`, then `Rates::convert` |
| The bank's public key | `PublicClient` | `server_key()` |
| A jar's balance and goal | `jar::JarClient` | `by_long_id()`, `by_short_id()` |
| A jar link with the amount and a comment filled in | `jar::JarPayLink` | `ShortJarId::pay_link()`, then `to_url()` |
| Your accounts and jars (token) | `Client` | `client_info()` |
| A statement, up to 31 days (token) | `Client` | `statement()` |
| A statement over any period (token) | `Client` | `statement_stream()` |
| Client payments (token) | `Client` | `create_payment()`, `payment_status()`, `cancel_payment()` |
| Where the bank sends events (token) | `Client` | `set_webhook()`, `delete_webhook()` |
| Pass the events on to other programs, each with its own filter | `webhook::Receiver` | `relay_to()` (module `webhook::relay`) |
| Handle only the events of your own accounts or jars | `webhook::Receiver` | `accounts()` |

Serve the webhook at a path with a secret segment: `/webhooks/monobank/personal/<secret>`,
the secret from `MONOBANK_PERSONAL_WEBHOOK_PATH_SECRET`, at least 32 characters of
`A-Z a-z 0-9 - _` (for example `openssl rand -base64 32 | tr '+/' '-_' | tr -d '='`).

The bank allows one `client_info` and one statement call per 60 s; `statement_stream`
waits 60 s between its own calls.

The jar endpoints are not in the bank's published specs and can change without notice.

Features: `rustls` (default) or `native-tls` for TLS. `tokio` (default) gives the async clients
and the webhook receiver; `blocking` gives the blocking clients on ureq (`blocking::Client`,
`blocking::PublicClient`, `blocking::JarClient`) without tokio and reqwest:
`default-features = false, features = ["blocking", "rustls"]`. Dropping rustls means turning
the default features off, which also drops `std` and `tokio`, so turn on `tokio` or `blocking`
with `native-tls`: `default-features = false, features = ["native-tls", "tokio"]`. Without
`std` (on by default) the crate builds `no_std` + `alloc` for devices: the models, the pure
`calls`, and webhook signature checks and parsing.

Licence: MIT OR Apache-2.0.

Undocumented API behaviour (an unknown enum value, a body the SDK cannot read, an error
status the spec does not list, a new field) is logged once at `warn` with a link to a
prefilled issue. Turn on the `autoreport` feature in your final application to send such
reports automatically: names and JSON types only, never a value. Details:
[Undocumented behaviour reports](https://github.com/OlexiyOdarchuk/monobank-rs/blob/main/README.en.md#undocumented-behaviour-reports).
