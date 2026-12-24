- `monobank-laravel`: with the `personal` feature the provider registers
  `monobank::personal::PublicClient` (no token needed), so handlers can inject it for
  exchange rates, and the provider's personal webhook receiver fetches the bank's key
  with it. An app's own `PublicClient` in `with_services` or in a provider added after
  this one (a proxy, another base URL) replaces it for both; a rate limiter on it also
  delays the webhook key.
