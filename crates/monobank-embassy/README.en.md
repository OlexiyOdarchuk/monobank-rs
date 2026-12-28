# monobank-embassy

[Українська](README.md)

A device client for Embassy. Requires `alloc` and an Embassy time driver.
Enable `embedded-tls-0_19` for TLS 1.3 with Amazon and Starfield roots.
Provide a TCP connector and 32 fresh random bytes from the hardware RNG
with Wi-Fi running. Without a clock the connector checks the host name
and certificate chain. Add `Tls::with_clock` to check validity dates.
Mutual TLS requires a custom connector.

`Client::execute` buffers up to 32 KiB. For large JSON arrays use
`execute_rows` with a limit of 8 KiB per element. A failed request may
already have delivered rows. Deduplicate them by id.

Store tokens in encrypted NVS outside the firmware image. Enable flash
encryption and Secure Boot. Reading a jar balance requires no token.
