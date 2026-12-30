- `monobank-personal`: blocking clients (`blocking::Client`, `blocking::PublicClient`,
  `blocking::JarClient`, feature `blocking`, on core's ureq transport) with every method
  of the async ones, and `blocking::Client::statement_iter`, the statement over any period
  as an `Iterator`. New features `std` and `tokio` (both default); without `std` the
  crate builds `no_std` + `alloc` (models, `calls` with `StatementPager`, webhook `verify`
  and `parse`). Without `std`, webhook and callback URLs are checked as text, more
  strictly than by the URL parser.
- `monobank-corporate`, `monobank-testkit` and the facade turn on `monobank-personal`'s
  `tokio` feature; the workspace's `k256` no longer turns on `std` (the crates that need it
  do).
