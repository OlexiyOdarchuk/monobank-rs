- `monobank-acquiring`: a pure `calls` module (each endpoint as a `Call` that builds the
  request and parses the answer without I/O) and a blocking client
  (`blocking::Client`, feature `blocking`, on core's ureq transport) with every endpoint,
  the test-mode refusals, the `X-Cms` headers and `poll_invoice`. `poll::InvoicePoll` is
  the invoice poll's steps without I/O or a clock, for a front-end of your own. New
  features `std` and `tokio` (both default); without `std` the crate builds `no_std` +
  `alloc` (models, calls, webhook verification and parsing, monopay order signing).
- `monobank-acquiring`: with `default-features = false` the async client now needs the
  `tokio` feature: `features = ["native-tls"]` becomes `features = ["tokio", "native-tls"]`.
  The blocking client without tokio is `features = ["blocking", "rustls"]` (or
  `native-tls`), also with the defaults off.
- `monobank-acquiring`: on a test token, `create_invoice` with a split receiver is refused
  as a split before its amount is checked; it used to name the wrong amount first.
- `monobank-core`: `webhook::InvalidBody` and `DedupKey` without the `tokio` feature;
  `Call::map_request`; `endpoints!` takes `#[guard(method(args))]`, a client check run
  before the endpoint's body in each client form.
