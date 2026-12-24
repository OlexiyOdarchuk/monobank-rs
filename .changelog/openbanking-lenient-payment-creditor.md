- Open Banking: `Payment::creditor` (the answer of `GET /v2/payments/{paymentProduct}/{paymentId}`)
  is a new `PaymentCreditor` whose `name`, `creditor_id` and `creditor_id_type` are each
  optional, so a partial echo from the bank no longer fails the whole read. Breaking: the
  field was `Option<Creditor>`. `Creditor`, which `create_payment` sends, is unchanged.
