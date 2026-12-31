### Changed

- The ready webhook routes of `personal`, `acquiring` and `installment` (axum, actix-web and
  Laravel): the signature header is checked first, then the body, as the design says. A
  request without one, or with one that cannot be a signature, is answered 401 without
  waiting for its body. The empty POST that tests a personal webhook's address is still 200.
- The `business` receiver checks that its headers are there and well formed before it calls
  `active_tokens`.

- Relay: a store call before your handler may last until 4 s after the delivery arrived, or
  until those calls have used 2 s together if that is later, and 2 s at most. Before, each
  call had 2 s, so the answer could come after the 5 s the bank waits.

### Fixed

- Relay: an event that was not passed on because of its hop count is passed on when it comes
  again with a lower one, once and without a second run of your handler. The first time is
  logged at `warn`.
- An error about the relay's state file names the field that is missing or cannot be read,
  never its value.
- The relay's API no longer needs 64-bit atomics.
- Docs: with actix-web, a pull whose client has gone keeps its key's place until its `wait` is
  over; and an acquiring webhook is matched by the `invoiceId` your own `create_invoice`
  returned, then by amount and currency, never by `reference` alone.
