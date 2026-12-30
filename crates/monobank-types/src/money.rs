//! Money: an amount in minor units with its currency.

use alloc::string::String;
use core::fmt::{self, Write as _};

use crate::Currency;

/// An amount of money: a whole number of minor units (kopecks, cents) and the currency.
///
/// The bank sends amounts as integers of minor units (`"amount": 12550` with
/// `"currencyCode": 980` is 125.50 UAH), and `Money` keeps them that way: an `i64` and a
/// [`Currency`]. There are no floats anywhere, so `0.10` is exactly ten kopecks and a
/// sum of statement rows has no rounding error.
///
/// What it guards against:
///
/// - Mixing units: `Money::new(12550, Currency::UAH)` says the 12550 are kopecks of the
///   hryvnia, not hryvnias or cents.
/// - Mixing currencies: adding hryvnias to dollars is an error
///   ([`MoneyError::CurrencyMismatch`]), never a number. Converting between currencies
///   needs a rate and is not done here.
/// - Overflow: `checked_*` return [`MoneyError::Overflow`] instead of wrapping.
///
/// The fields are private. A wire struct keeps the bank's two fields (`amount`,
/// `currency_code`) and builds a `Money` from them. `Money` has no serde impl on purpose,
/// because the bank never sends it as one object.
///
/// `Money` is `Copy`. It does not implement `Ord`: comparing amounts of different
/// currencies has no meaning, so compare [`minor`](Self::minor) values after checking
/// [`currency`](Self::currency).
///
/// # Examples
///
/// ```
/// use monobank_types::{Currency, Money};
///
/// // From the bank's integers.
/// let balance = Money::new(12550, Currency::UAH);
/// assert_eq!(balance.minor(), 12550);
/// assert_eq!(balance.to_string(), "125.50 UAH");
///
/// // From text a person typed, in integer maths.
/// let price = Money::parse_major("0.10", Currency::UAH)?;
/// assert_eq!(price.minor(), 10);
///
/// // Checked arithmetic: same currency only, no wrapping.
/// let total = balance.checked_add(price)?;
/// assert_eq!(total.to_string(), "125.60 UAH");
/// assert!(total.checked_add(Money::new(1, Currency::USD)).is_err());
///
/// // The number of decimals follows the currency.
/// assert_eq!(Money::new(1250, Currency::JPY).to_string(), "1250 JPY");
/// assert_eq!(Money::new(-5, Currency::UAH).to_string(), "-0.05 UAH");
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[doc(alias = "amount")]
#[doc(alias = "balance")]
pub struct Money {
    minor: i64,
    currency: Currency,
}

impl Money {
    /// An amount of `minor` minor units (kopecks, cents) in `currency`. Negative amounts
    /// are allowed: the bank reports spending as a negative amount.
    #[must_use]
    pub const fn new(minor: i64, currency: Currency) -> Self {
        Self { minor, currency }
    }

    /// The amount in minor units: `12550` for 125.50 UAH.
    #[must_use]
    pub const fn minor(self) -> i64 {
        self.minor
    }

    /// The currency of the amount.
    #[must_use]
    pub const fn currency(self) -> Currency {
        self.currency
    }

    /// Whether the amount is zero, in any currency.
    #[must_use]
    pub const fn is_zero(self) -> bool {
        self.minor == 0
    }

    /// Whether the amount is below zero (spending, in the bank's statements).
    #[must_use]
    pub const fn is_negative(self) -> bool {
        self.minor < 0
    }

