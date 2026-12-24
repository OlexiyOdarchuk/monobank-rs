- `monobank-laravel`: the package serves the corp-api webhook's token endpoint. With
  `MONOBANK_BUSINESS_WEBHOOK_LOGIN` and `MONOBANK_BUSINESS_WEBHOOK_TOKEN_SECRET` (and an
  optional `..._PREVIOUS_LOGIN`/`..._PREVIOUS_TOKEN_SECRET` pair while the secret is
  replaced), the provider registers a `TokenEndpoint`, `webhook::business_token_routes`
  serves it at `POST /webhooks/monobank/business/token` (`webhooks` mounts it too, off
  without the credentials), and the business receiver accepts its tokens, with no code of
  the app's own. A half-set pair or a token secret under 32 bytes stops the start. An app's
  own `TokenEndpoint` or `BusinessWebhookTokens` replaces the provider's. The route
  answers as `TokenEndpoint::into_router` does, and the 413 and 408 it finds while
  reading the body reach the endpoint's `on_rejected` hook (#322); the `business` feature
  now turns on `monobank/axum`.
