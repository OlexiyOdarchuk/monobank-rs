- `monobank-laravel`: a failure of `CacheDeduper`'s cache store logs one warning with the
  operation (`claim`, `confirm` or `release`), the store's name and the class of the error
  (its type and, for an I/O error, its kind), never the error's text.
