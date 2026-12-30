- Business: `TokenCredentials::problem()` says why the token endpoint would refuse a pair
  (a non-exhaustive `CredentialsProblem`), so a program can name its own setting;
  `TokenEndpointBuilder::build` makes the same check and its error's text is unchanged.
  `IssuedToken::response()` is the 200 answer the ready endpoints send (JSON,
  `Cache-Control: no-store`), for other servers. Laravel: the start asks each pair and
  names its variable, instead of reading the error's text, and the token route answers
  with `IssuedToken::response()` (#345).
