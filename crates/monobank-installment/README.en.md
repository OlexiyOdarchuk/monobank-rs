# monobank-installment

[🇺🇦 Українська](README.md) · 🇬🇧 English

monobank Покупка частинами (installments) for stores: orders and their states, returns,
QR carts at a cash desk, client checks, guarantee letters (PDF and signed data), the
daily report, and signed callbacks: the `webhook::Receiver` checks the signature and
filters redeliveries (with an axum router behind the `axum` feature and an actix-web resource behind `actix-web`). Requests are
signed with HMAC-SHA256 over the exact bytes sent; amounts are exact kopecks, never
floats. With `blocking` there is a blocking client, `blocking::Client` (ureq; no tokio and no
reqwest with `default-features = false, features = ["blocking", "rustls"]`); without the default features (`std`, `tokio`, `rustls`) the crate is `no_std` +
`alloc`: the models, the pure `calls` and the request signing `StoreAuth`, for a device.

```rust
use monobank_installment::{Client, Environment, OrderId};

async fn state() -> monobank_installment::Result<()> {
    let client = Client::builder("test_store_with_confirm", "secret_98765432--123-123")
        .environment(Environment::Sandbox)
        .build()?;
    let order = OrderId::new("fa4a8249-336e-4e6d-9b85-79bc8be62377");
    let state = client.order_state(&order).await?;
    println!("{}", state.state);
    Ok(())
}
```

Part of [monobank-rs](https://github.com/OlexiyOdarchuk/monobank-rs), an unofficial
Rust SDK for the monobank APIs. Most users depend on the `monobank` crate instead, with
the `installment` feature: `monobank::installment::Client`.

Undocumented API behaviour (an unknown enum value, a body the SDK cannot read, an error
status the spec does not list, a new field) is logged once at `warn` with a link to a
prefilled issue. Turn on the `autoreport` feature in your final application to send such
reports automatically: names and JSON types only, never a value. Only the async client
does this; the blocking client reports nothing. Details:
[Undocumented behaviour reports](https://github.com/OlexiyOdarchuk/monobank-rs/blob/main/README.en.md#undocumented-behaviour-reports).
