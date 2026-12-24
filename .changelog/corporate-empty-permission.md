- `monobank-corporate`: tests pin that an empty permission set is refused before anything is
  sent, by `request_access` and `update`, however it was built (#231). No change in
  behaviour: a `Permission` is one letter and cannot be empty.
