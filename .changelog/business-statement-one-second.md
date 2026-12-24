- `business::Client::statement` refuses a period whose `to` equals `from` in whole
  seconds with `Error::InvalidRequest` before sending, as go-monobank-sdk does: the bank
  answers it with 400.
