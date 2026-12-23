# monobank-openbanking

[🇺🇦 Українська](README.md) · 🇬🇧 English

monobank Open Banking (PSD2, on the Berlin Group model) for licensed third parties:
the customer's consent, their accounts, balances and statements, and payments they
confirm in the bank. Calls go over mutual TLS with your qualified certificate (QWAC);
the bank's desk issues test certificates for the stage. Nothing that creates or deletes
is repeated, IBANs and names are masked in `Debug`, and the private key is never
printed.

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

Part of [monobank-rs](https://github.com/OlexiyOdarchuk/monobank-rs), an unofficial
Rust SDK for the monobank APIs. Most users depend on the `monobank` crate instead, with
the `openbanking` feature: `monobank::openbanking::Client`.

Undocumented API behaviour (an unknown enum value, a body the SDK cannot read, an error
status the spec does not list, a new field) is logged once at `warn` with a link to a
prefilled issue. Turn on the `autoreport` feature in your final application to send such
reports automatically: names and JSON types only, never a value. Details:
[Undocumented behaviour reports](https://github.com/OlexiyOdarchuk/monobank-rs/blob/main/README.en.md#undocumented-behaviour-reports).
