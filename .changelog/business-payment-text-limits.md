- `monobank-business`: `prepare_payment` checks the lengths the spec gives for `destination`,
  `payCode`, `additionalInfo` (also no line break), `externalReference` and
  `ultimateDebit.name`, counted in characters, before sending.