    /// Reads an amount in major units (`"125.50"`, hryvnias and kopecks) into `Money`,
    /// in integer maths: `"0.10"` is exactly 10 kopecks.
    ///
    /// The text is an optional sign (`+` or `-`), digits, and optionally a point with
    /// digits after it. Up to [`Currency::decimals`] digits may follow the point (2 for
    /// UAH, 0 for JPY); fewer are padded (`"1.5"` is 150 kopecks). Digits beyond that are
    /// accepted only when they are all zeros (`"1.500"` is 1.50 UAH, `"100.0"` is 100
    /// JPY): a non-zero one (`"1.505"`) would lose a value, so it is an error and a typo
    /// cannot drop kopecks silently. The point is `.`, not `,`, and spaces are not
    /// accepted: this is meant for data, not for a person's free text.
    ///
    /// # Errors
    ///
    /// [`ParseMoneyError`]: `Empty` for `""`, `Invalid` for text that is not a decimal
    /// number (`"abc"`, `"1.2.3"`, `"-"`, `"."`, `"1,5"`), `TooManyDecimals` for a
    /// non-zero digit beyond the currency's decimals (`"1.505"` in UAH, `"12.5"` in JPY),
    /// and `Overflow` when the amount does not fit `i64` minor units.
    ///
    /// # Examples
    ///
    /// ```
    /// use monobank_types::{Currency, Money, ParseMoneyError};
    ///
    /// assert_eq!(Money::parse_major("149.99", Currency::UAH)?.minor(), 14999);
    /// assert_eq!(Money::parse_major("1.5", Currency::UAH)?.minor(), 150);
    /// assert_eq!(Money::parse_major("-3.5", Currency::UAH)?.minor(), -350);
    /// assert_eq!(Money::parse_major("1250", Currency::JPY)?.minor(), 1250);
    /// assert_eq!(Money::parse_major("1.250", Currency::BHD)?.minor(), 1250);
    ///
    /// // Extra digits are fine when they are zeros...
    /// assert_eq!(Money::parse_major("1.500", Currency::UAH)?.minor(), 150);
    /// assert_eq!(Money::parse_major("100.0", Currency::JPY)?.minor(), 100);
    /// // ...and an error when they would lose a value.
    /// assert_eq!(
    ///     Money::parse_major("1.505", Currency::UAH),
    ///     Err(ParseMoneyError::TooManyDecimals { max: 2 }),
    /// );
    ///
    /// assert_eq!(Money::parse_major("", Currency::UAH), Err(ParseMoneyError::Empty));
    /// assert_eq!(
    ///     Money::parse_major("92233720368547758.08", Currency::UAH),
    ///     Err(ParseMoneyError::Overflow),
    /// );
    /// # Ok::<(), ParseMoneyError>(())
    /// ```
    pub fn parse_major(text: &str, currency: Currency) -> Result<Self, ParseMoneyError> {
        if text.is_empty() {
            return Err(ParseMoneyError::Empty);
        }
        let (negative, unsigned) = match text.strip_prefix('-') {
            Some(rest) => (true, rest),
            None => (false, text.strip_prefix('+').unwrap_or(text)),
        };
        let (whole, fraction) = unsigned.split_once('.').unwrap_or((unsigned, ""));
        let all_digits = whole
            .bytes()
            .chain(fraction.bytes())
            .all(|b| b.is_ascii_digit());
        if !all_digits || (whole.is_empty() && fraction.is_empty()) {
            return Err(ParseMoneyError::Invalid);
        }
        let decimals = currency.decimals();
        // Digits past the currency's decimals must be zeros; they are then dropped. The
        // text is all ASCII digits by now, so a byte offset is a character offset.
        let (kept, extra) = fraction
            .split_at_checked(usize::from(decimals))
            .unwrap_or((fraction, ""));
        if extra.bytes().any(|b| b != b'0') {
            return Err(ParseMoneyError::TooManyDecimals { max: decimals });
        }
        let padding = usize::from(decimals).saturating_sub(kept.len());

        // One digit stream: the whole part, the fraction, zeros up to the currency's
        // decimals. The sum is built with the sign already applied (subtracting the
        // digits when negative), so `i64::MIN`, whose absolute value does not fit, still
        // parses: what `Display` prints, `parse_major` reads back.
        let digits = whole
            .bytes()
            .chain(kept.bytes())
            .chain(core::iter::repeat_n(b'0', padding));
        let mut minor: i64 = 0;
        for byte in digits {
            let digit = char::from(byte)
                .to_digit(10)
                .map(i64::from)
                .ok_or(ParseMoneyError::Invalid)?;
            let shifted = minor.checked_mul(10).ok_or(ParseMoneyError::Overflow)?;
            minor = if negative {
                shifted.checked_sub(digit)
            } else {
                shifted.checked_add(digit)
            }
            .ok_or(ParseMoneyError::Overflow)?;
        }
        Ok(Self { minor, currency })
    }

