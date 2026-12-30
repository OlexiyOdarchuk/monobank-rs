### Changed

- Installment answers that lack what they are for are decode errors, not empty values: a
  daily report without `orders` or with a row without `order_id`; `order_data` and
  `order_info` without any field of the order; a blank order id, QR cart id, state or
  return status (also in a callback, which gets 400). The decode error of create, QR cart,
  confirm, reject and return says that the action may have been done; so does the error of
  408, 429, a 5xx or an unexpected 2xx of these calls.
- **Breaking:** the dates and times of installment answers are `Option<BankTime<_>>`: a
  value the SDK cannot read keeps its text instead of becoming `None`.
- `guarantee_letter_pdf` takes an answer that begins with `%PDF` or is CMS `SignedData`,
  whatever its `Content-Type`.
- `ClientBuilder::build` refuses a blank or invalid store id.
- An empty `result_callback`, merchant store name or IBAN is left out of the request.
- The ready routers of installment and acquiring (axum and actix-web) answer `GET` and
  `HEAD` with 405 and `Allow: POST`; they answered 200.

### Added

- `monobank_installment::guarantee::extract_pdf`: the PDF of a letter, plain or signed.
- `monobank_installment::BankTime`.

### Fixed

- The daily report is read up to 32 MiB (was 8 MiB, about 25 000 operations).
- A guarantee letter with `"header": null` or `"expansion": null` is read.
