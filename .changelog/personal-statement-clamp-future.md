- `monobank-personal` and `monobank-corporate`: `statement_stream` cuts a `to` more than an
  hour after now to that hour, so a `to` in the future no longer ends the stream with the
  bank's 400 `Value 'from' must be before current time` before any row (#233, as
  go-monobank-sdk). A `from` after that hour is `Error::InvalidRequest`, with nothing sent.
