- Corporate: every call has a pure form in `monobank_corporate::calls` (the request and
  the step that reads its answer, no I/O), and the new `blocking` feature gives
  `blocking::Client` with the same methods, on ureq. `calls::signature_headers` signs a
  request at a time you give (the same bytes as before for the same time and key);
  `calls::StatementPager` walks a client's statement call by call. New features `std`
  and `tokio`, both on by default; the async client's methods do not change.
