- `edge`: equal reports that arrive while the first is being stored share its result; a
  failed write is no longer answered 202 to the others, and a report counts as known only
  after it is stored.
- `monobank-core`: `report::KIND_UNPARSED`, `KIND_UNKNOWN_VALUE` and `SDK` are hidden from
  the docs: they are not part of the API.
- Docs: what a report can show of an unknown enum value, what `autoreport` sends, and that
  business webhooks and installment callbacks are never sent. The `business_salary` example
  no longer prints the tax number it was given.
