- `monobank-corporate`, `monobank-acquiring`: `CorporateKey` and `MonopaySigningKey` read
  PEM keys whose base64 is wrapped at 76 characters (Java's MIME encoder) or on one line,
  as Go's `pem.Decode` does; before, only 64-character lines were read.
