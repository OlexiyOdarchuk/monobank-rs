- `monobank-personal` tests: the key-fetch tests and the test of a handler that panics
  after its lease run on signals (a `/bank/sync` that holds its answer until the test
  lets it go, tokio's paused clock for the lease), not on sleeps.
