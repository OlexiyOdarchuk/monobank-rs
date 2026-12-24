- `monobank-laravel`: a failure of `CacheDeduper`'s cache store logs one warning with the
  operation (`claim`, `confirm` or `release`), the store's name and the class of the error
  (its type and, when an I/O error is anywhere in the chain, its kind), never the error's
  text. For confirm and release it sits beside the SDK's own warning, which says what
  happens to a redelivery.
