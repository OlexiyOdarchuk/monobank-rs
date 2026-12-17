# monobank-corporate

🇺🇦 Українська · [🇬🇧 English](README.en.md)

Open API monobank для провайдерів (corporate): за згодою клієнта компанія читає його
рахунки, банки й виписки, отримує його нові операції вебхуком і просить підписати
документи monoКЕП. Кожен запит підписується ключем компанії secp256k1 (ECDSA,
`X-Key-Id`/`X-Time`/`X-Sign`); `Debug` ключа показує лише його id. Також: заявка на
доступ до API, налаштування, назва й дані компанії, відкликання доступу клієнта.

```rust
use monobank_corporate::{AccessRequest, Client, CorporateKey, Permission};

async fn ask() -> Result<(), Box<dyn std::error::Error>> {
    let client = Client::new(CorporateKey::from_pem_file("private.pem")?);
    let access = client
        .request_access(&AccessRequest::new().permissions([Permission::PersonalAccounts]))
        .await?;
    println!("show the client {}", access.accept_url);
    Ok(())
}
```

Частина [monobank-rs](https://github.com/OlexiyOdarchuk/monobank-rs), неофіційного Rust SDK для
API monobank. Більшість користувачів натомість залежить від крейту `monobank` з feature
`corporate`: `monobank::corporate::Client`.
