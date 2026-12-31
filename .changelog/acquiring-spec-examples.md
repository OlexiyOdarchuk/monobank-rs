- Acquiring tests: the answers of subscriptions (status, list, payments), monopay keys
  (list, import), T2P (terminals, status) and POS refunds (cancel, status) are decoded
  from the examples of the portal's spec v2412, field by field; the invoice/create test
  decodes `appUrl` (`monobank://pay/...`). No change to the library.
