# monobank-installment

[🇺🇦 Українська](README.md) · 🇬🇧 English

monobank Покупка частинами (installments) for stores: orders and their states, returns,
QR carts at a cash desk, client checks, guarantee letters (PDF and signed data), the
daily report, and signed callbacks: the `webhook::Receiver` checks the signature and
filters redeliveries (with an axum router behind the `axum` feature). Requests are
signed with HMAC-SHA256 over the exact bytes sent; amounts are exact kopecks, never
floats.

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
