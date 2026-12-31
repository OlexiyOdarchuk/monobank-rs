### Added

- `Error::Row` and `RowError`: which row of a list cannot be read and why (number, list,
  field, `RowErrorKind`; in acquiring also the bank's id), never its values.
  `DecodeError::row` gives it for a page call.
- `daily_report_rows` (installment): the day's operations with an error in the place of each
  that cannot be read. `daily_report` still fails as a whole.
- `calls::statement_row` (personal, corporate): one row for a device that reads an answer piece
  by piece.

### Changed

- The walks over statements, grants, salary contacts, subscriptions, charges and Open Banking
  transactions give a row that cannot be read as an `Error::Row` item and go on with the other
  rows. Any other error is still the last item. A walk with an `Error::Row` is not complete:
  do not reconcile it, and do not move your mark of what is read past that row.
- The pagers in `calls` answer with `Rows`, and their `take` gives `Vec<Result<..>>`;
  `StatementPager::row` takes a `Result`. `take` of corp-api's `StatementPager` no longer fails:
  the error comes from `next_call`. `GrantsAnswer` is gone.
- A list in the place of a row is an unreadable row in every list, also where its values would
  fit the fields in order.

### Fixed

- A statement page full of rows that share a time, or a page that the bank repeats, ends the
  walk also when some of its rows cannot be read.
- Personal and corporate statements: a hold at the second where a page was cut that closes with
  an amount of 0 (or gets its amount late) no longer comes twice.
- Subscription charges without a date: a page that the bank repeats with the right number ends
  the walk after ten pages without anything new.
- Reports of undocumented behaviour look past the first amount that is kept as its exact text.
