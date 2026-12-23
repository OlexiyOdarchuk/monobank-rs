- `monobank-laravel`: the webhook routes report a failed key fetch and a failed deduper to
  Laravel without their sources, which may hold connection details or a URL, as they
  already did for a failed token lookup. To see the source, set `on_rejected` on a
  receiver of your own.
