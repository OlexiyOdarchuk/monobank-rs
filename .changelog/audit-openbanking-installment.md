### Changed

- **Breaking:** `return_order` of installment succeeds only with the status `OK`. Any other
  status is `Error::Api` with HTTP 200: `code()` has the bank's status, `description()` its
  message, and the text says that the return may have been accepted and what to read.
- **Breaking:** `result_callback` of an installment order and of a QR cart must be an `https`
  URL that a parser reads as written (plain `http` only to this machine); otherwise nothing is
  sent. `allow_insecure_result_callback(true)` on the request allows plain `http` for
  development.
- `order_state`, `confirm_order` and `reject_order` answered with the state of another order are
  `Error::Decode`; after the last two its text says that the action may have been done. So is a
  `payment` of Open Banking about another payment. UUIDs are compared without letter case.
- `OrderStateInfo::is_paid`: `SUCCESS` with `ACTIVE` or `DONE`. `OrderState::is_success` is also
  true for a returned order.
- `Debug` of Open Banking's `AuthorisationId` shows its last 4 characters only.
- A return answered with an array (`["OK"]`) is `Error::Decode`, and an `scaRedirect` without an
  address too.
- A date without a time in a field that is a time is `BankTime::Unread`; it was read as midnight.
- **Breaking:** `monobank_installment::BankTime` is `#[non_exhaustive]`.
- `daily_report` refuses a row without any of its sums, and `guarantee_letter` an answer
  without any field of a letter: `Error::Decode`. So does `CertificateDesk::certificate_status`
  for `approved` without a certificate.
- The decode error of `daily_report`, `order_data` and `order_info` names the number of the
  operation or return that cannot be read.
- The errors of installment's `cancel_qr_cart` and Open Banking's `request_certificate` that
  leave the outcome open say what to check.

### Fixed

- Open Banking: `startAuthorisation` and an authorisation's `scaStatus` link in an unexpected
  form no longer fail `create_payment`, `create_consent` and the start of an authorisation.
  When the answer to `create_payment` or to the start of a payment's authorisation still cannot be read,
  `DecodeError::id` names the id it had.
- A signed installment callback whose `message` or `order_sub_state` is no text is read, with
  that field `None`; it was refused with 400.
- `GuaranteeLetter::signed_string` passes over a blank document beside a filled one.
- Installment's daily report is read when a field that is neither a sum nor an id has an
  unexpected form (`"pay_parts":"10"`, a number as `invoice_number`).
