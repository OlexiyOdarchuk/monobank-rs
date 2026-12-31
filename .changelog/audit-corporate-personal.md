### Changed

- monobank-corporate: `revoke_grant`, `rename`, `cancel_rename` and `update` succeed only if
  the answer shows it. `{}`, `[]` or an answer about another access is a decode error that
  says the action may have been done, and so is `rename` with a request for another name.
  `rename` with a request that is already declined, not
  signed, cancelled, expired or failed is an error that says so. `GrantRevoked::request_id`
  is no longer an `Option`.
- monobank-corporate: an access status whose fields can't be read is an error, and so is one with
  an `errorDescription`. A past `Grant::valid_until` is returned as it is: compare it with
  the current time.
- monobank-corporate: an optional field that is missing or of another form is `None` and no
  longer loses the whole answer; a value of another form is reported as undocumented
  behaviour, by the field's name and JSON type only. These are now `Option`: `Account::account_type`,
  `Settings::permission`, `SignedDocument::hash` and `doc_type`, `Signer::cert_serial`, `tin`
  and `signature`, `PermissionRequest::requested` and `granted`.
- monobank-corporate: `SignatureStatus::is_signed` is false if a listed signer has no taxpayer
  number or no signature.
- monobank-corporate, monobank-personal: `signature_status`, `payment_status` and
  `cancel_payment` refuse an answer with another id than the one asked for, or a blank one.
- monobank-corporate, monobank-personal: a statement walk (stream, iterator, pager) from the
  Unix epoch or before is refused before any call.
- monobank-corporate: a blank document type is refused before sending.
- monobank-personal: `Payee` and its variants are `#[non_exhaustive]`; make one with
  `Payee::iban`, `Payee::card` or `Payee::phone`.

### Fixed

- Docs: the status of a payment without a callback URL comes to the webhook as
  `WebhookEvent::Payment`; `SignatureStatus::is_signed` verifies no signature; when
  `Rates::convert` goes through the hryvnia; what a 400 `'to' out of bounds` at the end of a
  statement walk means.
