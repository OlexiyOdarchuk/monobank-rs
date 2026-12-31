### Changed

- **Breaking:** a `Currency` is a number from 1 to 999, everywhere. `Currency::new` returns an
  `Option` (still `const`), `From<u16>` is now `TryFrom<u16>` with `CurrencyCodeError`, and reading
  text or JSON refuses 0 and anything above 999. Codes in the range that the ISO table does not
  know are still read and kept.
- **Breaking:** `corporate::Account::currency_code` and `business::Account::currency` are `Option`s,
  so that one account with an odd currency does not lose the others. `AmountError::NoCurrency` is new.
- An optional currency that is no code (0, 1000) reads as `None` and is reported as undocumented
  behaviour. Acquiring's `QrDetails::ccy` became lenient with it: any unreadable value there is
  `None`, where it failed the answer before. A business webhook whose `currencyCode` is such a number is `Unparsed`, not a payment.
