# ESP32-C3 statement tracker

[Українська](README.md)

From this directory with stable Rust (1.100 or newer), run

```sh
rustup target add riscv32imc-unknown-none-elf
cargo test --lib --locked
cargo build --release --locked --target riscv32imc-unknown-none-elf
```

CI only builds. The board needs an ESP-IDF bootloader, flash encryption and Secure Boot v2.
Provision these two application partitions separately before running the firmware.

| Label | Type | Subtype | Bytes | Contents |
|---|---|---|---:|---|
| mono_nvs | 0x40 | 1 | 12288 | Hardware-encrypted partition with the encrypted flag. Store a complete NVS image with string keys `ssid`, `password` (WPA2) and `token` under `mono`. |
| mono_cursor | 0x40 | 2 | 8192 | Dedicated, initially erased, writable, unencrypted journal. Contains the latest timestamp and transaction IDs at that second. |

The whole image uses hardware flash encryption. The reader expects standard NVS entries
after hardware decryption. Keep credentials out of the binary, source tree and logs.
Use your own token only. Revoke it at https://api.monobank.ua if the board is lost.
Treat the journal as private and erase it when changing accounts.

This example polls the default account, starting one minute back. The bank clock from
`/bank/sync` anchors statement timestamps. TLS checks the chain and hostname but skips
validity dates without a trusted clock. See `Tls::with_clock` before deploying.
The display hook in `src/main.rs` can see a row again after an interrupted response.
A full page of 500 rows, a cursor over 1 KiB or a gap beyond the statement window
needs manual reconciliation. No checkpoint is advanced in those cases.

During continuous polling the tracker remembers the last complete, non-full page's
request time in RAM. On quiet accounts it slides the start of the statement window
through that covered period without writing flash. A reboot loses this progress.
If the saved transaction is then older than 31 days and one hour, reconcile manually.
