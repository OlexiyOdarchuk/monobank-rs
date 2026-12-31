- `personal::Client::payment_status` and `cancel_payment` refuse an empty `PaymentId`
  with `Error::InvalidRequest` before sending. `payment_status` is now retried after a
  temporary failure (it only reads, although it is a `POST`); `cancel_payment` still
  is not.
