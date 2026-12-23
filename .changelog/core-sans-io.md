- `monobank-core`: a pure calls layer (#162). `Call<T>` is a request plus the step that
  reads its answer, `Answer` what a front-end received, and `endpoints!` writes each
  endpoint once as `calls::x(..) -> Result<Call<T>>` and an async `Client::x`.
  `Transport::execute_call` runs a call. Retry decisions are pure:
  `RetryPolicy::next_delay`, `ApiRequest::should_retry`.
- `monobank-core`: new features `std` and `tokio`, both default. With both off the crate
  is `no_std` + `alloc` (errors, `ApiRequest`, `Call`, `endpoints!`, retry decisions).
- `monobank-core` (breaking): `ApiError`, `DecodeError`, `ResponseTooLarge` and
  `RateLimitContext` return the crate's own `Method` and `StatusCode` instead of the
  `http` crate's. With `std` they compare equal to `http`'s and convert both ways;
  `StatusCode` also converts from and to `u16`, and `monobank` re-exports both.
  `ApiRequest` and `SignableRequest` hold the crate's own `Headers`.
  `IdempotencyKey::from_random_bytes` makes a key without the operating system's
  random numbers.
