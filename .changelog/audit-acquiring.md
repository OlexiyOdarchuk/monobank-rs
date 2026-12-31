### Added

- `poll::PollTimeout` and `poll::PollError`: the last state and the last error of a poll.

### Changed

- `poll_invoice` ends at once on a transport failure that waiting cannot cure (a refused
  certificate, a host that does not speak TLS, a request that cannot be built), and on 501 and
  505.
  `PollOutcome::TimedOut` holds a `PollTimeout` (`last`, `error`), and `poll_invoice` and
  `InvoicePoll::take` fail with `PollError`, which keeps the last state; `?` turns it into
  `Error`. `PollOutcome`, `PollStep` and `InvoicePoll` are no longer `Clone` or comparable.
- An answer about another object than the one asked for is a decode error: `invoice_status`,
  `poll_invoice`, `subscription_status`, `split_receiver`, and `t2p_payment_status` and
  `pos_cancel_status` when the answer has an id.
- `t2p_payment_status` and `pos_cancel_status` refuse an answer with no status, id or amount,
  and every list call but `t2p_terminals` one without its list, which read as "nothing". A page
  of subscriptions or charges may leave it out beside `totalItems: 0`.
- `QrCashDesk::amount_type`, `QrCashDesk::page_url` and `Submerchant::iban` are optional: one
  row without them no longer fails the whole list.
- `classify_subscription` never grants access without a known payment: an unknown status or a
  missing summary is `AwaitingFirstPayment` too.
- `LocalPayment::new` takes the status, so a payment that is only held or processing is no
  longer clean without one. `LocalPayment::status` is gone.
- Refused before sending: card data, ECI and device tokens of a wrong shape (swapped
  arguments too; the error never shows the value), goods of refunds and captures without a
  name, a quantity or with a negative price, a `webHookUrl`, `chargeUrl` or `statusUrl` that is
  not `http` or `https`, and the currency 0.
- `CancelResult`, `FinalizeResult` and `PosCancelResult` are `#[must_use]`: a refused refund is
  a value.
- `subscriptions_stream` and `subscription_payments_stream`: without `currentPage`, new rows on
  a page past the last one by `totalPages` are an error.

### Fixed

- Docs: `WRONG_CANCEL_AMOUNT` does not prove a refund; a payment by `sync_payment` is found by
  its `reference`; `hold` soon after a capture does not mean it was refused.
