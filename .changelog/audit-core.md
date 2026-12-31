### Added

- `Call::finish_repeated`: reads the answer to a repeat after an attempt that may have
  reached the bank, as the clients do, for a front-end of your own. A 404 to a repeated delete
  of one object is then a success.
- `MockMonobank::mount_status` in `monobank-testkit`: an answer with any status, with or
  without a body.
- The async client uses a SOCKS proxy of the environment (`socks5`, `socks5h`, `socks4`,
  `socks4a`).

### Changed

- `MockMonobank::mount_json` returns a `Result`, and refuses a path with a query or without
  the leading `/`, which could never match.
- The blocking client refuses a proxy of the environment that it cannot use (a user name or
  password that is not UTF-8 once decoded) with `Error::InvalidRequest`; it connected directly
  before. With `native-tls` its `build` refuses a root PEM that holds no certificate.
- `HeaderName`s that differ only in the case of their letters are equal.

### Fixed

- The blocking client says why a connection failed: `source()` of its `TransportError` leads to
  the certificate's problem or the system's error, as in the async client.
- One UTF-8 byte order mark at the start of a JSON answer is skipped, in successes and errors,
  also when the relay checks an account token with the bank.
- What the HTTP library of the blocking client logs during a call does not reach `tracing`. The
  docs say what to turn off for other loggers.
- A personal client whose base URL is a webhook relay no longer reports the relay's refusals (`errCode`s
  such as `TARGET_ADDRESS_FORBIDDEN`) as undocumented behaviour of the bank.
- On macOS with `native-tls`, a certificate from an unknown issuer, or one valid for too long,
  is a permanent failure: `poll_invoice` ends at once.
