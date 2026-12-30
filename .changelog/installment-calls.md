- `monobank-installment`: a public `calls` module holds every endpoint as a `Call` (the
  request and the step that reads its answer, without I/O), for a front-end of your own;
  `StoreAuth` signs them (`store-id` and `signature`) and checks callback signatures
  (`verify_callback`). The async client runs the same calls and keeps its signatures
  (#166).
- `monobank-installment`: new features `std` and `tokio` (both default) and `blocking`.
  `blocking::Client` makes every call on the calling thread on ureq (no tokio and no
  reqwest once the default features are off; it does not report undocumented behaviour);
  its `guarantee_letter_pdf` returns `Vec<u8>`. Without the default features the
  crate builds `no_std` + `alloc` (models, `calls`, `StoreAuth`). A build with
  `default-features = false` that used the async client now needs the `tokio` feature;
  `parse_callback`, `WebhookError` and `webhook` need it too (#166).
- `monobank-installment`: `STORE_ID_HEADER` and `SIGNATURE_HEADER` are now
  `monobank_core::HeaderName` instead of `http::HeaderName`; use `.as_str()` where an
  `http` header map wants a name (#166).
