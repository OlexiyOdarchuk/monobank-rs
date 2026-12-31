- `monobank-core`: a 4xx on a repeat of a call with an idempotency key says that an earlier
  attempt may have been carried out and to repeat it only with the same key.
- `monobank-core`: a repeated 404 means a delete is done only with an empty body or a JSON
  object.
- `monobank-core`: webhook host names with the Thai and Lao vowel `am` are accepted.
