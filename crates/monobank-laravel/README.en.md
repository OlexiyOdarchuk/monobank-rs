# monobank-laravel

[🇺🇦 Українська](README.md) · 🇬🇧 English

monobank for [Laravel for Rust](https://laravel.com/rust/docs): one
service provider gives the app its monobank clients, configured from `.env`. The
[guide](https://monobank.ishawyha.dev/rust/en/guides/laravel/monobank-laravel/) on the
documentation site goes through it step by step.

```toml
[dependencies]
monobank-laravel = { version = "0.7", features = ["personal", "acquiring"] }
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
| acquiring, test token | `MONOBANK_ACQUIRING_TEST_TOKEN` | `monobank::acquiring::Client` in `Mode::Test` |
| corp-api | `MONOBANK_BUSINESS_TOKEN` | `monobank::business::Client` |
| Покупка частинами (installments) | `MONOBANK_INSTALLMENT_STORE_ID`, `MONOBANK_INSTALLMENT_SECRET` | `monobank::installment::Client` |
| corporate (providers) | `MONOBANK_CORPORATE_KEY_FILE` | `monobank::corporate::Client` |
| Open Banking | `MONOBANK_OPENBANKING_CERT_FILE`, `MONOBANK_OPENBANKING_KEY_FILE`, optional `MONOBANK_OPENBANKING_ENVIRONMENT`, `MONOBANK_OPENBANKING_ROOT_CERT_FILE` | `monobank::openbanking::Client` |

`MONOBANK_USER_AGENT=shop/2.0` (optional) names your app in the `User-Agent` of every
client: `shop/2.0 monobank-rs/<version>`. It may hold only printable ASCII and spaces. The
bank gets it with every request, so no secrets or personal data. Unset or empty, the header
is the SDK's name only; `APP_NAME` is never used for it.

No variable falls back to another. The acquiring test token from
<https://api.monobank.ua/> is your personal token, and it has its own variable,
`MONOBANK_ACQUIRING_TEST_TOKEN`: the client it gives is built with `Mode::Test`, so it
refuses, before sending, the calls that go wrong on a test token (split payments,
receipts). The mode travels with the credential, so there is no flag to leave on in
production.

- Set one of `MONOBANK_ACQUIRING_TOKEN` (the merchant token from the business cabinet)
  and `MONOBANK_ACQUIRING_TEST_TOKEN`. The app does not start when both are set, nor when
  `MONOBANK_ACQUIRING_TOKEN` equals `MONOBANK_PERSONAL_TOKEN`: a test token in the
  production slot takes no money. A test token equal to the personal token is fine, that
  is what it is. `MONOBANK_PERSONAL_TOKEN` is never read for acquiring.
- `MONOBANK_ACQUIRING_TEST_TOKEN` set while `APP_ENV` is `production` (the default when it
  is unset) logs a warning at startup, and the app still starts.
- The acquiring webhook route works with either client: the bank's webhook key is the same
  for test and production.

The corporate key and the Open Banking certificate are files: the variable holds a path
(absolute, or relative to the app's base path, the directory it starts from or
`APP_BASE_PATH`, as laravel-rust reads its own files), and the app reads the file when it
starts, with no call to the bank.

- `MONOBANK_CORPORATE_KEY_FILE`: the company's secp256k1 private key as PEM (SEC1 or
  PKCS#8, not encrypted). The key id (`X-Key-Id`) is computed from the key, so it has no
  variable.
- `MONOBANK_OPENBANKING_CERT_FILE`: the QWAC certificate chain as PEM, the leaf first.
  `MONOBANK_OPENBANKING_KEY_FILE`: the leaf's private key as PEM, not encrypted. Set both
  or neither. There is no token: the bank knows the app by its certificate.
- `MONOBANK_OPENBANKING_ENVIRONMENT`: `production` (when unset) or `stage`, for a test
  certificate from the desk. `MONOBANK_OPENBANKING_ROOT_CERT_FILE`: a PEM file with a
  private CA to trust instead of the system's roots, for a test host; production needs none. Neither is a client
  of its own: set without the certificate and key, they stop the start.
- A file that is missing, unreadable or not a usable key or certificate stops the start.
  The message names the variable and the path, never the file's content.
- Protect the private key files: `chmod 600`, keep them outside `public/`, and never commit
  them. On Unix, a key file that the group or others can read does not stop the start, but
  the app logs a warning that names the variable and the file's mode.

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
- With the `personal` feature, `monobank::personal::PublicClient` is always there: it
  needs no token. Take it for exchange rates (jars are `monobank::personal::jar::JarClient`).
  The personal webhook route fetches the bank's key with it, so your own (a proxy, another
  base URL), registered in `with_services` or in a provider added after this one, serves
  the route too; point it only at the bank or a proxy you trust, since the key that checks
  the events comes through it. A rate limiter on this client paces the rates only:
  the receiver fetches the key past it.
- A bank error (`monobank::Error`) that reaches `?` answers 502. So do the SDK's own
  refusals before sending (`Error::InvalidRequest`), though they are the app's mistakes;
  match the error in the handler to answer those differently. Set another status in
  `with_errors`.
- A variable set without its API's feature does not stop the start (unless it is not valid
  UTF-8): the boot logs a warning that names the variable and the feature.
- The app does not start when a `MONOBANK_*` variable of the process is not valid UTF-8 (not
  checked under `APP_ENV=testing`; only a warning when the app's `Env` does not look like the
  process's), when `MONOBANK_USER_AGENT` holds anything but printable ASCII and spaces, a
  variable is set but blank (only spaces), only one of the installment pair or of the Open
  Banking certificate and key is set, both acquiring tokens are set, the business webhook's
  previous signing secret is set without the current one or equals it, the Open Banking
  environment is neither `production` nor `stage`, or `MONOBANK_ACQUIRING_TOKEN` equals
  `MONOBANK_PERSONAL_TOKEN`. The message names the variable, never its value. The package
  makes no call to the bank at startup.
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
| `personal` | `personal_routes` | `GET`, `POST /webhooks/monobank/personal/<secret>` | `PersonalWebhook` |
| `acquiring` | `acquiring_routes` | `POST /webhooks/monobank/acquiring/<secret>` | `AcquiringWebhook` |
| `installment` | `installment_routes` | `POST /webhooks/monobank/installment` | `InstallmentCallback` |
| `business` | `business_routes` | `POST /webhooks/monobank/business` | `BusinessWebhook` |
| `business` | `business_token_routes` | `POST /webhooks/monobank/business/token` | none: the token endpoint |

`monobank_laravel::webhooks` mounts the routes of every API feature that is on.

The corp-api route needs the `MONOBANK_BUSINESS_WEBHOOK_SIGNING_SECRET` variable (the
webhook's `signingSecret`) and the valid `access_token`s of the token endpoint. The package
serves that endpoint: set the webhook's `login` and `token_secret` in
`MONOBANK_BUSINESS_WEBHOOK_LOGIN` and `MONOBANK_BUSINESS_WEBHOOK_TOKEN_SECRET` (at least
32 bytes), mount `business_token_routes` (or `webhooks`), and give the bank
`<origin>/webhooks/monobank/business/token` as `token_url`; the route's tokens are the ones
the corp-api route accepts. While the secret is replaced, the old pair goes into
`MONOBANK_BUSINESS_WEBHOOK_PREVIOUS_LOGIN` and `MONOBANK_BUSINESS_WEBHOOK_PREVIOUS_TOKEN_SECRET`,
and the old `signingSecret`, if it changes too, into
`MONOBANK_BUSINESS_WEBHOOK_PREVIOUS_SIGNING_SECRET`: the receiver accepts deliveries signed with
either. With a token endpoint of your own, register a `BusinessWebhookTokens` in `with_services`
instead. With neither the signing secret nor tokens, `monobank_laravel::webhooks` leaves this
route off (404, one `info` line in the log); with only one of the two the app does not start. The
token route under `webhooks` is off the same way without the token credentials.

The app's own `monobank::business::webhook::Receiver` turns the route on too, so it needs a
`BusinessWebhook` listener. Make the webhook's `hook_url` from your origin and
`monobank_laravel::webhook::BUSINESS_PATH`: `url::route(webhook::business, ())` gives no
address under `webhooks`. Register `BusinessWebhookTokens` in `with_services`, a
`#[singleton]` function, or a provider added after `MonobankServiceProvider`.

The personal and acquiring routes end in a secret segment, so the webhook's address is
one outsiders cannot guess. Make one per route, at least 32 characters of
`A-Z a-z 0-9 - _`:

```sh
openssl rand -base64 32 | tr '+/' '-_' | tr -d '='
```

and put them into `.env`:

```sh
MONOBANK_PERSONAL_WEBHOOK_PATH_SECRET=...
MONOBANK_ACQUIRING_WEBHOOK_PATH_SECRET=...
```

Then give the bank the full address: `webhook::personal_path(secret)` for `set_webhook`
(the route answers `GET` there with 200 too), `webhook::acquiring_path(secret)` as
the `webHookUrl` of each invoice. Both return the path as a `Secret`, so `Debug` shows
`***`:

```rust
use laravel::OrAbort;
use monobank_laravel::{MonobankConfig, webhook};

let config = laravel::config();
let secret = config
    .get::<MonobankConfig>()
    .and_then(|monobank| monobank.personal_webhook_path_secret.as_ref())
    .or_abort(500)?;
let path = webhook::personal_path(secret);
mono.set_webhook(&laravel::url::to(path.expose_secret()))
    .await?;
```

- Another last segment gets 404, the same answer for every wrong segment.
- The app does not start when a route is mounted and its variable is missing or not of
  that form, and also when a variable is set but not of that form, mounted or not (as
  for a blank token). The message names the variable, never the value. The secret is held as
  `Secret`, and `route:list` shows `{secret}`, not the value.
- laravel-rust records the request's path, the secret included, in every log line
  written during the request (`request.path`, in text and JSON): also in the error
  report of a 5xx, such as a failed listener's, and in the logs of listeners that run
  within the request. It is also in the access line (`debug` outside `local`) and in
  the `url.path` of the OpenTelemetry span. A proxy in front records it too. Error
  reports and traces often go to an outside service: keep all of these as protected as
  `.env`, or filter the path out before they leave the app.
- To change the address, set a new secret and point the bank at it: `set_webhook`
  again, and new invoices get the new `webHookUrl`. Invoices made before still send to
  the old address, which then gets 404.
- A handler mounted at a path of your own
  (`route.post("/pay/mono/...", webhook::acquiring).middleware(webhook::body_limit())`)
  is at the address you chose, and no secret is checked there: give that path a random
  last segment too.
- The installment route stays `/webhooks/monobank/installment`: the bank signs its
  callback with the store's own secret.

The API's receiver checks each delivery: signature, size (up to 1 MiB, enforced on the route
before the body is read), repeats. A new event goes to the app's listeners:

```rust
use laravel::event::{Event, listener};
use monobank::acquiring::invoice::InvoiceStatus;
use monobank_laravel::AcquiringWebhook;

#[listener(queued)]
pub async fn paid(event: Event<AcquiringWebhook>) -> laravel::Result<()> {
    // `None`: signed, and the SDK could not read it. Never a payment.
    if let Some(invoice) = event.event.as_invoice()
        && invoice.status == InvoiceStatus::Success
    {
        // Find the order by `invoice_id`, check the amount and currency, then mark it
        // paid.
    }
    Ok(())
}
```

- Before acting on an acquiring webhook, match its `invoiceId`, amount, currency and
  `reference` to an invoice your app created.
- The bank gets 200 (handled, or a repeat; on every route but installment's also a
  signed body the SDK could not parse, or on the corp-api route an event type it does not
  know, which listeners get as `WebhookEvent::Unparsed`),
  401 (no signature, or not the bank's; corp-api: a token that is not among yours), 400
  (installment: a signed body that is not an order's state; any route: a
  multipart body), 408 (a body that did not arrive whole or was slower than the server's
  `body_timeout`), 413, 503 (on the corp-api route also: no token, a lookup of
  `BusinessWebhookTokens::try_new` that failed, a server clock more than 300 s off the
  bank's, or an unknown signature version), and 500 when a listener returned an error or
  panicked. On a 500 the bank
  sends the event again and all listeners run again, including those that had already
  succeeded, so make listeners safe to repeat. The corp-api route refuses with the JSON the
  spec suggests, `{"error":"…"}`.
- A queued listener counts as done once its job is on the queue: a later failure is
  handled by the queue's retries and `failed_jobs`, not by the bank. The job holds the
  event, with its personal data, in the queue store and in `failed_jobs`.
- The app does not start when a route is mounted but its receiver has no client
  (acquiring and installment: their variables, or the app's own client in
  `with_services`) or its event has no listener: the bank would get 200 and the events
  would be lost.
- When the default cache store is shared (`CACHE_STORE=database`, `redis` and the like),
  processed events are remembered in it for a day: a repeat does not run the listeners on
  another instance or after a deploy. The `database` store needs the cache tables
  (`laravel::cache::tables!()`); while the store cannot be reached the bank gets 503 and
  sends the event again. A custom cache driver counts as shared too; without locks every
  webhook gets 503. With a `failover` store everything is in the first store of its list.
  With the `memory` store repeats are recognised in the process's memory only.
- An event whose handling was cut off (the process was killed) stays claimed for at most
  30 s from its start: a repeat before that gets 503, a later one runs the listeners from
  the beginning.
- `PersonalWebhook`, `AcquiringWebhook` and `InstallmentCallback` can go to a queued listener
  (`#[listener(queued)]`); `BusinessWebhook` cannot.

## Command

With the `personal` feature, `monobank:webhook [url]` registers the personal webhook
with monobank (`set_webhook`), so the app needs no separate script:

```sh
laravel monobank:webhook                                      # APP_URL and the mounted route
laravel monobank:webhook https://shop.example.com/hooks/mono  # a URL of your own
```

- Without `url` the address is `APP_URL` plus the path of the personal webhook route the
  app mounted, with its path secret (`MONOBANK_PERSONAL_WEBHOOK_PATH_SECRET`). A handler
  mounted at a path of your own gives that path.
- The command fails with a message that names what is missing, and sends nothing, when
  there is no personal client (`MONOBANK_PERSONAL_TOKEN`) or, without `url`, the route is
  not mounted. When the bank refuses, the command shows the bank's reason and exits with
  status 1.
- Prefer the form without `url`: a URL that holds the secret, given as an argument, ends
  up in the shell's history and in the process list (`ps`). The URL the command builds
  must be `https` (the bank takes only those), so set `APP_URL` to the app's public
  `https` address; otherwise the command names `APP_URL` in its message and sends nothing.
- It prints only the address's origin (`https://shop.example.com`), never the path, which
  holds the secret; the path is also removed from the bank's messages.
- Events may start right after the bank accepts the URL, so the app must be running at
  `APP_URL` with the route mounted when the command is run. The spec also describes a
  `GET` to the URL first; monobank's support said on 2026-12-23 that the bank sends none.

Features, one per API, none on by default: `personal`, `acquiring`, `business`,
`installment`, `corporate`, `openbanking`; TLS `rustls` (default) or `native-tls`;
`autoreport` (below). Needs
Rust 1.99, as `laravel-rust` does.

Use the same minor version of `monobank-laravel` and `laravel-rust`.

Part of [monobank-rs](https://github.com/OlexiyOdarchuk/monobank-rs), an unofficial Rust
SDK for the monobank APIs.

Undocumented API behaviour (an unknown enum value, a body the SDK cannot read, an error
status the spec does not list, a new field) is logged once at `warn` with a link to a
prefilled issue. Turn on this package's `autoreport` feature in your application to send such
reports automatically: names and JSON types only, never a value. Details:
[Undocumented behaviour reports](https://github.com/OlexiyOdarchuk/monobank-rs/blob/main/README.en.md#undocumented-behaviour-reports).
