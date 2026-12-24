- Personal webhook relay: devices behind NAT pull their events with their own relay
  key, `GET /relay/v1/events/next?after=<cursor>&wait=<0..25>`: the bank's body byte for
  byte with its `X-Sign` and `X-Key-Id`, a cursor in `X-Mono-Relay-Cursor`, at least
  once. `GET /relay/v1/info` names the feature (`"features":["pull"]`). New option
  `RelayApi::max_pull_bytes` (64 MiB, at least the receiver's `max_body_bytes`)
  caps the memory of the mailboxes.
