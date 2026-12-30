- Installment: `create_order` sends `"type":"payment_installments"` in `available_programs`. The
  spec marks the field deprecated and not used, but the bank's sandbox refuses an order without
  it (400, checked on 2026-12-24).
