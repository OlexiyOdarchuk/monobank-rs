- Corporate: every call has a pure form in `monobank_corporate::calls` (the request and
  the step that reads its answer, no I/O), and the new `blocking` feature gives
  `blocking::Client` with the same methods, on ureq (`statement_iter` is the blocking
  form of `statement_stream`, named as in `monobank-personal`). `calls::signature_headers` signs a
  request at a time you give (the same bytes as before for the same time and key);
  `calls::StatementPager` walks a client's statement call by call. New features `std`
  and `tokio`, both on by default; the async client's methods do not change.
- Corporate: with the default features off, `native-tls` alone no longer gives a
  client; turn on `tokio` (the async `Client`) or `blocking` with it. Without `std` the
  webhook and callback URLs are checked on the text, more strictly than the URL parser
  (punycode hosts, `_`, a trailing dot and hexadecimal or octal IPv4 numbers are
  refused).
