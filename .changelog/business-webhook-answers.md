- `monobank-business`'s webhook receiver answers so that corp-api delivers again what
  may pass later: 503 when `active_tokens` fails or returns no token (it may now return
  a `Result`, see `webhook::ActiveTokens`), for a valid signature more than 300 s off
  the clock, and for an unknown `X-Bank-Signature-Version`; 408 from `into_router` for a
  body that broke off. `Content-Type` no longer refuses a delivery. A signed
  `X-Bank-Event-Type` the spec does not list comes as `WebhookEvent::Unparsed` with an
  `unknown-value` report. `ReceiverBuilder::add_signing_secret` accepts a second secret
  while `save_webhook` replaces it, and `on_rejected` and logging by variant and status
  work as in the other receivers. Reasons and what is refused match go-monobank-sdk:
  an amount in a string must be a JSON number (`"007"` is unparsed), a time `-0` is read,
  and a string with a lone surrogate escape names its field.
- `monobank-core`: `WebhookError` gains `TokensUnavailable`, `OutsideWindow`,
  `UnsupportedVersion` (503) and `IncompleteBody` (408); `report::KIND_UNKNOWN_VALUE`.
- `monobank-laravel`: `BusinessWebhookTokens::try_new` takes a token lookup that can
  fail; its error, like an empty list, answers 503 on the business route.
