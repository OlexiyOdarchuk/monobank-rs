- Docs: what monobank's support confirmed on 2026-12-23. Transaction ids are unique, also
  across a client's accounts; the statement window of 31 days and 1 hour is exact; a 200
  from `POST /personal/webhook` means the address is saved (the advice to compare
  `web_hook_url` stays); the bank sends no `GET` check of the personal webhook address,
  though the spec describes one; delivery attempts ("after three attempts"); the signing
  key has changed once so far, so the key is fetched again. `FinalizeRequest`'s docs no
  longer claim that the older spec captures the whole hold without an amount.
