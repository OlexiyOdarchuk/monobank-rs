- `scripts/spec-drift.py` pins the spec of the docs portal's `monobank` section
  (monobank.ua/api-docs/monobank, `GET /bank/currency` today), saved as
  `specs/monobank-portal.json`, with the same hash as go-monobank-sdk; `scripts/endpoints.py`
  checks its paths against `monobank-personal`.
