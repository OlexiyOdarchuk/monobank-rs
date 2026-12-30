- `monobank-business`: `execute_with_metadata` on both clients and `calls::with_metadata`
  give `X-Rate-Limit-Remaining` of the same successful answer next to its value (#275).
- `monobank-core`: `Call::map_with_headers`, as `map` with the headers of the answer (#275).
