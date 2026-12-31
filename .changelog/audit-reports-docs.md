- `edge`: a report counts as known, and is answered 202, only after it is stored; an equal
  report that arrives meanwhile is answered 503 ("being stored"), and the store goes on
  when the first request ends before it.
- `monobank-core`: `report::KIND_UNPARSED`, `KIND_UNKNOWN_VALUE` and `SDK` are hidden from
  the docs: they are not part of the API.
- Docs: what a report can show of an unknown enum value, what `autoreport` sends, and that
  business webhooks and installment callbacks are never sent. The `business_salary` example
  no longer prints the tax number it was given.
