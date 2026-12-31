//! The bank's exchange rates (`GET /bank/currency`) and conversion between currencies.

use crate::prelude::*;
use jiff::Timestamp;
use monobank_core::serde_helpers;
use monobank_types::{Currency, Money};
use serde::{Deserialize, Serialize};

/// One row of the bank's rate table: what one unit of currency A costs in currency B.
///
/// The bank gives either a buy and a sell rate (for the currencies it trades itself:
/// the dollar, the euro) or only a cross rate (for the others). The spec allows any
/// combination, so each rate is an `Option`.
///
/// Rates are per major unit (one dollar, one yen) and come as JSON numbers with up to
/// four decimals, read into `f64`. They are the only floats in the SDK: amounts stay
/// integers in [`Money`], and [`Rates::convert`] turns each rate into an integer of
/// 8 decimals before it computes anything.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
#[doc(alias = "CurrencyInfo")]
pub struct Rate {
    /// Currency A, the one priced (`currencyCodeA`): `840` (USD) in the USD/UAH row.
    pub currency_code_a: Currency,
    /// Currency B, the one the price is in (`currencyCodeB`): `980` (UAH) in the
    /// USD/UAH row.
    pub currency_code_b: Currency,
    /// When the bank set this rate (`date`, unix seconds); `None` if the row has no
    /// readable time.
    #[serde(
        default,
        serialize_with = "serde_helpers::unix_seconds_option::serialize",
        deserialize_with = "crate::wire::readable_seconds",
        skip_serializing_if = "Option::is_none"
    )]
    pub date: Option<Timestamp>,
    /// What the bank pays in B for one A, when you sell A (`rateBuy`).
    #[serde(
        default,
        deserialize_with = "crate::wire::readable",
        skip_serializing_if = "Option::is_none"
    )]
    pub rate_buy: Option<f64>,
    /// What the bank asks in B for one A, when you buy A (`rateSell`).
    #[serde(
        default,
        deserialize_with = "crate::wire::readable",
        skip_serializing_if = "Option::is_none"
    )]
    pub rate_sell: Option<f64>,
    /// One rate for both directions (`rateCross`), for pairs without a buy and a sell
    /// rate.
    #[serde(
        default,
        deserialize_with = "crate::wire::readable",
        skip_serializing_if = "Option::is_none"
    )]
    pub rate_cross: Option<f64>,
}

/// The bank's rate table, as [`PublicClient::rates`](crate::PublicClient::rates)
/// returns it: a list of [`Rate`] rows.
///
/// `Serialize` writes the SDK's JSON form (here the same as the bank's), which
/// `Deserialize` reads back, so the table can be cached. The bank updates the
/// table at most once in 5 minutes.
///
/// A runnable program, `cargo run -p monobank --example rates -- 100 USD`, prints the
/// dollar and euro rows and converts an amount from the command line:
/// [`examples/rates.rs`](https://github.com/OlexiyOdarchuk/monobank-rs/blob/main/crates/monobank/examples/rates.rs).
///
/// ```
/// use monobank_personal::{Currency, Rates};
///
/// let rates: Rates = serde_json::from_str(
///     r#"[{"currencyCodeA":840,"currencyCodeB":980,"date":1552392228,"rateBuy":41.5,"rateSell":42.0}]"#,
/// )?;
/// let usd = rates.pair(Currency::USD, Currency::UAH).ok_or("no USD/UAH row")?;
/// assert_eq!(usd.rate_sell, Some(42.0));
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Rates(Vec<Rate>);

impl Rates {
    /// The rows, in the bank's order.
    #[must_use]
    pub fn as_slice(&self) -> &[Rate] {
        &self.0
    }

