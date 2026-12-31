# Reports of undocumented API behaviour (#127)

Status: records the decisions of #127 (maintainer, 2026-12-18; the issue and its
comments are the contract) and how the Rust side and the Worker carry them out. Open
points for the maintainer are at the end. go-monobank-sdk has the same rules in
`internal/undoc`; its golden snapshots (`testdata/undocumented/snapshots/`) are the
reference for the payload and the signature, copied into
`crates/monobank-core/tests/fixtures/reports/`.

## What we do and why

monobank changes its API without notice. The SDK sees it first: an enum value it does
not know, a body that does not match the model, a status the spec does not list, a field
the model lacks. The SDK tells the maintainers about it with nothing personal in it:

- **always** one `warn` log per process per signature, with a link that opens the issue
  form `undocumented.yml` filled in, and a hint to turn on `autoreport`;
- **with the `autoreport` feature** (off by default; the feature is the consent, there
  is no runtime switch) it also sends the report to the Worker at
  `https://monobank.ishawyha.dev/report/v1`, which opens or updates a GitHub issue.

Not in scope: a maintainer page, Telegram, `unexpected-status`
for jars (no spec), an embedded or blocking mode (Rust has none).

## The four kinds

| Kind | Seen where | `expected` / `got` | Actions |
|---|---|---|---|
| `unknown-value` | a `string_enum!` decoded into `Unknown(_)` | `{"enum":true,"path":..,"type":"string"}` / `{"class":..,"length":..,"type":..}`: `type` is what the value came as, `string` but for a time that came as something else | `decoded-as-unknown`, `answered-200-to-OnUnknownType` |
| `unparsed` | a 2xx body or a signed webhook body that does not decode | the first field that does not fit, its expected and actual JSON type | `returned-decode-error`, `answered-200-to-OnUnparsed`, `answered-400`, `answered-500` |
| `unexpected-status` | a status the spec does not list for the endpoint, or an error body in no known format | `{"path":"","type":"object"}` / the body's JSON type | `returned-api-error` |
| `new-field` | a key the model does not read; only with `autoreport`, per endpoint and model on the first good answer, then at most once an hour; not a `null` | `{"path":"a.b.?","type":"object"}` / the new value's type | `decoded-as-unknown` |

