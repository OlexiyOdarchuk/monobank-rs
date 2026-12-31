### Changed

- **Breaking:** what gives an iterator in a blocking client ends in `_iter`; `_stream` is for the
  async clients. In `business`: `statement_iter`, `salary_contacts_iter`,
  `search_salary_contacts_iter`; in `acquiring`: `subscriptions_iter`,
  `subscription_payments_iter`; in `openbanking`: `transactions_iter`.
- **Breaking:** texts that could change places unseen are set by name. Before sending, the call
  refuses a request in which one was not set, and names it:
  - `openbanking::CertificateRequest::new(&csr)`, then `organization`, `contact_person`, `phone`,
    `email`, `description` and `edrpou`;
  - `corporate::Registration::new(logo)`, then `name`, `description`, `contact_person`, `phone`
    and `email`;
  - `business::salary::NewSalaryContact::new(person)` or `without_person()`, then `last_name`
    and `first_name`;
  - `business::payslips::PayslipAttribute::new(name, sort_order)`, then `value`;
  - `business::webhooks::WebhookSettings::new(login)`, then `token_secret`, `signing_secret`,
    `token_url` and `hook_url`.
- **Breaking:** `openbanking::payment::CreatePaymentRequest::new(psu, debtor_account, payee,
  amount)`: the payee's account goes with the `Creditor` in the new `Payee::new(account,
  creditor)`, so it cannot stand in the payer's place.
- A business payment whose `ultimate_debit` has the id and the name swapped is refused before
  sending, as one with a swapped receiver is.
- Calls for which no body is documented take 204 as well as 200 in every crate; new are
  personal's and corporate's `set_webhook` and `delete_webhook`, corporate's `cancel_signature`
  and installment's `cancel_qr_cart` (204), and Open Banking's `revoke_consent` and
  `cancel_payment` (200).
- The reason of an unreadable webhook event names an integer that cannot be (a currency of 1000,
  a time past the calendar) in the same words everywhere: `ccy: an integer out of range`.
- `personal`: a webhook or callback URL is checked with the same check for an address on this
  machine as in the other crates.
- Relay: the texts for a key name over 256 bytes and for a `.` or `..` segment in a target's path
  are those of go-monobank-sdk's relay.
- Relay: a state file's `.lock` that is a link to a missing file the relay may not create, or not a
  regular file, is an error at the start; the relay went on without the lock, or hung on a pipe.
- Examples: `personal_webhook` and `jar_payments webhook` run only with
  `MONO_ALLOW_WEBHOOK=yes-replace-my-webhook`, and the commands of `corporate_provider` that change
  the company only with `MONO_ALLOW_CORPORATE=yes-change-my-company`.
- Docs: what `isTrusted` of a jar's page (`JarPage::is_trusted`) means is not known.
