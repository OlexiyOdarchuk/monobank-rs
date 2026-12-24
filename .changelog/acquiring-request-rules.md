- Acquiring: requests are checked against the rules of the portal's spec v2412 before
  sending, with `InvalidRequest` and nothing sent: a `verification` invoice without
  `saveCardData.saveCard: true`; `payment_direct` with `initiationKind` `client` and no
  `redirectUrl`; in `merchantPaymInfo` (invoice, payment-direct and wallet payment) a `destination` or
  `comment` over 280 characters, more than 10 `metadata` entries, and a discount `value`
  under 0.01, with more than two decimals, or (for `VALUE`) not a whole number of
  kopiykas. The rules the bank may relax are documented only: a hold only in UAH, QR
  cash desks `debit` only, `withAppUrl` not with `qrId` or a verification.
