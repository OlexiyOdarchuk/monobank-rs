//! Money and currencies: whole minor units, no floats.
//!
//! ```sh
//! cargo run -p monobank --example money
//! ```
//!
//! Needs no network. Every claim below is an `assert`, so running it checks them.

use std::collections::HashMap;

use monobank::types::{Category, MoneyError};
use monobank::{Currency, Mcc, Money};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    // region: minor_units
    // The bank sends 12550 for 125.50 hryvnias: whole minor units (kopiyky), as an
    // integer. The currency travels next to it, as an ISO 4217 number (980).
    let balance = Money::new(12_550, Currency::UAH);
    assert_eq!(balance.to_string(), "125.50 UAH");
    assert_eq!(Currency::new(980), Some(Currency::UAH));
    // A code is from 1 to 999; any other number is no currency.
    assert_eq!(Currency::new(0), None);
    // endregion

    // region: parse
    // An amount typed by a person is read digit by digit, never through a float.
    let price = Money::parse_major("149.99", Currency::UAH)?;
    assert_eq!(price.minor(), 14_999);
    // A digit that would be lost is an error, not a silent rounding.
    assert!(Money::parse_major("1.505", Currency::UAH).is_err());
    // endregion

    // region: decimals
    // Not every currency has two decimals: the yen has none, the Bahraini dinar three.
    assert_eq!(Money::parse_major("1250", Currency::JPY)?.minor(), 1250);
    assert_eq!(Currency::BHD.decimals(), 3);
    // endregion

    // region: totals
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
    // endregion

    // region: mismatch
    let mixed = Money::new(100, Currency::UAH).checked_add(Money::new(100, Currency::USD));
    assert!(matches!(mixed, Err(MoneyError::CurrencyMismatch { .. })));
    // endregion

    // region: category
    // Merchant codes (MCC) fall into groups for reports. A match needs a wildcard arm:
    // groups may be added.
    let group = match Mcc::new(5411).category() {
        Category::Groceries => "groceries",
        _ => "something else",
    };
    assert_eq!(group, "groceries");
    // endregion
    Ok(())
}
