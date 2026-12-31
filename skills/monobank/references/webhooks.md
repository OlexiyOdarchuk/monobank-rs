# Webhooks

Rules, whichever framework you use:

1. **Verify the signature of every webhook** before you act on it. Anyone on the internet can
   post to your URL. The personal API signs events: `X-Key-Id` names the key (the `key_id` of
   `PublicClient::server_key`) and `X-Sign` is the base64 of a raw 64-byte `r||s` ECDSA signature
   (secp256k1, SHA-256 of the exact body). The corporate spec v261113 documents this for its
   webhooks; the personal spec does not, it was observed on 2026-12-16. Verify against the exact bytes of the body, before any re-serialising.
2. **Answer fast.** The bank waits 5 s for a `200`. It retries after 60 s and 600 s and, after
   the third failure, turns the webhook off; `Client::set_webhook` turns it on again. Do the slow
   work later.
3. **Handle duplicates and redelivery.** The same event can arrive more than once. Record what you
   handled, by a key of the event, and record it in the same step as you check it.
4. **If your processing fails, say so** (answer an error), so a later delivery is processed. Do
   not record an event as handled before it is.
5. **Limit the body** you read (1 MiB is `DEFAULT_MAX_BODY_BYTES`) in your framework, so a huge
   body is not read into memory.
6. **The URL is a secret too.** Serve the webhook at a path with a secret segment read from
   config, not in the query: `/webhooks/monobank/personal/<secret>` with the secret from
   `MONOBANK_PERSONAL_WEBHOOK_PATH_SECRET`, and `/webhooks/monobank/acquiring/<secret>` with
   `MONOBANK_ACQUIRING_WEBHOOK_PATH_SECRET` (the names the Laravel packages use). The secret is at
   least 32 characters of `A-Z a-z 0-9 - _`, for example
   `openssl rand -base64 32 | tr '+/' '-_' | tr -d '='`. To change the personal one, serve the new
   path, call `set_webhook` with the new URL, and keep the old path for about 11 minutes (the bank
   redelivers after 60 and 600 s). Acquiring has no `set_webhook`: each invoice carries its own
   `webHookUrl`, so give new invoices the new URL and keep the old path until the invoices that
   carry it are final. `Debug` of the SDK's types shows only the origin. Never log the URL.
7. A new event field or status must not crash the handler: unknown values are `Unknown(..)`.
   A signed personal, corporate, acquiring or corp-api event the SDK cannot read (no id,
   status, amount or currency, another type, any key twice) reaches the handler as
   `WebhookEvent::Unparsed`, never as a payment: store `body()` and alert, and show the developer `report()` (a message
   with a prefilled issue link, no personal data in it). Never drop it in a `_ => Ok(())` arm.
8. **A signed event is not necessarily about your account.** One key signs every customer's
   events, so a signed event can be about an account that is not yours. An app
   that acts on money arriving checks that the account is its own, matches the amount and
   comment to its own order, and deduplicates. `ReceiverBuilder::accounts` does the first part
   (below).

## Redeliveries and your own deduper

| API | Bank waits | Delivers again |
|---|---|---|
| Personal | 5 s | The bank retries after 60 and 600 s, then disables the webhook after the third failure. Bank support confirmed on 2026-12-24 that sending stops after these failures, and said on 2026-12-30 that the webhook has to be registered again for later transactions. Once the endpoint is working, call `Client::set_webhook` again. |
| Corporate | 5 s | at most 3 tries (at once, 60 s, 600 s); stays on |
| Acquiring | not documented | up to 3 attempts in all, until it gets 200 (the spec is not consistent on this) |
| corp-api | 15 s, no redirects | after timeout, connection error, 3xx, 408, 429, 5xx; never after another 4xx. Per bank support (2026-12-24): 5 attempts, one every 4 minutes (the spec says about every five minutes, and not to rely on the interval or a fixed number of attempts); `Retry-After` is ignored; `X-Bank-Delivery-Id` is new on every attempt (use the dedup key); changing the receiver's token stops sending; same-company transfers arrive as two events |

Dedup keys: `personal|account|id` and `corporate|account|id`; `acquiring|invoiceId|<SHA-256 of
the body>`; `business|payment.id|status|reverse|X-Bank-Event-Type`;
`installment|order_id|state|order_sub_state`. The API's name comes first, so receivers can
share a store. In production implement `Deduper` over a
store all instances share: `claim` takes a free key in one step (`Claim::Claimed(token)`,
`InProgress` answered 503, `Done` answered 200), `confirm` marks it done for the window
(no token), `release` frees it only if it still holds the claim's token. Tokens:
`ClaimToken::random()`. A failed store is `Error::Deduper` (503). Lease 1 to 59 s
(`dedup_lease`, default 30 s). Each call to the store has 2 s. The trait's docs give the Redis and SQL steps.

