- `monobank-acquiring`: `monopay::MonopaySigningKey` signs the order of the monopay button on
  the merchant's server (`sign_order`: ECDSA P-256 over SHA-256 of the order followed by
  `requestId`, DER, base64), as go-monobank-sdk's `SignMonoPayOrder` does, byte for byte.
  The key is read from SEC1 or PKCS#8 PEM. Not yet checked against the live bank.
