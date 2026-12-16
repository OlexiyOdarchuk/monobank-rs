//! Money, ISO 4217 currencies and MCC codes for the monobank SDK. No I/O.

mod currency;

pub use currency::{Currency, ParseCurrencyError};
