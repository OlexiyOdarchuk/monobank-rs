### Changed

- **Breaking:** `return_order` of installment succeeds only with the status `OK`. Any other
  status is `Error::Api` with HTTP 200: `code()` has the bank's status, `description()` its
  message, and the text says that the return may have been accepted and what to read.
- **Breaking:** `result_callback` of an installment order and of a QR cart must be an `https`
  URL that a parser reads as written (plain `http` only to this machine); otherwise nothing is
  sent.
- `confirm_order` and `reject_order` answered with the state of another order are
  `Error::Decode`, whose text says that the action may have been done.
- **Breaking:** `monobank_installment::BankTime` is `#[non_exhaustive]`.
- The errors of installment's `cancel_qr_cart` and Open Banking's `request_certificate` that
  leave the outcome open say what to check.

### Fixed

- Open Banking: `startAuthorisation` and an authorisation's `scaStatus` link in an unexpected
  form no longer fail `create_payment`, `create_consent` and the start of an authorisation.
  When the answer to `create_payment` or to the start of an authorisation still cannot be read,
  `DecodeError::id` names the id it had.
- Installment's daily report is read when a field that is neither a sum nor an id has an
  unexpected form (`"pay_parts":"10"`, a number as `invoice_number`).
