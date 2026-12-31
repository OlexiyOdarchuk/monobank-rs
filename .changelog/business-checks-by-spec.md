### Changed

- The checks of `business` before sending refuse less: `additional_info` takes every character
  but a line break, as the spec's pattern does; the name and the suffix of a payslip's line may
  have line breaks and tabs, as its value; a lookup, `finalize_salary_registry` and
  `delete_payslips` take an id or a reference with a control character, since something may
  have been made under it; a blank contact's name or card number is left to the bank.
- The refusal of an `Inn` that is not 10 digits names the document fields to use instead.
