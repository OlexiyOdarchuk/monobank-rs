- Docs: one guide per acquiring task on the site, in Ukrainian and English (accepting a
  payment, waiting for a status, holds, refunds, saved cards and paying with card data,
  subscriptions, QR desks, split payments, receipts, reconciliation, the merchant and
  its terminals, the monopay button), each built on a new example in
  `crates/monobank/examples/acquiring_*.rs` whose logic is tested, and the skill
  reference `references/acquiring.md`. The `acquiring_receipt` example's `send` mails a
  real receipt, so it needs `MONO_ALLOW_RECEIPT_EMAIL=yes-email-a-real-receipt`.
