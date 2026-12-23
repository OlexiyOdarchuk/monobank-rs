- `monobank-acquiring` docs: the bank does send an `expired` webhook for a hold that was not
  finalized in time and for an unpaid invoice created with `saveCardData`. Other unpaid
  invoices get none and still need polling.
