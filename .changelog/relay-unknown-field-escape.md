- Personal webhook relay: a filter's unknown field is named as a body's is, and as
  go-monobank-sdk names it: `unknown field "<name>"`, the name cut to 64 characters,
  then escaped as a JSON string (it was put raw between backticks: `the filter has an
  unknown field ...`). This changes the `errText` of `400 BAD_FILTER` and
  `FilterError`'s `Display`.
