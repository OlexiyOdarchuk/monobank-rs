# Documentation pass before 1.0.0

Status: draft for the maintainer, 2026-12-24. This note plans the pages; it writes none.
The structure, the rules for examples and the languages are in
[docs-site.md](docs-site.md) and stay as they are. This note says what is missing from
the site today and in which order to add it.

The maintainer's order: the documentation must be as complete as possible, cover as
much as it can, and show code for the tasks people come with.

## Inventory

[docs-inventory.md](docs-inventory.md) is generated from the code by
`python3 scripts/docs-inventory.py` (tests: `python3 -m unittest
scripts/test_docs_inventory.py`). It lists:

- every API call (a public method with a `#[doc(alias = "/wire/path")]`), with the site
  pages that show it in each language, the examples that call it and the skill files
  that name it;
- every public module of each crate, the same way;
- every Cargo feature, with the pages and skill files that mention it.

A page counts when it names the item as code (`.name`, `::name`, `name(`, `` `name` ``)
in its text or in an example region it shows, and only when the page is about that API
(it lives under `guides/<api>/` or names `monobank::<api>`). The script is a guide, not
a gate: a hit means a page mentions the call, not that it explains it. Rerun it at the
start and end of every batch.

Calls on main on 2026-12-24 (the totals table of the inventory). The Calls column is as
the inventory counts since 2026-12-30: a call once, whatever its forms.

| Crate | Calls | On a page | In an example |
|---|---|---|---|
| acquiring | 37 | 13 | 6 |
| business (corp-api) | 30 | 7 | 2 |
| corporate (providers) | 21 | 6 | 4 |
| installment | 16 | 5 | 3 |
| Open Banking | 19 | 10 | 6 |
| personal | 15 | 9 | 8 |