For the fields that describe a person, `gender` and `documentType`, `got` of
every kind is `{"type":"string"}` alone (2026-12-30, #457): nothing about their value
is sent. The golden is `unknown-value-hidden.json`, written here for Go to copy.

Not reported as `unexpected-status`: 401, 403, 404 on a path with an id, 429, every 5xx,
a non-JSON error body. A route with no documented statuses (jars, routes not in a spec)
has no `unexpected-status`.
Nor a 400 with a known error format on a route whose list has no 4xx at all (2026-12-30,
#457, the same in Go).
Nor, in the personal API's client when the application set the base URL itself, an answer
whose only `errCode` is one of relay/1 (`plans/webhook-relay.md`, "Errors"): a relay in the
bank's place refuses on its own, with statuses the bank's spec does not list (the same in
Go). The other clients, sandboxes included, and an answer with a repeated `errCode` are
reported.

Rules of `unknown-value` shared with Go (2026-12-30):

- An empty or blank (white space only) string in an enum field is not reported (the bank
  documents empty fields, in monoID for one); the value stays `Unknown(..)` with the text
  as it came.
- No more than the first 256 unknown values of an answer are looked at.
- At most 4 unknown values per answer or delivery, counted after leaving out those the
  process has already reported. The limits of the process (1024 seen, 20 sent an hour)
  stay.
- Headers have no path, so a value that comes in one (`SCAApproach`) is left out.
- A hidden field (`gender`, `documentType`) always shows as a string: in `got` and in
  every shape of a body, whatever JSON type it came as, without keys or elements.
- A report already given is recognised by its signature (and the shown value) before the
  shape of the answer and the payload are built.
- The reason of an `unparsed` report on a hidden field: "was a value, which the SDK could
  not read".
- A decode error for which no field is named: the body is read for it at most once a
  minute.

More rules shared with Go (2026-12-31):

- New fields are looked for on the first good answer of an endpoint and model, then at
  most once an hour since the last look; the same report still goes out once per process.
- A body over 256 KiB, or one that cannot be looked at, does not use up the hourly look.
- `errCode` and `errText` at the top level are known keys everywhere; deeper they are new
  like any other.
- At most 4 new `new-field` reports per answer, counted after those already reported.
- An optional `ccy` that is blank, `null` or 0 in an answer that decodes says nothing.
- A new key whose value is `null` is not counted; in a list it counts if any row has a
  value, with that value's type.
- A body that ends in the middle of a JSON value gives no warn and no report.
- A hidden field is always shown as a string: the path ends at it, its names are compared
  without letter case, and a mismatch inside it is told as the field itself.
- A blank value in a field the call can't do without did not come: a warn that names the
  field as missing, no report.
- Acquiring's `ccy` (not the T2P status, where it is text): the expected type is always
  `integer`; codes as text are read and give no report; anything else that is no code is
  `unparsed` with the JSON type that came. A required one that is missing, `null`, blank
  or 0 did not come.
- An answer with `errCode` that lacks a field gives the error only.

## SDK side (`monobank_core::report`)

The module becomes a directory. What exists (`Report`, `Undocumented`, the legacy link
of `UnparsedEvent::report`) stays as it is: Go also keeps the released form of its
`Unparsed` link.

- `vocab`: the closed lists. Kinds, actions, JSON types (a bit set; unions written as
  `integer|string`, names in sorted order), clients, option names, header names,
  content types, query names, OS and arch names, enum classes. `vocabulary.json` (the
  routes with their client and documented statuses, and the field names) is the crate's
  copy of `edge/report/`: a crate on crates.io cannot read files outside itself. A test
  checks the two agree, and another that every endpoint the API crates document (doc
  alias next to its method and path) is in it.
  An acquiring route's statuses are those of the ReDoc spec and the docs portal's spec
  together (2026-12-30).
- `class`: `enum_class` and the rule for showing a value in the local link, exactly the
  rules of the 2026-12-18 comment.
- `probe`: a deserializer over a tree of the body (integers and numbers told apart by
  their text, as Go does). It drives the model's own `Deserialize`, so serde's derive
  tells it the field names at each place (`deserialize_struct`'s `fields`); a map's
  keys are data and show as `?`. It records the first field that does not fit (path,
  expected type, actual type, never the decoder's message), the `Unknown` enum values
  and the keys the model did not ask for. A leaf of the wrong type is recorded and then
  fed a value of the asked type, so the rest of the body is still walked and the shape
  keeps its names.
- `shape`: the body with every value replaced by its JSON type; known keys in the
  model's order, every other key merged into one `"?"` after them; array elements
  merged into one; several types at one place make a union. Cut by depth to fit the
  payload (16 KiB) and the link (6 KiB), as Go does; `bodyCut` says so.
- `payload`: the v1 payload with Go's field order, the signature
  `sha256("v1|kind|where|expected|got|action")` over compact JSON with sorted keys, the
  title, the reason sentence (Go's wording), the link and the warn text.
- `validate`: the payload is checked against the vocabulary before it is sent, as Go
  checks it; one that fails is only warned about.
- `state`: the signatures already warned about (key: signature and shown value, as in
  Go) and sent, each at most 1024; past that the process stops looking. At most 20
  sends an hour.
- `send` (only with `autoreport`): a POST of the payload, `Content-Type:
  application/json`, 5 s timeout, on `tokio::spawn` when a runtime is running, else on
  a short-lived thread with its own current-thread runtime, through the proxy the
  client is set up with (`.proxy(..)`; maintainer, 2026-12-23), on a reqwest client
  built on the blocking pool. A failure is a `debug` log and nothing else. Nothing is
  sent (maintainer, 2026-12-23), and the warn says why, from: a version with a
  pre-release tag or `0.0.0`, the workspace's version between releases (a build from
  git, as Go's `(devel)`); a debug build (`debug_assertions`, so `cargo test` of an app
  with the feature on sends nothing); a process cargo started (`CARGO` or
  `CARGO_MANIFEST_DIR` set at runtime: `cargo test --release`, `cargo run --release`,
  which also covers receivers with no client of their own); a client whose base URL is overridden (`base-url`,
  `insecure-base-url`: a mock server); a client whose HTTP client the app adjusts
  (`http-client`: its hook may hold a proxy the SDK cannot see). A webhook receiver
  sends through its client's proxy. Only the bank's own events are reported (#456): personal,
  corporate and acquiring fetch the bank's key themselves (`GET /bank/sync`,
  `/api/merchant/pubkey`; there is no other way to give them one, and a relay that forwards
  events does not change it), so an unchanged client is enough and a changed one is held as
  above. The business and installment receivers check with a secret the application gives:
  whoever has it can sign a test event, so their reports are held, with that reason, and
  logged like any held report.

**How a surprise is noticed.** The fast path does not change: `Transport::execute` still
decodes with `serde_json::from_slice`. `string_enum!`'s `Deserialize` sets a
thread-local flag when it makes `Unknown`. After the decode, the transport looks at the
flag and at the result; only when something happened (or, with `autoreport`, on the
first answer of each endpoint and model and then at most once an hour, for new fields: lock-free slots per vocabulary
route, so the hot path takes no lock and formats nothing) it reads the body again with the probe
and builds the reports. `send_attempts` builds the `unexpected-status` report from the
final error. The request body's shape comes from `ApiRequest::json`, which also writes
the value through a serializer that keeps struct field names and types only.

**The parts a report takes.** `request.client` is the route's crate from the vocabulary
(`personal` for the public endpoints and jars, as in Rust they live there). `options`
are the transport builder's settings that were changed, by native names, as `platform`
uses native names: `base-url`, `insecure-base-url`, `rate-limiter`, `retry`,
`http-client`, `timeout`, `connect-timeout`, `proxy`, `root-certificate`,
`client-identity`. `date` is the UTC day. `sdk` is `monobank-rs <workspace version>`.

**Webhooks.** `webhook:statement` (the personal receiver), `webhook:acquiring`,
`webhook:installment` and `webhook:business` (its receiver came with #153 while this was
in review). `request` and `status` are `null`; `webhook` is
`{"signature":"valid","answer":200|400|500}`. Only signed bodies are reported, and only
once the answer is known: after the handler, or at `Pending::confirm`. No report for a stale
event, a repeat without a handler run or a 503. A panic in a handler of the ready routes is
a 500 like any failure and is reported; nothing for a direct `handle` whose future panicked
or was dropped (ARCHITECTURE.md, the bullet on reports). The
personal receiver keeps its existing lines for `Unparsed` (the event passed on, and the
handler that ignored it): they are about the app's handling, the report is about the
bank's format.

## Worker side (`edge/`, `POST /report/v1`)

KV has no atomic counter, and many apps report the same change of the bank in the same minute.
So a request only checks and stores, and the hourly cron is the only place that asks GitHub
for anything (2026-12-30).

1. Only `POST` with `Content-Type: application/json` and at most 16 KiB (413 beyond,
   read in a bounded way). 30 reports an hour per sender (429), an IPv6 sender being its
   /64; the count lives in the memory of one running instance, so it holds per instance.
2. Strict validation, port of Go's `Validate`: every field, type and string from the
   closed vocabulary (`where.json`, `fields.json`, the fixed lists); both SDK names, a
   version of at most 4 digits a part; both platform sets; the shape markers `...`,
   `cut to fit the link` and `nested too deep`. Anything else: 400 with a fixed text that
   never echoes input.
3. The Worker computes the signature itself. A new `repo|signature` takes one of 100 places
   of the queue (`pending|NN`; the signature picks 4 it may take): the validated payload
   (names and types only), the first and last day, the number of days, the SDK versions (at
   most 20). A fixed set of keys limits the queue without a counter. No free place: 503, and
   nothing is stored; the SDKs log the status at `debug` and a later process sends again.
4. A repeat is a write only for the first report of a UTC day and for a new version: in the
   queue's entry while it waits, under `again|repo|signature` once it has an issue. Reports
   are therefore counted by days, not one by one.
5. The cron opens at most 5 new issues a UTC day over both repositories, the oldest first,
   from the list's metadata; it loads only what may open now. The issue goes to the repo of
   `sdk`, labels `undocumented behaviour` and `autoreport`, title `Undocumented behaviour:
   <kind> <where> (<path>)`, body from validated fields only (the form's sections, the days,
   the versions, the signature). Then it writes what `again|` holds into the bodies. Never a
   comment.
6. Each step is written before it is taken, and a missed issue is preferred to a double one:
   - the run takes its turn: it writes a random name under `turn`, waits 3 minutes (a write
     is visible everywhere after about one) and goes on only if the name is still its own;
   - it asks each repository for its description; one that doesn't answer 200 gets nothing;
   - it takes the day's places (`day|<UTC day>`) for all the issues it is about to open;
   - for each: writes `asked|repo|signature`, asks GitHub, writes `repo|signature` with the
     number, deletes `asked|` and `pending|`;
   - it gives back the places it didn't use.
   An `asked|` key that stays is never asked again by itself: a person looks
   (`edge/README.md`, "Look after the reports").
7. No IP or other identifier is stored or logged by the Worker; the payload has none. Workers
   Logs, Logpush and the other observability features stay off (`[observability] enabled =
   false`): Cloudflare's request logs hold the client's IP. Cloudflare's own analytics are
   outside the Worker's control.

**Failure modes.**

| What fails | What happens |
|---|---|
| The Worker is down or slow | The SDK's send times out after 5 s, logs at `debug`; the app is not affected. The warn was already logged. |
| KV write fails (quota, outage) | The request gets 503 and nothing is half-written, because a report is one key. A run of the cron stops; no issue opens without its place of the day and its `asked\|` key written first. The free plan's writes start again at 00:00 UTC, five minutes before the first run of the day. |
| GitHub is down or refuses the token (401, 403, 404, 429) | The reports wait and take no place of the day; the cron tries again each hour. The maintainer sees no new issues and checks the token. |
| GitHub fails or doesn't answer while it opens an issue | The issue may exist, so it is not asked for again: the report stays under `asked\|` for a person, and its place of the day is used. The run opens no more. |
| The cron stops midway | The next run goes on. At most one report, the one being opened, is left under `asked\|`. |
| Two runs of the cron overlap | One goes on (point 6). It relies on KV showing a write within about 80 seconds; Cloudflare says "60 seconds or more". Slower than that, and two issues could open. |
| Many apps report one signature at once | They write the same place of the queue; the cron opens one issue. A signature that got two places is opened once and the other place is freed. |
| Two new signatures write one place of the queue at the same moment | The last write stays; the other report was answered 202 and is lost. An instance remembers what it stored for 10 minutes only, so a later report of that signature brings it back. |
| A place of the queue is written again while a run waits | The run compares the entry with the key it listed and leaves it; the next run lists it under its own key. A place is read again before it is emptied, as far as KV shows the write. |
| The queue is full | A new signature gets 503 until the cron frees places, 5 a day. |
| The queue is full of junk | At most 5 issues a day come of it. The maintainer empties the queue (delete the `pending\|` keys), closes the issues, and if it goes on deletes the secret `GITHUB_TOKEN` or rolls the Worker back: `edge/README.md`, "Look after the reports". |
| Secrets or KV binding missing | `POST /report/v1` answers 503; the rest of the Worker is unchanged. |

**Deploy.** By hand after review (`edge/README.md` lists the steps: the fine-grained
token with Issues: write on both repositories as the secret `GITHUB_TOKEN`, the KV
namespace, the `autoreport` label in both repositories, the cron trigger).

## Tests

- TDD from #127 and Go's goldens: the class table, the local value rule, the signature
  and payload of each golden case built from private bodies, the status exclusions.
- One snapshot of a full report per kind; no value of a body full of personal data
  (IBAN, names, amounts, comments, in arrays and as map keys) in any payload or link.
- Without the feature no send code is compiled (`cargo tree -e features`, a build with
  `--no-default-features`).
- Worker (`edge/test`): free text in any field is refused; repeats update the days and the
  versions and never comment; no IP is stored. `queue.test.mjs` holds at most 5 new issues a
  UTC day and one issue per signature for requests at the same time, runs that overlap and a
  run that stops at any call, on KV and GitHub doubles that are late, limited and failing.

## Open points for the maintainer

- Rust option names on the wire are native (`timeout`, `proxy`, ...), by the same rule
  as `platform`; the Worker's list holds both sets (settled, 2026-12-23; noted on #127
  for Go).
- A missing required field has no JSON type to report (serde's error gives only the
  name): such a report is warned about but fails validation, so it is not sent.