    /// The rows, in the bank's order.
    pub fn iter(&self) -> core::slice::Iter<'_, Rate> {
        self.0.iter()
    }

    /// The number of rows.
    #[must_use]
    pub fn len(&self) -> usize {
        self.0.len()
    }

    /// Whether the table has no rows.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// The first row that prices `a` in `b` (`currencyCodeA == a`,
    /// `currencyCodeB == b`). The bank quotes most currencies in hryvnias, so ask for
    /// `pair(Currency::USD, Currency::UAH)`, not the other way round.
    #[must_use]
    pub fn pair(&self, a: Currency, b: Currency) -> Option<&Rate> {
        self.0
            .iter()
            .find(|row| row.currency_code_a == a && row.currency_code_b == b)
    }

    /// Converts `amount` into the currency `to`, at the rate the bank would exchange it.
    ///
    /// The rules, in order:
    ///
    /// 1. The same currency: `amount` as it is.
    /// 2. A row for the pair, in either direction. From A to B the amount is multiplied
    ///    by `rateBuy` (you sell A, the bank buys it); from B to A it is divided by
    ///    `rateSell` (you buy A, the bank sells it). Without that rate (absent or zero)
    ///    `rateCross` is used. A row with no usable rate is skipped, and the next row
    ///    for the pair is tried. A negative rate is an error, not an absent one: the
    ///    row's data is wrong.
    /// 3. No row for the pair, or none with a usable rate, and neither currency is the
    ///    hryvnia: through the hryvnia, `amount` to UAH by rule 2, then UAH to `to`.
    ///
    /// Rates are per major unit, so the decimals of both currencies count: 100 yen
    /// (0 decimals) at 0.2824 is 28.24 hryvnias (2824 kopecks). The result is rounded
    /// once, at the end, to the nearest minor unit, halves away from zero (as
    /// go-monobank-sdk means to). The arithmetic is exact: each rate is read to 8
    /// decimals as an integer, and the amount is computed as a fraction of integers.
    ///
    /// # Errors
    ///
    /// - [`ConvertError::NoRate`] if the table has no usable rate for the pair, neither
    ///   directly nor through the hryvnia.
    /// - [`ConvertError::NegativeRate`] if the rate to use is below zero.
    /// - [`ConvertError::Overflow`] if the result does not fit `i64` minor units (or,
    ///   for amounts near the limits of `i64`, the exact computation outgrows `i128`).
    ///
    /// # Examples
    ///
    /// ```
    /// use monobank_personal::{Currency, Money, Rates};
    ///
    /// let rates: Rates = serde_json::from_str(
    ///     r#"[
    ///         {"currencyCodeA":840,"currencyCodeB":980,"date":1552392228,"rateBuy":41.5,"rateSell":42.0},
    ///         {"currencyCodeA":826,"currencyCodeB":980,"date":1552392228,"rateCross":50.0}
    ///     ]"#,
    /// )?;
    ///
    /// // Selling 100 dollars: the bank buys them at 41.50.
    /// let uah = rates.convert(Money::new(100_00, Currency::USD), Currency::UAH)?;
    /// assert_eq!(uah, Money::new(4150_00, Currency::UAH));
    ///
    /// // Buying dollars for 42 hryvnias: the bank sells them at 42.00.
    /// let usd = rates.convert(Money::new(42_00, Currency::UAH), Currency::USD)?;
    /// assert_eq!(usd, Money::new(1_00, Currency::USD));
    ///
    /// // Pounds to dollars: no direct row, so through the hryvnia (50.00, then 42.00).
    /// let usd = rates.convert(Money::new(84_00, Currency::GBP), Currency::USD)?;
    /// assert_eq!(usd, Money::new(100_00, Currency::USD));
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn convert(&self, amount: Money, to: Currency) -> Result<Money, ConvertError> {
        let from = amount.currency();
        if from == to {
            return Ok(amount);
        }
        let no_rate = ConvertError::NoRate { from, to };
        let (first, second) = match self.leg(from, to)? {
            Some(leg) => (leg, None),
            None if from != Currency::UAH && to != Currency::UAH => {
                let to_uah = self.leg(from, Currency::UAH)?.ok_or(no_rate)?;
                let from_uah = self.leg(Currency::UAH, to)?.ok_or(no_rate)?;
                (to_uah, Some(from_uah))
            }
            None => return Err(no_rate),
        };
        let minor = scale(amount.minor(), first, second, from, to)?;
        Ok(Money::new(minor, to))
    }

    /// The first usable rate from `from` to `to`, by rule 2 of `convert`.
    fn leg(&self, from: Currency, to: Currency) -> Result<Option<Leg>, ConvertError> {
        for row in &self.0 {
            let (rate, leg): (_, fn(i128) -> Leg) =
                if row.currency_code_a == from && row.currency_code_b == to {
                    (row.rate_buy, Leg::Times)
                } else if row.currency_code_a == to && row.currency_code_b == from {
                    (row.rate_sell, Leg::DividedBy)
                } else {
                    continue;
                };
            for rate in [rate, row.rate_cross] {
                if rate.is_some_and(|rate| rate < 0.0) {
                    return Err(ConvertError::NegativeRate { from, to });
                }
                if let Some(rate) = usable(rate) {
                    return Ok(Some(leg(rate)));
                }
            }
        }
        Ok(None)
    }
}

