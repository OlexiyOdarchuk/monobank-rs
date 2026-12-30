- `monobank-business`: an answer with a blank id, payment state or registry status is a
  decode error; for a payment or a registry upload its text says the action may have been
  done. So does an answer to a change (payslips included) that breaks off.
- `monobank-business`: a list, a flag or a description sent as `null` reads as missing.
- `monobank-business`: webhook URLs with a user name, fragment, backslash, space, control
  character or broken `%` escape are refused.
- `monobank-business`, breaking: `PayslipUpload::period`, `PayslipsSent::period` and
  `DailyBalance::date` are `Option`, `None` when unreadable; `Period` is `TryFrom<Date>`
  instead of `From<Date>`.
- `monobank-business`: `RegistryStatus::is_final` takes `FAIL` and `PAYMENTS_DONE`; new
  `is_failed`.
- `monobank-business`: a balance in a currency without a minor unit (`XAU`, `XDR`, `XXX`)
  gives no `Money`.
- `monobank-business`: errors about a list name the row by its position; `Debug` of
  `RecipientSearch` is `***`.
- `monobank-business`: a new contact and a registry made in one call may have a tax number,
  a document, both or neither (`without_person`, `inn`, `document`), as the spec says.
- `monobank-business`: the deletes of contacts, imports and payslips are repeated after a
  temporary failure. For one contact or an import a 404 on a repeat is success; for a list
  it stays an error that says the outcome is unknown.
- `monobank-business`: the contact streams end with an error at a third equal page in a
  row instead of walking on.
- `monobank-core`: an answer to a change that is larger than the limit says the action may
  have been done.
- `monobank-core`: `IdempotencyKey` takes any text of 3 to 256 characters without
  whitespace at its ends or control characters, as the spec of `payment/prepare` says.
