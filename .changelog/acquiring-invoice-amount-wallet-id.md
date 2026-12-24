- `monobank-acquiring`: **behaviour change.** `create_invoice` refuses, before sending, an
  amount of 0 or less for `debit` (also when no payment type is set) and `hold`, an amount
  other than 0 for `verification`, and a negative amount for a type the SDK does not know
  (matches go-monobank-sdk). `wallet` leaves `walletId` out of the query when it is empty,
  instead of refusing it: the spec does not require it.
