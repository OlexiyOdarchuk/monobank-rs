# Webhook relay for monobank personal webhooks

Status: draft for the maintainer, 2026-12-16. Protocol version: `relay/1`.
Rust: an option of the personal webhook receiver (#7), after #7.
Go: the same protocol in go-monobank-sdk; the two must work with each other.

This note is the contract. The protocol part (endpoints, headers, JSON, status codes)
is the same for every language; the API sketch at the end is for Rust.

## What and why

monobank keeps one webhook URL per personal token. People run more than one program on
one account (a payment bot, a budget app, a dashboard, a family member's notifier), and
only one of them can get the events. Handing every program the account token is worse:
the token reads the whole statement and client data at any time, while most of these
programs only need new events, often only some of them.

The personal webhook receiver (the same type as in #7, no new one) gets two options:

- **where to send** (relay): pass verified events on to other URLs, each with its own
  filter;
- **where to take from** (source): get events from monobank (default) or from another
  relay. The only difference is the address and the credential.

A receiver can do both, so relays can be chained (with a hop limit).

Out of scope: acquiring and corporate webhooks (one URL per invoice or provider; no need
found), changing events, a hosted service.

## The one idea everything rests on

A relay forwards the bank's request **as it came**: the body byte for byte, with the
bank's `X-Sign` and `X-Key-Id`. The signature covers the body, so every target checks the
event against the bank's own public key (`/bank/sync`, no token needed), exactly as if
the bank had sent it. The relay has no signing key, cannot forge or alter an event, and
nobody has to trust it for authenticity. Any existing receiver (go-monobank-sdk,
monobank-rs, anything that checks the bank's signature) works as a target unchanged.

What a relay can still do wrong: drop events, delay them, send them to the wrong place,
replay old ones. Targets already deduplicate (the bank itself redelivers), so replays
are harmless; the rest is what the rules below are for.

## Roles and credentials

| Credential (sent as `X-Token`) | Who holds it | May |
|---|---|---|
| The account's monobank token | The account owner | Everything: own targets, all targets, keys |
| Admin secret (configured in the relay, optional) | The relay's operator | Everything, without handing out the bank token |
| Relay key (issued by the relay) | One program | Its own targets, within the key's scope |

All three travel in the same `X-Token` header, so a program uses any monobank SDK
unchanged: it points the SDK's base URL at the relay and uses the relay key (or the
account token) as "the token". That is the "only the URL differs" rule.

When to use which: a program that already reads the statement (and so has the token
anyway) may register with the token. A program that only needs events (a dashboard, a
notifier, a family member's or a contractor's service) gets a relay key with a scope:
it never sees the bank token and cannot read anything beyond its scope. The admin secret
is for operating the relay (issuing keys, cleaning up) without the bank token, and keeps
working when the bank's API is down or its limit is used up.

### How the relay recognises a credential

In this order, stopping at the first match:

1. The value has the relay-key form (`mrk_<id>_<secret>`): look the key up by `<id>`,
   compare `SHA-256(value)` with the stored hash in constant time, check expiry.
2. An admin secret is configured and the value equals it (constant-time compare).
3. Account-token check is enabled (default: yes when the relay is given the account's
   personal client): call the bank's `GET /personal/client-info` with the value; accept
   if the answer's `clientId` equals the relay's own account's `clientId`. A positive
   result is cached by `SHA-256(value)` for 10 minutes (the bank allows this call once
   per 60 s per token). The value itself is never stored or logged.
4. Otherwise `403`.

Abuse limits: failed credentials are limited per client IP (10 per minute, then `429`
with `Retry-After`), and bank checks (step 3) are limited for the whole relay (one per
5 s). Random tokens therefore cannot make the relay hammer the bank, which would get the
relay's IP blocked.

### Relay keys

- Form: `mrk_` + id (10 base32 chars, public) + `_` + secret (32 random bytes,
  base64url). The full key is shown once, when it is issued. The relay stores the id,
  `SHA-256` of the full key, and the metadata; never the key.
- Metadata: `name` (free text, for people), `scope` (a filter, see below: the most this
  key may ever receive), `maxTargets` (default 1), `expiresAt` (optional), `createdAt`,
  `lastUsedAt`.
- Issued and revoked by the owner or admin: in code, or over HTTP (`/relay/v1/keys`).
  Revoking a key removes its targets.
- Rotation: issue a new key, switch the program, revoke the old one.

## Filters

One filter shape is used in three places:

- the **scope of a key** (set by whoever issues it; the program can never widen it);
- the **filter of a target** (sent when it registers, or set in code);
- static targets in code, which may also take a code predicate instead.

An event reaches a target only if it passes the key's scope **and** the target's
filter. Within one field, values are alternatives (OR); different fields must all match
(AND). An empty filter, or a missing field, matches everything.

```json
{
  "accounts": ["<account id>", "<jar id>"],
  "direction": "credit",
  "minAmount": 10000,
  "maxAmount": 5000000,
  "currencies": [980],
  "mcc": [5411, [5811, 5814]],
  "categories": ["groceries", "cafe"],
  "hold": false
}
```

| Field | Matches on (`data.account`, `data.statementItem`) |
|---|---|
| `accounts` | `data.account` (card accounts and jars alike) |
| `direction` | `credit`: `amount > 0`; `debit`: `amount < 0` |
| `minAmount`, `maxAmount` | `abs(amount)`, minor units of the account currency, inclusive |
| `currencies` | the account's currency (ISO 4217 numeric) |
| `mcc` | `mcc`; an entry is a code or an inclusive `[from, to]` range |
| `categories` | the category of `mcc`, names as monobank-types `Category::as_str` |
| `hold` | `hold` |

Unknown fields in a filter are an error (`400`), so a typo never silently widens what a
program receives. New fields come with a protocol version bump.

Filtering selects events; it never changes them. The forwarded body is always the
bank's.

## Protocol `relay/1`

Base URL: wherever the relay is served (`https://relay.example`, optionally with a path
prefix). Bodies are JSON, UTF-8. Every answer carries `X-Mono-Relay: 1`.

### Bank-compatible endpoints (any monobank SDK can call these)

**`POST /personal/webhook`**, header `X-Token`, body `{"webHookUrl": "<url>"}`.
Optional relay-aware field: `"filter": {…}`.

- Non-empty URL: check it (address rules below), send it a `GET`, expect `200` within
  5 s, then add it as a target owned by this credential, or update the filter if this
  credential already has that URL. Answer `200` with an empty body, as the bank does.
- Empty URL (`""`): remove every target owned by this credential, as the bank switches
  the webhook off. Answer `200`.
- A key with `maxTargets = 1` (the default) setting a new URL **replaces** its old one,
  exactly the bank's behaviour, so bank-only clients behave as they expect. A key with
  more targets that is full: `409`.

**`GET /personal/client-info`**, header `X-Token`.

- Relay key: a minimal, bank-shaped answer with no personal data:
  `{"clientId": "<key id>", "name": "<key name>", "webHookUrl": "<first target or ''>",
  "permissions": "", "accounts": [], "jars": []}`. This is what monobank SDKs read to
  check "is my webhook set, and where".
- Account token: the bank's own answer, passed through unchanged except `webHookUrl`,
  which is replaced by the first target this credential owns (or `""`).
- Admin secret: as a relay key named `admin`.

### Relay endpoints

| Method and path | Who | What |
|---|---|---|
| `GET /relay/v1/info` | anyone | `{"protocol": "relay/1", "hopLimit": 4}`, so clients can detect a relay |
| `GET /relay/v1/targets` | any credential | Targets it owns (owner and admin: all), with filter and health |
| `DELETE /relay/v1/targets?url=<url>` | any credential | Remove one own target (owner and admin: any) |
| `POST /relay/v1/keys` | owner, admin | Issue a key: `{"name", "scope", "maxTargets", "expiresAt"}` → `{"id", "key"}`; `key` is shown only here |
| `GET /relay/v1/keys` | owner, admin | Keys without secrets: id, name, scope, maxTargets, dates |
| `DELETE /relay/v1/keys/<id>` | owner, admin | Revoke a key and remove its targets |

A target in answers: `{"url", "filter", "owner": "<key id>" | "account" | "admin" |
"static", "createdAt", "lastSuccessAt", "failingSince"}`.

Errors use the bank's shape, `{"errCode": "...", "errText": "..."}`: `400` bad body or
filter, `403` bad credential or out of scope, `404` no such target or key, `409` key
full, `422` the target failed its check (GET not `200`, a forbidden address, the relay's
own URL), `429` limited (with `Retry-After`).

### Delivery to a target

- `POST <target url>`, the bank's body unchanged; headers: `Content-Type:
  application/json`, `X-Sign` and `X-Key-Id` from the bank, `X-Mono-Relay-Hops: <n>`,
  `User-Agent: monobank-relay/<version>`. Nothing else.
- `200`–`299` means delivered. Network errors, timeouts (5 s, as the bank allows), `429`
  and `5xx` are retried after 60 s and 600 s, as the bank does; then the event is dropped
  for that target with a warn event (host only). Other `4xx`: not retried.
- One delivery in flight per target, so each target gets events in the order the relay
  received them.
- Redirects are not followed.

### Hops and loops

A relay sends `X-Mono-Relay-Hops` (`1` from the first relay, incoming value + 1 after
that). A relay that receives an event with hops at the limit (default 4) processes it
itself but does not relay it. A relay refuses its own public URL as a target (`422`).

### Target address rules

- `https` only. Static targets from code may use `http` on loopback (tests, a program on
  the same machine).
- Registered and adopted targets: the host is resolved and **every** address must be
  public: no loopback, private, link-local, CGNAT (100.64/10), multicast, unspecified,
  documentation ranges, or IPv4-mapped forms of them. The connection goes to the address
  that was checked, so DNS rebinding does not help. No user info in the URL. Port 443,
  or any port above 1024.
- The same rules apply to the validation `GET`.

## Behaviour

### Receiving from the bank (as in #7)

Size limit, signature, duplicates, as the receiver already does. The bank's validation
`GET` is answered `200` and not relayed. Forged and duplicate events are never relayed.

### Relaying

For each new verified event: for every target whose key scope and filter match, queue a
delivery; then the user's own handler runs, as without a relay. The bank's answer never
waits for targets. If the user's handler fails (the receiver answers `500` and the bank
redelivers), deliveries already queued stay queued and the redelivery is not relayed
again; targets deduplicate in any case.

### Targets that keep failing

A registered target whose every delivery has failed for 24 hours (configurable) is
removed, with a warn event, the way the bank switches off a webhook. Targets given in
code are never removed. A removed target's program can register again.

### Taking over an existing webhook

`adopt_existing`:

1. Read `webHookUrl` from the bank's `client-info`.
2. If it is set and is not this relay: send it a `GET`; on `200` add it as a target owned
   by `account`, with an empty filter. If the `GET` fails: stop with an error, change
   nothing.
3. Set the bank's webhook to this relay (the bank then sends its own validation `GET`).
4. If that fails, remove the target added in step 2.

The program that had the webhook keeps getting every event, now through the relay.

### Taking from a relay (the source option)

A receiver whose source is a relay registers with the relay instead of the bank: the
same request, the same `X-Token` header (its relay key or the account token), plus its
filter if it has one. It still verifies every event with the bank's key from
`/bank/sync`, and can check where its webhook points with `client-info`, as with the
bank.

## Storage

- A store interface for targets and keys, with two built in: in memory, and a JSON file
  (written atomically: temp file, fsync, rename), so keys and registered targets survive
  a restart without a database.
- The delivery queue is in memory: deliveries not sent before the process stops are lost.
  At most 1024 queued deliveries per target; past that the oldest is dropped with a warn.
- Bounds: at most 256 targets and 256 keys by default.

## Background work

The SDK otherwise starts no tasks. The relay is the one opt-in exception: deliveries run
as tasks on the runtime the receiver is called from (Rust: `tokio::spawn`; Go:
goroutines). A shutdown call waits for queued deliveries up to a timeout, for clean
stops. ARCHITECTURE.md records the exception.

## Security summary

- Authenticity comes from the bank's signature, end to end. The relay cannot forge.
- Least privilege: programs that only need events get a relay key limited by scope,
  never the bank token.
- No secrets at rest: relay keys stored as hashes, the account token never stored, the
  admin secret only in the program's configuration.
- No SSRF: address rules on registration and checks, connections pinned to the checked
  address, no redirects.
- Nothing private in logs: hosts only, never paths, query strings, bodies, tokens or keys.
- The relay forwards personal data (statement items) to its targets. The documentation
  says so plainly: a target sees what its scope allows, and nothing else about the
  account.

## Failure behaviour

| What | Result |
|---|---|
| A target is down | Retried after 60 s and 600 s, then dropped for that target (warn, host only) |
| A target fails for 24 h | Removed (registered targets only) |
| The process restarts | Keys and targets kept (file store); queued deliveries lost |
| The bank's key rotates | Nothing to do: targets refresh their own copy of the bank's key |
| Credential of another account | `403`, nothing stored |
| A private, non-https or own URL | `422`, nothing stored |
| A key out of scope or full | `403` / `409` |
| Many bad credentials from one IP | `429`; the bank is not called |
| `adopt_existing` cannot reach the old URL | Error, the bank's webhook unchanged |
| Hop limit reached | Processed locally, not relayed |

## Tests (both languages)

- Byte-exact relaying: the target verifies the bank's signature on the relayed body.
- Filters: each field, AND/OR rules, scope ∩ filter, unknown field `400`.
- Credentials: each of the three kinds, another account `403`, the bank-check cache and
  limits, keys stored only as hashes, nothing in logs (capturing logger).
- Bank compatibility: an unchanged monobank SDK (go-monobank-sdk and monobank-rs) pointed
  at a relay sets, reads and clears its webhook.
- Address rules: every blocked range, DNS rebinding, redirects, user info.
- Delivery: retries and timing (paused clock), order per target, the bank's answer not
  delayed, hop limit, removal after 24 h.
- Cross-language: a Go relay feeding a Rust receiver and the other way round.

## Rust API sketch

Options on the same personal webhook receiver builder as in #7; no new receiver type.

```rust
let receiver = PersonalWebhook::builder(public_client)
    // where to take from (default: monobank)
    .source(Source::Relay { url: "https://relay.example".into(), token: relay_key })
    // where to send
    .relay_to("https://budget.example/mono", Filter::default().direction(Direction::Credit))
    .relay_to_with("https://bot.example/hook", |e: &StatementEvent| e.amount().is_negative())
    // the HTTP API: registration, keys, removal
    .relay_api(RelayApi::new("https://this-relay.example/mono")
        .account_token_check(personal_client.clone())
        .admin_secret(Secret::new(admin_secret))
        .store(FileStore::new("relay.json")))
    .build()?;

let issued = receiver.relay().issue_key(KeyRequest::new("family bot")
    .scope(Filter::default().accounts([jar_id]).direction(Direction::Credit))).await?;
receiver.relay().adopt_existing(&personal_client).await?;
receiver.register(&personal_client, "https://this-app.example/mono").await?; // with its source
receiver.relay().shutdown(Duration::from_secs(10)).await;                   // drain the queue
```

With the `axum` feature, `receiver.into_router()` also mounts the bank-compatible and
`/relay/v1` endpoints when `relay_api` is set.

## Order (Rust)

1. After #7: relaying to static targets with filters, the `source` option, `register`.
2. Then: the HTTP API (credentials, keys, registration, removal, address rules),
   `adopt_existing`, the file store.

## Decided (maintainer, 2026-12-16)

- Same receiver type, options for where to send and where to take from; registering with
  a relay differs from registering with the bank only by the URL.
- Both credentials: the account token and relay-issued keys (plus an optional admin
  secret), all in `X-Token`.
- Filters per target and per key.
- Targets that fail for a day are removed (registered ones only).
- Removing a target over HTTP is in from the start.