Inside one process a receiver runs one delivery of an event at a time: a repeat waits for the
first and gets its result, however long the handler of `handle` takes; states of one payment (business),
order (installment) or invoice (acquiring) run one after the other (this orders nothing). An
event handled but not recorded is remembered (the last 1024). Between processes only the
deduper's lease holds: 503 (`InProgress`), and a second run once a handler outlives it.
`ReceiverBuilder::handler_timeout` stops a slow handler (off by default). Before the program
ends, `Receiver::wait_for_handlers(timeout)` waits for handlers whose sender hung up and
returns how many did not finish: with axum after the server stopped, with actix-web between
`handle.pause()` and `handle.stop(true)`; a relay's `shutdown` comes before both. In a `handle`
or `receive` you call yourself, a delivery waits for another 3 s at most, then gets
`InProgress` (503): hold a `Pending` briefly, put slow work on a queue. A `Pending` holds its
event only until its lease ends; after that the event can run a second time in the same
process too, so confirm, or begin `Pending::handle`, within the lease.

<!-- example: monobank/webhook_dedup#deduper -->
```rust
/// The table behind a lock, as the `Deduper` a receiver calls. A real one runs the
/// SQL of `Table`'s comments against a database every instance shares.
struct TableDeduper {
    table: Mutex<Table>,
    started: Instant,
    /// How long a done key is kept: at least the bank's redelivery span.
    window: Duration,
}

impl TableDeduper {
    fn new(window: Duration) -> Self {
        Self {
            table: Mutex::default(),
            started: Instant::now(),
            window,
        }
    }

    fn now(&self) -> Duration {
        self.started.elapsed()
    }

    /// Each change above is one step, so a panic elsewhere leaves the table whole:
    /// keep serving webhooks.
    fn table(&self) -> MutexGuard<'_, Table> {
        self.table.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Deduper for TableDeduper {
    fn claim<'a>(
        &'a self,
        key: &'a str,
        lease: Duration,
    ) -> BoxFuture<'a, monobank::Result<Claim>> {
        Box::pin(async move {
            // Unique across instances. A store that fails returns `Error::Deduper`,
            // which the receiver answers 503.
            let token = ClaimToken::random()?;
            let now = self.now();
            let mut table = self.table();
            // In one process the cleanup is cheap enough to run on every claim; a
            // database runs it on a schedule instead.
            table.sweep(now);
            Ok(table.claim(key, token, now, lease))
        })
    }

    fn confirm<'a>(&'a self, key: &'a str) -> BoxFuture<'a, monobank::Result<()>> {
        Box::pin(async move {
            self.table().confirm(key, self.now(), self.window);
            Ok(())
        })
    }

    fn release<'a>(
        &'a self,
        key: &'a str,
        token: &'a ClaimToken,
    ) -> BoxFuture<'a, monobank::Result<()>> {
        Box::pin(async move {
            self.table().release(key, token);
            Ok(())
        })
    }
}
```

## What the SDK gives you

- `Client::set_webhook` (personal): registers your `https` URL; `Client::delete_webhook` turns the
  webhook off (an empty `webHookUrl`) for every program on the token, a relay included; see
  `personal.md`.
- `monobank::webhook` has the pieces a receiver is built from, for every API: `KeyCache` (the
  bank's key, refreshed when it rotates), `Deduper` with `MemoryDeduper` and `DedupKey` (redelivered
  events), `check_body_size` with `DEFAULT_MAX_BODY_BYTES`, `handle_with` (runs your handler and
  releases the event if it fails, so the redelivery is processed), `Delivery` and `WebhookError` (which knows the status to answer
  with; with the `axum` or `actix-web` feature a handler can return it as is).
