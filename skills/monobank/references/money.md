# Money, currencies and merchant categories (`monobank::types`)

Money is `Money`: a whole number of minor units (`i64`) and a `Currency`. **Never `f64`.** `Money`
has no float inside and no conversion to or from one. The bank sends `12550` for 125.50 UAH;
`Display` prints it back with the currency's decimals.

<!-- example: monobank/money#minor_units -->
```rust
// The bank sends 12550 for 125.50 hryvnias: whole minor units (kopiyky), as an
// integer. The currency travels next to it, as an ISO 4217 number (980).
let balance = Money::new(12_550, Currency::UAH);
assert_eq!(balance.to_string(), "125.50 UAH");
assert_eq!(Currency::new(980), Some(Currency::UAH));
// A code is from 1 to 999; any other number is no currency.
assert_eq!(Currency::new(0), None);
```

An amount typed by a person is read with `Money::parse_major`, in integer arithmetic. Extra
decimals are accepted only if they are zeros (`"1.500"`); `"1.505"` is an error. The decimal point is
`.`; clean the text yourself.

<!-- example: monobank/money#parse -->
```rust
// An amount typed by a person is read digit by digit, never through a float.
let price = Money::parse_major("149.99", Currency::UAH)?;
assert_eq!(price.minor(), 14_999);
// A digit that would be lost is an error, not a silent rounding.
assert!(Money::parse_major("1.505", Currency::UAH).is_err());
```

Not every currency has two decimals (yen 0, Bahraini dinar 3): use `Currency::decimals`, never a
fixed 100. A code is 1 to 999: `Currency::new` gives an `Option`, and 0 or 1000 is refused in text
and JSON too (an optional currency of an answer is then `None`). A code in the range that is not in
the table is still a valid `Currency`; withdrawn ISO codes stay as
`#[deprecated]` constants so old statements decode.

<!-- example: monobank/money#decimals -->
```rust
// Not every currency has two decimals: the yen has none, the Bahraini dinar three.
assert_eq!(Money::parse_major("1250", Currency::JPY)?.minor(), 1250);
assert_eq!(Currency::BHD.decimals(), 3);
```

Sum with `checked_add` (also `checked_sub`, `checked_mul`): overflow and mixed currencies are errors,
never a wrong number. Keep one total per `Currency`.

<!-- example: monobank/money#totals -->
```rust
// One total per currency. `checked_add` fails on overflow and on mixed currencies,
// so a wrong total cannot happen quietly.
let rows = [
    Money::new(-12_550, Currency::UAH),
    Money::new(-400, Currency::USD),
    Money::new(-4_000, Currency::UAH),
];
let mut totals: HashMap<Currency, Money> = HashMap::new();
for row in rows {
    let total = totals
        .entry(row.currency())
        .or_insert_with(|| Money::new(0, row.currency()));
    *total = total.checked_add(row)?;
}
let uah = totals.get(&Currency::UAH).ok_or("no hryvnia total")?;
assert_eq!(uah.abs()?.to_string(), "165.50 UAH");
```

Converting between currencies needs a rate: `Rates::convert` in `monobank::personal`.
`Money`, `Currency` and `Mcc` are at the root of `monobank`; the rest is in `monobank::types`.

`Mcc::category` puts a merchant code into a `Category` for reports. Match with a wildcard arm:
groups can be added, and a code outside every group is `Category::Unknown`.

<!-- example: monobank/money#category -->
```rust
// Merchant codes (MCC) fall into groups for reports. A match needs a wildcard arm:
// groups may be added.
let group = match Mcc::new(5411).category() {
    Category::Groceries => "groceries",
    _ => "something else",
};
assert_eq!(group, "groceries");
```

In a statement row, `amount` and `balance` are in the account's currency (take it from the account:
`amount_in`), and `operation_amount()` is in the operation's currency. See `personal.md`.
