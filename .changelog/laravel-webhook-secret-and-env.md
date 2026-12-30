- `monobank-laravel`: `MONOBANK_BUSINESS_WEBHOOK_PREVIOUS_SIGNING_SECRET`, optional. While
  the business webhook's `signingSecret` is replaced, the receiver accepts deliveries signed
  with the old or the new one. The start fails when it is blank, set without the current
  secret, or equal to it (#438).
- `monobank-laravel`: a `MONOBANK_*` variable of the process that is not valid UTF-8 stops
  the start and is named, never its value. Before, it read as unset or was taken from `.env`.
  Not checked under `APP_ENV=testing`; only a warning when the app's `Env` does not look like
  the process's (`replace_env`, or a process variable overridden with no value) (#440).
