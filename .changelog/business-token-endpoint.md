- `monobank-business`: `webhook::TokenEndpoint` serves the token endpoint of corp-api payment
  webhooks: it checks the `login` and `token_secret` the bank presents, issues tokens it
  computes rather than stores (the same as go-monobank-sdk's `NewTokenHandler`), takes
  several pairs while the secret is replaced, and gives the receiver its `active_tokens`.
  `issue` is the framework-free core; `into_router` serves it with axum.
