# monobank-types

🇺🇦 Українська · [🇬🇧 English](README.en.md)

Гроші, валюти ISO 4217 і коди MCC для monobank SDK. Без вводу-виводу.

Частина [monobank-rs](https://github.com/OlexiyOdarchuk/monobank-rs), неофіційного Rust SDK для
API monobank. Більшість користувачів натомість залежить від крейту `monobank`.

## Що всередині

- `Currency`: валюта ISO 4217 (`Currency::UAH`) з трибуквеною назвою й кількістю десяткових
  знаків.
- `Money`: сума в найменших одиницях (копійки, центи) з валютою, арифметика з перевіркою
  переповнення, без чисел із плаваючою комою.
- `Mcc` і `Category`: коди категорій мерчантів і групи, до яких вони належать.

```rust
use monobank_types::{Currency, Money};

let balance = Money::new(12550, Currency::UAH); // the bank sends 12550 kopecks
assert_eq!(balance.to_string(), "125.50 UAH");

let price = Money::parse_major("0.10", Currency::UAH)?; // integer maths, no floats
let total = balance.checked_add(price)?; // same currency, no overflow
assert_eq!(total.to_string(), "125.60 UAH");
```

Без вводу-виводу й без залежностей. Feature `serde` (типово вимкнена) додає `Serialize` і
`Deserialize` для `Currency` і `Mcc`. Посібник у документації крейту.

Крейт збирається як `no_std` + `alloc`, зокрема для пристроїв
(`riscv32imc-unknown-none-elf`, ESP32-C3): вимкніть типову feature `std`.

```toml
monobank-types = { version = "...", default-features = false, features = ["serde"] }
```
