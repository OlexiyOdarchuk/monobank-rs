- Open Banking: `null` in `_links` or in a list of an answer reads as empty, so a `null`
  there no longer costs the id of a new consent or payment.
- Open Banking: an empty or blank id, `transactionStatus` or `scaStatus` in the answer to a
  create is now `Error::Decode`; a blank `consentStatus` or certificate application
  status, which the spec does not require, is `None`.
- Open Banking: `client_messages` reads the whole error body the client keeps (up to
  64 KiB), not only the 4 KiB that `ApiError::body` shows.
- Open Banking: with `rustls`, the async client's `build` refuses a private key that does
  not belong to the certificate, as the blocking one does.
- Open Banking: a `_links.next` without a `pageId` now ends `transactions_stream` and
  `TransactionsPager` with `Error::Decode`, not as if the statement were complete.
- Open Banking: an amount or merchant code sent as a number, or a payment purpose that is
  not a list, no longer fails the answer. An amount keeps every digit.
- Open Banking: `Debug` of `TransactionsQuery` and `TransactionsPager` hides the page
  cursor; a one-letter name shows as `***`.
- Open Banking docs: repeated reads may count towards a consent's `frequencyPerDay`.
