- `monobank-personal`, `monobank-corporate`: no k256 type is public without a feature.
  `ServerKey::public_key` and `CorporateKey::public_key()` are the new opaque
  `PublicKey` (SEC1 bytes in through `from_sec1_bytes`, out through `to_sec1_bytes`;
  error `InvalidPublicKey`), re-exported by corporate. The `k256-0_14` feature of
  personal, corporate and the facade converts it to and from `k256::PublicKey`.
  Breaking: code that used the `k256::PublicKey` of these items turns the feature on or
  uses the bytes.
