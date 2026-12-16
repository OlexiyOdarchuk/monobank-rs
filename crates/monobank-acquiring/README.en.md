# monobank-acquiring

[🇺🇦 Українська](README.md) · 🇬🇧 English

monobank acquiring: invoices, holds, refunds, card payments, receipts and fiscal checks,
the merchant's statement, QR cash desks, saved cards with Apple Pay and Google Pay,
subscriptions, monopay keys, split payments, terminals in a smartphone (T2P) and POS
refunds. Webhook verification and helpers are not here yet.

```rust
use monobank_acquiring::invoice::InvoiceRequest;
use monobank_acquiring::{Client, Currency, Money};

async fn pay() -> monobank_acquiring::Result<()> {
    let client = Client::new("merchant token");
    let invoice = client
        .create_invoice(&InvoiceRequest::new(Money::new(42_00, Currency::UAH)))
        .await?;
    println!("pay at {}", invoice.page_url);
    Ok(())
}
```

Part of [monobank-rs](https://github.com/OlexiyOdarchuk/monobank-rs), an unofficial
Rust SDK for the monobank APIs. Most users depend on the `monobank` crate instead.
