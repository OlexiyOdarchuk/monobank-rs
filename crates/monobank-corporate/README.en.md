# monobank-corporate

[🇺🇦 Українська](README.md) · 🇬🇧 English

monobank's Open API for providers (corporate): with a client's consent, a company reads
the client's accounts, jars and statements, receives their new transactions by webhook,
and asks them to sign documents with monoКЕП. Every request is signed with the
company's secp256k1 key (ECDSA, `X-Key-Id`/`X-Time`/`X-Sign`); the key's `Debug` shows
only its id. Also: applying for access, the company's settings, name and details,
revoking a client's access. With `blocking` there is a blocking client,
`blocking::Client` (ureq); every call also has a pure form in `calls`, signed with
`calls::signature_headers` at a time you give, for a front-end of your own.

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

Undocumented API behaviour (an unknown enum value, a body the SDK cannot read, an error
status the spec does not list, a new field) is logged once at `warn` with a link to a
prefilled issue. Turn on the `autoreport` feature in your final application to send such
reports automatically: names and JSON types only, never a value. Details:
[Undocumented behaviour reports](https://github.com/OlexiyOdarchuk/monobank-rs/blob/main/README.en.md#undocumented-behaviour-reports).
