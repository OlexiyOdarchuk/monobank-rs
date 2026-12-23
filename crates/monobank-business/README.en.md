# monobank-business

[🇺🇦 Українська](README.md) · 🇬🇧 English

monobank corp-api for legal entities and sole proprietors: accounts and daily balances,
statements (with a stream over long periods), payments, salary contacts, salary
registries (in one call or in batches of up to 1000 people), payslips, and payment
webhooks. `webhook::Receiver` checks the signature, token and timestamp and
distinguishes statuses of the same payment. Enable `axum` for `into_router`.
Checked against spec 1.0.2, pending a live check with the bank.

```rust
use monobank_business::Client;

async fn balances() -> monobank_business::Result<()> {
    let client = Client::new("company token");
    for account in client.accounts().await? {
        println!("{:?}: {} {}", account.iban, account.balance, account.currency);
    }
    Ok(())
}
```

Part of [monobank-rs](https://github.com/OlexiyOdarchuk/monobank-rs), an unofficial
Rust SDK for the monobank APIs. Most users depend on the `monobank` crate instead, with
the `business` feature: `monobank::business::Client`.
