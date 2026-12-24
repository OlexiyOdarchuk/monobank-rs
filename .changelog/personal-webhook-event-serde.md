- `monobank-personal`: `webhook::WebhookEvent` has `Serialize` and `Deserialize`: the
  bank's envelope for a transaction and an unknown type (its `data` as sent), and
  `{"unparsed": "<base64 of the body>"}` for a body the SDK could not read; serializing
  such an event marks it as seen, so `Receiver::handle` does not warn about it.
  `UnknownEvent` equality compares type and data, not the dedup key.
- `monobank-laravel`: `PersonalWebhook` is `Queueable`: a queued listener
  (`#[listener(queued)]`) gets personal events.
