- Open Banking: `client_messages` reads each `apiClientMessages` (and `tppMessages`)
  entry on its own. A message without a `category` or with a numeric `code` is kept
  instead of emptying the whole list; an entry that is not an object is skipped.
  Breaking: `ClientMessage::category` is now `Option<String>`.