impl<'a> IntoIterator for &'a Rates {
    type Item = &'a Rate;
    type IntoIter = core::slice::Iter<'a, Rate>;

    fn into_iter(self) -> Self::IntoIter {
        self.0.iter()
    }
}

impl IntoIterator for Rates {
    type Item = Rate;
    type IntoIter = vec::IntoIter<Rate>;

    fn into_iter(self) -> Self::IntoIter {
        self.0.into_iter()
    }
}

/// Why [`Rates::convert`] could not convert.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, thiserror::Error)]
#[non_exhaustive]
pub enum ConvertError {
    /// The table has no usable rate between the two currencies, neither directly nor
    /// through the hryvnia.
    #[error("no exchange rate from {from} to {to}")]
    NoRate {
        /// The currency of the amount.
        from: Currency,
        /// The currency asked for.
        to: Currency,
    },
    /// The bank's row for the pair has a rate below zero where the conversion needs it.
    #[error("the exchange rate from {from} to {to} is negative")]
    NegativeRate {
        /// The currency to convert from, the hryvnia in the second step through it.
        from: Currency,
        /// The currency to convert to, the hryvnia in the first step through it.
        to: Currency,
    },
    /// The converted amount does not fit `i64` minor units.
    #[error("the converted amount does not fit i64 minor units")]
    Overflow,
}

/// One exchange: multiply by a rate (A to B) or divide by it (B to A). The rate is in
/// units of `RATE_SCALE`: 41.5 is `4_150_000_000`.
#[derive(Debug, Clone, Copy)]
enum Leg {
    Times(i128),
    DividedBy(i128),
}

/// Rates are read to 8 decimals; the bank sends at most 4.
const RATE_SCALE: i128 = 100_000_000;

/// A rate that can be used, as an integer of `RATE_SCALE` units: present, finite and
/// above zero. The bank sends `0` for a rate it does not quote (go-monobank-sdk saw it
/// for less liquid pairs).
///
/// The float is only read here: `0.2825` is `0.28249999…` in `f64`, and multiplying
/// amounts by it would round some halves the wrong way. Rounded to 8 decimals it is
/// exactly `28_250_000`, and the rest of the conversion is integer arithmetic.
#[allow(
    clippy::float_arithmetic,
    clippy::cast_possible_truncation,
    reason = "the bank's rates are floats; the scaled value is range-checked before the cast"
)]
fn usable(rate: Option<f64>) -> Option<i128> {
    // Far above any exchange rate, and far below the range of i128.
    const MAX_SCALED: f64 = 1e30;
    let scaled = round(rate? * 1e8);
    (1.0..=MAX_SCALED)
        .contains(&scaled)
        .then_some(scaled as i128)
}

/// `f64::round`, which `core` lacks: halves away from zero.
#[cfg(feature = "std")]
fn round(x: f64) -> f64 {
    x.round()
}

/// `f64::round` without `std`, for the values [`usable`] keeps (from 1 to 1e30) and the
/// ones it refuses (below 1, NaN). At 2^52 and above every `f64` is a whole number.
#[cfg(any(not(feature = "std"), test))]
#[allow(
    clippy::float_arithmetic,
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    reason = "below 2^52 the value fits an i64, and the whole part of it is exact in f64"
)]
fn round_without_std(x: f64) -> f64 {
    const WHOLE: f64 = 4_503_599_627_370_496.0; // 2^52
    if x.is_nan() || x >= WHOLE || x <= -WHOLE {
        return x;
    }
    let whole = x as i64 as f64;
    let rest = x - whole;
    let rounded = if rest >= 0.5 {
        whole + 1.0
    } else if rest <= -0.5 {
        whole - 1.0
    } else {
        whole
    };
    // `-0.4` rounds to `-0.0`, as `f64::round` gives it.
    if rounded == 0.0 && x.is_sign_negative() {
        -0.0
    } else {
        rounded
    }
}

