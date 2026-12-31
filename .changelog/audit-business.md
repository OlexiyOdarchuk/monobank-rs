### Changed

- `business` refuses before sending: an account that does not have the form of an IBAN, a tax
  number (`Inn`) that is not 10 digits, a blank `payCode`, payer's name, contact's name or card
  number, a control character in a text (a payment's purpose may have line breaks and tabs), a
  date with a year out of 1 to 9999, and a
  `PaymentReceiver` with the code and the name swapped.
- `payslip_pdf` returns only a document that begins with `%PDF-`; anything else is
  `Error::Decode`.
- The contact streams end with `Error::Decode` instead of stopping without a word on an empty
  page with `hasMore: true`, and after ten pages in a row without a new contact while there are
  more.
- An answer without `contacts`, or a recipient search without `recipients`, is
  `Error::Decode`, not an empty list. A blank `status` of a registry's recipient, of a payslip
  import, or of the answers to `upload_payslips` and `send_payslips`, and a blank `alias` of a registry type are refused.
- A payment event with a blank `currencyCode` is `WebhookEvent::Unparsed`, with the reason
  `payment.currencyCode: empty`.
- `TokenCredentials` with a blank login or token secret is refused, as in `WebhookSettings`.
- `PayslipsSent::employees_sent` is an `Option`: an answer without it is read.
- `PersonId`, `RegistryLookup` and `PaymentLookup` are `#[non_exhaustive]`.

### Fixed

- An odd optional field no longer fails a `business` answer: it is absent. The id of a created
  registry or batch is read whatever stands in `state` or `createTimestamp`, and an answer that
  cannot be read gives it in `DecodeError::id`.
- `statement_stream` of `business` gives a hold once when its amount becomes 0 while the
  answers are read, and loses no row when a new one with the same id and second comes beside
  one that changed: the changed one then comes twice.
- Docs of `business`: what `Debug` shows of a card, the `actix-web` and `autoreport` features,
  how to check `finalize_salary_registry` after a lost answer, and why two batches never share
  an idempotency key.
