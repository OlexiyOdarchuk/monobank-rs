# monobank-openbanking

🇺🇦 Українська · [🇬🇧 English](README.en.md)

Open Banking monobank (PSD2, за моделлю Berlin Group) для ліцензованих третіх сторін:
згода клієнта, його рахунки, залишки й виписки, а також платежі, які клієнт підтверджує в
банку. Виклики йдуть через взаємний TLS з вашим кваліфікованим сертифікатом (QWAC);
тестові сертифікати для stage видає окремий сервіс банку. Нічого, що створює чи видаляє,
не повторюється, IBAN та імена замасковані в `Debug`, а приватний ключ ніколи не
друкується.

```rust
use monobank_openbanking::{Client, ConsentId, Environment};

async fn status() -> Result<(), Box<dyn std::error::Error>> {
    let client = Client::builder(Environment::Stage)
        .identity(
            std::fs::read_to_string("qwac.pem")?,
            std::fs::read_to_string("qwac.key")?,
        )
        .build()?;
    let status = client
        .consent_status(&ConsentId::new("2409105jHHToBoHe3Lqw"))
        .await?;
    println!("{status}");
    Ok(())
}
```

Частина [monobank-rs](https://github.com/OlexiyOdarchuk/monobank-rs), неофіційного Rust SDK для
API monobank. Більшість користувачів натомість залежить від крейту `monobank` з feature
`openbanking`: `monobank::openbanking::Client`.
