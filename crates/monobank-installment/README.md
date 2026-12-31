# monobank-installment

🇺🇦 Українська · [🇬🇧 English](README.en.md)

Покупка частинами monobank для магазинів: замовлення та їхні стани, повернення, QR-кошики на
касі, перевірки клієнта, гарантійні листи (PDF і підписані дані), щоденний звіт і підписані
зворотні виклики: приймач `webhook::Receiver` перевіряє підпис і відсіює повторні доставки
(з роутером axum за feature `axum` і ресурсом actix-web за feature `actix-web`). Запити підписуються HMAC-SHA256 над точними
надісланими байтами; суми точні в копійках, ніколи не числа з плаваючою комою. З feature
`blocking` є блокувальний клієнт `blocking::Client` (ureq; без tokio і reqwest, якщо вказати
`default-features = false, features = ["blocking", "rustls"]`), а без
типових features (`std`, `tokio`, `rustls`) крейт стає `no_std` + `alloc`: моделі, чисті виклики
`calls` і підпис запитів `StoreAuth` для пристрою.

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

Незадокументовану поведінку API (невідоме значення переліку, тіло, яке SDK не може
прочитати, статус помилки, якого немає в специфікації, нове поле) SDK один раз пише в
журнал на рівні `warn` із посиланням на заповнений issue. Увімкніть feature `autoreport`
у кінцевому застосунку, щоб такі звіти надсилалися самі: лише назви й типи JSON, ніколи
не значення. Так робить лише асинхронний клієнт, блокувальний нічого не повідомляє. Докладно:
[Звіти про незадокументовану поведінку](https://github.com/OlexiyOdarchuk/monobank-rs#звіти-про-незадокументовану-поведінку).