    /// The sum of two amounts of the same currency.
    ///
    /// # Errors
    ///
    /// [`MoneyError::CurrencyMismatch`] if the currencies differ (convert one first),
    /// [`MoneyError::Overflow`] if the sum does not fit `i64`.
    ///
    /// # Examples
    ///
    /// ```
    /// use monobank_types::{Currency, Money, MoneyError};
    ///
    /// let a = Money::new(100, Currency::UAH);
    /// let b = Money::new(250, Currency::UAH);
    /// assert_eq!(a.checked_add(b), Ok(Money::new(350, Currency::UAH)));
    ///
    /// let max = Money::new(i64::MAX, Currency::UAH);
    /// assert_eq!(max.checked_add(a), Err(MoneyError::Overflow));
    /// ```
    pub fn checked_add(self, other: Self) -> Result<Self, MoneyError> {
        self.same_currency(other)?;
        let minor = self
            .minor
            .checked_add(other.minor)
            .ok_or(MoneyError::Overflow)?;
        Ok(Self {
            minor,
            currency: self.currency,
        })
    }

    /// The difference of two amounts of the same currency.
    ///
    /// # Errors
    ///
    /// [`MoneyError::CurrencyMismatch`] if the currencies differ,
    /// [`MoneyError::Overflow`] if the difference does not fit `i64`.
    ///
    /// # Examples
    ///
    /// ```
    /// use monobank_types::{Currency, Money};
    ///
    /// let balance = Money::new(1000, Currency::UAH);
    /// let spent = Money::new(1250, Currency::UAH);
    /// assert_eq!(balance.checked_sub(spent), Ok(Money::new(-250, Currency::UAH)));
    /// ```
    pub fn checked_sub(self, other: Self) -> Result<Self, MoneyError> {
        self.same_currency(other)?;
        let minor = self
            .minor
            .checked_sub(other.minor)
            .ok_or(MoneyError::Overflow)?;
        Ok(Self {
            minor,
            currency: self.currency,
        })
    }

    /// The amount times a whole number ("ten items at this price").
    ///
    /// # Errors
    ///
    /// [`MoneyError::Overflow`] if the product does not fit `i64`.
    ///
    /// # Examples
    ///
    /// ```
    /// use monobank_types::{Currency, Money, MoneyError};
    ///
    /// let price = Money::new(14999, Currency::UAH);
    /// assert_eq!(price.checked_mul(3), Ok(Money::new(44997, Currency::UAH)));
    /// assert_eq!(price.checked_mul(-1), Ok(Money::new(-14999, Currency::UAH)));
    /// assert_eq!(price.checked_mul(i64::MAX), Err(MoneyError::Overflow));
    /// ```
    pub fn checked_mul(self, factor: i64) -> Result<Self, MoneyError> {
        let minor = self.minor.checked_mul(factor).ok_or(MoneyError::Overflow)?;
        Ok(Self {
            minor,
            currency: self.currency,
        })
    }

    /// The amount without its sign: the size of a spending, an absolute difference.
    ///
    /// # Errors
    ///
    /// [`MoneyError::Overflow`] for `i64::MIN` minor units, whose absolute value does not
    /// fit `i64`.
    ///
    /// # Examples
    ///
    /// ```
    /// use monobank_types::{Currency, Money, MoneyError};
    ///
    /// let spent = Money::new(-4200, Currency::UAH);
    /// assert_eq!(spent.abs(), Ok(Money::new(4200, Currency::UAH)));
    /// assert_eq!(Money::new(i64::MIN, Currency::UAH).abs(), Err(MoneyError::Overflow));
    /// ```
    pub fn abs(self) -> Result<Self, MoneyError> {
        let minor = self.minor.checked_abs().ok_or(MoneyError::Overflow)?;
        Ok(Self {
            minor,
            currency: self.currency,
        })
    }

    fn same_currency(self, other: Self) -> Result<(), MoneyError> {
        if self.currency == other.currency {
            Ok(())
        } else {
            Err(MoneyError::CurrencyMismatch {
                left: self.currency,
                right: other.currency,
            })
        }
    }
}

impl Money {
    /// Writes `125.50 UAH` to any writer, so `Display` can skip the allocation when no
    /// width is asked for.
    fn write_to(&self, out: &mut impl fmt::Write) -> fmt::Result {
        let decimals = u32::from(self.currency.decimals());
        // `unsigned_abs` keeps `i64::MIN` printable. The divisor cannot overflow: the
        // table has at most 4 decimals (a test checks it) and 10^19 fits u64.
        let divisor = 10_u64.checked_pow(decimals).unwrap_or(u64::MAX);
        let magnitude = self.minor.unsigned_abs();
        let sign = if self.minor < 0 { "-" } else { "" };
        let whole = magnitude / divisor;
        if decimals == 0 {
            write!(out, "{sign}{whole} {}", self.currency)
        } else {
            let fraction = magnitude % divisor;
            let width = usize::try_from(decimals).unwrap_or(0);
            write!(out, "{sign}{whole}.{fraction:0width$} {}", self.currency)
        }
    }
}

