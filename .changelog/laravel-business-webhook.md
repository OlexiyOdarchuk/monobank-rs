- `monobank-laravel`: a route for the corp-api payment webhook,
  `POST /webhooks/monobank/business`, with the event `BusinessWebhook`. It needs
  `MONOBANK_BUSINESS_WEBHOOK_SIGNING_SECRET` and a registered `BusinessWebhookTokens`.
  `monobank_laravel::webhooks` turns it on when the app has both (404 when it has neither,
  and the start fails with only one), so apps that take no corp-api webhooks change nothing.
