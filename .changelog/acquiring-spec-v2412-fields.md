- `monobank-acquiring` reads the fields the spec `v2412` adds: `agent_fee` and
  `split_receiver_list` of a statement operation and `split_receiver_id` of a fiscal check.
  A discount can carry tax rates (`Discount::tax`).
- `monobank-acquiring` (breaking): `T2pPayment::status` is now an `Option`, as the spec does
  not require the field. `payment_direct` and `wallet_payment` refuse
  `PaymentType::Verification` before sending: the bank takes `debit` and `hold` there.
