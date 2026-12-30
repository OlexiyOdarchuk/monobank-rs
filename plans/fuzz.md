# Fuzzing the parsers (#19)

Agreed with the maintainer on 2026-12-24 (decided by recommendation while the owner was
away; two additions from the review of this note: the relay parsers, and the pure part of
the corp-api receiver).

## What and why

Webhook and callback bodies, the relay's request bodies and the bank's answers come from
outside. Fuzzing the code that reads them finds panics and pathological inputs that unit
tests miss. Each target checks a property, not only that nothing panics.

## Layout

- `fuzz/`: the package `monobank-fuzz`, `publish = false`, with an empty `[workspace]`
  table so it stays out of the workspace, and its own committed `Cargo.lock` (CI builds
  it with `--locked`). Dependencies: `libfuzzer-sys` 0.4 and `arbitrary` (derive); our
  crates by path, without default features. What the targets sign and build with
  (`hmac`, `sha2`, `base64`, `serde`, `serde_json`, `http`, `jiff`) is already in the
  tree. The published crates get no new dependency.
- Internals a target needs (the relay's body readers, the corp-api receiver's check) are
  reachable only under `cfg(fuzzing)`, which cargo-fuzz sets: a `#[doc(hidden)]`
  `__fuzz` module in the crate, absent from every normal build. `fuzzing` is declared in
  the workspace's `check-cfg`. cargo-fuzz passes `--cfg fuzzing` to every crate it
  builds, so a project that fuzzes its own code with this SDK as a dependency sees the
  hidden `__fuzz` hooks too: harmless, as they only call the crate's own readers.
- Seeds: `fuzz/corpus/<target>/` for the targets that take a bare body: the JSON
  examples the crates' tests already use, plus a few edge cases (empty, not JSON, not
  UTF-8, a repeated key). The targets with structured input (`arbitrary`) have flags
  that make the input valid on purpose (sign it, send the right pair, well-formed
  headers) instead of seeds. `_typos.toml` excludes `fuzz/corpus`.

## Targets

| Target | Input | Property |
|---|---|---|
| `personal_parse` | body | no panic; an `Ok` event round-trips through its serde form (#102); `dedup_key` and `Debug` do not panic |
| `personal_unparsed` | body | `UnparsedEvent::from_body(..).report()` does not panic; the issue link is at most 6144 bytes |
| `personal_verify` | `X-Sign`, body | with a fixed key (go-monobank-sdk's test key): `Ok` only for the signed test body. A flag supplies the known body and signature to cover success, no panic |
| `acquiring_parse`, `acquiring_verify` | body; `X-Sign`, body | as for personal, with a p256 key |
| `installment_callback` | body, signature | `parse_callback` does not panic and takes no blank order id or state; `verify_callback` is `Ok` exactly for the HMAC the target computes itself |
| `installment_letter` | a guarantee letter | `extract_pdf` (CMS from outside) does not panic; what it returns starts with `%PDF` and is no longer than the letter |
| `corporate_signature_callback` | body | `parse_callback` does not panic |
| `business_token_request` | headers, body | `TokenEndpoint::issue` does not panic; it issues a token only for the right pair |
| `business_verify` | headers, body | the corp-api receiver's check without I/O (`verify(headers, body, now)`), the delivery signed by the target with a known secret so the parse behind the MAC is reached; no panic; a delivery is taken only with the active token and the right signature, and always when it has them, well-formed headers and a fresh time, whatever the body |
| `relay_parsers` | body | `Filter::from_json`, the bodies of `POST`/`PATCH /relay/v1/keys` and of the three target requests, the query of `GET /relay/v1/events/next` (`after`, `wait`) and its cursor: no panic; a refusal's text holds no character of the bank-error text's hidden set (`is_hidden_char` in core: controls, U+2028/U+2029, invisible and direction marks), so a field name from the input is escaped (#288, #368); the pull query's errors come in a fixed order whatever the order of the pairs (a pair that cannot be decoded, then `after`, then `wait`), checked by reversing the pairs and by appending a bad pair of each kind; a cursor writes back exactly the text it was read from |
| `answers` | status, headers, body | `Call::json(..).finish(&Answer, now)` for the models of a few endpoints (personal client info, statement, rates; acquiring invoice; installment order state; corp-api accounts): the status check, monobank-core's error-body reader and the models' decoding. No panic; an `ApiError` keeps at most 4 KiB of the body. The API crates expose no per-endpoint `Call` yet, so the target builds one per model |

## CI

`.github/workflows/fuzz.yml`: on pull requests that touch the parsers or `fuzz/` (a
`paths` filter), and weekly. Nightly pinned as in the `public-deps` job; cargo-fuzz
installed with `cargo install cargo-fuzz --version 0.13.2 --locked` (no pinned action
installs it). On a pull request each target runs 30 s; on the weekly run 5 min each;
libFuzzer's `-timeout=10` fails an input that hangs instead of holding the job. A crash uploads its input as an artifact (pinned `upload-artifact`).
`persist-credentials: false`; audited with zizmor. The job also runs
`cargo fmt --manifest-path fuzz/Cargo.toml --check`.

## A crash

Fixed in the crate with a regression unit test on that input; the input goes to the
target's corpus.

## Later

The relay's HTTP layer, Open Banking, monobank-laravel, and structure-aware JSON
mutators: their own issues when wanted.
