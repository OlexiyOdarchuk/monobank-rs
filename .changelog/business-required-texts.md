- `business::Client::prepare_payment` refuses a blank `receiver.iban`, `receiver.edrpou`,
  `receiver.name` or `ultimateDebit.id`, and `create_salary_registry` a blank
  `registryName` or `salaryRegistryType` (also `submit_salary_registry_batch`'s
  `salaryRegistryType`), with `Error::InvalidRequest` before sending, instead of the
  bank's vague 400.
