//! Money, ISO 4217 currencies and MCC codes for the monobank SDK. No I/O.

mod currency;
mod mcc;
mod money;
#[cfg(feature = "serde")]
mod serde_impls;

pub use currency::{Currency, ParseCurrencyError};
pub use mcc::{Category, Mcc};
pub use money::{Money, MoneyError, ParseMoneyError};
