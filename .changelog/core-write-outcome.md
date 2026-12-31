### Changed

- **Breaking:** an `errorCode` or `errorDescription` that is not empty makes a success answer
  `Error::Api`, as an `errCode` did. A number is never empty, 0 included; `false`, a blank text
  and a list or an object with nothing in it are.
- **Breaking:** a call that returns nothing (`Call::empty`) fails with `Error::Decode` when the
  bank answers a success with something that is neither empty nor JSON, such as a proxy's page:
  before, it was a success.
- A call that may be repeated is repeated after every 5xx except 501 and 505, not only after 500,
  502, 503 and 504.
- A 3xx answer to a call that changes something leaves its outcome open: the error's text says that
  the action may have been done.
- `Relay::adopt_existing` is `AdoptError::Unknown` exactly when the bank may have the new webhook:
  a 429 is `Refused` now, and a call without a connection `NotSent`.
- `Retry-After` as a date is measured from the `Date` of the same answer, not from this
  machine's clock. A date too far to calculate with (the end of year 9999) is the longest wait,
  not a missing one.
- An error while a repeat is signed or built no longer hides what the attempt before got.
- The HTTP library's error inside `TransportError` is at most 1 KiB of text and never quotes a
  `Location`.

### Added

- `Error::may_have_been_done`: whether a call that changes something may have done its work
  although it returned this error.
- `TransportError::id`, and the id and the bank's code in the error's text, when the answer to a
  write broke off after them. `ApiError::id` and `DecodeError::id` read a cut answer too.
- The span `monobank.request` has `outcome` and `otel.status_code`; its `status` is 0 when a new
  attempt gets no answer.
