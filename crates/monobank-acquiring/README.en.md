# monobank-acquiring

[🇺🇦 Українська](README.md) · 🇬🇧 English

monobank acquiring: invoices, holds, refunds, card payments, receipts and fiscal checks,
the merchant's statement, QR cash desks, saved cards with Apple Pay and Google Pay,
subscriptions, monopay keys and the signature of the monopay button's orders, split
payments, terminals in a smartphone (T2P) and POS refunds; and around them: a webhook
receiver that checks the bank's signature and filters redeliveries (with an axum router
behind the `axum` feature and an actix-web resource behind `actix-web`), waiting for an invoice to settle, a basket checked against the
amount, reconciliation of the statement with your records, and what a failed subscription
charge means.

The signature of the monopay button's orders (`monopay::MonopaySigningKey`) follows the
published algorithm but has not yet been checked against the live bank.

Next to the async client (tokio) there is a blocking one (`blocking::Client`, the
`blocking` feature, no tokio) and the pure `calls`, which build a request and read the
answer without I/O, for a transport of your own or a device. Without the `std` feature
the crate builds `no_std` with `alloc`.

The default features are `std`, `tokio` and `rustls`. With them off, name the client and
its TLS: `native-tls` alone brings no client, and `blocking` needs `rustls` or
`native-tls`. A build without tokio needs the defaults off.

```toml
# The async client, TLS through the platform's library:
monobank-acquiring = { version = "1", default-features = false, features = ["tokio", "native-tls"] }
# The blocking client, no tokio:
monobank-acquiring = { version = "1", default-features = false, features = ["blocking", "rustls"] }
```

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

Tips and employees (`EmployeeId`, `Employee`, `employees()`,
`InvoiceRequest::tips_employee`, `TipsInfo`, `Invoice::tips_info` and `tips()`) are
marked `#[deprecated]`: they are gone from the bank's current docs (spec `v2412` and the
portal). The bank still answered `GET /api/merchant/employee/list` on 2026-12-23, but
they may stop working.

Undocumented API behaviour (an unknown enum value, a body the SDK cannot read, an error
status the spec does not list, a new field) is logged once at `warn` with a link to a
prefilled issue. Turn on the `autoreport` feature in your final application to send such
reports automatically: names and JSON types only, never a value. Details:
[Undocumented behaviour reports](https://github.com/OlexiyOdarchuk/monobank-rs/blob/main/README.en.md#undocumented-behaviour-reports).
