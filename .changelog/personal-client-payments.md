- Personal client payments: `create_payment`, `payment_status` and `cancel_payment`, with
  the recipient as `payment::Payee`. `client_info` reads the optional `isAdult`.
- monoКЕП: `Document::new` sends `hashType: Dstu256` unless the app picks another;
  set `HashType::Gost` explicitly for a ГОСТ 34.311-95 hash.
