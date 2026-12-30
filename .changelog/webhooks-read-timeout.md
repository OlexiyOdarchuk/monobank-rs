- Ready axum and actix-web routes allow 10 seconds to read the whole request body. This
  covers all webhook receivers, the business token endpoint and the personal relay API.
  Set `body_timeout(Duration)` on the receiver or token endpoint builder to change it,
  or pass `Duration::ZERO` to disable it. Expiry and broken streams get 408, a log entry
  and an `on_rejected` call. The relay API no longer processes partial requests: it
  answers its own `408 BAD_REQUEST` (`{"errCode","errText"}`). Handler time and long
  polling are separate. Hosts reading the body themselves, including Laravel, keep their
  own limits.
