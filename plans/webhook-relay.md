# Webhook relay for monobank personal webhooks

Status: draft for the maintainer, 2026-12-16, revised after an independent review the
same day. Protocol version: `relay/1`. In Rust, done: static targets and the source
option (#55); the HTTP API's keys and credentials (#56: `/relay/v1/info`, `whoami`,
`keys`); targets over HTTP with the address rules, the bank-compatible endpoints and
`adopt_existing` (#180).
Rust: an option of the personal webhook receiver (#7), after #7.
Go: the same protocol in go-monobank-sdk; the two must work with each other.

This note is the contract. The protocol part (endpoints, headers, JSON, status codes,
error codes, grammars) is the same for every language; the API sketch at the end is for
Rust. A store's file format is private to each implementation.

## What and why

monobank keeps one webhook URL per personal token. People run more than one program on
one account (a payment bot, a budget app, a dashboard, a family member's notifier), and
only one of them can get the events. Handing every program the account token is worse:
the token reads the whole statement and client data at any time, while most of these
programs only need new events, often only some of them.

The personal webhook receiver (the same type as in #7, no new one) gets two options:

- **where to send** (relay): pass verified events on to other URLs, each with its own
  filter;
- **where to register** (source): register with monobank (default) or with a relay.
  The only difference is the address and the credential.

A receiver can do both, so relays can be chained (with a hop limit).

Out of scope: acquiring and corporate webhooks (one URL per invoice or provider; no need
found), changing events, a hosted service, running several replicas of one relay.

## The one idea everything rests on

A relay forwards the bank's request **as it came**: the body byte for byte, with the
bank's `X-Sign` and `X-Key-Id`. The signature covers the body, so every target checks the
event against the bank's own public key, exactly as if the bank had sent it. The relay
has no signing key, cannot forge or alter an event, and nobody has to trust it for
authenticity. Any existing receiver (go-monobank-sdk, monobank-rs, anything that checks
the bank's signature) works as a target unchanged.

This holds only if the key never comes from the relay:

- **A relay never serves `/bank/sync`** (it answers `404`), nor any other `/bank/*`
  path.
- **Targets and relay-sourced receivers always fetch the bank's key from
  `https://api.monobank.ua`**, whatever base URL their API client uses. The source option
  changes where registration goes, never the key client. An implementation that builds
  its key client from the same base URL as its API client is wrong; a test checks it.

What a relay can still do wrong: drop events, delay them, send them to the wrong place,
replay old ones. The rules below cover each.

## Two URLs of a relay

- **Ingress URL**: where the bank (or an upstream relay) posts events, for example
  `https://relay.example/mono/hook`. This is what the bank's webhook is set to.
- **API base URL**: where programs call the bank-compatible and relay endpoints. The
  bank-compatible endpoints (`/personal/webhook`, `/personal/client-info`) are served
  **at the root of their host** (for example `https://relay-api.example`), because
  go-monobank-sdk up to v2.3.0 drops a base URL's path prefix (go-monobank-sdk #53, K7).
  `/relay/v1/*` lives on the same host.

Both may be the same host. The relay refuses to register its own ingress URL as a target.

## Roles and credentials

| Credential (sent as `X-Token`) | Who holds it | May |
|---|---|---|
| The account's monobank token | The account owner | Everything over `/relay/v1`; on the bank-compatible endpoints, one slot (below) |
| Admin secret (configured, optional) | The relay's operator | Everything over `/relay/v1`, without the bank token |
| Relay key (issued by the relay) | One program | Its own targets, within the key's scope |

All three travel in the same `X-Token` header, so a program uses any monobank SDK
unchanged: it points the SDK's base URL at the relay's API base URL and uses its relay
key (or the account token) as "the token".

When to use which: one program per relay key. A program that already reads the
statement (and so has the token anyway) may use the token, but **several programs on one
token share one slot**, like with the bank; give each its own key instead. A program
that only needs events (a dashboard, a notifier, a family member's or a contractor's
service) gets a key with a scope: it never sees the bank token and cannot read anything
beyond its scope. The admin secret is for operating the relay (keys, clean-up) without
the bank token, and keeps working while the bank's API is down or its limit is used up.

### Recognising a credential

A missing or empty `X-Token` is `401 UNAUTHORIZED`. Otherwise, in this order:

1. **Relay-key form** (grammar below): look the key up by id, compare `SHA-256` of the
   UTF-8 key with the stored digest in constant time, check expiry. Unknown, wrong or
   expired: `403 FORBIDDEN`.
2. **Admin secret**, if configured: compare `SHA-256(value)` with `SHA-256(secret)` in
   constant time (equal lengths, so the length does not leak).
3. **Account token**, if the account-token check is switched on (explicitly; it is off
   by default). A value that cannot be a monobank token (longer than 128 bytes, or with
   a byte outside `A-Z a-z 0-9 - _ . ~ + / =`, a space or tab around it included) is
   refused without asking the bank: `403 FORBIDDEN`, one failed credential, nothing
   cached or remembered (owner, 2026-12-23; the rule is shared with go-monobank-sdk).
   Over HTTP/1.1 hyper drops a space or tab around a header value before the relay
   sees it (RFC 9110), and over HTTP/2 it does not, so there such a value is refused;
   go-monobank-sdk reads it the same way (owner, 2026-12-23; the owner may change
   this). Otherwise call the bank's `GET /personal/client-info` with the value; accept
   if the answer's `clientId` equals the relay's own account's. The value is never
   stored or logged. Results are cached by `SHA-256(value)`: accepted for 10 minutes, refused
   for 1 minute. The bank's answer itself is kept in memory for 60 s, so a following
   `client-info` call is served from it instead of hitting the bank's 1-per-60-s limit.
   If the bank cannot answer (network error, `5xx`, `429`) or the relay's own bank-check
   limit is used up: `503 BANK_UNAVAILABLE` with `Retry-After`, never `403`. Only the
   bank's `401` and its JSON `403` refuse a token. An HTML `403` is monobank's edge
   blocking the relay's IP, not an answer about the token, so it counts as "cannot
   answer": `503`, not kept as refused, not a failed credential of the caller's address,
   and a token accepted earlier stays remembered (maintainer, 2026-12-23, both SDKs).
   An edge block also pauses the whole relay's bank checks (maintainer, 2026-12-23, both
   SDKs): every call from the blocked IP may lengthen the block, and the app's own
   requests share that IP. Only an HTML `403` starts the pause (not a JSON `401`/`403`,
   a `5xx`, a `431` or a network error); it lasts `max(Retry-After, 5 s)`, at most 5
   min. When blocks overlap (a call already in flight meets one too) the later end wins;
   a block never shortens the pause, and a call sent before the pause began keeps its
   real answer. Meanwhile every check that would call the bank (a remembered token
   whose kept answer is over included, and the check's own read of the owner's
   `clientId`) answers `503 BANK_UNAVAILABLE` at once with `Retry-After` the time left,
   in whole seconds rounded up, at least 1; a kept answer (accepted 10 min, refused
   1 min) needs no bank call and still holds. A `503`'s `Retry-After` is always the
   longer of the token's own hold (a kept `429` wait, its own block answer) and the
   pause's time left; that holds for a check already in flight when the pause began
   whose own answer is a `5xx`, a `429`, a network error or one without `clientId` (or
   whose read of the owner's `clientId` failed). A refusal or an acceptance in flight
   still applies. A read the relay serves that needs the bank (the bank-compatible
   `GET /personal/client-info` of #180) answers `503` during the pause, while `whoami`
   with the same token still works from the kept answer. The pause does not stop the account
   rule's own `client-info` reads for incoming events. What is remembered about tokens
   and the count of failed credentials do not change. "A page" is the core rule shared
   with Go: a `403` whose `Content-Type` is `text/html` (any case, any parameters) or
   whose body is neither blank nor JSON.
   The check is limited only by the relay's own rules here: it does not go through the
   rate limiter of the client it is given, so it neither spends the app's budget nor
   waits in its queue (maintainer, 2026-12-23).
   The bank call runs on a task of its own (Rust; Go: detached from the request's
   context), bounded only by its own 5 s timeout: a client that goes away does not end
   it, and its answer counts exactly as if the client had stayed (kept, the token's
   wait, the relay-wide pause; a refusal is one failed credential of the client's
   address). A client gone before the call starts none and takes no relay-wide turn
   (#223, go-monobank-sdk #365).
4. Anything else: `403 FORBIDDEN`.

### Abuse limits

- Failed credentials: 10 per minute per client address, then `429 RATE_LIMITED` with
  `Retry-After`. IPv6 addresses are counted per /64. Without a known client address all
  requests share one counter.
- Bank checks (step 3): one per 5 s for the whole relay. Random tokens therefore cannot
  make the relay hammer the bank and get the relay's IP blocked. The price, by design:
  a few addresses that each stay under the failure limit can keep taking that slot, so
  new account tokens get `503` meanwhile; tokens accepted within a day, the admin secret
  and relay keys are not affected.
- An answer that the bank cannot check a token now (`503 BANK_UNAVAILABLE`, step 3) is
  not counted as a failed credential and has no per-address limit. Checks of new tokens
  stay bounded relay-wide (the 5 s turn above); a token accepted within the last day
  skips that turn and is bounded by its own wait after the bank's 429, 5xx or
  timeout, and by the relay-wide pause. No per-address limit for now; revisit if it is seen in practice (owner,
  2026-12-23; the same in go-monobank-sdk #291).
- The client address comes from the program, not guessed by the relay: the
  framework-free entry point takes it as an argument (see "Serving"). Behind a reverse
  proxy, `X-Forwarded-For` is read only when the direct peer is in a configured list of
  trusted proxies, and then its right-most untrusted address is used. Each hop is read by
  itself: bytes that are not text in an earlier one do not hide it.

### Relay keys

- **Grammar:** `mrk_` + id + `_` + secret, where id is exactly 10 characters of
  `[a-z2-7]` and secret is exactly 43 characters of `[A-Za-z0-9_-]` (32 random bytes,
  unpadded base64url). 58 characters in total. Parse by position, never by splitting on
  `_` (the secret may contain `_`). Anything else is not the relay-key form.
- Shown once, when issued. Stored: id, `SHA-256` of the full key, metadata. A fast hash
  is right here: slow hashes protect low-entropy secrets, and 256 random bits cannot be
  searched offline.
- **Metadata:** `name` (free text for people; never logged), `scope` (a filter: the most
  this key may ever receive), `maxTargets` (default 1), `expiresAt` (optional),
  `createdAt`, `lastUsedAt`. `expiresAt` is in the future and at most `253402207200`
  (9999-12-30T22:00:00Z, the last second Rust's `jiff::Timestamp` holds; the same in Go).
  `maxTargets` cannot be made less than the targets the key has, those held back
  included: `400 BAD_REQUEST`, remove some first.
- Issued, changed and revoked by the owner or admin, in code or over `/relay/v1/keys`.
  Revoking or expiring a key removes its targets and drops their queued deliveries.
- **Hold, then release** (#352; agreed with go-monobank-sdk #475, decided by
  recommendation while the owner was away, 2026-12-24): while a revocation or a target
  removal is being saved to the state file, the key's targets and mailbox (or the
  removed target) keep queueing as before, with every bound in force, but nothing is
  sent or handed out. If the save commits, what they queued is dropped and counted as
  before; if it fails (an error or a panic), the key or target is back and its queue is
  delivered as if nothing had happened, so a failed save loses no event and needs no gap.
  - The key is refused at once, a new pull included. A pull that was already waiting goes
    on waiting and gets no event (2026-12-30, agreed with the Go side): once the
    revocation is saved it wakes with `403 FORBIDDEN`; if the save fails it is served as
    if nothing had happened; if its own `wait` ends during the save, it ends with the
    usual `204`, whose cursor covers no event that came during the save.
  - A target whose slot gets another URL is replaced, not removed, and is not held
    (2026-12-30): the old URL gets events until the save commits, and goes on if it
    fails. Held, it would lose what comes during a save that succeeds: the old URL would
    drop it, and the new one gets only what comes after. What the old target still has
    queued at the commit is dropped with it, as before: a retry, or any first attempt that
    has not started. So an event is queued for exactly one URL, which does not mean it
    reaches it. #436 is about moving what was not yet attempted to the new URL.
  - A hold starts nothing new: an attempt already sending when it begins is not stopped,
    and a job taken just before it goes back to its place in the queue, ahead of what came
    later. The queue's bound counts it: if the queue got full meanwhile, the oldest is
    dropped and counted.
  - A target the key adds while its revocation waits is held too.
  - Where holding is impossible on some path, the fallback is a visible gap (the sequence
    advances for each skipped event). No path in the Rust relay needs it: whether an event
    is queued is decided by the same two checks for targets and mailboxes
    (`KeyMap::queues`, `held_or_revoking`), and both hold a key being revoked.
- Rotation: issue a new key, switch the program, revoke the old one.

### Admin secret

At least 32 characters and not in the relay-key form, of what the SDKs' clients send as a
token: visible ASCII (a header also carries spaces and tabs inside), with no whitespace at
either end. `build()` refuses anything else and never quotes it: no request could match such
a secret. An empty one is no secret.

## Filters

One filter shape is used for the **scope of a key** (set by whoever issues it), the
**filter of a target** (sent when it registers, or set in code), and static targets in
code (which may use a code predicate instead).

The effective filter of a target is its key's scope AND its own filter. A target's
filter is always accepted; it can narrow what it gets, never widen it. If the two are
disjoint on some field (they can never both match), registration is refused with `403
OUT_OF_SCOPE`, so a program learns at once that it would get nothing.

Within one field, values are alternatives (OR); different fields must all match (AND).
A missing field, or an empty object, matches everything.

```json
{
  "accounts": ["<account id>", "<jar id>"],
  "direction": "credit",
  "minAmount": 10000,
  "maxAmount": 5000000,
  "currencyCodes": [980],
  "mcc": [5411, [5811, 5814]],
  "categories": ["Groceries", "Restaurants"],
  "hold": false
}
```

| Field | Value | Matches |
|---|---|---|
| `accounts` | strings | `data.account` (card accounts and jars alike) |
| `direction` | `"credit"` or `"debit"` | `amount > 0` / `amount < 0`; an amount of 0 matches neither |
| `minAmount`, `maxAmount` | integers 0 to 2^63 − 1 (`i64::MAX`), `minAmount ≤ maxAmount` | `abs(amount)` in minor units of the account currency, inclusive |
| `currencyCodes` | integers 0–999 | `statementItem.currencyCode` **as sent**; the bank's spec is not consistent on whether it is the account or the operation currency, so treat it as "the currency on the item" |
| `mcc` | entries: an integer 0–9999, or `[from, to]` with `from ≤ to` | `statementItem.mcc` (not `originalMcc`) |
| `categories` | names, case-sensitive | the category of `statementItem.mcc` from the shared MCC table (monobank-types `Category::as_str`, go-monobank-sdk `mcc.Category`): `Unknown`, …, `Charity` |
| `hold` | boolean | `statementItem.hold` |

2026-12-23: the MCC table behind `categories` changed in both SDKs together (blocks
7210-7299, 7300-7399, 7500-7599, 7600-7699 and 8100-8199). The golden table
`crates/monobank-types/tests/data/mcc-golden.txt`, committed by both, pins it.

In a relay filter, every field combines with AND. A user who wants the old result for some
codes puts those codes in `mcc` instead of `categories`; for example, the old Hotels were
`mcc: [[3500, 3999], [7000, 7299]]`, with no `categories`. Mixing `categories: ["Hotels"]` with
an `mcc` range of codes that left Hotels, such as `[7210, 7299]`, matches nothing.

Rules both implementations follow:

- Unknown field, bad value or unknown category name: `400 BAD_FILTER`. A typo never
  silently widens what a program receives. New fields come with a protocol version bump.
- Decided by the maintainer, 2026-12-17:
  - A list field with no values (`"accounts": []`, and the same for `currencyCodes`,
    `mcc` and `categories`) is `BAD_FILTER`. To match everything, leave the field out.
  - `minAmount` above `maxAmount` is `BAD_FILTER`, as an `mcc` range with `from > to`
    is. So is either amount above 2^63 − 1, so the Go (`int64`) and Rust readers
    accept the same filters.
  - A key that appears twice in any object of the filter, nested ones included, is
    `BAD_FILTER`. The last one does not win, so two readers can never pick different
    values.
  - A filter built in code goes through the same rules when it is used.
  - Edge cases, as the Rust reader behaves (2026-12-17), for Go to match: `null`, for
    the filter or any field, is `BAD_FILTER` (leave a field out to unset it); field
    names are case-sensitive, so `MinAmount` is an unknown field; amounts and codes are
    JSON integers, so `100.0`, `1e2` and `-0` are refused; keys are compared after
    unescaping, so `"\u0068old"` repeats `hold`; the amount compared is the magnitude
    as an unsigned integer, so an event amount of `i64::MIN` is 2^63 (above every
    allowed `maxAmount`).
  - A string with a lone surrogate (`"\ud800"`), as a key or a value, is
    `BAD_FILTER`: I-JSON (RFC 7493 §2.1) forbids it (2026-12-17, #104).
- Filters read the event's body as the bank sent it, never a typed model of it, and
  only these keys: `type`, `data`, `account`, `statementItem`, `amount`,
  `currencyCode`, `mcc` and `hold` (2026-12-17, #104, a clarification):
  - A key that is missing, of another JSON type, out of range or repeated in its
    object (compared after unescaping) does not match the filters that test it, and
    only those. The empty filter, and filters that do not test the key, still match.
    So an event the bank signed is relayed even when an implementation cannot parse it
    into its own types (a required field missing or `null`, a fractional amount).
  - Values: `account` a string; `amount` a JSON integer that fits `i64` (`-95000.5`,
    `-0`, `1e2` and `"100"` are not); `currencyCode` and `mcc` JSON integers from 0 to
    65535 (a filter's own codes stop at 999 and 9999); `hold` `true` or `false`. A
    number a reader cannot hold (`1e400`, an integer of 400 digits) makes only its own
    key missing, wherever it is, never the whole body.
    `currencyCode` matches only as a number: `"980"` and `"UAH"` match no
    `currencyCodes`.
  - A repeated `data` or `statementItem` makes every key under it missing. A `type`
    that is missing, repeated or not the string `StatementItem`, and a body that is not
    a JSON object, match only the empty filter.
  - Decided by the maintainer, 2026-12-17: for events, "not JSON" means the syntax of
    RFC 8259 only. Content the filters do not read is not checked, so none of these
    makes a body unreadable: a lone surrogate (`"\ud800"`) or an invalid UTF-8 byte
    in a skipped value or a skipped key, or a skipped value nested however deep. In a
    key filters read (`type`, `account`), such a string makes that key missing. Escapes
    the grammar does not have (`"\x"`), control characters in strings and bytes
    that are not UTF-8 outside strings are syntax errors: the body matches only the
    empty filter. Filters themselves keep the strict rules above (a lone surrogate in a
    filter is `BAD_FILTER`).
  - So that Go matches (2026-12-17):
    - Event keys are compared exactly, case included: `"Account"` is not `account`.
      Go's struct decoding matches keys without case, so Go compares them itself.
    - A skipped value may be nested however deep, within the body limit (1 MiB by
      default). Go's `encoding/json` stops at depth 10000, so Go skips with its own
      scanner.
    - A `type` or `account` string holding invalid UTF-8, or a `\uD800`–`\uDFFF`
      escape that is not part of a valid pair, is missing. Go checks the member's raw
      bytes (`utf8.Valid`, and the escapes) rather than take the decoder's U+FFFD.
    - A raw control character in any string, a key included, is a syntax error.
- An event whose `type` is not `StatementItem` goes only to targets whose scope and
  filter are both empty.
- Filtering selects events; it never changes them. The forwarded body is always the
  bank's.

## Protocol `relay/1`

Bodies are JSON, UTF-8. Every answer carries `X-Mono-Relay: 1`. Times are unix seconds
(as the bank uses), `null` when unset. URLs are compared after lowercasing scheme and
host and dropping a default port; paths and queries compare exactly.

### Errors

Every error answer has the bank's shape, `{"errCode": "...", "errText": "..."}`:

| Status | `errCode` | When |
|---|---|---|
| 400 | `BAD_REQUEST` | Body is not valid JSON, a field has the wrong type, an unknown URL form |
| 400 | `BAD_FILTER` | Filter field unknown or invalid |
| 401 | `UNAUTHORIZED` | `X-Token` missing or empty |
| 403 | `FORBIDDEN` | Credential not accepted, or not allowed to do this |
| 403 | `OUT_OF_SCOPE` | Filter disjoint from the key's scope |
| 404 | `NOT_FOUND` | No such target or key (also: any `/bank/*` path) |
| 408 | `BAD_REQUEST` | The body did not arrive whole: the connection broke or it took too long |
| 409 | `KEY_FULL` | A key with `maxTargets > 1` is full |
| 409 | `TOO_MANY_KEYS` | The relay holds as many keys as it may |
| 409 | `TOO_MANY_TARGETS` | The relay holds as many targets as it may (static ones count) |
| 409 | `PULL_IN_PROGRESS` | The key already has a pull waiting; `Retry-After: 1` |
| 422 | `TARGET_CHECK_FAILED` | The validation `GET` did not answer `200` within 5 s (a `3xx` counts as failed) |
| 422 | `TARGET_ADDRESS_FORBIDDEN` | Not `https`, a forbidden address, user info, a bad port, the relay's own ingress |
| 429 | `RATE_LIMITED` | Too many failed credentials, or too many validation `GET`s; `Retry-After` set |
| 503 | `BANK_UNAVAILABLE` | Account-token check could not reach the bank; `Retry-After` set |
| 503 | `SHUTTING_DOWN` | The relay is stopping; after `shutdown`, also any change of keys or targets made in code |

`403 FORBIDDEN` is also the answer when the target's owner is gone from the relay's
options (a key revoked meanwhile, the admin secret or account check no longer set).
A path with a broken `%`-escape is `400 BAD_REQUEST` in the bank's JSON shape. In Go,
`net/http` answers such a request itself, `400` as plain text, before the relay sees it.

### Bank-compatible endpoints (at the root of the API host)

**`POST /personal/webhook`**, header `X-Token`, body `{"webHookUrl": "<url>"}`.
Optional relay-aware field: `"filter": {…}`.

Each credential has slots:

- the account token: **one** slot, shared by every program using that token;
- a relay key: `maxTargets` slots (default 1);
- the admin secret: works like a key with unlimited slots.

Then:

- **Non-empty URL**, credential with one slot: check the URL (address rules), send it the
  validation `GET`, and on `200` put it in the slot, replacing what was there (the bank's
  behaviour). Answer `200` with an empty body.
- **Non-empty URL**, credential with several slots: if this credential already has that
  URL, update its filter only when `filter` is present (no validation `GET` again);
  otherwise check, validate and add, or `409 KEY_FULL`.
- **Same URL again with no `filter`**: keep the existing filter. An unchanged SDK that
  re-asserts its webhook never widens what it gets.
- **Empty URL (`""`)**: empty this credential's slots (the account token: its one slot
  only). Answer `200`.

**`GET /personal/client-info`**, header `X-Token`.

- Relay key or admin secret: a bank-shaped answer with no personal data:
  `{"clientId": "<key id or 'admin'>", "name": "<key name or 'admin'>",
  "webHookUrl": "<the URL in its first slot, or ''>", "permissions": "",
  "accounts": [], "jars": []}`. This is what monobank SDKs read to check "is my webhook
  set, and where".
- Account token: the bank's answer (from the 60 s memory when available), parsed as a
  JSON object, with only the `webHookUrl` member replaced by the URL in the token's slot
  (or `""`); every other member kept as the bank sent it. The answer is kept 60 s of the
  10 minutes the token's acceptance is; when it is gone and the bank cannot be read,
  `503 BANK_UNAVAILABLE` with `Retry-After`, and the token stays accepted.

**Any `/bank/*` path**: `404 NOT_FOUND`. Never proxied.

### Relay endpoints (`/relay/v1`)

| Method and path | Who | What |
|---|---|---|
| `GET /relay/v1/info` | anyone | `{"protocol": "relay/1"}` |
| `GET /relay/v1/whoami` | any credential | `{"kind": "key"\|"admin"\|"account", "id", "name", "scope", "maxTargets", "expiresAt"}` |
| `GET /relay/v1/targets` | any credential | Its targets (owner and admin: all) |
| `POST /relay/v1/targets` | owner, admin | Add a target with `{"url", "filter"}` beyond the slot rules (multi-target owner work) |
| `PATCH /relay/v1/targets/<id>` | owner of the target, account, admin | Change `filter` or `paused` |
| `DELETE /relay/v1/targets/<id>` | owner of the target, account, admin | Remove it, drop its queued deliveries |
| `POST /relay/v1/keys` | account, admin | `{"name", "scope", "maxTargets", "expiresAt"}` → `{"id", "key"}`; `key` shown only here |
| `GET /relay/v1/keys` | account, admin | Keys without secrets |
| `PATCH /relay/v1/keys/<id>` | account, admin | Change `name`, `scope`, `maxTargets`, `expiresAt` without reissuing |
| `DELETE /relay/v1/keys/<id>` | account, admin | Revoke; removes its targets |
| `GET /relay/v1/events/next` | relay key | Pull the next event (#169, "Pulling events") |

A target in answers:

```json
{
  "id": "<opaque, 16 chars [a-z2-7]>",
  "url": "<full URL: only to its owner, the account and admin; others never see it>",
  "filter": {},
  "owner": "<key id>" ,
  "paused": false,
  "createdAt": 0, "lastSuccessAt": null, "failingSince": null,
  "queued": 0, "dropped": 0
}
```

`owner` is a key id, `"account"`, `"admin"`, `"static"` (from code) or `"adopted"`.
Targets are addressed by `id`, never by URL in a path or query, so secret-path URLs do
not end up in access logs. `POST /relay/v1/targets` answers the new target; `PATCH`
answers the changed one; `DELETE` answers `204`. `POST /personal/webhook` answers `200`
with an empty body.

Static targets are listed too (owner `"static"`, their id derived from the URL and how
many static targets with that URL come before) and may be paused or deleted over HTTP
until the process restarts; they are never saved.

Validation `GET`s are limited: at most 16 at once relay-wide, one at a time per owner,
10 a minute per owner. Over a limit: `429 RATE_LIMITED` with `Retry-After`. The `GET`
counts as failed when the answer's headers pass 64 KiB.

At load, a stored target the relay's options no longer allow (its owner's credential is
gone, or its URL no longer passes the address rules) is held back: listed as paused,
reported once with its id and owner (never the URL), kept in the file as it was, and
working again once the options allow it. "Gone" means the options have no admin secret
(or no account check) at all: a new value of the secret keeps the admin's targets working.
Registering a held-back URL again, or another URL in its slot, gets the error that keeps
it held back (`409 TOO_MANY_TARGETS` or `KEY_FULL`, `422 TARGET_ADDRESS_FORBIDDEN`, or
`400 BAD_REQUEST` for a URL that is not written as a parser reads it), and never stores the
URL twice.

### Pulling events

A device behind NAT cannot receive webhooks; it pulls its events instead, still signed
by the bank and verified on the device. A feature of `relay/1`, additive: `GET
/relay/v1/info` answers `{"protocol":"relay/1","features":["pull"]}`, and a client
treats a missing `features` entry as "no pull". The same text is in
plans/embedded-and-blocking.md, section 9.

**Endpoint.** `GET /relay/v1/events/next?after=<cursor>&wait=<0..25>`, header `X-Token`
with a relay key. Wire agreed with go-monobank-sdk on 2026-12-24 (every point below;
the ones the first draft left open decided by recommendation while the owner was away).

- Another method: `405 METHOD_NOT_ALLOWED`, `Allow: GET`. The order of checks is the one
  of "Serving" in plans/webhook-relay.md: path, `/bank/*`, shutdown, route, method,
  credential, then the query.
- Only relay keys pull. The account token and the admin secret: `403 FORBIDDEN` ("only a
  relay key can pull events"). Failed credentials count toward `429 RATE_LIMITED` as
  everywhere.
- Query: `after` (optional) is a cursor `<epoch>.<seq>`: `epoch` 16 characters of
  `[a-z2-7]` (80 random bits), `seq` a decimal `u64` with no sign and no leading zeros
  (`0` itself allowed). `wait` (optional, default `0`) is one or two ASCII digits, 0 to 25. A
  malformed `after` is `400 BAD_REQUEST` ("the parameter \"after\" is not a cursor"), a
  bad `wait` `400 BAD_REQUEST` ("the parameter \"wait\" must be 0 to 25"); either given
  twice is `400`; other parameters are ignored. Names and values are decoded as
  `application/x-www-form-urlencoded` as WHATWG defines it, but stricter: `+` is a
  space, `;` an ordinary character, and a broken escape or bytes that are not UTF-8 are
  refused, not replaced. The errors come in this order, whatever the order of the pairs (decided by
  recommendation while the owner was away, 2026-12-24, the same in Go): first every pair
  is decoded, and one that cannot be (a broken `%` escape, or bytes that are not UTF-8
  after decoding, such as `x=%ff`) is `400 BAD_REQUEST` ("the query has a malformed
  escape"); then `after` is checked; then `wait`.
- **Mailbox.** One per key, created on its first pull; events from before are not kept.
  It gets exactly what push targets get (the accounts rule, the hop limit,
  `max_event_age`, the relay's record), then the key's scope (scope only in 1.0). At most
  1024 events; past that the oldest is dropped and counted. An event is checked against
  the scope as it is when pulled; one that no longer passes is skipped and counted. The
  mailbox is removed once its key's revocation is saved (until then it keeps queueing and
  hands out nothing, and after a failed save it is kept); when the key expires, at the next
  change, the first delivery due to a target of an expired key, or the 24 h tidy, and
  nothing reaches it meanwhile; and when it has not pulled for 24 h (checked on the next
  event or pull, no timer). In memory only. It is not a target: not in `/relay/v1/targets`, not counted in `max_targets`.
- **Memory.** 256 keys × 1024 events bound the count; a byte cap bounds the memory: 64
  MiB in total over every mailbox by default (`max_pull_bytes`, at least the
  receiver's body limit), each distinct body counted once (bodies
  are shared with the push queues and between mailboxes). At the cap, the oldest events
  of the largest mailbox (the most bytes of the bodies it holds; of equal ones, the first
  by key id) are dropped first, counted as the overflow drop is.
- **Cursor and epoch.** The epoch is per mailbox: a new random one whenever a mailbox is
  created, so after a restart and after the 24 h removal alike. `seq` starts at 1 in each
  mailbox and has no gaps. A device sees that events may be lost by an epoch other than
  the one it sent, or by a gap (the next `seq` above `after + 1`, after a drop), and then
  makes one statement call to catch up. A `204` whose cursor is above the device's
  `after` means the same. Both can also come from events the key's scope no longer
  lets through (skipped at the pull), so they are not always a loss; the statement
  call tells. Every drop (overflow, the byte cap, the scope, and a removed mailbox that
  still held events: 24 h without a pull, or its key revoked or expired) is logged as a
  `warn` with the key id, the count and a fixed reason, never the event.
- **Ack.** `after=<same epoch>.<n>` drops every event with `seq ≤ n` and answers the
  first one above `n`. An `n` above the last `seq` the mailbox issued is `400
  BAD_REQUEST` ("the cursor is ahead of the relay"). No `after`, or another epoch:
  nothing is acknowledged, the answer is the oldest event in the mailbox. A `200` does
  not remove its event; only a later `after` does. So delivery is at least once: the
  device stores the cursor only after it processed the event and drops repeats by the
  event's id (`account|id` of the statement item), as for push.
- `wait` matters only when nothing is left to answer; an event that comes during the
  wait is answered at once. The wait ends at exactly `wait`, with one more look at the
  mailbox at the deadline, so a half-open connection frees the key's place.
- **`200`:** the body is the bank's bytes, exactly; headers `Content-Type:
  application/json`, the bank's `X-Sign`, `X-Key-Id` when the bank sent it, and
  `X-Mono-Relay-Cursor: <epoch>.<seq of this event>`, plus `X-Mono-Relay: 1` and
  `Cache-Control: no-store` as on every answer. No hops header.
- **`204`:** nothing within `wait`. No body; `X-Mono-Relay-Cursor: <epoch>.<last seq
  issued>` (`0` when none), the cursor for the next `after`: since the mailbox is empty
  it acknowledges everything issued so far.
- **`409 PULL_IN_PROGRESS`** ("the key already has a pull waiting"), `Retry-After: 1`:
  the key has a pull waiting; the first one wins. A pull whose client goes away frees
  the place when the server notices it (Go: its context ends; Rust with axum: the request's
  future is dropped, within half a second). actix-web does not drop the request of a client
  that closes its side, so there the place is taken until the pull's `wait` is over (at
  most 25 s), and a new pull gets the `409` until then.
- A waiting pull wakes with `200` on a new event. A revocation wakes it once the state
  file is written: `403 FORBIDDEN` ("the credential is not accepted"). While it is being
  written the pull waits on and gets no event, and after a failed write it goes on as
  before (see "Hold, then release"). A key
  that expires during the wait gets the same `403` when the wait ends (at most `wait`
  seconds, or sooner when expired keys are dropped, a revocation or shutdown wakes it).
  Shutdown answers `503 SHUTTING_DOWN`; after it every pull is `503`, and what the
  mailboxes held is lost and logged as a count.
- `GET /relay/v1/info` answers `{"protocol":"relay/1","features":["pull"]}`. A relay
  without the feature answers the path `404 NOT_FOUND`.
- No rate limit of pulls in 1.0 beyond one waiting pull per key.
- Server timeouts: a write or read timeout under 26 s on the server that serves the API
  cuts a legal wait. Leave hyper's (axum's) defaults, which have none, or set them above
  26 s. actix-web has no timeout on the handler either: its `client_request_timeout`
  (5 s by default) covers only reading the request's head.

### Delivery to a target

- `POST <target url>` with the bank's body unchanged; headers: `Content-Type:
  application/json`, `X-Sign` and `X-Key-Id` from the bank, `X-Mono-Relay-Hops: <n>`,
  `User-Agent: monobank-relay/<version>`, plus headers the HTTP library adds (`Host`,
  `Content-Length`, `Accept`, `Accept-Encoding`); targets must not depend on their
  absence.
- Timeout 5 s, covering connect, TLS and the status line; the response body is read up
  to 4 KiB and discarded.
- `2xx`: delivered. Network error, timeout, `408`, `429`, `5xx`: retried. Other answers:
  not retried.
- Each event has its own schedule: attempt 2 starts 60 s after attempt 1 ended, attempt
  3 starts 600 s after attempt 2 ended (the bank's own timing). After attempt 3 the event
  is dropped for that target (`dropped` + 1, warn event with the host only).
- At most 4 deliveries in flight per target. No ordering guarantee (the bank gives
  none).
- Redirects are never followed. Environment proxies (`HTTP(S)_PROXY`) are never used.
- A paused target gets nothing and queues nothing.
- Who gets an event is decided where it is queued, in one step with the queueing: a change
  of the targets or keys comes before all of it or after (Rust: under the lock of the
  keys and targets). So an event that waits for the account check or the relay record
  while a slot's URL is replaced is queued for exactly one of the two URLs (if that is the
  old one, it may still be dropped before its first attempt, see "Hold, then release" and
  #436). An earlier look
  only spares an event nobody wants the account check and the record; one with no taker at
  that moment is done, whatever is registered later. If nobody wants the event any more
  when it is to be queued, its record is released, not confirmed, so the bank's redelivery
  goes to whoever wants it then.
- A removal of a target, or the revocation or expiry of its key, drops its queue with one
  `warn`: the target's id and the number of deliveries, never the URL, the body or the
  key. A pause says so in words of its own. An attempt in flight is finished; it is not
  retried. After it the target's task ends. A delivery taken from the queue just before,
  whose attempt had not started, and one whose attempt fails after it get a `warn` of the
  same kind, one for all that end together: deliveries that succeeded, those in these
  warnings and those dropped by the schedule add up to what was queued.
- No warning about dropped events is written while the relay holds a lock that deliveries
  or `Relay::targets` need (Rust: they are collected and written once it is free), so a
  slow log does not hold up deliveries and a `tracing` subscriber may read the relay. A
  change's warnings are written before the next change starts: a subscriber must not start
  a change or `shutdown` and wait for it.
- Nothing runs at the moment a key expires. The first delivery due after it removes the
  key's targets and mailbox, as the next change would, so the whole queue goes at once
  (Rust: in a task of its own, which waits for the change being saved; the target is held
  meanwhile). A new expiry being saved at that moment wins: the queue is then delivered.
  Nothing is written for it: a load, or the next change, drops the key from the file.
- A delivery whose event its target no longer gets when it is due (the filter or the
  key's scope changed) is dropped at that attempt and counted, so a filter widened again
  before it is due loses nothing (#439). The target gathers what was dropped, apart for
  its own filter and for the key's scope, and writes one `warn` for each reason (the
  target's id, the reason, the number) at the end of an attempt when it has nothing left
  waiting or being sent, or when the longest retry pause plus one attempt (605 s) has
  passed since the first loss not logged yet. A pause, a removal, a revocation or expiry
  of the key and a shutdown also write what has gathered. Usually that is one `warn` for
  each change; two close changes may share one.

### Hops and loops

`X-Mono-Relay-Hops`: absent means 0; a relay sends the incoming value + 1. The value is
one to nine decimal digits; anything else, or two values, is malformed. A malformed
value, or one at or above the limit (4), means the event is processed locally and not
relayed, with one `warn` for the event (no account, no content).

Connect applications to one relay directly, not through a chain of relays.

An event that was not passed on because of its hop count is passed on when it comes again
with a lower one (2026-12-31): the relay keeps it in the record of relayed events, bounded in
number and time like the rest of it, and a duplicate with fewer hops runs the relay step
but not the user's handler. The record of what was relayed holds for it too, so it is passed
on once and a loop still ends. A repeat of an event that is done, passed on by this process
or found in the record as passed on by another, is `200` even while the record cannot be
reached; one that is known to wait is `503`. A repeat of an event that another instance held
back is `200` too when a shared record cannot be reached at that moment, with a `warn`, and it
is passed on only if it comes once more. A call to the deduper or the record before
the handler may last until 4 s after the arrival or until those calls have used 2 s together,
whichever is later, and 2 s at most; the record's confirm of a queued event has at least 1 s. Rust: the key is `relay-hops|` and the dedup key. After a
restart, or when another instance gets the second delivery, this works if the deduper and
the record are both in a store that outlives the process or is shared. With both in memory
a restart makes the event new, and the handler runs again. With only the deduper persistent
the event is a duplicate nobody remembers, and it is not passed on.

### Target address rules

For targets registered over HTTP and adopted targets, and for their validation `GET`:

- `https` only; no user info; port 443 or above 1024; the host a DNS name or an IP
  literal in canonical form (`0x7f.1`, `2130706433` and the like are refused). The host is
  ASCII, an international name in its `xn--` form; that is checked before its letter case
  is changed, since some other letters have ASCII ones as their lower case (U+212A, `k`).
- Then, after the check that it is not the relay's own ingress, the URL must be written as
  a parser reads it, the rule of the webhook URLs the SDKs send to the bank: no space or
  control character, no backslash, no `%` without two hex digits, no `.` or `..` segment
  in the path. Otherwise `400 BAD_REQUEST`. A stored target that breaks it is held back.
  Static targets and the ingress URL are checked by it when the receiver is built.
- The ingress URL's host and port are written as for targets added over HTTP: an IP address
  in canonical form, a name in ASCII or its `xn--` form, a port from 1 to 65535 without a leading zero;
  otherwise the relay is not built, with an error that names the rule (agreed with
  go-monobank-sdk on 2026-12-31). A local address, any port and `http` are allowed in it.
  An IPv6 address with an IPv4 one in it (NAT64, 6to4, IPv4-mapped) is the same address in
  another form: it is compared with the ingress as that IPv4 address.
- The host is resolved on **every** connection (not only at registration) and every
  address must be globally reachable. Refused (IANA special-purpose registries,
  "Globally Reachable = False"): `0.0.0.0/8`, `10.0.0.0/8`, `100.64.0.0/10`,
  `127.0.0.0/8`, `169.254.0.0/16`, `172.16.0.0/12`, `192.0.0.0/24`, `192.0.2.0/24`,
  `192.88.99.0/24`, `192.168.0.0/16`, `198.18.0.0/15`, `198.51.100.0/24`,
  `203.0.113.0/24`, `224.0.0.0/4`, `240.0.0.0/4`.
  IPv6: the rule Go uses (an allow-list, 2026-12-24): only `2000::/3` passes, less
  `2001::/23`, `2001:db8::/32` and `3fff::/20`; `64:ff9b::/96` and `2002::/16` are
  checked by the IPv4 address they embed. An IPv4-mapped address (`::ffff:a.b.c.d`) is
  checked as IPv4. Both implementations use these lists, not their standard library's
  idea of "private".
- The connection goes to the checked address; TLS (SNI and certificate) uses the host
  name. No redirects, no environment proxies.

Static targets from code are trusted: any address, and plain `http` when the code says
so (Rust: `.allow_insecure_relay_targets(true)`; docker-compose networks like
`http://budget:8080/hook`). An
operator switch can let the account and admin register private addresses over HTTP.

## Behaviour

### Receiving from the bank (as in #7, plus freshness)

Size limit, signature, duplicates, as the receiver already does. The bank's validation
`GET` is answered `200` and not relayed. Forged and duplicate events are never relayed.

With relaying on or a relay source, the ingress also refuses events whose `statementItem.time` is older
than `max_event_age` (default 24 h) with `200` and no processing, so a key holder cannot
replay an old signed event after the deduper has forgotten it. The deduper must keep
keys at least that long; with a relay, a persistent deduper is recommended. With core's
lease-based `Deduper` (#61) that is the deduper's window for confirmed keys: a
persistent one sets the record of a confirmed key to expire after 24 h or more (Redis
`SET key done EX 86400`), while claims keep their short lease (`SET key <token> NX
PX <lease>`, 1 to 59 s) and are released only by their own token. `MemoryDeduper` is
bounded by count, not time.

### Relaying

For each new verified event: for every target whose effective filter matches, queue a
delivery; then the user's own handler runs, as without a relay. The bank's answer never
waits for targets.

If the user's handler fails (`500`; the receiver releases the dedup key so the bank's
redelivery is processed), the redelivery must not be relayed again: the relay keeps its
own bounded record of relayed event keys (same key as the dedup key, `account|id` in
Rust, kept
`max_event_age`). This applies to `handle` and to `receive` + `Pending::release`
alike.

Whose events are relayed (maintainer, 2026-12-17; a local policy of the relaying
process, not part of the wire protocol): only the owner's accounts plus those listed
explicitly. A token's webhook also carries cards others shared with the owner and jars
of others the owner follows; those never appear in client-info.

- The default set is the account and jar ids from `/personal/client-info` (not
  `managedClients`, which are other people's accounts), read with the bank source's
  client when an event names an account not in the set and the bank's 60 s limit allows
  a call. An account known already is looked up first, whatever the time and without
  waiting for a read. When it cannot be told within 3 s of the event's arrival whose the
  account is (the time is over, the read failed or listed no accounts, or the last one was
  under 60 s ago), the
  event is not relayed and one warning, without the id, says so; when the relay is
  stopping by then, the answer is `503` and there is no warning. No read starts once that
  time is over. A read only adds ids: an account that a later answer leaves out stays in
  the set while the process runs. A read is one request, not repeated.
- Ids added explicitly (Rust: `relay_accounts`) are relayed too; an explicit opt-out
  (Rust: `relay_any_account`) relays every account and event types without an account.
- An event of an account a read showed to be someone else's is answered 200 and processed by the local handler as
  before, but not relayed; logged at `debug` with no ids.
- The account is `data.account` read as filters read it ("Filters"): an event with no
  readable account (missing, repeated, not a string, empty) is relayed only with the
  opt-out.
- Static targets with neither a bank source, a list nor the opt-out are a build error.

An event the implementation cannot parse is relayed all the same, by its body
("Filters"), after the same signature, age and hop checks (its time read as leniently
as the filters' keys); the local handler's answer to the bank is as without a relay
(Rust since #109: 200 once the handler took it as `Unparsed`), and the relay's record
(Rust: `relay-body|<SHA-256 of the body>`) keeps the bank's redeliveries from being
relayed again.

### Targets that keep failing

`failingSince` is the time of the first failed attempt after the last success. At each
attempt: if `failingSince` is more than 24 hours ago (configurable) and at least three
different events were given up for the target since then, it is removed with a warn
event. An event is given up when its attempts are used up or the answer is one that is not
retried; repeats of one event count once, and what a pause, a full queue or the stop
dropped does not count. A success, the end of a pause and a new check of the URL reset the
time and the count; an attempt that ends after a pause began adds to neither. The count is
only in memory, not in the state file: a restart starts it again and keeps
`failingSince`. No timer; a target that gets no events is not failing.
Applies to targets registered over HTTP and adopted ones; static targets are never
removed.

### Taking over an existing webhook

`adopt_existing()`, which needs the account's personal client:

1. The relay's ingress must already be serving (the bank will validate it in step 3).
2. Read `webHookUrl` from the bank's `client-info`.
3. If it is set and is not this relay's ingress: send it a `GET`; on `200` add it as a
   target with owner `adopted` and an empty filter (one adopted before is validated
   again and gets an empty filter and no pause). If the `GET` fails: stop with an
   error, change nothing.
4. Set the bank's webhook to the ingress URL.
5. If the bank refuses it for sure (a `4xx` other than `408` and `429`), remove the
   target added in step 3, or put the one adopted before back as it was, unless it was
   changed meanwhile. After any other failure the bank may have the new webhook: the
   target stays, so the old URL is not lost, and the error says the result is unknown;
   calling `adopt_existing()` again finds out and does what is left. Errors carry the
   bank's status and error code only, never a URL.

Calls run one at a time. The old webhook must pass the address rules of targets
registered over HTTP.

Documented caveat: a program that checks the bank's `client-info` and re-sets its own
URL takes the webhook back, and the relay goes silent. Point such a program at the relay
(its own key), or switch its self-repair off. `relay().bank_webhook_points_here()` checks
the bank's setting, for an occasional health check.

### Registering with a relay (the source option)

A receiver whose source is a relay registers with the relay's API base URL instead of
the bank: the same request, the same `X-Token` header (its relay key), plus its filter if
it has one. It can check where its webhook points with `client-info`, as with the bank.
It always fetches the bank's key from `api.monobank.ua`.

## Serving

- Framework-free entry point, for any HTTP server:
  `relay.serve(method, path_and_query, &headers, &body, client_addr: Option<IpAddr>) ->
  http::Response<Bytes>`. It answers the `/relay/v1` endpoints (and, once they are
  built, the bank-compatible ones); events still go to the receiver's ingress handler.
  The caller reads at most 64 KiB + 1 byte of the body: a longer one is `400
  BAD_REQUEST`. The ready routes check the credential and the route first, then read the
  body, with that limit and the receiver's `body_timeout`.
- With the `axum` feature, `receiver.relay_api_router()` serves the API (Rust: a router
  of its own, next to `into_router()` for the ingress, since the two are usually on
  different URLs), taking the client address from `ConnectInfo`; `trusted_proxies([..])`
  on `RelayApi` says whose `X-Forwarded-For` to read.
- Every answer carries `X-Mono-Relay: 1` and `Cache-Control: no-store`. The order of
  checks, the same in both languages: an undecodable path `400`; `/bank/*` `404`
  (before anything else, also while stopping); `503 SHUTTING_DOWN`; no such route
  `404` (also an empty key id, an id with `/`, a trailing slash); a method the route
  does not take `405 METHOD_NOT_ALLOWED` with `Allow` (before credentials; `HEAD` and
  `OPTIONS` too); `info`; then the credential, the rights, and only then the body
  (read only where the endpoint takes one).

## Storage

- Keys (and later targets) live in memory, or with `state_file(path)` in a JSON file
  (written atomically: temp file `.<name>.tmp-<random>` with mode `0600`, fsync, rename,
  fsync of the directory; mode `0600`, because target URLs are often secrets). Each
  implementation has its own file format; Rust's is `{"version": 1, "keys": [{"id",
  "sha256", "name", "scope", "maxTargets", "expiresAt", "createdAt", "lastUsedAt"}]}`.
  Loading removes the temp files a crash left, sets the mode back to `0600`, refuses an
  unknown field or a file it cannot read (the relay does not start), and drops expired
  keys. `expiresAt` must be there, `null` for a key that never expires; without it the file
  is refused, with an error that names the key's id and the field (as in Go, whose error
  has the key's place in the list). A negative one is an error; zero is a time long past;
  one above the maximum, which older versions took, is read as the maximum. There is no
  store interface (as in Go): one relay is one process, and a shared store is not planned.
- One process per state file (maintainer, 2026-12-31, both languages): each process saves
  its own copy, so with two at once the changes made in one are lost. The relay holds the
  system's lock on `<state file>.lock` (never deleted, created with mode `0600`), reads the state file
  only once it has it, and releases it after the last save of the shutdown. A second
  relay waits up to 30 s, trying about every 250 ms, then does not start and says that
  another process uses the file. A lock file that cannot be created (no rights, a
  read-only file system) and a file system without locks are one `warn` and a start
  without the lock; a lock file that is there and cannot be opened, for reading either,
  or cannot be locked for another reason, is an error, and so are a link to a file that is
  not there and cannot be created, anything but a regular file (it is not opened, as a
  pipe would wait for a writer) and a missing directory. A relative path is made absolute
  once, at the start. In Rust the wait is `ReceiverBuilder::build_async`; `build`, which is
  synchronous, tries once. An update whose new process must be ready before the old one
  stops cannot work with a state file: stop the old one first.
- Key changes are one at a time: an issue or an update writes the file first and only
  then takes effect; a revocation takes effect at once, and the key comes back if the
  write fails (`500 INTERNAL_ERROR`; the cause is logged, never sent). A failed write
  leaves nothing of the change behind, and a change waiting behind it does not save
  it. `lastUsedAt` is kept in memory and saved with the next change.
- One relay is one process. Running several replicas needs a user store shared between
  them, and each replica still has its own queue.
- The delivery queue is in memory: deliveries not sent before the process stops are
  lost. At most 1024 queued deliveries per target; past that the oldest is dropped
  (`dropped` + 1, warn).
- Bounds: at most 256 targets (static ones count; `409 TOO_MANY_TARGETS`) and 256 keys
  by default (`409 TOO_MANY_KEYS`).
- Targets are saved in the same file, with the keys: Rust's adds `"targets": [{"id",
  "url", "filter", "owner", "slot", "paused", "createdAt", "lastSuccessAt",
  "failingSince"}]` (`slot` only when true). Target changes are one at a time with the
  key changes, written first and only then in effect; a revoked or expired key's
  targets go with it. Health (`lastSuccessAt`, `failingSince`) is saved after a
  delivery changes it.

## Background work

The SDK otherwise starts no tasks. The relay is the one opt-in exception: deliveries run
as tasks on the runtime the receiver is called from (Rust: via
`tokio::runtime::Handle::try_current()`, returning an error, never panicking, when there
is none; a target's worker whose runtime is gone is started again on the next event; Go:
goroutines). `shutdown(timeout)` stops accepting (the ingress and the API answer `503
SHUTTING_DOWN`, so the bank redelivers later) and waits for queued deliveries up to the
timeout. ARCHITECTURE.md records the exception.

## Observability

An `on_delivery(report)` hook (target id, host, attempt, outcome, latency) for people who
want metrics; nothing built in. Logs carry hosts only: never paths, query strings,
bodies, tokens, keys, key names or client addresses.

## Security summary

- Authenticity comes from the bank's signature, end to end; the bank's key never comes
  from a relay.
- Least privilege: programs that only need events get a relay key limited by scope.
- Secrets at rest: relay keys stored as hashes, the account token never stored, the
  admin secret only in configuration; the store file is `0600` because target URLs may
  be secrets.
- No SSRF: the address list, resolution on every connection, pinned connections, no
  redirects, no environment proxies.
- Replays: `max_event_age` and the dedup window.
- The relay forwards personal data (statement items) to its targets. The documentation
  says so plainly: a target sees what its scope allows, nothing else about the account.

## Failure behaviour

| What | Result |
|---|---|
| A target is down | Each event retried at +60 s and +600 s, then dropped for that target |
| A target fails for 24 h, and three different events were given up | Removed (registered and adopted targets) |
| The process restarts | Keys and targets kept (file store); queued deliveries lost |
| The bank's key rotates | Nothing to do: targets refresh their own copy from the bank |
| Credential of another account | `403 FORBIDDEN` |
| The bank cannot check a token | `503 BANK_UNAVAILABLE`, `Retry-After` |
| A private, non-https or own URL | `422 TARGET_ADDRESS_FORBIDDEN` |
| A filter outside the key's scope | `403 OUT_OF_SCOPE` |
| Many bad credentials from one address | `429 RATE_LIMITED`; the bank is not called |
| An old event replayed to the ingress | `200`, not processed, not relayed |
| `adopt_existing` cannot reach the old URL | Error, the bank's webhook unchanged |
| A revocation or target removal cannot be saved | `500`, the change undone; events that came meanwhile are delivered then |
| Hop limit reached | Processed locally, not relayed; relayed if it comes again with a lower count |
| Shutting down | `503 SHUTTING_DOWN`; queued deliveries drained up to the timeout |

## Tests (both languages)

- An event over the hop limit that comes again below it: relayed once, the handler not run
  again, also for two such deliveries at once and with a store that outlives the process.
- Byte-exact relaying: the target verifies the bank's signature on the relayed body.
- The key client always uses `api.monobank.ua`, even when the API client's base URL is a
  relay; `/bank/sync` on a relay is `404`.
- Filters: each field and rule above, scope AND filter, disjoint → `OUT_OF_SCOPE`,
  unknown field, empty list, `minAmount > maxAmount`, an amount above 2^63 − 1, a
  repeated key (also inside a nested object) and a lone surrogate → `BAD_FILTER`.
  Events with a key missing, of the wrong type or repeated fail only the filters that
  test it (a fractional `amount`, `mcc: null`, `currencyCode: "980"`, a repeated
  `mcc`, `1e400`); a lone surrogate or invalid UTF-8 in a skipped value or key, and a
  deeply nested skipped value, leave the keys filters read readable.
- Credentials: each kind, the key grammar (including `_` in the secret), another account
  `403`, bank down `503`, caches and limits, keys stored only as digests, nothing private
  in logs (capturing logger).
- Bank compatibility: unchanged go-monobank-sdk and monobank-rs, pointed at a relay with
  a relay key, set, read and clear their webhook; two programs on one account token share
  one slot.
- Address rules: every listed range, canonical-form checks, DNS rebinding between check
  and connect, redirects, environment proxies ignored.
- Delivery: schedule (paused clock), 4 in flight, 408/429/5xx retried, `2xx` done,
  queue bound, hops, removal after 24 h, `max_event_age`, no re-relay after a handler
  failure.
- Cross-language: a Go relay feeding a Rust receiver and the other way round, by recorded
  files (`crates/monobank-personal/tests/data/relay-interop`, a copy of go-monobank-sdk's
  `webhook/relay/testdata/interop` with ours in `rust/`): a state file, deliveries and a
  pulled event of each SDK, read by the tests of the other.

## Rust API sketch

Options on the same personal webhook receiver builder as in #7; no new receiver type.

```rust
let receiver = Receiver::builder()
    .key_client(public_client)   // fetches /bank/sync; never a relay's base URL
    // where to register (default: Source::Bank)
    .source(Source::Relay { api_url: "https://relay-api.example".into(), key: relay_key })
    // where to send
    .relay_to("https://budget.example/mono", Filter::default().direction(Direction::Credit))
    .relay_to_with("http://notifier:8080/hook", |e: &StatementEvent| e.statement_item.amount < 0)
    .allow_insecure_relay_targets(true)                             // the http target above
    // the HTTP API: registration, keys, removal
    .relay_api(RelayApi::new("https://relay.example/mono/hook")      // the ingress URL
        .account_token_check(personal_client.clone())                // explicit, off by default
        .admin_secret(Secret::new(admin_secret))
        .state_file("relay.json")
        .trusted_proxies(["10.0.0.0/8"]))
    .build_async().await?;            // waits for the relay that has the state file

receiver.register("https://this-app.example/mono").await?;           // with its source
let issued = receiver.relay().issue_key(KeyRequest::new("family bot")
    .scope(Filter::default().accounts([jar_id]).direction(Direction::Credit))).await?;
receiver.relay().adopt_existing(&personal_client).await?;
receiver.relay().shutdown(Duration::from_secs(10)).await;
```

## Order (Rust)

1. After #7: relaying to static targets with filters, `max_event_age`, the `source`
   option, `register`. Done in #55: `Source::Bank(client)` or `Source::Relay { api_url,
   key }` (no source: `register` is an error), `register_filtered(url, &filter)` for the
   `"filter"` field, `relay_record(deduper)` for the record of relayed events,
   `Relay::targets()` for counters.
   ARCHITECTURE.md ("Per-API notes", personal) has the details.
2. The HTTP API, in two parts.
   - Done in #56: credentials, the abuse limits, keys in code and over
     `/relay/v1/keys`, `info`, `whoami`, the state file, `relay_api_router()`. Its
     behaviour matches go-monobank-sdk #231: a valid relay key passes even from an
     address limited for failed credentials (only failures count; at most 10,000
     addresses, the oldest last failure forgotten first); an accepted account token is
     remembered by its digest for 24 h (at most 1024, in memory only) and skips the
     relay-wide 5 s interval, until the bank refuses it with 401 or 403; after the
     bank's 429, 5xx or a timeout, that token waits max(`Retry-After`, 5 s), at most 5
     min, with `503 BANK_UNAVAILABLE` and no bank call; only 401 and 403 refuse; the
     account's `clientId` is the owner's (read with the bank source, on a task of its
     own with a 5 s timeout, so a request that gives up does not cancel it) unless
     `account_client_id` sets it; an error text names at most an unknown field, and only
     once the credential is accepted, since the body is read after it. The text is the
     same in `BAD_REQUEST` and `BAD_FILTER`, and the part `unknown field "<name>"` is
     go-monobank-sdk's (#421): the name cut to 64 characters, then escaped as a JSON
     string, U+2028 and U+2029 included as Go's encoder does (so `{"a\"b\u0001":1}` gives
     `unknown field "a\"b\u0001"`) (#288). Every other character that the bank-error
     text escapes is escaped too (#368, agreed with Go 2026-12-24, its #500): DEL and the
     C1 controls (#340 review; Go #498), Unicode's `Default_Ignorable_Code_Point`
     (invisible and direction marks such as U+200B, U+202E, U+FEFF) and U+FFF9 to U+FFFB.
     The form is `\uXXXX` with lowercase hex, a surrogate pair beyond the BMP
     (`\udb40\udc01`). Go's `errText` puts `relay: bad request body: `
     or `relay: bad filter: ` before it and Rust's does not; clients go by `errCode`.
   - Done in #180: targets over `/relay/v1/targets` with the address rules, the
     bank-compatible endpoints, `adopt_existing`, with the wire of go-monobank-sdk
     #246. `RelayApi` options as in Go: `allow_private_targets` (the account and admin
     only), `max_targets` (256), `failure_ttl` (24 h). `relay_api` needs one of the
     accounts rules (a bank source, `relay_accounts`, `relay_any_account`), or `build()`
     fails.
   - Done in #169: pulling events (`GET /relay/v1/events/next`, "Pulling events"),
     `RelayApi::max_pull_bytes` (64 MiB).

## Decided (maintainer, 2026-12-16)

- Same receiver type, options for where to send and where to register; registering with
  a relay differs from registering with the bank only by the URL.
- Credentials: the account token and relay-issued keys, plus an optional admin secret,
  all in `X-Token`.
- Filters per target and per key.
- Targets that fail for a day are removed (not those from code).
- Removing a target over HTTP is in from the start.

## Changed after the independent review (2026-12-16)

The bank key never comes from a relay; ingress and API URLs named apart, bank-compatible
endpoints at the host root; the client address passed in, trusted proxies; `currencies`
became `currencyCodes` (as sent) and category names fixed; one slot per account token;
bank-check memory and `503 BANK_UNAVAILABLE`; the exact address list and no environment
proxies; key grammar, `errCode` table, times, hops, filter edge cases, URL identity,
targets by id, the exact retry schedule; replay protection (`max_event_age`); per-event
retries with 4 in flight instead of strict order; no re-relay after a handler failure;
`adopt_existing` caveats; background-work rules; static targets may be private or http;
store mode `0600`, single process; admin secret rules; `failingSince` defined;
`whoami`, key and target `PATCH`, `paused`, `queued`/`dropped`, `on_delivery`.