#[cfg(not(feature = "std"))]
fn round(x: f64) -> f64 {
    round_without_std(x)
}

/// `minor` of `from` through the legs, shifted to the decimals of `to`, rounded once,
/// halves away from zero. Exact: a fraction of integers, divided at the end.
fn scale(
    minor: i64,
    first: Leg,
    second: Option<Leg>,
    from: Currency,
    to: Currency,
) -> Result<i64, ConvertError> {
    let shift = i32::from(to.decimals()) - i32::from(from.decimals());
    let power = 10_i128.pow(shift.unsigned_abs());
    let (mut num, mut den) = if shift >= 0 {
        (i128::from(minor) * power, 1)
    } else {
        (i128::from(minor), power)
    };
    for leg in core::iter::once(first).chain(second) {
        let (times, over) = match leg {
            Leg::Times(rate) => (rate, RATE_SCALE),
            Leg::DividedBy(rate) => (RATE_SCALE, rate),
        };
        num = num.checked_mul(times).ok_or(ConvertError::Overflow)?;
        den = den.checked_mul(over).ok_or(ConvertError::Overflow)?;
        let common = gcd(num.unsigned_abs(), den.unsigned_abs());
        if common > 1 {
            let common = i128::try_from(common).map_err(|_| ConvertError::Overflow)?;
            num /= common;
            den /= common;
        }
    }
    let quotient = num / den;
    let remainder = (num % den).unsigned_abs();
    // `den` is positive; a remainder of at least half rounds away from zero.
    let twice = remainder.checked_mul(2).ok_or(ConvertError::Overflow)?;
    let rounded = if twice >= den.unsigned_abs() {
        quotient + num.signum()
    } else {
        quotient
    };
    i64::try_from(rounded).map_err(|_| ConvertError::Overflow)
}

/// The greatest common divisor (Euclid); `gcd(0, d)` is `d`.
fn gcd(mut a: u128, mut b: u128) -> u128 {
    while b != 0 {
        (a, b) = (b, a % b);
    }
    a
}

#[cfg(test)]
mod tests {

    /// The rounding of builds without `std` is `f64::round`: halves away from zero, and
    /// exact at the edges of `usable`.
    #[test]
    fn rounding_without_std_is_f64_round() {
        for x in [
            0.0,
            0.49999999999999994,
            0.5,
            1.5,
            2.5,
            -0.5,
            -1.5,
            28_249_999.999_999_996,
            1e30,
            4_503_599_627_370_495.5,
            4_503_599_627_370_497.0,
            f64::INFINITY,
            f64::NEG_INFINITY,
            f64::MAX,
            f64::MIN_POSITIVE,
        ] {
            assert_eq!(round_without_std(x).to_bits(), x.round().to_bits(), "{x}");
        }
        assert!(round_without_std(f64::NAN).is_nan());
    }

    proptest::proptest! {
        #[test]
        fn rounding_without_std_matches_any_float(x in proptest::num::f64::ANY) {
            let (ours, std) = (round_without_std(x), x.round());
            proptest::prop_assert!(ours.to_bits() == std.to_bits() || (ours.is_nan() && std.is_nan()), "{x}");
        }
    }
    use super::*;

    const UAH: Currency = Currency::UAH;
    const USD: Currency = Currency::USD;
    const EUR: Currency = Currency::EUR;
    const GBP: Currency = Currency::GBP;
    const JPY: Currency = Currency::JPY;
    const PLN: Currency = Currency::PLN;

    fn row(a: u16, b: u16, buy: Option<f64>, sell: Option<f64>, cross: Option<f64>) -> Rate {
        Rate {
            currency_code_a: Currency::new(a).unwrap(),
            currency_code_b: Currency::new(b).unwrap(),
            date: Timestamp::from_second(1_552_392_228).ok(),
            rate_buy: buy,
            rate_sell: sell,
            rate_cross: cross,
        }
    }

    /// The table of go-monobank-sdk's tests: USD/UAH with buy and sell, EUR/UAH cross
    /// only.
    fn go_rates() -> Rates {
        Rates(vec![
            row(840, 980, Some(40.0), Some(42.0), None),
            row(978, 980, None, None, Some(45.0)),
        ])
    }

    fn convert(rates: &Rates, minor: i64, from: Currency, to: Currency) -> Money {
        rates.convert(Money::new(minor, from), to).unwrap()
    }

