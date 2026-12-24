- `business::Client::statement_stream` cuts a `to` more than an hour after now to that
  hour, as the personal stream does since #250: oldest first, a far-future `to` sent one
  empty 31-day call for every month up to it. A `from` more than an hour in the future
  is `Error::InvalidRequest`. The pure function behind both moved to `monobank-core`
  (hidden).
