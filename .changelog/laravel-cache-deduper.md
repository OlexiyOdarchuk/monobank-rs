- `monobank-laravel`: when the app's default cache store is shared (`database`, `redis` and
  the like), the webhook routes remember processed events in it (`CacheDeduper`), so a
  repeat is not handled again on another instance or after a deploy. A store that cannot be
  reached then answers the bank 503, and the `database` store needs the cache tables.