    #[test]
    fn same_currency_is_unchanged() {
        let m = Money::new(1000, UAH);
        assert_eq!(go_rates().convert(m, UAH), Ok(m));
        // Even with an empty table.
        assert_eq!(Rates::default().convert(m, UAH), Ok(m));
    }

    #[test]
    fn direct_pair_uses_buy_from_a_and_sell_to_a() {
        let rates = go_rates();
        // 1 USD sold: the bank buys at 40.
        assert_eq!(convert(&rates, 100, USD, UAH), Money::new(4000, UAH));
        // 42 UAH for dollars: the bank sells at 42.
        assert_eq!(convert(&rates, 4200, UAH, USD), Money::new(100, USD));
    }

    #[test]
    fn buy_and_sell_side_with_a_real_spread() {
        let rates = Rates(vec![row(840, 980, Some(41.5), Some(42.0), None)]);
        assert_eq!(convert(&rates, 10000, USD, UAH).minor(), 415_000);
        assert_eq!(convert(&rates, 4200, UAH, USD).minor(), 100);
        assert_eq!(convert(&rates, 100, USD, UAH).minor(), 4150);
    }

    #[test]
    fn cross_rate_when_no_buy_or_sell() {
        let rates = go_rates();
        assert_eq!(convert(&rates, 100, EUR, UAH), Money::new(4500, UAH));
        assert_eq!(convert(&rates, 4500, UAH, EUR), Money::new(100, EUR));
        // Buy given but zero, sell missing: cross for both directions.
        let rates = Rates(vec![row(840, 980, Some(0.0), None, Some(41.0))]);
        assert_eq!(convert(&rates, 100, USD, UAH).minor(), 4100);
        assert_eq!(convert(&rates, 4100, UAH, USD).minor(), 100);
    }

    #[test]
    fn through_the_hryvnia_both_ways() {
        // GBP has only a cross rate to UAH, USD buy/sell; no GBP/USD row.
        let rates = Rates(vec![
            row(840, 980, Some(40.0), Some(50.0), None),
            row(826, 980, None, None, Some(60.0)),
        ]);
        // 10 GBP -> 600 UAH -> 600 / 50 (the bank sells dollars) = 12 USD.
        assert_eq!(convert(&rates, 1000, GBP, USD), Money::new(1200, USD));
        // 12 USD -> 480 UAH (the bank buys dollars at 40) -> 480 / 60 = 8 GBP.
        assert_eq!(convert(&rates, 1200, USD, GBP), Money::new(800, GBP));
    }

    #[test]
    fn direct_pair_wins_over_the_hryvnia() {
        let rates = Rates(vec![
            row(840, 980, Some(40.0), Some(42.0), None),
            row(978, 980, Some(44.0), Some(46.0), None),
            row(978, 840, Some(1.07), Some(1.08), None),
        ]);
        // 100 EUR sold for dollars: EUR/USD buy 1.07, not 44 / 42.
        assert_eq!(convert(&rates, 10000, EUR, USD).minor(), 10700);
        // 108 USD for euros: EUR/USD sell 1.08.
        assert_eq!(convert(&rates, 10800, USD, EUR).minor(), 10000);
    }

    #[test]
    fn missing_pair_is_an_error() {
        let err = go_rates().convert(Money::new(100, GBP), PLN);
        assert_eq!(err, Err(ConvertError::NoRate { from: GBP, to: PLN }));
        // One leg through the hryvnia is not enough.
        let err = go_rates().convert(Money::new(100, USD), PLN);
        assert_eq!(err, Err(ConvertError::NoRate { from: USD, to: PLN }));
        let err = go_rates().convert(Money::new(100, UAH), PLN);
        assert_eq!(err, Err(ConvertError::NoRate { from: UAH, to: PLN }));
        assert_eq!(
            err.unwrap_err().to_string(),
            "no exchange rate from UAH to PLN"
        );
    }

    #[test]
    fn rows_without_a_usable_rate_are_skipped() {
        let rates = Rates(vec![
            row(840, 980, Some(0.0), Some(0.0), Some(0.0)),
            row(840, 980, None, None, None),
            row(840, 980, Some(40.0), Some(42.0), None),
        ]);
        assert_eq!(convert(&rates, 4200, UAH, USD).minor(), 100);
        assert_eq!(convert(&rates, 100, USD, UAH).minor(), 4000);
        let only_zero = Rates(vec![row(840, 980, Some(0.0), Some(0.0), Some(0.0))]);
        assert!(only_zero.convert(Money::new(1, USD), UAH).is_err());
    }

