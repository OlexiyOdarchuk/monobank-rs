# Webhooks

Rules, whichever framework you use:

1. **Verify the signature of every webhook** before you act on it. Anyone on the internet can
   post to your URL. The personal API signs events: `X-Key-Id` names the key (the `key_id` of
   `PublicClient::server_key`) and `X-Sign` is the base64 of a raw 64-byte `r||s` ECDSA signature
   (secp256k1, SHA-256 of the exact body). The spec does not document this; it was observed on
   2026-12-16. Verify against the exact bytes of the body, before any re-serialising.
2. **Answer fast.** The bank waits 5 s for a `200`. It retries after 60 s and 600 s and, after
   the third failure, turns the webhook off; `Client::set_webhook` turns it on again. Do the slow
   work later.
3. **Handle duplicates and redelivery.** The same event can arrive more than once. Record what you
   handled, by a key of the event, and record it in the same step as you check it.
4. **If your processing fails, say so** (answer an error), so the bank's redelivery is processed. Do
   not record an event as handled before it is.
5. **Limit the body** you read (1 MiB is `DEFAULT_MAX_BODY_BYTES`) in your framework, so a huge
   body is not read into memory.
6. **The URL is a secret too.** Put a random token in its path or query. `set_webhook` accepts a
   query; `Debug` of the SDK's types shows only its origin. Never log the URL.
7. A new event field or status must not crash the handler: unknown values are `Unknown(..)`.

## What the SDK gives you

- `Client::set_webhook` (personal): registers your `https` URL; see `personal.md`.
- `monobank::webhook` has the pieces a receiver is built from, for every API: `KeyCache` (the
  bank's key, refreshed when it rotates), `Deduper` with `MemoryDeduper` and `DedupKey` (redelivered
  events), `check_body_size` with `DEFAULT_MAX_BODY_BYTES`, `handle_with` (runs your handler and
  releases the event if it fails, so the redelivery is processed), `Delivery` and `WebhookError` (which knows the status to answer
  with; with the `axum` feature a handler can return it as is).
- The personal API has a ready receiver: `monobank::personal::webhook::Receiver` checks the
  signature, the body size and redelivery, and gives you a `WebhookEvent`; with the `axum` feature
  `Receiver::into_router` is a ready `axum::Router` (set the URL without a trailing slash). Run
  the receiver in a task of its own, as its docs say. Read `cargo doc -p monobank --all-features`
  for the exact signatures. Other APIs (acquiring) and other frameworks: look for a `webhook`
  module before you write one, use only what you find there and do not invent an API; if there is
  none, say so and build the receiver by hand from `monobank::webhook` and the rules above.
- Several programs on one account (the bank keeps one webhook URL per token): do not share the
  token. Add relay targets to the personal receiver: `ReceiverBuilder::relay_to` with a `Filter`,
  or `relay_to_with` with a function (`monobank::personal::webhook::relay`). Targets get the
  bank's request byte for byte and check its signature themselves; call `Relay::shutdown` when the
  app stops. Only the owner's accounts and jars are relayed: give `ReceiverBuilder::source` a
  `Source::Bank` client (they are read from client-info), add shared cards or others' jars with
  `ReceiverBuilder::relay_accounts`, or relay everything with `ReceiverBuilder::relay_any_account`;
  with none of these `build()` fails. Other accounts' events still reach the handler, just not
  the targets. A program can register with a relay instead of the bank: `Source::Relay` and
  `Receiver::register`. With the `axum` feature, `ReceiverBuilder::on_rejected` sees every error
  `into_router` answers.
- A receiver must read the bank's public key (and refresh it when `X-Key-Id` changes, at most once
  per 30 s, so forged requests cannot make you call the bank), check the signature over the exact
  body bytes, limit the body size, and record handled events. In-memory records are lost on
  restart: use a database in production.
- Acquiring signs its webhooks with ECDSA (P-256) and has its own bank key (`Client::pubkey`).