impl fmt::Display for Money {
    /// The amount in major units with the currency's decimals, then the currency:
    /// `125.50 UAH`, `-0.05 UAH`, `1250 JPY`, `1.250 BHD`. A currency that is not in the
    /// table is printed as its number (`12.50 7777`).
    ///
    /// [`Money::parse_major`] reads the number part back.
    ///
    /// Width, fill and alignment work as for a string (`{:>14}`, `{:*<14}`; the default
    /// is left-aligned). A precision (`{:.2}`) is ignored, not applied as a cut-off: the
    /// decimals come from the currency, and a cut-off would turn `125.50 UAH` into
    /// `12`.
    ///
    /// # Examples
    ///
    /// ```
    /// use monobank_types::{Currency, Money};
    ///
    /// let m = Money::new(12550, Currency::UAH);
    /// assert_eq!(format!("{m}"), "125.50 UAH");
    /// assert_eq!(format!("{m:>14}"), "    125.50 UAH");
    /// assert_eq!(format!("{m:.1}"), "125.50 UAH");
    /// ```
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Some(width) = f.width() else {
            return self.write_to(f);
        };
        let mut text = String::new();
        self.write_to(&mut text)?;
        let padding = width.saturating_sub(text.chars().count());
        let (before, after) = match f.align() {
            Some(fmt::Alignment::Right) => (padding, 0),
            Some(fmt::Alignment::Center) => (padding / 2, padding - padding / 2),
            Some(fmt::Alignment::Left) | None => (0, padding),
        };
        let fill = f.fill();
        for _ in 0..before {
            f.write_char(fill)?;
        }
        f.write_str(&text)?;
        for _ in 0..after {
            f.write_char(fill)?;
        }
        Ok(())
    }
}

/// Why arithmetic on [`Money`] failed.
///
/// Returned by [`Money::checked_add`], [`Money::checked_sub`], [`Money::checked_mul`] and
/// [`Money::abs`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum MoneyError {
    /// The result does not fit `i64` minor units.
    Overflow,
    /// The two amounts are in different currencies, so they cannot be added or
    /// subtracted. `left` is the currency of the amount the method was called on.
    CurrencyMismatch {
        /// The currency of the left-hand amount.
        left: Currency,
        /// The currency of the right-hand amount.
        right: Currency,
    },
}

impl fmt::Display for MoneyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Overflow => f.write_str("money arithmetic overflow"),
            Self::CurrencyMismatch { left, right } => {
                write!(f, "cannot combine amounts in {left} and {right}")
            }
        }
    }
}

impl core::error::Error for MoneyError {}

/// Why [`Money::parse_major`] could not read its text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum ParseMoneyError {
    /// The text is empty.
    Empty,
    /// The text is not a decimal number: a sign, digits, an optional point and digits.
    Invalid,
    /// A non-zero digit after the currency's decimals; `max` is the number of decimals.
    /// The digit is not dropped, so a typo cannot lose kopecks silently (extra zeros are
    /// fine: `"1.500"` in UAH).
    TooManyDecimals {
        /// The decimals of the currency: the most digits after the point that can be
        /// non-zero.
        max: u8,
    },
    /// The amount does not fit `i64` minor units.
    Overflow,
}

impl fmt::Display for ParseMoneyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Empty => f.write_str("empty amount"),
            Self::Invalid => f.write_str("not a decimal amount (expected like \"125.50\")"),
            Self::TooManyDecimals { max } => {
                write!(
                    f,
                    "non-zero digit after the first {max} decimals of this currency"
                )
            }
            Self::Overflow => f.write_str("amount too large"),
        }
    }
}

