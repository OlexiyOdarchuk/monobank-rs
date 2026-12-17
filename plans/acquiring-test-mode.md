# Test mode for acquiring

Status: draft for the maintainer, 2026-12-17 (asked for the same day: "test mode for
acquiring right in the SDK"). Rust: `monobank-acquiring`, `monobank-testkit`, the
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
`validity` makes it `expired` (no webhook, like the bank), `cancel`/`finalize` with no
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

## Failure cases

| Case | What happens |
|---|---|
| Production token declared `Test` | Real money moves while logs say TEST. The SDK cannot see it; the guide and the variable names are the defence. |
| Test token in production, plain Rust/Go | Invoices take no money. Not detectable by the SDK; the guide warns. |
| The same, in Laravel | Refused at start when the personal token is also configured. |
| Split call on a test client | Refused before sending; nothing reaches the bank. |
| The bank fixes receipts or split on test | Our guard is wrong until a release removes it; the guide dates each guard. |

## Tests

For each guard, wiremock expects zero requests and the error names the opt-out; with the
opt-out the request goes out. A request is byte for byte the same in both modes. `Debug`
shows the mode and no token. Laravel: each variable alone, both set, the equality check
(message without values). Go mirrors the same table. A live `#[ignore]` test on a test
token runs `merchant_details` and one invoice, and never touches split.

## Effort and issues

1. `monobank-acquiring`: `Mode`, builder, guards, docs, tests. Small, one PR, Sonnet with
   this note. For 1.0.
2. Site: acquiring testing guide, Ukrainian and English (test token, Luhn, receipt, split
   trap, mode, testkit). Small. For 1.0.
3. Laravel: the two variables and both checks, folded into `plans/laravel.md` (#80).
4. go-monobank-sdk: the same as 1, one PR.
5. Later: stateful fake acquiring server in testkit, after #14. Medium.
6. Later: a live check by the maintainer of the unverified items above; only then decide
   whether a `verify` call is worth having.

## Open questions

1. **Refuse or warn on split with a test token?** Recommend refuse, with the opt-out.
2. **One test variable or a mode flag** (`MONOBANK_ACQUIRING_TEST_TOKEN` against
   `MONOBANK_ACQUIRING_TOKEN` plus `MONOBANK_ACQUIRING_MODE`)? Recommend the separate
   variable: the mode cannot drift away from the token.
3. **The Laravel check against `MONOBANK_PERSONAL_TOKEN`:** refuse to start, or only warn?
   Recommend refuse; it is the case where a shop gives goods away.
4. **Guard `split_receiver` (get-by-id) too,** though only `list` and split invoices are
   reported? Recommend yes; one wasted guard costs less than a stuck token.
5. **Live tests:** rename `MONO_ACQUIRING_TOKEN` to `MONO_ACQUIRING_TEST_TOKEN` in the
   Rust and Go live tests, and keep an opt-in variable for anything that refunds (Go's
   `MONO_ALLOW_REFUND`)? Recommend yes to both.
6. **A `verify` call later** (for example, a personal `client-info` should succeed only for
   a test token)? Recommend no until item 6 of the issues is done; it reads personal data
   and is rate-limited to once a minute.
