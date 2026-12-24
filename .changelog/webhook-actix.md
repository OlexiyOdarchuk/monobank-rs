- Webhooks: ready actix-web 4 resources behind the new `actix-web` feature (#18), in
  the personal (and corporate), acquiring, installment and business crates and the facade.
  `Receiver::into_actix_resource(path, handler)` gives an `actix_web::Resource` with the
  answers, body limit and `on_rejected` reports of `into_router`. The personal relay's HTTP
  API has `Receiver::relay_api_actix_service()`, and `WebhookError` implements
  `actix_web::ResponseError`. The `webhooks_actix` example serves every receiver.
- MSRV: Rust 1.89 (was 1.88). actix-web 4.24.2, the first that requires an actix-http with
  the fixes of RUSTSEC-2026-0446 to -0554, needs it; decided while the maintainer was away
  (2026-12-24), as the lowest Rust the dependencies allow.
