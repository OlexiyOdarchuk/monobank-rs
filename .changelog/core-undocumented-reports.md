- Reports of undocumented API behaviour (#127): when the bank sends an enum value the SDK
  does not list, a body it cannot read, an error status the spec does not give for the
  endpoint, or a field the model lacks, the SDK logs it once at `warn` (target
  `monobank::report`) with a link to a prefilled issue. The new `autoreport` feature (off
  by default) also sends the report, names and JSON types only and never a value, to
  `https://monobank.ishawyha.dev/report/v1`, where the Worker in `edge/` opens or updates
  one issue per behaviour.
  Reports go through the client's proxy, and none is sent from a debug build, a
  process cargo started, a pre-release or `0.0.0`, or a client with an overridden base
  URL or adjusted HTTP client. `monobank-laravel` forwards the feature as its own `autoreport`.
