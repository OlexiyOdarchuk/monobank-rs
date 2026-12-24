- Installment: `create_order` refuses, before sending, an order whose source is not
  `INTERNET` or `STORE` (the spec allows only these two; `Checkout` and `Marketplace`
  still decode). `create_order` and `create_qr_cart` refuse a product count over
  `i32::MAX` (the spec's `count` is int32).
