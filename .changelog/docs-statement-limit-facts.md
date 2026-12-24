- Docs: the personal statement limit is one call per 60 s per token, as monobank's support
  said on 2026-12-23 (the docs said per account). A live check on 2026-12-24 found it
  not enforced at all. `IntervalLimiter::per_key(60 s)` stays the suggestion;
  `IntervalLimiter::new(60 s)` keeps to one call per token, with one client or one shared
  limiter per token. The code is unchanged.
