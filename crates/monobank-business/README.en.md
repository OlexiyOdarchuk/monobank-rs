# monobank-business

[🇺🇦 Українська](README.md) · 🇬🇧 English

monobank corp-api for legal entities and sole proprietors: accounts and daily balances,
statements (with a stream over long periods), payments, salary contacts, salary
registries (in one call or in batches of up to 1000 people), payslips, and payment
webhooks. `webhook::Receiver` checks the signature, token and timestamp and
distinguishes statuses of the same payment. Enable `axum` for `into_router`, `actix-web` for `into_actix_resource`.
With `blocking` there is a blocking client, `blocking::Client` (ureq; no tokio and no
reqwest with `default-features = false, features = ["blocking", "rustls"]`); without the default features (`std`, `tokio`, `rustls`) the crate is `no_std` +
`alloc`: the models, the pure `calls` and `calls::StatementPager`, for a device.
Checked against spec 1.0.2, pending a live check with the bank.

To read the remaining request count, use
`client.execute_with_metadata(calls::accounts()?).await?`. The result pairs
`value` with `rate_limit_remaining` from the same response. A missing, repeated
or invalid `X-Rate-Limit-Remaining` gives `None`. An error carries no count, and the
statement and contact streams give none. Omit `.await` for the blocking client.

```rust
use monobank_business::Client;

async fn balances() -> monobank_business::Result<()> {
    let client = Client::new("company token");
    for account in client.accounts().await? {
        match account.currency {
            Some(currency) => println!("{:?}: {} {currency}", account.iban, account.balance),
            None => println!("{:?}: {} (unknown currency)", account.iban, account.balance),
        }
    }
    Ok(())
}
```

Part of [monobank-rs](https://github.com/OlexiyOdarchuk/monobank-rs), an unofficial
Rust SDK for the monobank APIs. Most users depend on the `monobank` crate instead, with
the `business` feature: `monobank::business::Client`.

Undocumented API behaviour (an unknown enum value, a body the SDK cannot read, an error
status the spec does not list, a new field) is logged once at `warn` with a link to a
prefilled issue. Turn on the `autoreport` feature in your final application to send such
reports automatically: names and JSON types only, never a value. Only the async client
does this; the blocking client reports nothing. Details:
[Undocumented behaviour reports](https://github.com/OlexiyOdarchuk/monobank-rs/blob/main/README.en.md#undocumented-behaviour-reports).
