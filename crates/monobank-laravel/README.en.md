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

Each API's routes are mounted with its own function, in `routing.routes(..)`, outside
the `web` and `api` groups (in `web`, the CSRF check would answer the bank 403):

```rust
.with_routing(|routing, _| {
    routing.routes(monobank_laravel::webhook::acquiring_routes);
})
```

| Feature | Function | Route | Event |
|---|---|---|---|
| `personal` | `personal_routes` | `GET`, `POST /webhooks/monobank/personal` | `PersonalWebhook` |
| `acquiring` | `acquiring_routes` | `POST /webhooks/monobank/acquiring` | `AcquiringWebhook` |
| `installment` | `installment_routes` | `POST /webhooks/monobank/installment` | `InstallmentCallback` |

`monobank_laravel::webhooks` mounts the routes of every API feature that is on. The
API's receiver checks each delivery: signature, size (up to 1 MiB, enforced on the route
before the body is read), repeats. A new event goes to the app's listeners:

```rust
use laravel::event::{Event, listener};
use monobank::acquiring::invoice::InvoiceStatus;
use monobank_laravel::AcquiringWebhook;

#[listener(queued)]
pub async fn paid(event: Event<AcquiringWebhook>) -> laravel::Result<()> {
    if event.invoice.status == InvoiceStatus::Success {
        // Mark the order paid.
    }
    Ok(())
}
```

- The bank gets 200 (handled, or a repeat), 401 (no signature, or not the bank's), 400,
  413, 503, and 500 when a listener returned an error or panicked. On a 500 the bank
  sends the event again and all listeners run again, including those that had already
  succeeded, so make listeners safe to repeat.
- A queued listener counts as done once its job is on the queue: a later failure is
  handled by the queue's retries and `failed_jobs`, not by the bank. The job holds the
  event, with its personal data, in the queue store and in `failed_jobs`.
- The app does not start when a route is mounted but its receiver has no client
  (acquiring and installment: their variables, or the app's own client in
  `with_services`) or its event has no listener: the bank would get 200 and the events
  would be lost.
- Repeats are recognised in the process's memory, so after a restart a repeat can run
  the listeners a second time.
- `PersonalWebhook` cannot be queued; the other two can.

Features, one per API, none on by default: `personal`, `acquiring`, `business`,
`installment`; TLS `rustls` (default) or `native-tls`. Needs Rust 1.99, as
`laravel-rust` 0.4 does.

The package's version follows `laravel-rust`'s minor: `monobank-laravel` 0.4.x works with
`laravel-rust` 0.4.

Part of [monobank-rs](https://github.com/OlexiyOdarchuk/monobank-rs), an unofficial Rust
SDK for the monobank APIs.
