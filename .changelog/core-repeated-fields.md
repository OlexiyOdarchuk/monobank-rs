### Changed

- A field that the SDK reads and that comes twice in one object of an answer is
  `Error::Decode` in every call, at any depth, also with equal values and in fields that are
  otherwise read leniently: it can't be known which value is right. The error names the
  field. Fields that the SDK does not read and keys in `metadata` may still repeat.
- A repeated id is not given: `id()` of the errors is `None` for it. An id beside another
  repeated field is given as before.
- A repeated `errCode`, `errorCode` or `errorDescription` at the top of an answer is a refusal
  if any of its values is not blank, whatever their order, and a repeated field otherwise. A
  repeated `errCode` beside the data of `invoice_status`, `sync_payment`, `payment_direct` and
  `wallet_payment` is always a repeated field.
