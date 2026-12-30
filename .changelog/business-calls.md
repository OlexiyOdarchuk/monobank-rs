- `monobank-business`: a public `calls` module holds every endpoint as a `Call` (the request
  and the step that reads its answer, without I/O), for a front-end of your own;
  `calls::StatementPager` walks a statement of any length without I/O. The async client
  runs the same calls and keeps its signatures; `statement_stream` runs the pager (#168).
- `monobank-business`: new features `std` and `tokio` (both default) and `blocking`.
  `blocking::Client` makes every call on the calling thread on ureq (no tokio and no
  reqwest once the default features are off; it does not report undocumented behaviour);
  its `statement_stream` and contact streams are iterators. Without the default
  features the crate builds `no_std` + `alloc` (models, `calls`, the pager). A build with
  `default-features = false` that used the async client now needs the `tokio` feature;
  `webhooks` (`save_webhook`) needs `std` (#168).