- The personal API has a ready receiver: `monobank::personal::webhook::Receiver` checks the
  signature, the body size and redelivery, and gives you a `WebhookEvent`; with the `axum` feature
  `Receiver::into_router` is a ready `axum::Router`, with the `actix-web` feature
  `Receiver::into_actix_resource(path, handler)` a ready `actix_web::Resource` with the same
  answers (set the URL without a trailing slash; clone the receiver into the `HttpServer::new`
  factory). The acquiring, installment and business receivers have both too, and so does
  the business `TokenEndpoint` (`into_router`, `into_actix_resource(path)`). A whole app on
  either framework (a client in the state, the receiver, the relay's API, the business
  token endpoint, the relay stopped before the server on Ctrl+C or SIGTERM, within a time limit):
  `crates/monobank/examples/web_axum.rs` and `web_actix.rs`. Run
  the receiver in a task of its own, as its docs say. Read `cargo doc -p monobank --all-features`
  for the exact signatures. Other APIs (acquiring) and other frameworks: look for a `webhook`
  module before you write one, use only what you find there and do not invent an API; if there is
  none, say so and build the receiver by hand from `monobank::webhook` and the rules above.
- Several programs on one account (the bank keeps one webhook URL per token): do not share the
  token. Add relay targets to the personal receiver: `ReceiverBuilder::relay_to` with a `Filter`,
  or `relay_to_with` with a function (`monobank::personal::webhook::relay`). Targets get the
  bank's request byte for byte and check its signature themselves; call `Relay::shutdown` when the
  app stops. Only the owner's accounts and jars are relayed: give `ReceiverBuilder::source` a
  `Source::Bank` client (they are read from client-info), add shared cards or others' jars with
  `ReceiverBuilder::relay_accounts`, or relay everything with `ReceiverBuilder::relay_any_account`;
  with none of these `build()` fails. Other accounts' events still reach the handler, just not
  the targets. A program can register with a relay instead of the bank: `Source::Relay` and
  `Receiver::register`. To give other programs their own keys instead of the token,
  `ReceiverBuilder::relay_api` with a `RelayApi` (admin secret: 32 or more visible ASCII
  characters, no space or line break at either end; `account_token_check`,
  `state_file`, `trusted_proxies`), then `Relay::issue_key` with a `KeyRequest` (scope,
  `max_targets`, `expires_at`); with a `state_file`, build with
  `ReceiverBuilder::build_async` (one process per file: it waits up to 30 s for the old one,
  so stop that one first when you deploy); and serve `/relay/v1` with `Relay::serve` or, with the `axum`
  feature, `Receiver::relay_api_router` (with `actix-web`, `Receiver::relay_api_actix_service`
  for `App::default_service`). `relay_api` needs `source(Source::Bank(..))`,
  `relay_accounts` or `relay_any_account`. Programs register targets with the bank's own
  `POST /personal/webhook` (and read them with `GET /personal/client-info`) on the relay's
  host, or over `/relay/v1/targets`; `RelayApi::allow_private_targets`, `max_targets`,
  `failure_ttl` tune them, `Relay::targets` lists them as `TargetStatus` (`id`, `owner`:
  `TargetOwner`). `Relay::adopt_existing(&client)` puts the relay in front of the
  current webhook (on `AdoptError::is_unknown`, call it again);
  `Relay::bank_webhook_points_here` checks the bank still points at the relay. Devices
  behind NAT pull with their relay key: `GET /relay/v1/events/next?after=<cursor>&wait=25`
  answers the bank's body with `X-Sign`, `X-Key-Id` and `X-Mono-Relay-Cursor` (at least
  once; a new epoch, a seq gap or a `204` cursor above your `after` means catch up with
  a statement call, though either may also be events the key's scope no longer passes);
  `RelayApi::max_pull_bytes` caps the mailboxes' memory (at least `max_body_bytes`).
  A puller checks each pulled event with `Receiver::handle(&headers, &body, handler)`, as a
  webhook (no server needed); it stores the cursor only after the event is processed, keeps
  a `204`'s cursor too, skips an event `handle` refuses with a 4xx and pulls it again after a
  5xx. A gap or a `204` ahead is only a possible loss (scope skips look the same); a `400`
  ("the cursor is ahead of the relay") means drop the stored cursor and catch up. The
  relay key cannot read statements: the catch-up needs the account's token, one
  `Client::statement` per followed account under its real id (past 500 rows,
  `statement_stream`), starting a little before the newest event processed before the
  answer that showed the gap, the start kept until it succeeds but clamped again to 31
  days back when used (older events are lost then); the store drops the overlap by
  `(account, id)`. The `relay_pull` example tests that step as one function, and its
  client has an `IntervalLimiter`. The whole loop is
  `crates/monobank/examples/relay_pull.rs`. A server that serves the relay's API lets a
  request run more than 26 s (`axum::serve` has no timeout; actix-web's client request
  timeout covers only reading the request's head).
  `ReceiverBuilder::on_rejected` sees every error `into_router` or
  `into_actix_resource` answers, the 413 for a body over the limit, the 408 for one that
  broke off or timed out and a panic outside the handler included.
- `on_notice(|notice: &WebhookNotice| ..)`, on every receiver's builder, hears what went wrong
  without a refusal: `NotRecorded` (handled, not recorded), `NotReleased` (the handler failed,
  the event stays held until the lease ends), `Stale` (older than the age limit).
- The acquiring receiver gives a `WebhookEvent`: `Invoice(invoice)` or `Unparsed(event)`;
  `as_invoice()` is the invoice, if it is one.
- The final state of a personal payment made without a `callback_url` comes to the personal
  webhook as `WebhookEvent::Payment(event)`: `event.amount()`, `event.status()`. Look at the
  state: a final one may be a failure.
- The company's receiver is `corporate::webhook::Receiver::builder().corporate()`: 405 to
  `GET`, keys of its own. Only the personal receiver answers `GET` and `HEAD` with 200.
- The ready axum and actix-web routes check the signature header before they read the body:
  missing, or not a signature by its form, is 401 at once.
- The corp-api receiver checks the form of the headers and then the token before it reads the
  body, then the HMAC, then the time, and refuses with `{"error":"…"}`; in a handler of your own use `webhook::refusal(&error)`. Tokens
  from a database: `Receiver::builder_async`.
- Every ready axum and actix-web webhook route, business token endpoint and personal
  relay API route allows 10 s to read the entire body from the first read. Set
  `body_timeout(Duration)` on `ReceiverBuilder` or `TokenEndpointBuilder` to change it.
  A zero duration disables it. Expiry is logged, sent to `on_rejected` and answered
  408. Processing and waiting for a relay event are outside that limit.
  `monobank-laravel` uses the framework's `SERVER_BODY_TIMEOUT` instead.
- A host that reads the body itself (every receiver: personal, acquiring, installment,
  business; and `TokenEndpoint`) reports what it refused before `handle` with
  `receiver.refuse_too_large()` (413) or `receiver.refuse_incomplete_body()` (408): each
  logs it, calls `on_rejected` and returns the error to answer with.
- Your own handler for the business token endpoint (a server without a ready one): pass the
  headers and the body (at most `MAX_TOKEN_REQUEST_BYTES`) to `TokenEndpoint::issue`. Answer
  `Ok` with `IssuedToken::response()`, the whole 200 with `Cache-Control: no-store`; answer
  `Err` with its `status()`, its `body()` and `Content-Type: application/json`.
- Only some accounts in the handler (personal and corporate receivers):
  `ReceiverBuilder::accounts` with the ids of the accounts and jars from client-info
  (`AccountId::from(jar_id)` for a jar). An event of any other account is answered 200, never
  reaches the handler and never takes a place in the deduper; `Receiver::receive` returns it as
  `Delivery::OtherAccount`, and with `handle` or `into_router` `ReceiverBuilder::on_other_account`
  is called with it. The only non-200 is a failed relay of it, as for any event. Unset means
  every account; `build()` refuses an empty list or an empty id. Cards others shared with you and
  auxiliary jars send events under ids that client-info does not list: add them if needed. Events
  of a type the SDK does not know yet are not checked. The relay is separate: `relay_accounts`
  decides what is passed on to relay targets, `accounts` what your handler gets. monoКЕП callbacks
  (corporate) carry no account and are not filtered.
- In a Laravel for Rust app, `monobank-laravel` does the receiving: its routes verify, deduplicate
  and answer, and a verified event reaches your `#[listener]`; see the guide at
  <https://monobank.ishawyha.dev/rust/en/guides/laravel/monobank-laravel/>. By hand, the receivers'
  module docs show the handler: it returns a `laravel::Result` (Laravel's own `IntoResponse` does
  not take `WebhookError`) and runs the receiver in `laravel::task::spawn`, not `tokio::spawn`.
- Payments into a jar are for fundraising: tickets to a charity event, a fair or an auction whose
  proceeds go to the fundraiser fit. Selling goods or services for yourself through payments to
  a jar is not an official use, is regulated by the NBU, and should not be done; use acquiring
  for that.
- A receiver must read the bank's public key (and refresh it when `X-Key-Id` changes, at most once
  per 30 s, so forged requests cannot make you call the bank), check the signature over the exact
  body bytes, limit the body size, and record handled events. In-memory records are lost on
  restart: use a database in production.
- Acquiring signs its webhooks with ECDSA (P-256) and has its own bank key (`Client::pubkey`).
