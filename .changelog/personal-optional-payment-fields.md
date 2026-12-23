- Personal client payments decode when the bank leaves out a field the spec does not
  require. `Payer::masked_pan` and `card_type`, `PaymentLeg::masked_pan`, `amount` and
  `status`, and `PaymentStatus::external_id`, `amount` and `ccy` are `Option`;
  `PaymentStatus::payment_id` and `status` stay required. Match on them
  (`if let Some(amount) = status.amount`) rather than `unwrap_or_default()`, which turns a
  missing amount into a real-looking zero.
