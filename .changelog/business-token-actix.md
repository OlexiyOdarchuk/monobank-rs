- Business: `TokenEndpoint::into_actix_resource(path)` (feature `actix-web`) serves the
  token endpoint on actix-web with the answers of `into_router`, built by the same code;
  its 413 and 408 reach `on_rejected` through `refuse_too_large` and
  `refuse_incomplete_body`. The `webhooks_actix` example serves it next to the business
  receiver (#299).
