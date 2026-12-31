# Open Banking (`monobank::openbanking`)

Feature `openbanking`. A licensed third party under PSD2 (Berlin Group NextGenPSD2) reads a
customer's accounts with their consent, or initiates a payment the customer confirms. There is no
token: the client presents a qualified certificate (QWAC) in the TLS handshake,
`Client::builder(Environment::Stage | Environment::Production).identity(cert_pem, key_pem)`. For
the stage, `CertificateDesk` issues a test certificate (`request_certificate`, then
`certificate_status` with the same CSR). Examples: `crates/monobank/examples/openbanking_accounts.rs`,
`openbanking_payment.rs`.

| Task | Call |
|---|---|
| Ask for consent | `Client::create_consent` with `consent::CreateConsentRequest` (`Psu`, `AccountAccess`, `Recurrence`, `valid_to`, frequency per day) |
| Send the customer to confirm | `Client::start_consent_authorisation`, then `links.sca_redirect` |
| Is the consent in force | `Client::consent_status` (`ConsentStatus::Valid`); the whole consent: `Client::consent` |
| Accounts, balances | `Client::accounts`, `Client::accounts_with_balances`, `Client::balances` |
| Transactions | `Client::transactions` (one page, `account::TransactionsQuery`), `Client::transactions_stream` |
| End a consent | `Client::revoke_consent` |
| Create a payment | `Client::create_payment` with `payment::PaymentProduct` and `payment::CreatePaymentRequest` (`Psu`, debtor and creditor `AccountReference`, `payment::Creditor`, `Money`) |
| Let the customer confirm it | `Client::start_payment_authorisation` (`links.sca_redirect`, or none for `ScaApproach::Decoupled`) |
| Follow it | `Client::payment_status` (`TransactionStatus::is_final`, `is_debited`), `Client::payment_authorisation_status`, `Client::payment_authorisations`, `Client::payment` |
| Cancel it | `Client::cancel_payment` |

Rules that are easy to get wrong:

- `Psu` carries the customer's own IPv4 address, never the server's. The SDK refuses IPv6 (an
  IPv4-mapped one is sent as IPv4).
- The SDK checks requests against the spec before sending (IBAN pattern, redirect URI, creditor
  id form for its `CreditorIdType`, amounts, lengths); a refusal is `Error::InvalidRequest` and
  nothing is sent.
- `revoke_consent` and `cancel_payment` are repeated after a lost connection, 429 and 5xx; a
  404 on a repeat is success.
- Nothing that creates is repeated: the API has no idempotency key, so a repeated
  `create_payment` registers a second payment. After `Error::Transport`, a 3xx, 408 or 5xx, or `Error::Decode` (such as a `201` without an
  id), do not send it again without finding out: a payment's id, if the bank sent it, is in `DecodeError::id()` or,
  beside an `errCode`, `ApiError::id()`; a consent's id is in the body only. The API
  lists neither payments nor consents. For a payment, check the payer's statement if you hold
  a consent of theirs.
- After any error of `revoke_consent` or `cancel_payment`, read the status: a 400 does not
  prove that it was too late.
- A payment moves no money until the customer confirms. `AcceptedSettlementCompleted` is debited
  from the payer, `AcceptedCreditSettlementCompleted` credited to the payee; `Rejected` and
  `Cancelled` are final failures.
- A consent's frequency per day is the budget of account calls; the account calls pass the
  consent id to the client's rate limiter as its key, so `IntervalLimiter::per_key` keeps each
  consent within it. With such a long interval build the client with
  `.retry(RetryPolicy::none())`: a repeat waits for the limiter too, 6 hours at 4 calls a day. Each page of `transactions_stream` is one call.
  A row that it cannot read is an `Error::Row` item, and the other rows still come.
  Repeated reads may count towards the budget as well (the spec does not say).
- A currency other than the account's gets `CURRENCY_MISMATCH`.
- A missing, expired or refused certificate usually ends the TLS handshake: `Error::Transport`,
  not an HTTP status. Each environment needs its own certificate.
