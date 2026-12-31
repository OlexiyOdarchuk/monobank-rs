- Every webhook receiver (`monobank-personal`, `monobank-acquiring`,
  `monobank-installment` and `monobank-business`) gets `refuse_too_large()` and
  `refuse_incomplete_body()`, the names `TokenEndpoint` has. A host that reads the body
  itself calls them for a body it refused before `handle`. Each logs the refusal, hands
  it to `on_rejected` and returns the `WebhookError` to answer with: 413 with the
  receiver's limit, or 408. The ready axum routers and actix-web resources use them.
- Changed: a body that breaks off is now answered 408 and reported by the personal,
  acquiring and installment routers and resources, as the business receiver already
  did. It used to get the framework's own 400, unreported. Decided by recommendation
  while the owner was away (2026-12-24); the owner may reverse it.
- The personal receiver's `ReceiverBuilder::on_rejected` no longer needs the `axum` or
  `actix-web` feature.
- `monobank-laravel`: the webhook routes refuse a body that broke off, ran past
  `body_timeout` or went over the limit while it was read (no `Content-Length`) through
  the receiver. Those are 408 or 413 on every route (a body that broke off was 400
  everywhere but the corp-api route), logged and seen by the `on_rejected` of a
  receiver the app registers.
