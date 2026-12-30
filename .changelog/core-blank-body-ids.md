- `monobank-personal`: `by_short_id`, `payment_status`, `cancel_payment` and
  `create_payment` (`externalId`) refuse an empty or blank id before sending, by the rule
  for path ids (a no-break space is blank too).
- `monobank-corporate`: `signature_status` and `cancel_signature` refuse a blank signing
  request id before sending.
- `monobank-business`: `prepare_payment` refuses an `externalReference` of spaces only,
  by which neither lookup could find the payment.
