- Open Banking errors: `ApiError::code` and `ApiError::description` take the first
  message that is an object, as `client_messages` does, so `code()` and
  `client_messages()[0].code` always name the same message. Before, an entry that was
  not an object at the head of `apiClientMessages` made core fall through to
  `tppMessages`.
