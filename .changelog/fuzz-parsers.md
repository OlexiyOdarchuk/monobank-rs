- Fuzz targets (`fuzz/`, cargo-fuzz) for the webhook and callback parsers and checks of
  every API, the corp-api token endpoint, the relay's filter, request bodies and pull
  query, and the reading of the bank's answers; CI runs them on pull requests that touch
  the crates and weekly. No change to the published API.
