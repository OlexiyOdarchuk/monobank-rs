- `monobank-laravel`: a route for the corp-api payment webhook,
  `POST /webhooks/monobank/business`, with the event `BusinessWebhook`. It needs
  `MONOBANK_BUSINESS_WEBHOOK_SIGNING_SECRET` and a registered `BusinessWebhookTokens`. With
  the `business` feature, `monobank_laravel::webhooks` mounts it too, so an app that uses
  that line and takes no corp-api webhooks mounts the other routes by their own functions.
