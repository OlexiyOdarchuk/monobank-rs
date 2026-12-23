- `scripts/spec-drift.py` pins the acquiring spec that the docs portal ships inside its
  JavaScript (`v2412`, saved as `specs/acquiring-portal.json`), read as data by a literal
  parser that never runs the bundle, with the same hash as go-monobank-sdk.
- `scripts/endpoints.py` also checks the paths of that spec against the acquiring crate's
  path aliases.
