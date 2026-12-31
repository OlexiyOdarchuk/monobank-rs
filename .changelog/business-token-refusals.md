- Business: `TokenEndpoint::refuse_too_large` and `TokenEndpoint::refuse_incomplete_body`
  report a token request that a host refused before `issue` saw it (413 for a body over
  `MAX_TOKEN_REQUEST_BYTES`, 408 for one that did not arrive whole): the refusal is logged
  and given to `on_rejected` like `issue`'s own, and the returned `TokenError` is the
  answer. The axum router uses them; its answers are unchanged (#322).
