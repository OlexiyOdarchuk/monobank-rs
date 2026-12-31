### Changed

- **Breaking:** what the bank may leave out of an acquiring answer is an `Option`, and a
  value the SDK cannot read is `None` instead of an error: `created_date` and
  `modified_date` of `CancelOperation`, `CancelResult` and `PaymentResult`;
  `PaymentResult::amount`, `ccy` and `amount()`; `date` of `StatementItem` and
  `StatementRefund`; `MerchantDetails::merchant_name` and `edrpou`; `Receipt::file`;
  `FiscalCheck::fiscalization_source`; the counts of `SubscriptionSummary` and `Pagination`;
  `interval` of `Subscription` and `SubscriptionListItem`; `SubscriptionPayment::charged_at`;
  `T2pTerminal::name` and `terminal`; `PosCancelResult::status`. An unreadable `created_date`
  or `modified_date` no longer fails an `Invoice`, in a webhook too.
- An acquiring answer without what it is for is a decode error: a blank or missing id,
  status or page address in the answer to a call that changes something, `[]` in place of
  an object, a receipt without its PDF when no letter was asked for. The error says that the
  operation may have been done and names the invoice or subscription if its id was there.
- `reconcile` compares all rows of an invoice, not the latest: a paid row explains failed
  ones and older holds, a second paid row is `MismatchKind::Extra`, and a refund that stands
  only on an explained row is a mismatch. The order of the rows does not matter.
  Rows without a date are never taken for copies of one row.
- A date in the year 1 (`0001-01-01T00:00:00Z`, how some servers write "no date") in an
  acquiring answer is `None`. A precaution: the bank was not seen to send it.
- `create_invoice`, `payment_direct` and `wallet_payment` refuse a basket line that cannot
  be right, also in a basket given without `Basket`: no name, a quantity of 0, a negative
  price, a `total` that is not quantity times price. Only `Basket::build` checks that the
  lines add up to the amount and have a `code`.
- `create_invoice`, `payment_direct`, `wallet_payment` and `create_subscription` refuse an
  address that a URL parser reads another way than it is written.
- An `errCode` in a 200 answer of acquiring is `Error::Api`, also for the calls without an
  answer body (`remove_invoice`, `delete_card`, `cancel_subscription` and the like), which
  took it for a success, and beside a list, with rows or without. `invoice_status` and the
  calls that make something or move money still read the data beside the code, so the id of
  what was made is not lost. For the calls without an answer and `pos_cancel` a 204 is a
  success too.
- An empty text in an acquiring answer is `None`, and so is a currency of 0; where the
  currency is required, 0 is a decode error. A `fee` or `agentFee` that cannot be read no
  longer loses the rest of `paymentInfo`.
- `poll_invoice` waits through a 408 as through a 429.
- `MonopaySigningKey::sign_order` refuses a blank request id.
- The text of every error of an acquiring call that changes something says what to check
  when the outcome is unknown.

### Added

- `subscriptions_stream` and `subscription_payments_stream` on both acquiring clients: every
  page of the list.
- `classify_subscription` and `SubscriptionHealth::Cancelled`.
- `DecodeError::id`: the id of what a call made, when the rest of the answer could not be
  read.

### Fixed

- Acquiring codes the bank sends as numbers (`errCode`, `rrn`, `approvalCode`, `tranId`,
  `terminal`, `country`) are read as text.
