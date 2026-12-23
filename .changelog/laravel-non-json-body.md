- `monobank-laravel`: a webhook body that is not JSON, sent as `application/json`, now
  reaches the receiver instead of being answered 400 by Laravel. A signed one is kept as
  `WebhookEvent::Unparsed` and answered 200 on the personal and corp-api routes, so the
  event is not lost. The webhook handlers take `webhook::RawDelivery` in place of
  `laravel::http::Request`.
