# Test mode for acquiring

Status: approved by the maintainer, 2026-12-17 (asked for the same day: "test mode for
acquiring right in the SDK"; decisions at the end). Rust: `monobank-acquiring`, `monobank-testkit`, the
Laravel package (`plans/laravel.md`, #80). Go: the same names and meaning in
go-monobank-sdk.

## What the bank gives us

Sources are marked: **[docs]** monobank's acquiring docs (ReDoc spec v2410 and the pages
at monobank.ua/api-docs/acquiring, read 2026-12-17), **[chat]** monobank's developer chat
(`.claude/research/monobank-chat-facts.md`), **[unverified]** nobody has checked it.

- [docs] Test mode is chosen by the token alone: a token from https://api.monobank.ua/
  instead of one from the business cabinet. Same host (`https://api.monobank.ua`), same
  paths, no header or flag. Any bank client can use it, no terminal needed.
- [docs] On the payment page any card number, expiry and CVV pass if the number is
  Luhn-valid. A real card is accepted, but no money is authorised.
- [docs] `GET /api/merchant/invoice/receipt` "does not work with a test token" (method
  page; the v2410 spec does not say it). `GET /api/merchant/employee/list` returns a few
  test employees on a test token.
- [chat, 4 developers] The test token is the personal API token, so it also reads the
  owner's real statements. It is about twice as long as a production acquiring token.
- [chat, 4 developers; no staff answer] After one split invoice or one call of
  `split-receiver/list` on a test token, every later invoice needs `basketOrder`, and a new
  test token does not reset it. Nobody has first-hand facts beyond these reports.
- [chat] The payment page shows a test caption; Apple Pay and Google Pay appear only with
  a production token; the webhook key is the same for test and production.
- [unverified] Whether `split-receiver/get-by-id` or `submerchant/list` also switch split
  on; whether test invoices send webhooks (nothing in the docs says they do not); what
  `/api/merchant/details` returns on a test token.

**No runtime signal.** `/api/merchant/details` has only `merchantId`, `merchantName`,
`edrpou`, and nothing in the docs or chat marks a test merchant. The SDK cannot tell a test
token from a production one, so test mode is something the developer declares, and the
SDK keeps that declaration visible and acts on it.

## What test mode means

**(a) A declared mode, 1.0.** `Mode::Production` (default) or `Mode::Test`. Nothing on the
wire changes. `Debug` and the tracing span of each call carry `mode=test`, never the token.
The SDK does not guess the mode from token length (an observation, not a rule).

**(b) Guards on a test client, 1.0.** Refused before sending, with
`Error::InvalidRequest` naming the reason and the opt-out:
- split: `split_receivers`, `split_receiver`, and `create_invoice` with any basket line
  that has `split_receiver`. Opt-out: `allow_split_on_test_token()`, for someone who has
  already spent their token. A warning is not enough: logs get skipped and the damage is
  permanent.
- `receipt` and `send_receipt` [docs]: an error that says why, instead of whatever the
  bank answers. No opt-out; if the bank changes, we remove the guard.

A production client gets no guards: the SDK cannot see a test token there. The Laravel
package can (below).

**(c) Helpers, 1.0 as docs, later as code.** monobank publishes no test card list, only
the Luhn rule, so the testing guide gives one Luhn-valid number and says any other works;
no API needed. Local webhooks come from `monobank-testkit` (#14): `AcquiringWebhookSigner`
signs a body with a throwaway P-256 key and the mock serves that key at
`/api/merchant/pubkey`, so the real receiver verifies it end to end. This already matches
Go's `monobanktest`.

**(d) An offline fake acquiring server, after 1.0.** #14 (and Go today) mounts fixed
answers; there is no invoice lifecycle. A stateful fake would keep invoices: `create` gives
`created`, a test call `pay(id)` moves it to `success` and posts a signed webhook,
`validity` makes it `expired` (a webhook only where the bank's docs promise one: a hold, or `saveCardData`), `cancel`/`finalize` with no
amount mean the full sum, a repeated cancel adds a second refund (as the bank can after a
timeout; only `extRef` in `cancelList` tells). It also injects 429, 5xx, `VPN_BLOCKED`,
duplicate and out-of-order webhooks.

How (d) differs from test mode against the bank: the fake is offline, fast, repeatable and
runs in CI, and can produce failures the bank rarely does; but it only knows what we
believe about the bank. Test mode is the real bank (real validation, real payment page,
real webhooks), needs a token and the network, is never run in CI, and has the split trap.
Both are needed; the fake is the bigger job and waits for #14.

## API shape

Rust (`monobank-acquiring`):

```rust
let client = Client::builder(token).mode(Mode::Test).build()?;
client.mode(); // Mode::Test
// opt-out of the split guard
Client::builder(token).mode(Mode::Test).allow_split_on_test_token().build()?;
```

`Mode` is `#[non_exhaustive]`, `Copy`, `Display` ("production", "test"). Not
`Environment`: in installment and Open Banking that word means another host, and here the
host does not change. No `Client::new_test`: one way to do it.

Laravel: one variable per credential, no fallback, as in `plans/laravel.md`:
- `MONOBANK_ACQUIRING_TOKEN` gives a production client.
- `MONOBANK_ACQUIRING_TEST_TOKEN` gives a test client. The developer copies the token from
  api.monobank.ua into it; `MONOBANK_PERSONAL_TOKEN` is never read for acquiring.
- Both set: the app refuses to start ("set one of them"). The mode travels with the
  credential, so there is no separate flag that can be left at `test` in production.
- `MONOBANK_ACQUIRING_TOKEN` equal to `MONOBANK_PERSONAL_TOKEN`: refuse to start, since
  that is a test token in the production slot (the shop would hand out goods for payments
  that took no money). The message names the variables, never the values. This compares
  two variables; it reuses neither.

Go (go-monobank-sdk, `acquiring`): `acquiring.New(token, acquiring.WithMode(acquiring.ModeTest))`,
`acquiring.WithSplitOnTestToken()`, `(*Client).Mode()`; guards return an error wrapping
`acquiring.ErrTestMode`. The Go Laravel counterpart does not exist; any Go config helper
uses the same variable names.

## Error messages

Decided by the maintainer on 2026-12-17: a refusal says what was refused and why, then how
the developer can test it anyway, with a link to the matching section of the testing
guide. Two lines: what and why, then `To test this: ...`. Never the token, the body or an
id. `{method}` is the SDK's own name for the call (Rust `split_receivers`,
`split_receiver`, `create_invoice`, `receipt`, `send_receipt`; Go `SplitReceivers`,
`SplitReceiverByID`, `CreateInvoice`, `Receipt`). The links go to the English page,
because the messages are English.

Split calls, Rust (`Error::InvalidRequest`, whose `Display` adds `invalid request: `):

```text
invalid request: {method} refused on a test token: split mode cannot be switched off on a test token, and every later invoice would need basketOrder
To test this: use a test token you can spare with .mode(Mode::Test).allow_split_on_test_token(), or test without the bank with monobank-testkit; see https://monobank.ishawyha.dev/rust/en/guides/acquiring/testing/#split-payments
```

Split calls, Go (wraps `acquiring.ErrTestMode`):

```text
acquiring: {method} refused on a test token: split mode cannot be switched off on a test token, and every later invoice would need basketOrder
To test this: use a test token you can spare with acquiring.WithSplitOnTestToken(), or test without the bank with monobanktest; see https://monobank.ishawyha.dev/go/en/guides/acquiring/testing/#split-payments
```

Receipts, Rust:

```text
invalid request: {method} refused on a test token: monobank does not support invoice/receipt with a test token
To test this: mock the call with monobank-testkit, or pay a small invoice with a production token and refund it (live test, refund opt-in); see https://monobank.ishawyha.dev/rust/en/guides/acquiring/testing/#receipts
```

Receipts, Go: the same with the prefix `acquiring: ` instead of `invalid request: `,
`monobanktest` instead of `monobank-testkit`, and the `/go/en/` link. The Go PR checks that
its site has the page at that path and changes the link if the site differs.

The messages name what exists today. When the stateful fake server (issue 5) lands, "test
without the bank with monobank-testkit" stays true and the guide section grows; the
message does not change. Message text is not API: tests check the method name, the reason
and the link, not the whole string.

The testing guide (`guides/acquiring/testing`, Ukrainian and English) has these sections,
each with steps a reader can run:
- **Test token**: where to get it, `MONO_ACQUIRING_TEST_TOKEN`, `Mode::Test`, what it
  cannot do.
- **Test cards**: the Luhn rule and one sample number.
- **Webhooks locally**: `AcquiringWebhookSigner` plus the mock's pubkey, a test that sends
  a signed `success` to the app's own receiver.
- **Split payments** (`#split-payments`): why the guard exists. With the bank: a second
  test token you can spare, `.allow_split_on_test_token()`, and a short program to run
  with `MONO_ACQUIRING_TEST_TOKEN=... MONO_ALLOW_SPLIT=yes-switch-split-on-for-good cargo run -p monobank --features acquiring --example acquiring_split_live`
  (the example is the facade's, and needs its `acquiring` feature; without
  `MONO_ALLOW_SPLIT` it explains what it would do and exits with an error, decision 7).
  Without the bank: a testkit test that mounts `split-receiver/list` and an invoice with split
  lines, then sends a signed webhook, run with `cargo test`.
- **Receipts** (`#receipts`): a testkit mock of `GET /api/merchant/invoice/receipt`; or
  live on production: `MONO_ACQUIRING_TOKEN=... MONO_ALLOW_REFUND=yes-refund-real-money
  cargo test -p monobank-acquiring --all-features --test live -- --ignored live_receipt` (Go:
  `MONO_ACQUIRING_TOKEN=... MONO_ALLOW_REFUND=yes-refund-real-money go test
  -tags=integration -run IntegrationReceipt ./acquiring/...`). It takes a small real
  payment and refunds it; whether the bank keeps its fee on a refund is not checked. This
  is the one live test that moves money and the only one with the refund opt-in, whose
  value is the same as Go's. (In Rust the read-only `live_statement_and_qr_list` also
  reads the production variable, because the bank's split section lists `statement`.)

The example and test names above are the ones issue 1 creates; the guide uses whatever
they end up being, and the messages need no change.

## Failure cases

| Case | What happens |
|---|---|
| Production token declared `Test` | Real money moves while logs say TEST. The SDK cannot see it; the guide and the variable names are the defence. |
| Test token in production, plain Rust/Go | Invoices take no money. Not detectable by the SDK; the guide warns. |
| The same, in Laravel | Refused at start when the personal token is also configured. |
| Split call on a test client | Refused before sending; nothing reaches the bank. |
| The bank fixes receipts or split on test | Our guard is wrong until a release removes it; the guide dates each guard. |

## Tests

For each guard, wiremock expects zero requests, and the error names the method, the reason,
the way to test and the guide link, and holds no token; with the opt-out the request goes
out. A request is byte for byte the same in both modes. `Debug`
shows the mode and no token. Laravel: each variable alone, both set, the equality check
(message without values). Go mirrors the same table. A live `#[ignore]` test on a test
token (`MONO_ACQUIRING_TEST_TOKEN`) runs `merchant_details` and one invoice, and nothing
else: it never touches split, and `statement` and `qr_list` are not run on a test token
either, since the bank's own split page lists `statement` in its split section and the
effect would be unverified and permanent. They run in a live test on the production token.

## Effort and issues

1. `monobank-acquiring`: `Mode`, builder, guards with the error messages above, docs,
   tests, the `acquiring_split_live` example and the `live_receipt` test. Small, one PR,
   Sonnet with this note. For 1.0.
2. Site: `guides/acquiring/testing`, Ukrainian and English, with the sections and runnable
   steps listed under "Error messages" and the anchors `#split-payments` and `#receipts`
   on the English page (the links in the messages must resolve; the site build checks
   internal links, a test in issue 1 checks the URL text). Small. For 1.0, together with 1
   or right after it.
3. Laravel: the two variables and both checks, folded into `plans/laravel.md` (#80).
4. go-monobank-sdk: the same as 1, with the Go messages, one PR; plus the Go site's
   testing page with the same sections.
5. Later: stateful fake acquiring server in testkit, after #14. Medium.
6. Later: a live check by the maintainer of the unverified items above; only then decide
   whether a `verify` call is worth having.

## Decisions (maintainer, 2026-12-17)

1. On a test client, split calls are refused before sending: `split_receivers`,
   `split_receiver` (get-by-id, though only the list call and split invoices are
   reported), and `create_invoice` with any split line. The opt-out is
   `allow_split_on_test_token()`.
2. Laravel: a separate `MONOBANK_ACQUIRING_TEST_TOKEN`, not a mode flag. If both
   `MONOBANK_ACQUIRING_TOKEN` and `MONOBANK_ACQUIRING_TEST_TOKEN` are set, the app refuses
   to start.
3. If `MONOBANK_ACQUIRING_TOKEN` equals `MONOBANK_PERSONAL_TOKEN`, the app refuses to start.
4. Live tests in Rust and Go read a test-token variable (`MONO_ACQUIRING_TEST_TOKEN`) and
   build the client in `Mode::Test`. Anything that refunds also needs an opt-in variable
   with an exact value, as Go's `MONO_ALLOW_REFUND` does.
5. No `verify` call until the live check of the unverified items (issue 6) is done.
6. A refused call explains how to test it anyway and links the testing guide, with the
   wording in "Error messages"; the guide has matching sections with runnable steps in
   Ukrainian and English.
7. (2026-12-17) The `acquiring_split_live` example switches split mode on for the token
   for good, so it runs only with `MONO_ALLOW_SPLIT=yes-switch-split-on-for-good`, the
   same pattern as `MONO_ALLOW_REFUND`. Without it the example says what it would do and
   exits with a non-zero code; it does not read the token before that.

## As built in Rust (#105, 2026-12-17)

What the code does where this note left room, or where it differs:

- `Mode` is in `monobank-acquiring/src/mode.rs` with the guards. `Debug` of the client and
  the builder prints `mode: Test` (the derived form); each call runs in a
  `monobank.acquiring` span with `mode = test` or `production`, the parent of the
  transport's `monobank.request` span (so `monobank-core` did not change).
- The guards run first, before any check of the arguments. A blank split receiver id on a
  basket line counts as a split line (it would be sent).
- `sync_payment` is not guarded in Rust: `SyncPaymentRequest` has no basket, so it cannot
  carry a split receiver. go-monobank-sdk's `SyncPayment` takes a `MerchantPaymInfo` and is
  guarded there. `cancel_invoice` and `finalize_invoice` with split `items` are not guarded
  in either SDK: they act on an invoice that exists.
- The guards fail closed: they refuse on any mode that is not `Production`, so a mode added
  later is guarded until a change says otherwise (as in Go).
- Live tests: `live_merchant_details_and_pubkey` and `live_invoice_create_status_remove`
  read `MONO_ACQUIRING_TEST_TOKEN` (the invoice has a basket without a split line) and
  nothing else runs on a test token. `live_statement_and_qr_list` (read only) and
  `live_receipt` read `MONO_ACQUIRING_TOKEN` with a `Mode::Production` client;
  `live_receipt` also needs `MONO_ALLOW_REFUND`. Run the test-token pair by name:
  `-- --ignored live_merchant_details_and_pubkey live_invoice_create_status_remove`.
  `live_receipt` writes the payment page to the stderr handle, which the test harness does
  not hold back, so it needs no `--nocapture` (Go's needs `-v`).
- The example is the facade's `acquiring_split_live`; its consent check
  (`MONO_ALLOW_SPLIT`) has unit tests, which show the token is not read without it.
