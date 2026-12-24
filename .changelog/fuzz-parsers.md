- Fuzz targets (`fuzz/`, cargo-fuzz) for the webhook and callback parsers and checks of
  every API, the corp-api token endpoint, the relay's filter, request bodies and pull
  query, and the reading of the bank's answers; CI runs them on pull requests that touch
  the crates and weekly. No change to the published API.
- `monobank-personal` and `monobank-acquiring` turn on `serde_json`'s `float_roundtrip`
  feature: an unknown webhook event, or an acquiring statement whose `metadata` holds a
  number that is not exactly an `f64`, is now equal after a trip through JSON or
  `serde_json::Value` (a queue, a cache). Cargo turns the feature on for the whole
  build, so every crate that reads floats with `serde_json` gets the exact reading, at a
  small cost in float parsing speed. Found by the `personal_parse` fuzz target.
