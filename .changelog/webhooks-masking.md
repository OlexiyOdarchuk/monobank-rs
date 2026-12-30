- `Debug` follows the stricter of the Rust and Go SDKs' masks in every API crate. New
  here: corporate's `ClientInfo`, `Account` and `ManagedClient` print like the personal
  types of the same names, `RenameRequest` and `PermissionRequest` hide names and the
  operator's comment, and `RecipientSearchResult`, `MerchantDetails`,
  `CertificateStatus` and the installment seller's name show less than before.
- A URL without `//` after the scheme is refused with `InvalidRequest`: base and proxy URLs,
  webhook and callback URLs, relay targets and the `monobank:webhook` command.
- `Debug` of `Transport` shows only the origin of the base URL. `Debug` of two internal
  types prints header names only, and `T2pTerminal`'s hides the terminal's name.
- `BasketError`'s text no longer has the two sums that do not match; they stay in
  `BasketProblem::AmountMismatch`.
- The docs say what each API's spec says about another delivery of a webhook, and that a
  body cut off halfway is answered 408 and reported.
- The `personal_verify` fuzz target reaches the accepting branch with a known signature.
