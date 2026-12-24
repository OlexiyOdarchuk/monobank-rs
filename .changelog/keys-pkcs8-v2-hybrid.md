- `monobank-corporate`, `monobank-acquiring`: the corporate and monopay key loaders read
  a PKCS#8 key of version 1 (v2) without the outer public key, as Python `ecdsa` writes
  it. A stored public key in the hybrid form is refused with the new
  `KeyError::HybridPublicKey` / `MonopayKeyError::HybridPublicKey`, which says to export
  the key again (#298).
