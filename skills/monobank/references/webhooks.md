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
- `monobank_core::webhook`: the building blocks a receiver is made from. `KeyCache` holds the
  bank's public key and refreshes it when `X-Key-Id` changes, at most once per 30 s, so forged
  requests cannot make you call the bank. `Deduper` and `MemoryDeduper` record handled events
  (in-memory state is lost on restart: use your own `Deduper` over a database in production).
  `check_body_size`, `Delivery` and `WebhookError` (its `status()` is the HTTP status to answer:
  signature 401, bad body 400, too large 413, key or deduper unavailable 503, handler failed 500).
- Ready-made receivers for a web framework: look in `cargo doc -p monobank-personal` and
  `cargo doc -p monobank-acquiring` for a `webhook` module before you write one. Use only what you
  find there. If there is none, build the receiver from the parts above and do not invent an API.
- Acquiring signs its webhooks with ECDSA (P-256) and has its own bank key (`Client::pubkey`).
