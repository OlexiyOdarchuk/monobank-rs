- Open Banking: `null` in `_links` or in a list of an answer reads as empty, so a `null`
  there no longer costs the id of a new consent or payment.
- Open Banking: an empty or blank id, `transactionStatus` or `scaStatus` in the answer to a
  create is now `Error::Decode`; a blank `consentStatus` or certificate application
  status, which the spec does not require, is `None`.
- Open Banking: `client_messages` reads the whole error body the client keeps (up to
  64 KiB), not only the 4 KiB that `ApiError::body` shows.
- Open Banking: with `rustls`, the async client's `build` refuses a private key that does
  not belong to the certificate, as the blocking one does.
- Open Banking: a non-empty `_links.next` without a `pageId` now ends `transactions_stream` and
  `TransactionsPager` with `Error::Decode`, not as if the statement were complete.
- Open Banking: an amount or merchant code sent as a number, or a payment purpose that is
  not a list, no longer fails the answer. A number of up to
  64 bits without a fraction is read exactly, another below 10^12 and with at most 15
  significant digits; any other is a decode error. Values outside the spec's pattern (such
  as `100.0000000000000001`) may lose digits.
- Open Banking: `Debug` of `TransactionsQuery` and `TransactionsPager` hides the page
  cursor.
- Open Banking: **breaking:** `Csr::from_pem` and `Csr::from_base64` return `Result`;
  only a certificate signing request is accepted.
- Open Banking: an error that leaves the outcome of a create, a revoke or a cancel open
  says what to check.
- Open Banking: a consent without accounts, and a consent's or payer's account without an
  IBAN (`AccountReference::without_iban`), are sent, as the spec allows.
- **Breaking:** the Open Banking builders' `root_certificate` is now
  `trust_only_root_certificate`, and the given roots replace the system's in the async client
  too, as they did in the blocking one. In `monobank-laravel`, the certificate of
  `MONOBANK_OPENBANKING_ROOT_CERT_FILE` now replaces the system's roots.
- All crates: with `rustls`, the blocking clients' `build` refuses a root that is no certificate, as
  the async ones do.
- Open Banking: revoking a consent and cancelling a payment are repeated after a lost
  connection, 429 and 5xx; a 404 on a repeat is success, a 404 at once stays an error.
- Open Banking docs: repeated reads may count towards a consent's `frequencyPerDay`.
- All crates: a private key file with more than one key is refused when the client is built.
