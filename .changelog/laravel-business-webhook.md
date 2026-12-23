- `monobank-laravel`: a route for the corp-api payment webhook,
  `POST /webhooks/monobank/business`, with the event `BusinessWebhook`. It needs
  `MONOBANK_BUSINESS_WEBHOOK_SIGNING_SECRET` and a registered `BusinessWebhookTokens`.
  `monobank_laravel::webhooks` turns it on when the app has both (404 when it has neither,
  and the start fails with only one), so an app that set up nothing for corp-api webhooks changes nothing. An app that already
  registers its own `monobank::business::webhook::Receiver` and mounts `webhooks` now gets
  the route on, and has to listen to `BusinessWebhook` to start.
