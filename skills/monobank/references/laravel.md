# Laravel for Rust (`monobank-laravel`)

The package wires the SDK into a Laravel for Rust app: `MonobankServiceProvider` builds the
clients from `MONOBANK_*` variables, `monobank_laravel::webhooks` mounts the webhook routes, and
each verified delivery is an event (`PersonalWebhook`, `AcquiringWebhook`, `InstallmentCallback`,
`BusinessWebhook`) for a `#[listener]`. Guides, one per API:
<https://monobank.ishawyha.dev/rust/en/guides/laravel/monobank-laravel/>.

Rules:

1. **Mount the webhook routes outside the `web` group** (`routing.routes(..)`): its CSRF check
   answers the bank 403.
2. **A handler takes a client by type**: `Inject<monobank::acquiring::Client>`. A listener gets
   one with `laravel::resolve::<monobank::installment::Client>().await?`.
3. **Build webhook and callback addresses from `APP_URL`** with `laravel::url::to`. The personal
   and acquiring paths hold a secret: `webhook::personal_path(secret)` and
   `webhook::acquiring_path(secret)` return a `Secret`; expose it only to build the URL, never log
   it. The secret comes from the `MonobankConfig` section (`laravel::config().get::<MonobankConfig>()`).
   The providers API's access callback is signed by nobody: end its path with a secret from a
   config section of the app's own, answer 404 to a request id the app did not make, and answer
   the bank a bare 200 with no client data.
4. **Check a webhook against your own record** before acting: the signature proves the sender,
   not the order. Act once (redeliveries happen) and queue slow work (`#[listener(queued)]`; not
   for `BusinessWebhook`).
5. **Replace a default by registering the same type later** (in the app's services, a `#[singleton]`, or
   a provider added after `MonobankServiceProvider`): clients, `PublicClient` (the personal route's
   key client), the receivers, `BusinessWebhookTokens`.
6. **Name the app with `MONOBANK_USER_AGENT`** (optional, `shop/2.0`): it goes before the SDK's
   name in the `User-Agent` of every client the provider makes. Printable ASCII and spaces only,
   or the app does not start; the bank sees it, so no secrets or personal data.

## Card payments

<!-- example: monobank-laravel/acquiring_app#checkout -->
```rust
/// Makes the invoice and sends the buyer to the bank's payment page.
pub async fn checkout(mono: Inject<monobank::acquiring::Client>) -> laravel::Result<Redirect> {
    // Load the order from your database; a fixed one here.
    let order = Order {
        id: "order-1001".to_owned(),
        total: Money::new(25_000, Currency::UAH),
    };
    let config = laravel::config();
    let secret = config
        .get::<MonobankConfig>()
        .and_then(|monobank| monobank.acquiring_webhook_path_secret.as_ref())
        .or_abort(500)?;
    // `url::to` puts `APP_URL` in front: the bank needs an https address it can reach.
    let webhook_url = laravel::url::to(webhook::acquiring_path(secret).expose_secret());
    let created = mono
        .create_invoice(&invoice_for(&order, webhook_url))
        .await?;
    // Store `created.invoice_id` with the order before the buyer can pay: the webhook
    // names the invoice by it.
    Ok(Redirect::to(created.page_url))
}
```

<!-- example: monobank-laravel/acquiring_app#matches -->
```rust
/// Whether a webhook is about this order's invoice; `invoice_id` is the one your own
/// `create_invoice` returned. The signature shows only that the bank sent it, and a matching
/// `reference` alone is never enough.
#[must_use]
pub fn matches(order: &Order, invoice_id: &str, invoice: &Invoice) -> bool {
    invoice.invoice_id.as_str() == invoice_id
        && invoice.amount == order.total.minor()
        && invoice.ccy == order.total.currency()
        && invoice.reference.as_deref() == Some(order.id.as_str())
}
```


## Покупка частинами: confirm after the callback

<!-- example: monobank-laravel/installment_app#listener -->
```rust
/// The callback is signed over its body only, so a captured one can be posted again: take
/// it as a hint, and act on what the bank answers.
#[listener(queued)]
pub async fn installment(event: Event<InstallmentCallback>) -> laravel::Result<()> {
    let mono = laravel::resolve::<monobank::installment::Client>().await?;
    // Two workers can take the same callback. What the bank answers a second confirm is not
    // documented, so hold a lock per order (`laravel::cache::lock`) around the check and
    // the confirm when more than one worker runs.
    let mut state = mono.order_state(&event.state.order_id).await?;
    if state.is_waiting_for_store_confirm() {
        // The buyer accepted. The bank's docs have the goods handed over now and the order
        // confirmed after; here it is confirmed first.
        state = mono.confirm_order(&event.state.order_id).await?;
    }
    // Also true when an earlier confirmation went through and its answer was lost.
    if state.is_paid() {
        // Mark the order ready to ship, once: the callback can come again.
    }
    Ok(())
}
```


## A longer memory of processed webhooks

<!-- example: monobank-laravel/own_services#receiver -->
```rust
// The personal webhook receiver, remembering processed events in Redis for a
// week instead of a day in the default store.
app.singleton(|app: Container| async move {
    let key_client = app.resolve::<PublicClient>().await?;
    let week = Duration::from_secs(7 * 24 * 60 * 60);
    let deduper =
        CacheDeduper::new(laravel::cache::manager().store("redis")?).window(week)?;
    Ok(Receiver::builder()
        .key_client(PublicClient::clone(&key_client))
        .deduper(deduper)
        .build()?)
});
```

## corp-api: save the webhook settings

<!-- example: monobank-laravel/business_app#save -->
```rust
/// Gives the bank both addresses with the webhook's secrets. The bank asks the token route
/// for a token while this call runs, and saves the settings only when it gets one, so the
/// app must already serve both routes at `APP_URL`.
pub async fn save_webhook(mono: Inject<monobank::business::Client>) -> laravel::Result<String> {
    let config = laravel::config();
    let monobank = config.get::<MonobankConfig>().or_abort(500)?;
    let login = monobank.business_webhook_login.as_ref().or_abort(500)?;
    let token_secret = monobank
        .business_webhook_token_secret
        .clone()
        .or_abort(500)?;
    let signing_secret = monobank
        .business_webhook_signing_secret
        .clone()
        .or_abort(500)?;
    let settings = WebhookSettings::new(login.expose_secret())
        .token_secret(token_secret)
        .signing_secret(signing_secret)
        .token_url(laravel::url::to(webhook::BUSINESS_TOKEN_PATH))
        .hook_url(laravel::url::to(webhook::BUSINESS_PATH));
    mono.save_webhook(&settings).await?;
    Ok("saved".to_owned())
}
```
