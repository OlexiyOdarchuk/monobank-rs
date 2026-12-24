- Personal webhook relay: a filter's unknown field is named as a body's is, and as
  go-monobank-sdk names it: `unknown field "<name>"`, the name cut to 64 characters,
  then escaped as a JSON string, U+2028 and U+2029 included (a filter's was put raw
  between backticks: `the filter has an unknown field ...`). This changes the `errText`
  of `400 BAD_FILTER` and `FilterError`'s `Display`, and of `400 BAD_REQUEST` for a
  name with U+2028 or U+2029.
