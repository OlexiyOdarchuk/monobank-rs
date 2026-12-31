- Every webhook receiver runs one delivery of an event at a time in its process, however
  long the handler of `handle` or of a ready route takes. A repeat that comes meanwhile waits for the first and gets its
  result; it used to be answered 503, or, past the 30 s lease, to run the handler again. The
  503 (`InProgress`) is left for an event another process handles.
- The states of one payment (business), order (installment) or invoice (acquiring) are
  handled one after the other in one process. This orders nothing. `DedupKey` gets
  `serial_key` for it (provided, `None`).
- An event that was handled but that the deduper could not record is remembered (the last
  1024), and its repeats are answered 200 without the handler.
- `Receiver::wait_for_handlers(timeout)`: waits for the handlers that go on after their
  sender hung up, and returns how many did not finish, those cut with an actix-web worker
  too. Call it after an axum server stopped, and before an actix-web one does
  (`pause`, this, `stop(true)`).
- `ReceiverBuilder::handler_timeout`: stops a handler after the given time, releases the
  event and answers 500. Off by default.
- Changed: each call to a `Deduper` has 2 s; a store that stays silent is a failed one.
  `claim`, `handle_with`, `Pending::confirm` and `Pending::release` therefore need a tokio
  runtime with time enabled.
- Changed: while a `Pending` from `receive` lives, another `receive` of the same event, or of
  another state of the same object, waits for it for up to 3 s and then fails with
  `InProgress`; so does a direct `handle`. The `Pending` holds them for its lease at
  most: after it the event can be processed a second time, in the same process too. Begin
  `Pending::handle`, or confirm, within the lease.
- The personal relay answers 503 when its record of an event is held by a delivery that did
  not get to send it, so the event is not lost for the targets.
- Changed: `MemoryDeduper` holds 100 000 keys by default (was 10 000), forgets the key least
  recently asked about first, and never one whose claim holds. It logs a `warn`, once a
  minute at most, when it forgets keys the bank may still redeliver.
- A handler that runs past its lease is logged at `warn`.
- After a failed fetch of the bank's key the next may start 5 s later (was 30 s), and a
  fetch that hangs is given up after 45 s (was 60 s or `min_key_refresh_interval`), so the
  bank's repeat after 60 s gets a new one.
- Changed: a body that did not arrive whole is answered "the body did not arrive whole" by
  every receiver and the business token endpoint (was "request body did not arrive whole").
