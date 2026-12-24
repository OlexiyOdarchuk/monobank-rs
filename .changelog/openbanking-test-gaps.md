- Open Banking tests: every call is checked for the `PSU-*`, `TPP-*` and `Consent-ID`
  headers it must not send, the certificate desk's method and `Content-Type` are checked
  on the request itself, and `create_payment` is tested for a legal entity. No change to
  the library.
