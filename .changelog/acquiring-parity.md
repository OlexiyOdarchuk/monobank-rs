### Changed

- **Breaking:** what the bank may leave out of an acquiring answer is an `Option`, and a
  value the SDK cannot read is `None` instead of an error: `created_date` and
  `modified_date` of `CancelOperation`, `CancelResult` and `PaymentResult`;
  `PaymentResult::amount`, `ccy` and `amount()`; `date` of `StatementItem` and
  `StatementRefund`; `MerchantDetails::merchant_name` and `edrpou`; `Receipt::file`;
  `FiscalCheck::fiscalization_source`; the counts of `SubscriptionSummary` and `Pagination`;
  `interval` of `Subscription` and `SubscriptionListItem`; `SubscriptionPayment::charged_at`;
  `T2pTerminal::name` and `terminal`; `PosCancelResult::status`.
- An acquiring answer without what it is for is a decode error: a blank or missing id,
  status or page address in the answer to a call that changes something, `[]` in place of
  an object, a receipt without its PDF when no letter was asked for. The error says that the
  operation may have been done and names the invoice or subscription if its id was there.
- `reconcile` compares all rows of an invoice, not the latest: a paid row explains failed
  ones and older holds, a second paid row is `MismatchKind::Extra`, and a refund that stands
  only on an explained row is a mismatch. The order of the rows does not matter.
- `create_invoice`, `payment_direct` and `wallet_payment` check a basket given without
  `Basket` as `Basket::build` does, and refuse an address that a URL parser reads another
  way than it is written; so does `create_subscription`.
- An `errCode` in a 200 answer of acquiring is `Error::Api`, also for the calls without an
  answer body (`remove_invoice`, `delete_card`, `cancel_subscription` and the like), which
  took it for a success, and for lists, which came out empty. For the calls without an
  answer body a 204 is a success too.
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
