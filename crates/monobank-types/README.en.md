# monobank-types

[🇺🇦 Українська](README.md) · 🇬🇧 English

Money, ISO 4217 currencies and MCC codes for the monobank SDK. No I/O.

Part of [monobank-rs](https://github.com/OlexiyOdarchuk/monobank-rs), an unofficial
Rust SDK for the monobank APIs. Most users depend on the `monobank` crate instead.

## What is in it

- `Currency`: an ISO 4217 currency (`Currency::UAH`), with its alpha-3 name and decimals.
- `Money`: an amount in minor units (kopecks, cents) with its currency, checked
  arithmetic, no floats.
- `Mcc` and `Category`: merchant category codes and the groups they fall into.

```rust
use monobank_types::{Currency, Money};

let balance = Money::new(12550, Currency::UAH); // the bank sends 12550 kopecks
assert_eq!(balance.to_string(), "125.50 UAH");

let price = Money::parse_major("0.10", Currency::UAH)?; // integer maths, no floats
let total = balance.checked_add(price)?; // same currency, no overflow
assert_eq!(total.to_string(), "125.60 UAH");
```

No I/O and no dependencies. The `serde` feature (off by default) adds `Serialize` and
`Deserialize` for `Currency` and `Mcc`. The guide is in the crate documentation.

The crate builds `no_std` + `alloc`, for devices too (`riscv32imc-unknown-none-elf`,
ESP32-C3): turn off the default `std` feature.

```toml
monobank-types = { version = "...", default-features = false, features = ["serde"] }
```
