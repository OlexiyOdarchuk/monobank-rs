- `personal::Client::create_payment`, `payment_status` and `cancel_payment` pass their
  route as the rate limiter key. With `IntervalLimiter::per_key` they no longer share
  the keyless interval of `client_info` and `set_webhook`, nor wait behind each other.
