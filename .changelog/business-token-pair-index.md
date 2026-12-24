- Business: `TokenCredentialsRefused::of(&error)` reads from a `TokenEndpointBuilder::build`
  error which pair was refused (`pair()`) and why (`problem()`, a non-exhaustive
  `CredentialsProblem`); the error's text is unchanged. `IssuedToken::response()` is the
  200 answer the ready endpoints send (JSON, `Cache-Control: no-store`), for other
  servers. Core: `InvalidRequest` can carry such details as its error source, and is no
  longer `Clone`. Laravel: the start names the refused variable from the typed refusal,
  not from the error's text, and the token route answers with `IssuedToken::response()`
  (#345).
