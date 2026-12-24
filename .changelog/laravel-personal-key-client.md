- `monobank-laravel`: with the `personal` feature the provider registers
  `monobank::personal::PublicClient` (no token needed), so handlers can inject it for
  exchange rates and jars, and the provider's personal webhook receiver fetches the
  bank's key with it. An app's own `PublicClient` in `with_services` (a proxy, another
  base URL) replaces it for both.
