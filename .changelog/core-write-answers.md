### Changed

- **Breaking:** an `errCode` in a success of acquiring's `create_invoice`, `cancel_invoice`,
  `finalize_invoice`, `create_subscription` and `monopay_import_key` is `Error::Api`, also
  beside a whole answer: before, the code was lost there. Only `invoice_status`,
  `sync_payment`, `payment_direct` and `wallet_payment` still read the answer beside it, as
  the code explains the payment.
- A refused corporate `register` (status `FAILED`) no longer says that the action may have been
  done when the bank also sends an `errCode`.
- `Debug` of Open Banking's `ConsentId` shows only its last 4 characters.

### Added

- `ApiError::id`: the bank's id of what a call made, when it refused with a success status.
  Filled for acquiring's invoices, subscriptions, monoPay keys and POS refunds, corp-api's
  payments and salary registries, and installment orders and QR carts; `DecodeError::id` too.
  Also the payments of the personal API and Open Banking. The ids of a corporate access or
  signing request stay out of the error's text; a consent's id is in the body only.
- `PaymentResult::err_code` (`payment_direct`, `wallet_payment`).

### Fixed

- The `errors` example no longer waits and refunds again after a 2xx with an `errCode`, a 408
  or a 5xx: it reads the invoice first.
- A 3xx on a repeat of a call that changes something, after an attempt that may have reached
  the bank, says that the action may have been done, as a 4xx did.
