- Installment: `create_qr_cart` also refuses the nil UUID (all zeros) as a
  `store_order_id`; it is no order's id. A `urn:uuid:` prefix is pinned as refused.