    #[test]
    fn a_negative_rate_is_an_error_not_an_absent_one() {
        let error = |from, to| Err(ConvertError::NegativeRate { from, to });
        // Buy, sell and cross, each where the direction needs it; the rest is unread.
        let rates = Rates(vec![
            row(840, 980, Some(-40.0), Some(42.0), Some(30.0)),
            row(978, 980, Some(45.0), Some(-46.0), Some(30.0)),
            row(826, 980, None, Some(0.0), Some(-0.001)),
        ]);
        let one = |currency| Money::new(100, currency);
        assert_eq!(rates.convert(one(USD), UAH), error(USD, UAH));
        assert_eq!(rates.convert(one(UAH), EUR), error(UAH, EUR));
        assert_eq!(rates.convert(one(GBP), UAH), error(GBP, UAH));
        assert_eq!(rates.convert(one(UAH), GBP), error(UAH, GBP));
        assert_eq!(convert(&rates, 42_00, UAH, USD), Money::new(1_00, USD));
        assert_eq!(convert(&rates, 1_00, EUR, UAH), Money::new(45_00, UAH));
        // Through the hryvnia, in either step.
        assert_eq!(rates.convert(one(USD), GBP), error(USD, UAH));
        assert_eq!(rates.convert(one(EUR), GBP), error(UAH, GBP));
        // A direct row that is wrong is not passed over for the hryvnia, nor for a later
        // row; a usable row before it is taken.
        let good = row(840, 980, Some(40.0), Some(42.0), None);
        let bad = row(840, 980, Some(-1.0), None, None);
        let first_bad = Rates(vec![bad.clone(), good.clone()]);
        assert_eq!(first_bad.convert(one(USD), UAH), error(USD, UAH));
        let first_good = Rates(vec![good, bad]);
        assert_eq!(convert(&first_good, 1_00, USD, UAH), Money::new(40_00, UAH));
    }

    #[test]
    fn rounds_once_halves_away_from_zero() {
        let rates = Rates(vec![row(840, 980, Some(42.5), Some(42.5), None)]);
        assert_eq!(convert(&rates, 100, USD, UAH).minor(), 4250);
        // 100 / 42.5 = 2.35 cents.
        assert_eq!(convert(&rates, 100, UAH, USD).minor(), 2);
        assert_eq!(convert(&rates, -100, UAH, USD).minor(), -2);
        // Exact halves: 1 cent at 2.5 is 2.5 kopecks.
        let rates = Rates(vec![row(840, 980, Some(2.5), Some(2.5), None)]);
        assert_eq!(convert(&rates, 1, USD, UAH).minor(), 3);
        assert_eq!(convert(&rates, -1, USD, UAH).minor(), -3);
        assert_eq!(convert(&rates, 3, USD, UAH).minor(), 8);
        // Through the hryvnia the middle amount is not rounded: 1 GBP cent at 0.6
        // is 0.6 kopecks, divided by 0.5 is 1.2 cents, so 1, not 2 (0.6 -> 1 -> 2).
        let rates = Rates(vec![
            row(826, 980, None, None, Some(0.6)),
            row(840, 980, None, None, Some(0.5)),
        ]);
        assert_eq!(convert(&rates, 1, GBP, USD).minor(), 1);
    }

    #[test]
    fn decimals_of_both_currencies_count() {
        let rates = Rates(vec![row(392, 980, None, None, Some(0.2824))]);
        // 100 yen (no decimals) = 28.24 UAH = 2824 kopecks.
        assert_eq!(convert(&rates, 100, JPY, UAH), Money::new(2824, UAH));
        // 28.24 UAH = 100 yen.
        assert_eq!(convert(&rates, 2824, UAH, JPY), Money::new(100, JPY));
        // Through the hryvnia: 1 dollar at 40 = 40 UAH = 141.64... yen -> 142.
        let rates = Rates(vec![
            row(392, 980, None, None, Some(0.2824)),
            row(840, 980, Some(40.0), Some(42.0), None),
        ]);
        assert_eq!(convert(&rates, 100, USD, JPY), Money::new(142, JPY));
    }

