//! Money, ISO 4217 currencies and MCC codes for the monobank SDK. No I/O.
//!
//! The monobank APIs talk in small integers. An amount is a whole number of kopecks
//! (`"amount": 12550` is 125.50 UAH), a currency is an ISO 4217 number
//! (`"currencyCode": 980`), a merchant category is a four-digit code (`"mcc": 5411`).
//! Left as bare `i64` and `u16`, they are easy to confuse: hryvnias with kopecks (a
//! hundredfold error), a dollar amount with a hryvnia one, a currency with an MCC. This
//! crate gives each its own type:
//!
//! | Type | What it is | The bank's field |
//! |---|---|---|
//! | [`Currency`] | an ISO 4217 currency: number, alpha-3 name, decimals | `currencyCode`, `currencyCodeA`, `currencyCodeB` |
//! | [`Money`] | an amount in minor units and its currency | `amount`, `balance`, ... with the currency next to it |
//! | [`Mcc`] | a merchant category code | `mcc`, `originalMcc` |
//! | [`Category`] | a group of MCC codes for reports | (computed by [`Mcc::category`]) |
//!
//! There is no I/O, no async, and no dependency unless the `serde` feature is on. The
//! crate builds `no_std` with `alloc` (see [Features](#features)). The
//! API crates of the SDK (`monobank-personal`, `monobank-acquiring`, ...) are built on
//! these types and the `monobank` crate re-exports them, so most users meet them in
//! the fields of the bank's answers.
//!
//! # Currencies
//!
//! [`Currency`] wraps the number the bank sends. Every active ISO 4217 code is a
//! constant ([`Currency::UAH`], [`Currency::USD`], [`Currency::EUR`], ...). A code is a
//! number from 1 to 999. One that is not in the table is still a valid `Currency`, because
//! the bank may send it, so decoding never fails on an unfamiliar currency; 0 and numbers
//! above 999 are no currency anywhere: not in the constructor, in text or in JSON.
//!
//! ```
//! use monobank_types::Currency;
//!
//! assert_eq!(Currency::new(980), Some(Currency::UAH)); // from `"currencyCode": 980`
//! assert_eq!(Currency::UAH.to_string(), "UAH");
//! assert_eq!(Currency::UAH.decimals(), 2);
//! assert_eq!(Currency::new(0), None);
//!
//! // corp-api sends the currency as text, either way.
//! assert_eq!("UAH".parse::<Currency>(), Ok(Currency::UAH));
//! assert_eq!("980".parse::<Currency>(), Ok(Currency::UAH));
//!
//! // Not every currency has two decimals.
//! assert_eq!(Currency::JPY.decimals(), 0);
//! assert_eq!(Currency::BHD.decimals(), 3);
//! ```
//!
//! # Money
//!
//! [`Money`] is a number of minor units (`i64`) with a [`Currency`]. The bank's own
//! fields stay as they are on the wire (`amount: i64`, `currency_code: Currency`), and
//! the API crates add an accessor that gives a `Money`. Build one yourself with
//! [`Money::new`] or read an amount a person typed with [`Money::parse_major`].
//!
//! ```
//! use monobank_types::{Currency, Money};
//!
//! // A statement row: -12550 kopecks.
//! let spent = Money::new(-12550, Currency::UAH);
//! assert_eq!(spent.to_string(), "-125.50 UAH");
//! assert!(spent.is_negative());
//! assert_eq!(spent.abs()?.to_string(), "125.50 UAH");
//!
//! // An amount typed as 149.99 hryvnias, read without floats.
//! let price = Money::parse_major("149.99", Currency::UAH)?;
//! assert_eq!(price.minor(), 14999);
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! ## Arithmetic cannot go wrong quietly
//!
//! `checked_add`, `checked_sub` and `checked_mul` return a [`Result`]: a sum over a long
//! statement that overflows `i64` is an error, never a wrapped number, and adding two
//! currencies is an error, never a meaningless total. Sum a statement with `try_fold`:
//!
//! ```
//! use monobank_types::{Currency, Money, MoneyError};
//!
//! let rows = [
//!     Money::new(-12550, Currency::UAH),
//!     Money::new(-4000, Currency::UAH),
//!     Money::new(100_000, Currency::UAH),
//! ];
//! let total = rows
//!     .into_iter()
//!     .try_fold(Money::new(0, Currency::UAH), Money::checked_add)?;
//! assert_eq!(total.to_string(), "834.50 UAH");
//!
//! // Rows of another currency do not slip into the total.
//! let mixed = total.checked_add(Money::new(100, Currency::USD));
//! assert!(matches!(mixed, Err(MoneyError::CurrencyMismatch { .. })));
//! # Ok::<(), MoneyError>(())
//! ```
//!
//! To total several currencies, keep one total per [`Currency`] (it is `Hash` and
//! `Ord`). Converting between currencies needs a rate; that is
//! `Rates::convert` in `monobank-personal`, not part of this crate.
//!
//! ## No floats
//!
//! `Money` has no `f64` in it and no conversion to or from one. A float cannot hold
//! `0.10` exactly, and the errors add up over a statement. [`Money::parse_major`] reads
//! the digits as integers, and [`Display`](core::fmt::Display) writes them back with
//! the currency's decimals (`125.50 UAH`, `1250 JPY`, `1.250 BHD`), so the number in
//! `money.to_string()` read back with `parse_major` is the same `Money`, for every amount
//! including `i64::MIN`. If a chart needs a float, make it at the last step, where a rounding error does not
//! matter.
//!
//! # Merchant categories
//!
//! [`Mcc`] wraps the code and [`Mcc::category`] says which [`Category`] it belongs to, so
//! a report can say "groceries" and "fuel" instead of listing codes.
//!
//! ```
//! use monobank_types::{Category, Mcc};
//!
//! assert_eq!(Mcc::new(5411).category(), Category::Groceries);
//! assert_eq!(Mcc::new(5912).category(), Category::Health); // a pharmacy, not "Retail"
//! assert_eq!(Mcc::new(3700).category(), Category::Hotels); // lodging, not "Transport"
//! ```
//!
//! # Features
//!
//! - `std` (on by default): the standard library support of the dependencies (today
//!   `serde/std`). With it off the crate is `no_std` and needs only `alloc`, so it builds
//!   for a device (`riscv32imc-unknown-none-elf`, ESP32-C3):
//!   `monobank-types = { version = "...", default-features = false, features = ["serde"] }`.
//!   The types and their methods are the same either way.
//! - `serde` (off by default; the API crates turn it on): [`Currency`] and [`Mcc`]
//!   implement `Serialize` as a number and `Deserialize` from a number; [`Currency`] also
//!   reads `"UAH"` and `"980"`. [`Money`] has no impl on purpose: the bank never sends
//!   it as one object, so a struct that holds an amount keeps the two fields and builds
//!   the `Money` from them. A row of a statement, for example:
//!
//! ```
//! # #[cfg(feature = "serde")]
//! # fn main() -> Result<(), serde_json::Error> {
//! use monobank_types::{Category, Currency, Mcc, Money};
//! use serde::Deserialize;
//!
//! #[derive(Deserialize)]
//! struct Row {
//!     amount: i64,
//!     #[serde(rename = "currencyCode")]
//!     currency_code: Currency,
//!     mcc: Mcc,
//! }
//!
//! impl Row {
//!     fn amount(&self) -> Money {
//!         Money::new(self.amount, self.currency_code)
//!     }
//! }
//!
//! let row: Row = serde_json::from_str(r#"{"amount": -12550, "currencyCode": 980, "mcc": 5411}"#)?;
//! assert_eq!(row.amount().to_string(), "-125.50 UAH");
//! assert_eq!(row.mcc.category(), Category::Groceries);
//! # Ok(())
//! # }
//! # #[cfg(not(feature = "serde"))]
//! # fn main() {}
//! ```
//!
//! # Data source
//!
//! The currency table is ISO 4217 "list one" as published by SIX, the maintenance agency,
//! on 2026-09-17, plus the codes ISO has withdrawn since 2017-01 (`BGN`, `HRK`, ...),
//! which stay as `#[deprecated]` constants so that old statements still decode; the
//! policy is in the [`Currency`] docs. The merchant groups follow the Go SDK
//! ([go-monobank-sdk](https://github.com/OlexiyOdarchuk/go-monobank-sdk), `mcc`
//! package), not the whole of ISO 18245.

// Unconditionally, not only without `std`, so every build checks that the code needs no
// more than `alloc`. Unit tests use `std`.
#![cfg_attr(not(test), no_std)]
// docs.rs labels each item with the features it needs (see `[package.metadata.docs.rs]`).
#![cfg_attr(docsrs, feature(doc_cfg))]

extern crate alloc;

mod currency;
mod mcc;
mod money;
#[cfg(feature = "serde")]
mod serde_impls;

pub use currency::{Currency, CurrencyCodeError, ParseCurrencyError};
pub use mcc::{Category, Mcc};
pub use money::{Money, MoneyError, ParseMoneyError};