impl core::error::Error for ParseMoneyError {}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::currency::known;
    use proptest::prelude::*;

    const UAH: Currency = Currency::UAH;

    fn money(minor: i64) -> Money {
        Money::new(minor, UAH)
    }

    #[test]
    fn accessors() {
        let m = Money::new(-42, Currency::USD);
        assert_eq!(m.minor(), -42);
        assert_eq!(m.currency(), Currency::USD);
        assert!(m.is_negative());
        assert!(!m.is_zero());
        assert!(money(0).is_zero());
        assert!(!money(0).is_negative());
    }

    #[test]
    fn display_uses_the_currency_decimals() {
        assert_eq!(money(12550).to_string(), "125.50 UAH");
        assert_eq!(money(-5).to_string(), "-0.05 UAH");
        assert_eq!(money(0).to_string(), "0.00 UAH");
        assert_eq!(money(100).to_string(), "1.00 UAH");
        assert_eq!(money(5).to_string(), "0.05 UAH");
        assert_eq!(Money::new(1250, Currency::JPY).to_string(), "1250 JPY");
        assert_eq!(Money::new(-1, Currency::JPY).to_string(), "-1 JPY");
        assert_eq!(Money::new(1250, Currency::BHD).to_string(), "1.250 BHD");
        assert_eq!(Money::new(7, Currency::BHD).to_string(), "0.007 BHD");
        assert_eq!(Money::new(12345, Currency::CLF).to_string(), "1.2345 CLF");
        assert_eq!(
            Money::new(1250, Currency::new(7777)).to_string(),
            "12.50 7777"
        );
    }

    #[test]
    fn display_honours_width_fill_and_alignment_but_not_precision() {
        let m = money(12550); // "125.50 UAH" is 10 characters
        assert_eq!(format!("{m:>14}|"), "    125.50 UAH|");
        assert_eq!(format!("{m:<14}|"), "125.50 UAH    |");
        assert_eq!(format!("{m:14}|"), "125.50 UAH    |");
        assert_eq!(format!("{m:^14}|"), "  125.50 UAH  |");
        assert_eq!(format!("{m:^13}|"), " 125.50 UAH  |");
        assert_eq!(format!("{m:*>12}|"), "**125.50 UAH|");
        // Never cut: a width smaller than the text, or any precision, changes nothing.
        assert_eq!(format!("{m:>3}|"), "125.50 UAH|");
        assert_eq!(format!("{m:.2}"), "125.50 UAH");
        assert_eq!(format!("{m:>12.1}|"), "  125.50 UAH|");
        // Counts characters, not bytes: the number of an unknown currency is ASCII, but
        // the fill may not be.
        assert_eq!(format!("{m:·>12}|"), "··125.50 UAH|");
    }

    #[test]
    fn display_of_the_extremes() {
        assert_eq!(money(i64::MAX).to_string(), "92233720368547758.07 UAH");
        assert_eq!(money(i64::MIN).to_string(), "-92233720368547758.08 UAH");
        assert_eq!(
            Money::new(i64::MIN, Currency::JPY).to_string(),
            "-9223372036854775808 JPY"
        );
    }

    #[test]
    fn parse_major_accepts_the_usual_forms() {
        let cases = [
            ("42.00", UAH, 4200),
            ("149.99", UAH, 14999),
            ("0.10", UAH, 10),
            ("1.5", UAH, 150),
            ("-3.5", UAH, -350),
            ("+7", UAH, 700),
            ("100", UAH, 10000),
            ("0", UAH, 0),
            ("-0", UAH, 0),
            ("-0.00", UAH, 0),
            (".5", UAH, 50),
            (".0", Currency::JPY, 0),
            ("5.", UAH, 500),
            ("007.05", UAH, 705),
            ("1250", Currency::JPY, 1250),
            ("1250.", Currency::JPY, 1250),
            ("1.250", Currency::BHD, 1250),
            ("1.2", Currency::BHD, 1200),
            ("1.2345", Currency::CLF, 12345),
            ("12.50", Currency::new(7777), 1250),
            // Extra digits are fine when they are all zeros.
            ("1.500", UAH, 150),
            ("1.50000000000000000000", UAH, 150),
            ("0.000", UAH, 0),
            ("-2.000", UAH, -200),
            ("100.0", Currency::JPY, 100),
            ("100.000", Currency::JPY, 100),
            ("1.2500", Currency::BHD, 1250),
            ("1.23450", Currency::CLF, 12345),
        ];
        for (text, currency, minor) in cases {
            assert_eq!(
                Money::parse_major(text, currency),
                Ok(Money::new(minor, currency)),
                "{text:?} in {currency}"
            );
        }
    }

    #[test]
    fn parse_major_rejects_bad_text() {
        let cases = [
            ("", UAH, ParseMoneyError::Empty),
            ("abc", UAH, ParseMoneyError::Invalid),
            ("1.2.3", UAH, ParseMoneyError::Invalid),
            ("-", UAH, ParseMoneyError::Invalid),
            ("+", UAH, ParseMoneyError::Invalid),
            (".", UAH, ParseMoneyError::Invalid),
            (".", Currency::JPY, ParseMoneyError::Invalid),
            ("-.", UAH, ParseMoneyError::Invalid),
            ("--5", UAH, ParseMoneyError::Invalid),
            ("+-5", UAH, ParseMoneyError::Invalid),
            ("1,5", UAH, ParseMoneyError::Invalid),
            (" 1", UAH, ParseMoneyError::Invalid),
            ("1 ", UAH, ParseMoneyError::Invalid),
            ("1e2", UAH, ParseMoneyError::Invalid),
            ("1_000", UAH, ParseMoneyError::Invalid),
            ("125.50 UAH", UAH, ParseMoneyError::Invalid),
            ("٣", UAH, ParseMoneyError::Invalid),
            ("1.234", UAH, ParseMoneyError::TooManyDecimals { max: 2 }),
            ("1.505", UAH, ParseMoneyError::TooManyDecimals { max: 2 }),
            ("1.50001", UAH, ParseMoneyError::TooManyDecimals { max: 2 }),
            ("-1.501", UAH, ParseMoneyError::TooManyDecimals { max: 2 }),
            (
                "1.0000000000000000001",
                UAH,
                ParseMoneyError::TooManyDecimals { max: 2 },
            ),
            (
                "100.1",
                Currency::JPY,
                ParseMoneyError::TooManyDecimals { max: 0 },
            ),
            (
                "12.5",
                Currency::JPY,
                ParseMoneyError::TooManyDecimals { max: 0 },
            ),
            (
                "1.2345",
                Currency::BHD,
                ParseMoneyError::TooManyDecimals { max: 3 },
            ),
        ];
        for (text, currency, want) in cases {
            assert_eq!(
                Money::parse_major(text, currency),
                Err(want),
                "{text:?} in {currency}"
            );
        }
    }

    #[test]
    fn parse_major_overflow_and_the_extremes() {
        assert_eq!(
            Money::parse_major("99999999999999999999", UAH),
            Err(ParseMoneyError::Overflow)
        );
        assert_eq!(
            Money::parse_major("92233720368547758.07", UAH),
            Ok(money(i64::MAX))
        );
        assert_eq!(
            Money::parse_major("92233720368547758.08", UAH),
            Err(ParseMoneyError::Overflow)
        );
        assert_eq!(
            Money::parse_major("-92233720368547758.08", UAH),
            Ok(money(i64::MIN))
        );
        assert_eq!(
            Money::parse_major("-92233720368547758.09", UAH),
            Err(ParseMoneyError::Overflow)
        );
        // Bad text wins over a size problem earlier in the text.
        assert_eq!(
            Money::parse_major("99999999999999999999x", UAH),
            Err(ParseMoneyError::Invalid)
        );
        // Long runs of zeros are not an overflow.
        let zeros = format!("{}1.5", "0".repeat(500));
        assert_eq!(Money::parse_major(&zeros, UAH), Ok(money(150)));
    }

    #[test]
    fn add_sub_mul_basics() {
        assert_eq!(money(100).checked_add(money(250)), Ok(money(350)));
        assert_eq!(money(100).checked_sub(money(250)), Ok(money(-150)));
        assert_eq!(money(100).checked_mul(3), Ok(money(300)));
        assert_eq!(money(100).checked_mul(0), Ok(money(0)));
        assert_eq!(money(0).checked_mul(i64::MIN), Ok(money(0)));
        assert_eq!(money(-7).abs(), Ok(money(7)));
        assert_eq!(money(7).abs(), Ok(money(7)));
        assert_eq!(money(i64::MAX).abs(), Ok(money(i64::MAX)));
    }

    #[test]
    fn overflow_is_an_error_at_the_edges() {
        assert_eq!(
            money(i64::MAX).checked_add(money(1)),
            Err(MoneyError::Overflow)
        );
        assert_eq!(
            money(i64::MIN).checked_add(money(-1)),
            Err(MoneyError::Overflow)
        );
        assert_eq!(
            money(i64::MIN).checked_sub(money(1)),
            Err(MoneyError::Overflow)
        );
        assert_eq!(
            money(i64::MAX).checked_sub(money(-1)),
            Err(MoneyError::Overflow)
        );
        assert_eq!(money(i64::MIN).checked_mul(-1), Err(MoneyError::Overflow));
        assert_eq!(money(-1).checked_mul(i64::MIN), Err(MoneyError::Overflow));
        assert_eq!(money(i64::MAX).checked_mul(2), Err(MoneyError::Overflow));
        assert_eq!(money(i64::MIN).abs(), Err(MoneyError::Overflow));
        // The edges themselves are fine.
        assert_eq!(money(i64::MAX).checked_add(money(0)), Ok(money(i64::MAX)));
        assert_eq!(money(i64::MIN).checked_add(money(i64::MAX)), Ok(money(-1)));
        assert_eq!(money(-1).checked_mul(i64::MAX), Ok(money(-i64::MAX)));
    }

    #[test]
    fn different_currencies_do_not_mix() {
        let uah = money(100);
        let usd = Money::new(100, Currency::USD);
        let mismatch = MoneyError::CurrencyMismatch {
            left: Currency::UAH,
            right: Currency::USD,
        };
        assert_eq!(uah.checked_add(usd), Err(mismatch));
        assert_eq!(uah.checked_sub(usd), Err(mismatch));
        // The currency is checked before the size: this would overflow too.
        assert_eq!(
            money(i64::MAX).checked_add(Money::new(1, Currency::USD)),
            Err(mismatch)
        );
    }

    #[test]
    fn errors_are_readable() {
        assert_eq!(
            MoneyError::Overflow.to_string(),
            "money arithmetic overflow"
        );
        assert_eq!(
            MoneyError::CurrencyMismatch {
                left: Currency::UAH,
                right: Currency::new(7777),
            }
            .to_string(),
            "cannot combine amounts in UAH and 7777"
        );
        assert_eq!(
            ParseMoneyError::TooManyDecimals { max: 2 }.to_string(),
            "non-zero digit after the first 2 decimals of this currency"
        );
    }

    #[test]
    fn display_then_parse_round_trips_for_every_currency_at_the_edges() {
        let minors = [
            0,
            1,
            -1,
            5,
            -5,
            99,
            100,
            -100,
            12550,
            1_000_000_007,
            i64::MAX,
            i64::MIN,
            i64::MAX - 1,
            i64::MIN + 1,
        ];
        let others = [
            Currency::new(0),
            Currency::new(7777),
            Currency::new(u16::MAX),
        ];
        for currency in known().chain(others) {
            for minor in minors {
                let original = Money::new(minor, currency);
                assert_eq!(
                    Money::parse_major(&major_part(original), currency),
                    Ok(original),
                    "{original:?}"
                );
            }
        }
    }

    /// The text of `Display` without the trailing currency.
    fn major_part(money: Money) -> String {
        let shown = money.to_string();
        let (number, code) = shown.rsplit_once(' ').expect("amount and currency");
        assert_eq!(code, money.currency().to_string());
        number.to_owned()
    }

    /// `125.50` stays, `1250` becomes `1250.`: text that has a point to put digits after.
    fn with_point(number: &str) -> String {
        if number.contains('.') {
            number.to_owned()
        } else {
            format!("{number}.")
        }
    }

    fn any_currency() -> impl Strategy<Value = Currency> {
        prop_oneof![
            3 => proptest::sample::select(known().collect::<Vec<_>>()),
            1 => any::<u16>().prop_map(Currency::new),
        ]
    }

    proptest! {
        #[test]
        fn display_without_the_code_parses_back(minor in any::<i64>(), currency in any_currency()) {
            let original = Money::new(minor, currency);
            prop_assert_eq!(
                Money::parse_major(&major_part(original), currency),
                Ok(original)
            );
        }

        #[test]
        fn add_and_sub_are_inverse(a in any::<i64>(), b in any::<i64>()) {
            // Whenever `a + b` fits, taking `b` away gives `a` back; and the other way.
            if let Ok(sum) = money(a).checked_add(money(b)) {
                prop_assert_eq!(sum.checked_sub(money(b)), Ok(money(a)));
                prop_assert_eq!(sum.checked_sub(money(a)), Ok(money(b)));
            }
            if let Ok(difference) = money(a).checked_sub(money(b)) {
                prop_assert_eq!(difference.checked_add(money(b)), Ok(money(a)));
            }
        }

        #[test]
        fn add_is_commutative(a in any::<i64>(), b in any::<i64>()) {
            prop_assert_eq!(money(a).checked_add(money(b)), money(b).checked_add(money(a)));
        }

        #[test]
        fn results_match_exact_arithmetic_and_never_wrap(
            a in any::<i64>(),
            b in any::<i64>(),
        ) {
            let exact = |value: i128| {
                i64::try_from(value).map(money).map_err(|_| MoneyError::Overflow)
            };
            let (wide_a, wide_b) = (i128::from(a), i128::from(b));
            prop_assert_eq!(money(a).checked_add(money(b)), exact(wide_a + wide_b));
            prop_assert_eq!(money(a).checked_sub(money(b)), exact(wide_a - wide_b));
            prop_assert_eq!(money(a).checked_mul(b), exact(wide_a * wide_b));
            prop_assert_eq!(money(a).abs(), exact(wide_a.abs()));
        }

        #[test]
        fn different_currencies_never_combine(
            a in any::<i64>(),
            b in any::<i64>(),
            left in any::<u16>(),
            right in any::<u16>(),
        ) {
            prop_assume!(left != right);
            let x = Money::new(a, Currency::new(left));
            let y = Money::new(b, Currency::new(right));
            let mismatch = MoneyError::CurrencyMismatch {
                left: Currency::new(left),
                right: Currency::new(right),
            };
            prop_assert_eq!(x.checked_add(y), Err(mismatch));
            prop_assert_eq!(x.checked_sub(y), Err(mismatch));
        }

        #[test]
        fn parse_major_matches_exact_arithmetic(
            whole in 0_u64..=10_000_000_000_000_000_000,
            fraction in 0_u16..1000,
            negative in any::<bool>(),
            currency in any_currency(),
        ) {
            let decimals = usize::from(currency.decimals());
            let fraction_text = format!("{fraction:03}");
            // The first `decimals` digits of a 3-digit fraction (0..=3 digits).
            let digits = &fraction_text[..decimals.min(3)];
            let text = if digits.is_empty() {
                format!("{}{whole}", if negative { "-" } else { "" })
            } else {
                format!("{}{whole}.{digits}", if negative { "-" } else { "" })
            };
            let scale = 10_i128.pow(u32::from(currency.decimals()));
            let padded: i128 = if digits.is_empty() {
                0
            } else {
                let value: i128 = digits.parse().unwrap();
                value * 10_i128.pow(u32::try_from(decimals - digits.len()).unwrap())
            };
            let magnitude = i128::from(whole) * scale + padded;
            let want = if negative { -magnitude } else { magnitude };
            match i64::try_from(want) {
                Ok(minor) => prop_assert_eq!(
                    Money::parse_major(&text, currency),
                    Ok(Money::new(minor, currency))
                ),
                Err(_) => prop_assert_eq!(
                    Money::parse_major(&text, currency),
                    Err(ParseMoneyError::Overflow)
                ),
            }
        }

        #[test]
        fn extra_zero_decimals_change_nothing(
            minor in any::<i64>(),
            currency in any_currency(),
            zeros in 1_usize..8,
        ) {
            let original = Money::new(minor, currency);
            let text = with_point(&major_part(original)) + &"0".repeat(zeros);
            prop_assert_eq!(Money::parse_major(&text, currency), Ok(original));
        }

        #[test]
        fn a_non_zero_extra_decimal_is_an_error(
            minor in any::<i64>(),
            currency in any_currency(),
            zeros in 0_usize..4,
            digit in 1_u8..=9,
            tail in "[0-9]{0,4}",
        ) {
            let original = Money::new(minor, currency);
            let text = format!(
                "{}{}{digit}{tail}",
                with_point(&major_part(original)),
                "0".repeat(zeros),
            );
            prop_assert_eq!(
                Money::parse_major(&text, currency),
                Err(ParseMoneyError::TooManyDecimals { max: currency.decimals() })
            );
        }

        #[test]
        fn parse_major_never_panics(text in "\\PC{0,30}", currency in any_currency()) {
            let _ = Money::parse_major(&text, currency);
        }

        #[test]
        fn whatever_parses_prints_back_the_same_amount(
            text in "[+-]?[0-9]{0,22}(\\.[0-9]{0,5})?",
            currency in any_currency(),
        ) {
            if let Ok(parsed) = Money::parse_major(&text, currency) {
                prop_assert_eq!(
                    Money::parse_major(&major_part(parsed), currency),
                    Ok(parsed)
                );
            }
        }
    }
}
