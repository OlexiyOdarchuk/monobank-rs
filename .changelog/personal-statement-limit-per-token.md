- **Changed behaviour:** every personal statement call (`Client::statement`, each call of
  `statement_stream`, `calls::statement`, `calls::StatementPager`) has one rate limiter key,
  `/personal/statement`, instead of the account id: the bank counts the limit per token.
  With `IntervalLimiter::per_key(60 s)` the statements of all accounts of a client are now
  60 s apart, so reading several accounts takes longer; `client_info` still has its own
  interval. Do not share a `per_key` limiter between clients with different tokens.
