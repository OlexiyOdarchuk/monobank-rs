- `personal::Client::create_payment` checks the receiver formats the spec states before
  sending: an iban of `UA` and 27 digits, a code of 1 to 20 digits, a card of 13 to 19
  digits with a valid Luhn check digit, a phone `0XXXXXXXXX` or `380XXXXXXXXX`. A value
  in another format (spaces, dashes, a `+` included) is `Error::InvalidRequest`, and the
  message never quotes it.
