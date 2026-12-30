- monobank-corporate: `null` in a list or a text of an answer (the logo, documents,
  signers, accounts, jars and the like) reads as a missing field instead of failing the
  whole answer. Ids and amounts stay errors.
- monobank-corporate: `SignatureStatus::is_finished` is false while a document has a
  status the SDK does not know, so polling goes on; a numeric signer `tin` is read as text.
- monobank-corporate: the pending 401 is recognised whatever its case and its outer or
  repeated spaces (`access_status`, `AccessDenied::of`).
- monobank-corporate: an access status that is not an object (such as `[]`) is a decode
  error; it was read as an access without an end.
- monobank-corporate: a blank `tokenRequestId`, `acceptUrl`, `requestId`, `deeplink` or
  registration `status` in the answer to a create is a decode error, as a missing one is.
- monobank-corporate: `client_info` on a monoID-only access is `Error::MissingData`
  instead of an empty client.
- monobank-corporate: a grant needs its `requestIdMask` (`GrantInfo::request_id_mask` is
  no longer an `Option`); another field it cannot read is as if not sent. A `null` or
  unreadable row, or an answer without `grants`, is a decode error that names the row's
  number. `GrantsPager::take` gives `Vec<Result<GrantInfo>>` and its calls give
  `calls::GrantsAnswer`; the walk goes on past such a row.
- monobank-core: a `DecodeError` can say which item of a list did not decode.
- monobank-corporate: a document without a `status` no longer fails the signing status:
  it has `DocumentStatus::Unknown` with no text.
- monobank-corporate: `ClientInfo::permissions` is `Option<Permissions>`: `None` when the
  answer does not say.
- monobank-corporate: a document hash of an unknown `HashType` may be any hex, not only
  64 digits.
- monobank-corporate: a sendId of `jar/` and only spaces is refused before sending.
- monobank-corporate: a key file with spaces at the ends of lines or extra line breaks
  loads. Explicit curve parameters are the new `KeyError::ExplicitParameters`, and both
  it and `KeyError::InvalidScalar` say how to convert the key with `openssl`.
- monobank-corporate: `grants_stream` (blocking: `grants_iter`, pure:
  `calls::GrantsPager`) walks all pages of grants and stops with an error when the bank
  repeats a cursor.
- monobank-corporate: webhook, callback, redirect and document URLs with anything the
  URL parser would correct or drop (`https:host`, backslashes, spaces, line breaks, an
  empty user name, a broken `%` escape) are refused before sending.
- monobank-corporate: `SignatureRequest::redirect_url` may use an application's own
  scheme (`myapp://auth/done`). `http`, loopback included, and the schemes a browser
  runs or reads itself are refused; check the signature with the bank, as any
  application can register the same scheme.
- monobank-corporate: a grant without `expiresAt` is `AccessEnd::Unknown` with no text,
  not one without an end: only `null` means that.
- monobank-corporate: the errors of the grants walk say why it stopped.
- monobank-corporate: `[]` and other lists are decode errors for `client_info` and a
  page of grants.
- monobank-corporate: a blank document hash type, or one with spaces at its ends, is
  refused; `gost` and `dstu256` in any case need 64 digits.
- monobank-corporate: a signing request id with spaces at its ends or control characters
  is refused before sending.
- monobank-corporate: `redirectUrl` also refuses `jar`, `feed`, `content`, `intent`, a
  refused scheme nested after an application's own, and invisible characters.