Not on main yet, so not in the inventory: the blocking client (#254), actix-web
resources (#256), relay pull (#315) and personal's sans-IO calls with `StatementPager`
(#300). Their pages wait for them (see "Order of work").

## Gaps

From the inventory, the module docs and the pages that exist. Each line is a task the
API supports today, with the calls that do it.

### Acquiring

Acquiring has one guide (`guides/acquiring/testing`) and the axum example. Missing:

- Accept a payment end to end: `create_invoice`, the payment page, the webhook
  `Receiver`, `invoice_status`.
- Wait for an invoice to settle: `poll_invoice` with `PollOptions` and `PollOutcome`
  (for a lost webhook and for `expired`, as `acquiring::poll` explains).
- Holds: `finalize_invoice`, and `cancel_invoice` on a hold.
- Refunds, full and partial: `cancel_invoice` with `CancelRequest`; a POS sale has no
  invoice, so `pos_cancel` and `pos_cancel_status`.
- Saved cards: `SaveCardData`, `WalletData`, `wallet`, `wallet_payment`, `delete_card`,
  and `payment_direct`.
- Subscriptions: `create_subscription`, `subscription_status`,
  `subscription_payments`, `subscriptions`, `cancel_subscription`,
  `remove_subscription`.
- A QR cash desk: `qr_list`, `qr_details`, an invoice with `InvoiceRequest::qr_id`,
  `qr_reset_amount`.
- Split payments: `split_receivers`, `split_receiver`, `BasketItem::split_receiver`
  (the testing page touches it; a page of its own is missing).
- Receipts: `receipt`, `send_receipt`, `fiscal_checks`.
- Reconcile payments with your orders: `statement` and `reconcile` with `LocalPayment`,
  `Reconciliation`, `Mismatch`.
- The merchant and its terminals: `merchant_details`, `pubkey`, `submerchants`,
  `t2p_terminals`, `t2p_payment_status`.
- Keys of the monopay button: `monopay_import_key`, `monopay_keys`,
  `monopay_delete_key`, and signing the widget's data (`acquiring::monopay`).

### Personal

- Receive transaction webhooks: `webhook::Receiver`, `Receiver::register`,
  `PublicClient::server_key`, mounting in axum, and redeliveries (the default
  `MemoryDeduper` of 10 000 events, `dedup_lease`, a shared store for several
  instances). No page shows `register` today.
- A month's statement summed by MCC category: `statement_stream` over one calendar month
  in Kyiv time, `amount_in(account.currency_code)`, the MCC categories of
  `monobank-types`. The money page has a `category` region; no page puts the two
  together.
- Payments from the token owner's card: `create_payment`, `payment_status`,
  `cancel_payment`. No page or example. The personal spec documents these calls, but
  that the bank serves them has not been confirmed live. The page states what the spec
  says and that it is unconfirmed; its example runs only with an opt-in variable set to
  an exact value, never by default.
- The relay with HTTP-managed targets and pull: the relay page shows the static setup;
  pull waits for #315.

### Business (corp-api)

- Payments from the company's account: `prepare_payment`, `payment_state`,
  `payment_state_by_reference`, `account_balances`.
- The salary registry: contacts (`salary_contacts`, `salary_contacts_stream`,
  `search_salary_contacts`, `create_salary_contact`, `delete_salary_contact`,
  `delete_salary_contacts`) and registries (`salary_registry_types`,
  `create_salary_registry`, `submit_salary_registry_batch`,
  `finalize_salary_registry`, `salary_registry_status`,
  `search_salary_registry_recipients`).
- Payslips: `upload_payslips`, `payslip_import_status`, `send_payslips`,
  `payslip_pdf`, `delete_payslips`, `delete_payslip_import`.
- One statement row's payment: `statement_payment`.
- The token endpoint for corp-api webhooks (`TokenEndpoint`, #312 in Laravel): the
  webhook page names `save_webhook`, not the endpoint.

### Corporate (providers)

- Register as a provider and manage it: `register`, `registration_status`,
  `cancel_registration`, `settings`, `update`, `rename`, `cancel_rename`,
  `set_webhook`, `delete_webhook`.
- A client leaves: `revoke_grant`.
- monoКЕП, documents signed in the app: `create_signature`, `signature_status`,
  `cancel_signature` (`corporate::signature`).
- One period at once: `statement` (the page shows only `statement_stream`).

### Покупка частинами (installment)

- The rest of an order's life: `reject_order`, `return_order`, `order_data`,
  `order_info`, `check_paid` (the order page names the first two without an example).
- Check the phone before offering installments: `validate_client`.
- The QR cart: `create_qr_cart`, `cancel_qr_cart`.
- Guarantee letters: `guarantee_letter`, `guarantee_letter_pdf`, and the bank's
  signature in `LetterExpansion::sign`.
- The store's daily report: `daily_report`.

### Open Banking

- Payment initiation, consent to status: `create_payment`,
  `start_payment_authorisation`, `payment_authorisations`,
  `payment_authorisation_status`, `payment_status`, `payment`, `cancel_payment`.
- Transactions and the end of a consent: `transactions`, `transactions_stream`,
  `consent`, `revoke_consent`.

### Laravel

One page covers every API. Missing: one page per setup (personal webhooks, acquiring,
corp-api with the token endpoint once #312 is merged, installment, corporate), each with
its `MONOBANK_*` variables and the events it fires, and a page on replacing a default
client in `with_services`.

### Across the APIs

The "Recommended solutions" section of docs-site.md lists pages that do not exist yet:

- Webhooks in production: signatures, redeliveries and `Deduper` (your own store, the
  lease, 503 while a delivery is in progress), proxies, what to persist.
- Security and privacy: `Secret`, masking in `Debug`, what the SDK never logs, webhook
  URL secrets.
- HTTP client, timeouts, TLS backends (`rustls`, `native-tls`) and `reqwest-0_13`; the
  inventory shows no page names `reqwest-0_13` or `k256-0_14`.
- Error codes of the bank and the SDK's errors (`acquiring::error_code`,
  `business::error_code`).
- Using the SDK from a web framework: axum now, actix-web after #256.
- The testkit page shows personal; signed deliveries for the other APIs are missing.

`errors-and-retries`, `rate-limits` and `money-and-currencies` exist; the pass checks
them against the inventory and adds what each API lacks without new pages (the rate
limits page names no acquiring or corp-api limits today).

### Left out of this pass

- Recipes that need crates outside the SDK (a Telegram bot, a web shop): docs-site.md
  lists them; they wait until the guides are done.
- Embedded and blocking pages: #172 already plans them (blocked by #254 and #171).
- The animations: #117 and #287.

## Shape of each new page

Every page follows the guides that exist: a task title in plain words, what you need
from the bank, the code in steps, what can go wrong, links to rustdoc and the bank's
page. The code comes from a runnable example in `crates/monobank/examples/` (or
`crates/monobank-laravel/examples/` for Laravel) through `<Example
example="crate/file#region" />`; a short inline snippet only for one call. Each page
exists as `site/src/content/docs/<path>.mdx` (Ukrainian) and
`site/src/content/docs/en/<path>.mdx` (English), written in the same commit, with
`counterpart` set when the Go site has the same page.

Examples that need the bank read their secrets from environment variables, as the
existing ones do. What can be checked without the bank (sums, matching, parsing) is a
plain function in the example with tests that `cargo test` runs. Anything that moves
real money needs an opt-in variable with an exact value on top (AGENTS.md); the batch
names it in its pull request.

| Page (`guides/…` or `solutions/…`) | What it shows | Example |
|---|---|---|
| `acquiring/accept-payment` | Invoice, page, webhook, status | `acquiring_axum` (existing regions plus `status`) |
| `acquiring/wait-for-status` | `poll_invoice`, its outcomes | `acquiring_poll` |
| `acquiring/holds` | Hold, finalize, cancel | `acquiring_hold` |
| `acquiring/refunds` | Full and partial refund, POS refund | `acquiring_refund` |
| `acquiring/saved-cards` | Save a card, charge it, delete it | `acquiring_wallet` |
| `acquiring/subscriptions` | A subscription's life | `acquiring_subscription` |
| `acquiring/qr-desk` | Amount on a QR desk and off | `acquiring_qr` |
| `acquiring/split` | Receivers, basket split | `acquiring_split_live` (existing) |
| `acquiring/receipts` | Receipt, send, fiscal checks | `acquiring_receipt` |
| `acquiring/reconcile` | Statement against your orders | `acquiring_reconcile` (matching tested) |
| `acquiring/merchant` | Details, key, submerchants, T2P | `acquiring_merchant` |
| `acquiring/monopay-button` | Import a key, sign the widget | `acquiring_monopay` |
| `personal/webhooks` | Receiver, register, redeliveries | `personal_webhook` |
| `personal/month-by-mcc` | One month summed by category | `statement_by_mcc` (sums tested) |
| `personal/payments` | Create, follow, cancel a payment | `personal_payment` (opt-in) |
| `business/payments` | Prepare a payment, follow its state | `business_payment` |
| `business/salary` | Contacts, a registry in batches | `business_salary` |
| `business/payslips` | Upload, send, read as PDF | `business_payslips` |
| `corporate/provider` | Register and manage a provider | `corporate_provider` |
| `corporate/signature` | monoКЕП signing | `corporate_signature` |
| `installment/lifecycle` | Validate, reject, return, check paid | `installment_lifecycle` |
| `installment/qr-cart` | The QR cart | `installment_qr_cart` |
| `installment/guarantee` | Letters and the daily report | `installment_guarantee` |
| `openbanking/payment` | Consent, then a payment | `openbanking_payment` |
| `laravel/<setup>` (one per setup) | Variables, routes, events | `monobank-laravel/guide` regions |
| `solutions/webhooks-in-production` | Dedup with your own store | `webhook_dedup` (store tested) |
| `solutions/security` | Secrets, masking, logs | `security` |
| `solutions/http-and-tls` | Client, timeouts, TLS, tracing | `http_client` |
| `solutions/error-codes` | Bank codes to SDK errors | `errors` (new regions) |
| `solutions/web-frameworks` | Client in app state, axum | `acquiring_axum`; actix after #256 |

Pages that grow instead: `personal/statements` (the pager after #300),
`personal/webhook-relay` (targets over HTTP; pull after #315), `business/statement`
(`statement_payment`), `business/webhook` (the token endpoint), `corporate/client-access`
(`statement`, `revoke_grant`), `openbanking/accounts` (transactions, revoking),
`start/testkit` (the other APIs' signers).

Each batch also writes the skill reference of its API (`skills/monobank/references/<api>.md`,
new for every API but personal), from the same examples.

## Order of work

Each batch is one branch and one pull request, writes only its own files and can run
next to the others. Shared files are changed only by batch 0 and batch Z.

| Batch | Writes | Waits for |
|---|---|---|
| 0. Wiring | `crates/monobank/Cargo.toml`: an `[[example]]` entry with `required-features` for every new example, each a stub `fn main() {}` | nothing |
| A. Acquiring | `guides/acquiring/*`, `acquiring_*` examples, `references/acquiring.md` | 0 |
| B. Personal | `guides/personal/{webhooks,month-by-mcc,payments}`, their examples | 0 |
| C. Business | `guides/business/*`, `business_*` examples, `references/business.md` | 0; the token endpoint section after #312 |
| D. Corporate and Open Banking | `guides/corporate/*`, `guides/openbanking/*`, their examples and references | 0 |
| E. Installment | `guides/installment/*`, `installment_*` examples, `references/installment.md` | 0 |
| F. Solutions | `solutions/*`, `start/testkit`, their examples, `references/errors-and-limits.md`, `references/webhooks.md` | 0 |
| G. Laravel | `guides/laravel/*`, `crates/monobank-laravel/examples/*`, `references/laravel.md` | #312 |
| H. After open PRs | `personal/statements` (#300), `personal/webhook-relay` (#315), `solutions/web-frameworks` actix part (#256), #172's pages (#254) | each PR |
| Z. Last | home cards (`index.mdx`), `start/choosing-an-api`, `start/introduction`, `SKILL.md`'s list of references, `docs-inventory.md` regenerated | A to G |

Two or three batches at a time, as the build machine's load allows. H edits pages that
exist; B only adds new ones, so the two never share a file.
The pages go into existing sidebar groups, so `site/astro.config.mjs` does not change;
the order inside a group is set by each page's `sidebar.order`.

## Checks

Every batch, before its pull request:

```sh
(cd site && npm ci && npm run build)               # both languages, every internal link
(cd site && node scripts/check-translations.mjs)   # one language behind the other
node scripts/check-skill.mjs                       # the skill names only what exists
typos
python3 scripts/facade-features.py                 # facade docs and examples per feature set
python3 scripts/docs-inventory.py > plans/docs-inventory.md   # the batch's rows are no longer "none"
```

Batch G runs `python3 scripts/facade-features.py monobank-laravel` too. The examples
build in CI under clippy with `-D warnings`; locally, `cargo clippy -p monobank
--examples --all-features --locked -- -D warnings`.

Facts come only from the crate docs and the specs in `specs/`. Bank support answers go
in only when their issue marks them as confirmed. Examples use synthetic data: no real
names, IBANs, card numbers, phones or tokens.

## Decisions taken while the owner was away (2026-12-24)

- The inventory is generated and committed next to this note, so a reviewer sees the
  gaps without running anything. It is regenerated by hand, not in CI: a docs pass
  needs judgement, and a failing job would not tell anyone what to write.
- Shared files are changed in two small batches (0 and Z), so the API batches never
  conflict.
- Recipes with third-party crates wait until every API page is done.
