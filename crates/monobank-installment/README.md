# monobank-installment

🇺🇦 Українська · [🇬🇧 English](README.en.md)

Покупка частинами monobank для магазинів: замовлення та їхні стани, повернення, QR-кошики на
касі, перевірки клієнта, гарантійні листи (PDF і підписані дані), щоденний звіт і підписані
зворотні виклики: приймач `webhook::Receiver` перевіряє підпис і відсіює повторні доставки
(з роутером axum за feature `axum`). Запити підписуються HMAC-SHA256 над точними
надісланими байтами; суми точні в копійках, ніколи не числа з плаваючою комою.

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

Частина [monobank-rs](https://github.com/OlexiyOdarchuk/monobank-rs), неофіційного Rust SDK для
API monobank. Більшість користувачів натомість залежить від крейту `monobank` з feature
`installment`: `monobank::installment::Client`.
