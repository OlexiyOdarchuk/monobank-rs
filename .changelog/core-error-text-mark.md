- `ApiError::description` cut to 512 characters now ends with `…` (U+2026), not counted in
  the limit, so a reader can tell the bank's message is not whole; a code is still cut with
  no mark. `Display` also escapes the interlinear annotation characters U+FFF9 to U+FFFB.
  Both match go-monobank-sdk. `ApiError::code` documents how a numeric `errCode` is
  written (`1e3` becomes `1000.0`).
