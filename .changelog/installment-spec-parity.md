- Installment: `create_qr_cart` refuses a `store_order_id` that is not a UUID
  (8-4-4-4-12 hexadecimal digits, the spec's `format: uuid`) with `InvalidRequest`,
  nothing sent. Before, such an id went to the bank.
