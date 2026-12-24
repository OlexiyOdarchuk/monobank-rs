- `monobank-personal`: `Client::delete_webhook()` turns the webhook off (`POST
  /personal/webhook` with `{"webHookUrl":""}`, as the spec describes), the same call as
  `monobank-corporate`'s `delete_webhook`.
