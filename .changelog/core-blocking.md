- `monobank-core`: a blocking front-end on ureq 3, the `blocking` feature (#163), with no
  tokio and no reqwest. It runs calls on the calling thread with the async client's
  rules: base URLs, retries (one shared retry loop), body limits, `TransportError`s.
  `BlockingRateLimiter` is its rate-limit trait; `IntervalLimiter` implements it next to
  `RateLimiter`, so one limiter in an `Arc` paces an async and a blocking client.
  `endpoints!` takes a second line, `impl blocking::Client via send;`, and writes the
  blocking form of each endpoint; `transport_builder_methods!(blocking field)` writes a
  blocking client's builder methods.
  The proxy of the environment follows the async client's rules exactly (hyper-util's:
  the variable by the base URL's scheme, `ALL_PROXY` when that value is not a proxy,
  none at all in a CGI script, `NO_PROXY`); a SOCKS proxy there means a direct
  connection, as the blocking client cannot use one, and so does a proxy URL ureq
  refuses (a password that is not UTF-8 once decoded), with a warning in the log. Not meant for async tasks: there, use the async client or
  `spawn_blocking`.
