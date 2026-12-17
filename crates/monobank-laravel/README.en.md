# monobank-laravel

[🇺🇦 Українська](README.md) · 🇬🇧 English

monobank for [Laravel for Rust](https://laravel.com/rust/docs) (`laravel-rust` 0.4): one
service provider gives the app its monobank clients, configured from `.env`.

```toml
[dependencies]
monobank-laravel = { version = "0.4", features = ["personal", "acquiring"] }
```

No API is on by default: list the ones the app uses.

```rust
// src/app.rs
Application::configure()
    .with_providers(|providers| {
        providers.add(monobank_laravel::MonobankServiceProvider);
    })
```

In `.env`, one variable per credential, only for the APIs you use:

| API | Variables | Client |
|---|---|---|
| personal | `MONOBANK_PERSONAL_TOKEN` | `monobank::personal::Client` |
| acquiring | `MONOBANK_ACQUIRING_TOKEN` | `monobank::acquiring::Client` |
| corp-api | `MONOBANK_BUSINESS_TOKEN` | `monobank::business::Client` |
| Покупка частинами (installments) | `MONOBANK_INSTALLMENT_STORE_ID`, `MONOBANK_INSTALLMENT_SECRET` | `monobank::installment::Client` |

No variable falls back to another. The acquiring test token from
<https://api.monobank.ua/> is your personal token. The app refuses to start when
`MONOBANK_ACQUIRING_TOKEN` equals `MONOBANK_PERSONAL_TOKEN`: a test token in the
production slot takes no money. To test acquiring, set only `MONOBANK_ACQUIRING_TOKEN` to
it; its own variable is issue
[#94](https://github.com/OlexiyOdarchuk/monobank-rs/issues/94).

A handler takes a client by its type:

```rust
use laravel::container::Inject;

pub async fn balance(mono: Inject<monobank::personal::Client>) -> laravel::Result<String> {
    let info = mono.client_info().await?;
    Ok(format!("{} accounts", info.accounts.len()))
}
```

- A client is there only when all its variables are set; otherwise a request that asks
  for it gets Laravel's 500. Replace any client with your own `app.singleton` in
  `with_services`.
- A bank error (`monobank::Error`) that reaches `?` answers 502. So do the SDK's own
  refusals before sending (`Error::InvalidRequest`), though they are the app's mistakes;
  match the error in the handler to answer those differently. Set another status in
  `with_errors`.
- A variable set without its API's feature does not stop the start: the boot logs a
  warning that names the variable and the feature.
- The app does not start when a variable is set but blank (only spaces), only one of the
  installment pair is set, or `MONOBANK_ACQUIRING_TOKEN` equals `MONOBANK_PERSONAL_TOKEN`.
  The message names the variable, never its value. The package makes no call to the bank
  at startup.
- Tokens are held as `Secret`, so `Debug` shows `***`.

## Webhooks

`monobank_laravel::webhooks` mounts the bank's webhook routes outside the `web` and
`api` groups (in `web`, the CSRF check would answer the bank 403):

```rust
.with_routing(|routing, _| {
    routing.routes(monobank_laravel::webhooks);
})
```

| Features, one per API, none on by default: `personal`, `acquiring`, `business`,
`installment`; TLS `rustls` (default) or `native-tls`. Needs Rust 1.99, as `laravel-rust` 0.4 does.

The package's version follows `laravel-rust`'s minor: `monobank-laravel` 0.4.x works with
`laravel-rust` 0.4.

Part of [monobank-rs](https://github.com/OlexiyOdarchuk/monobank-rs), an unofficial Rust
SDK for the monobank APIs.
