- `monobank-laravel`: `MONOBANK_BUSINESS_WEBHOOK_PREVIOUS_SIGNING_SECRET`, optional. While
  the business webhook's `signingSecret` is replaced, the receiver accepts deliveries signed
  with the old or the new one. The start fails when it is blank, set without the current
  secret, or equal to it (#438).
