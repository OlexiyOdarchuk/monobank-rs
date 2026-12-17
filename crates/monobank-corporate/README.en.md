# monobank-corporate

[🇺🇦 Українська](README.md) · 🇬🇧 English

monobank's Open API for providers (corporate): with a client's consent, a company reads
the client's accounts, jars and statements, receives their new transactions by webhook,
and asks them to sign documents with monoКЕП. Every request is signed with the
company's secp256k1 key (ECDSA, `X-Key-Id`/`X-Time`/`X-Sign`); the key's `Debug` shows
only its id. Also: applying for access, the company's settings, name and details,
revoking a client's access.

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

Part of [monobank-rs](https://github.com/OlexiyOdarchuk/monobank-rs), an unofficial
Rust SDK for the monobank APIs. Most users depend on the `monobank` crate instead, with
the `corporate` feature: `monobank::corporate::Client`.
