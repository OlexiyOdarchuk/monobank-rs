# Providers API (`monobank::corporate`)

Feature `corporate`. A company reads the data of monobank clients who agreed, and asks them to
sign documents (monoКЕП). There is no token: every call is signed with the company's secp256k1
key (`CorporateKey::from_pem_file`, SEC1 or PKCS#8), which the bank approved with the company's
application. There is no test environment. To read only your own accounts, use a personal token
(`personal.md`) instead. Examples: `crates/monobank/examples/corporate_access.rs`,
`corporate_provider.rs`, `corporate_signature.rs`.

| Task | Call |
|---|---|
| Apply to use the API | `Client::register` with `Registration::new(name, description, contact, phone, email, logo)` |
| Follow the application | `Client::registration_status` (once an hour; stop at `RegistrationStatus::is_final`; `key_id` once `Approved`) |
| Withdraw an undecided application | `Client::cancel_registration` |
| Name, permissions, webhook, open requests | `Client::settings` |
| Contacts, logo, permissions | `Client::update` with `CompanyUpdate` |
| Rename (the owner signs, an operator reviews) | `Client::rename`, `Client::cancel_rename` |
| The webhook for every client | `Client::set_webhook` (serve `webhook::Receiver` first), `Client::delete_webhook` |
| Ask a client for access | `Client::request_access` with `AccessRequest` (permissions, `callback`) |
| Has the client agreed | `Client::access_status` (`AuthStatus::Pending`, `Granted`) |
| The client's accounts | `Client::client_info(&request_id)` |
| The client's identity data (monoID, permission `d`) | `Client::mono_id(&request_id)` |
| One period of at most 31 days and 1 hour | `Client::statement(&request_id, &account, from, to)` |
| Any period | `Client::statement_stream` (a row it cannot read is an `Error::Row` item, as in `personal.md`) |
| All the accesses in force | `Client::grants_stream(limit)` (a row it cannot read is an `Error::Row` item, the rest still come; the list is then not complete); one page: `Client::grants(limit, cursor)` |
| End an access | `Client::revoke_grant(&request_id)` |
| Ask a client to sign documents | `Client::create_signature` with `signature::SignatureRequest` of `signature::Document` |
| Follow or cancel a signing request | `Client::signature_status`, `Client::cancel_signature` |
| The signing callback | `signature::parse_callback`, then `Client::signature_status` |

Rules that are easy to get wrong:

- Store `request_id` with the client's record: it is how every read names the client, for 90
  days. A request not confirmed within 24 hours is deleted.
- The bank sends no notice when a client declines or revokes: the next call fails with 401
  (404 for a deleted request). `AccessDenied::of(&error)` says which case.
- `KeyRefused::of(&error)` reads the bank's 403. Since 2026-12-05 an approved key gets
  `AgreementNotSigned` or `UnknownKey` until the company signs the bank's new agreement in the
  cabinet (monobank staff in the developer chat; not in the official docs).
- `Grant::valid_until` and `GrantInfo::expires_at` are an `AccessEnd`: `Never`, `At(time)`, or
  in the grants list `Unknown(text)` for an end the SDK cannot read (a grant without `expiresAt` too;
  `access_status` returns `Error::Decode` instead). `Granted` may have a past end: compare it with the
  current time. Never treat `Unknown` as a permanent access;
  `timestamp()` is `None` for both.
- `grants` allows 10 requests a minute per key, and retries count; `grants_stream` does not pace
  its pages and stops with an error when the bank repeats a cursor. It gives only a mask of each
  request id: revoke with the stored `RequestId`.
- `mono_id` on an access without permission `d` returns `Error::MissingData`. A client without a
  registered address gets HTTP 500, which the default policy retries. Never log its data; `Debug`
  hides it, JSON does not.
- A per-key statement limiter groups calls by access and account. Different accesses
  can share a client even for default account `"0"`. Treat the limiter key as opaque.
- A statement row's `amount` is in the account's currency and its `currency_code` is the
  operation's: use `row.amount_in(currency)` with the account's `currency_code`, or `row.operation_amount()`, never
  `amount` with `currency_code`.
- The bank signs a document's hash, not the file: 64 hex digits of DSTU 7564:2014 Kupyna-256 by
  default (`HashType::Dstu256`; a type the SDK does not know takes any hex); the SDK does not compute it. A request holds 1 to 10 documents
  and lives 3 days. Do not ask for a document again while a request for it is open.
- `SignatureRequest::redirect_url` takes `https` or an app's own scheme (`myapp://done`). Any
  application can register that scheme: check the signature with `signature_status`, never by
  the redirect. Webhook and callback URLs are `https` only.
- `SignatureStatus::is_signed` is what the bank says; the SDK verifies no signature. Compare each
  document's `hash` and each signer's `tin` with what you asked for, and check the signatures. `tin` and
  `signature` are `Option`; without either `is_signed` is false.
- `rename` succeeds only with a rename request for that name in the answer; a declined, unsigned, cancelled,
  expired or failed one is `Error::Decode` whose text says so. A status the SDK does not know is
  `RenameStatus::Unknown` and may be a refusal.
- `client_info` on a monoID-only access returns `Error::MissingData`: use `mono_id`.
- The monoКЕП callback is not authenticated: take only its `request_id()` and ask
  `signature_status`; `unverified_status()` is a hint.
- `register` with a key that already has an application returns `Error::Api` with status 200.
- Calls that change something are sent once (`register`, `update`, `rename`, `set_webhook`,
  `revoke_grant`, `create_signature`, `cancel_signature`, `request_access`); after a transport
  error, read the state before sending again. Reads are repeated after a temporary failure.
- Names, IBANs, card numbers and taxpayer numbers are masked in `Debug`; never log them.
