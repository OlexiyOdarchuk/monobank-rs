- Changed: the acquiring receiver gives the handler a `WebhookEvent`: `Invoice(Invoice)`, or
  `Unparsed` for a signed body the SDK cannot read (no id, status, amount or currency, a field
  of another type or twice). Such a body used to be answered 400, which the bank only repeats.
  `as_invoice()` is the invoice, if it is one. In `monobank-laravel`, `AcquiringWebhook` holds
  `event: WebhookEvent` instead of `invoice`.
- An unreadable `modifiedDate` or `createdDate` of an acquiring invoice is `None` and no longer
  fails the invoice.
- `personal::webhook::WebhookEvent::Payment`: the final state of a payment made without a
  `callback_url`, which the bank sends to the token's webhook. It came as `Unparsed`.
- A JSON key that comes twice in a signed body makes the event `Unparsed` in every receiver
  (installment: 400); neither value is taken.
- Changed: the key a receiver gives its `Deduper` begins with the API's name (`personal|`,
  `corporate|`, `acquiring|`, `business|`, `installment|`), so receivers can share a store. An
  acquiring key is the invoice's id and the SHA-256 of the body. An event recorded before the
  update is processed once more if the bank delivers it again. The relay's record keeps its
  keys.
- `ReceiverBuilder::on_notice` of every receiver, with a `WebhookNotice`: an event that was
  handled and not recorded, one that could not be released, one older than the age limit.
- `corporate::webhook::Receiver::builder().corporate()`: `GET` and `HEAD` are answered 405 with
  `Allow: POST`, and the keys begin with `corporate|`. Only the personal receiver answers `GET`
  with 200.
- Changed: the business receiver checks the token and the form of the headers before its ready
  routes read the body. The signature still comes before the time. A refusal has a JSON body, `{"error":"..."}`; `webhook::refusal` makes the same
  answer in a handler of your own. In `monobank-laravel`, `webhook::business` returns the whole
  response.
- `business::webhook::Receiver::builder_async`: the tokens come from an async function, which has
  3 s.
- On axum, as on actix-web, a `Content-Length` over the limit is answered 413 before the body
  is read.
- The report of undocumented behaviour in a webhook names the answer the bank got (200, 400 or
  500) and is given once it is known. There is none for a stale event, a repeat, a 503 or a
  handler that was cut. With `receive`, it comes from `Pending::confirm`: an unreadable event
  that is always released is not reported. The personal receiver also reports a payment with a
  value the SDK does not know.
- Reports about a business or installment webhook are logged and never sent: the application
  gives those receivers their secret, so the event may not be the bank's.