    #[test]
    fn halves_are_not_lost_to_float_error() {
        // 0.2825 is 0.28249999... in f64: 2 yen is exactly 56.5 kopecks.
        let rates = Rates(vec![row(392, 980, None, None, Some(0.2825))]);
        assert_eq!(convert(&rates, 2, JPY, UAH).minor(), 57);
        assert_eq!(convert(&rates, -2, JPY, UAH).minor(), -57);
        // 7 kopecks / 0.56 is exactly 12.5.
        let rates = Rates(vec![row(985, 980, None, Some(0.56), None)]);
        assert_eq!(convert(&rates, 7, UAH, PLN).minor(), 13);
        assert_eq!(convert(&rates, -7, UAH, PLN).minor(), -13);
    }

    /// `n / d` rounded to the nearest integer, halves away from zero; `d > 0`.
    fn div_round(n: i128, d: i128) -> i128 {
        let (q, r) = (n / d, n % d);
        if 2 * r.abs() >= d { q + n.signum() } else { q }
    }

    proptest::proptest! {
        /// Against exact decimal arithmetic: the rate has 4 decimals, as the bank's do.
        #[test]
        fn matches_exact_decimal_arithmetic(
            minor in -1_000_000_000_000_i64..1_000_000_000_000,
            rate in 1_i64..10_000_000,
        ) {
            // Read from text, as serde_json reads the bank's numbers.
            let r: f64 = format!("{}.{:04}", rate / 10_000, rate % 10_000).parse().unwrap();
            let rates = Rates(vec![
                row(840, 980, Some(r), Some(r), None),
                row(392, 980, None, None, Some(r)),
            ]);
            let (m, k) = (i128::from(minor), i128::from(rate));
            // USD to UAH: times the rate.
            proptest::prop_assert_eq!(
                i128::from(convert(&rates, minor, USD, UAH).minor()),
                div_round(m * k, 10_000)
            );
            // UAH to USD: divided by the rate.
            proptest::prop_assert_eq!(
                i128::from(convert(&rates, minor, UAH, USD).minor()),
                div_round(m * 10_000, k)
            );
            // JPY (no decimals) to UAH: times the rate and 100.
            proptest::prop_assert_eq!(
                i128::from(convert(&rates, minor, JPY, UAH).minor()),
                div_round(m * k * 100, 10_000)
            );
        }
    }

    #[test]
    fn overflow_is_an_error() {
        let rates = go_rates();
        let err = rates.convert(Money::new(i64::MAX, USD), UAH);
        assert_eq!(err, Err(ConvertError::Overflow));
        let err = rates.convert(Money::new(i64::MIN, USD), UAH);
        assert_eq!(err, Err(ConvertError::Overflow));
        // Shrinking by a rate stays in range.
        assert!(rates.convert(Money::new(i64::MIN, UAH), USD).is_ok());
    }

    #[test]
    fn decodes_and_writes_back_the_wire_form() {
        let json = r#"[{"currencyCodeA":840,"currencyCodeB":980,"date":1552392228,"rateSell":27.0,"rateBuy":27.2,"rateCross":27.1},{"currencyCodeA":978,"currencyCodeB":980,"date":1552392228,"rateCross":30.5}]"#;
        let rates: Rates = serde_json::from_str(json).unwrap();
        assert_eq!(rates.len(), 2);
        let usd = rates.pair(USD, UAH).unwrap();
        assert_eq!(usd.date.unwrap().as_second(), 1_552_392_228);
        assert_eq!(
            (usd.rate_buy, usd.rate_sell, usd.rate_cross),
            (Some(27.2), Some(27.0), Some(27.1))
        );
        assert_eq!(rates.pair(UAH, USD), None);
        let eur = rates.pair(EUR, UAH).unwrap();
        assert_eq!((eur.rate_buy, eur.rate_sell), (None, None));
        let back: Rates = serde_json::from_str(&serde_json::to_string(&rates).unwrap()).unwrap();
        assert_eq!(back, rates);
        assert!(
            !serde_json::to_string(&rates)
                .unwrap()
                .contains("\"rateBuy\":null")
        );
        assert_eq!(rates.iter().count(), 2);
        assert_eq!((&rates).into_iter().count(), 2);
        assert_eq!(rates.into_iter().count(), 2);
    }
}
