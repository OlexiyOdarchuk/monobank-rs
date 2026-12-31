//! A basket checked before it is sent: every line complete, its total right, and the
//! lines adding up to the invoice's amount.

use core::fmt;

use monobank_core::{Error, InvalidRequest};
use monobank_types::Money;

use crate::order::{BasketItem, Discount, MerchantPaymInfo};
use crate::prelude::*;

/// Builds the goods of an order (`basketOrder`) and checks them against the invoice's
/// amount before anything is sent.
///
/// The bank shows the basket on the payment page and, with a cash register (ПРРО)
/// connected, makes the fiscal receipt from it. A wrong basket is found late there: a
/// receipt that fails, or one with other sums than the payment. [`build`](Self::build)
/// checks what can be checked locally:
///
/// - every line has a name and a code (`code` is required for the receipt), a positive
///   quantity, and a price (`sum`) that is not negative (0 is a gift);
/// - every line's `total` is its quantity times its price: one you gave must be that
///   product rounded either way (the docs give no rounding rule, so neither way is
///   refused); one you did not give is filled in, rounded half up;
/// - the totals add up to the invoice's amount (the docs' example: `qty=2`,
///   `sum=2100`, `total=4200`, `amount=4200`), unless a line or the whole basket has a
///   discount or extra charge, whose effect on the amount the docs leave open.
///
/// All of it in integers: quantities are thousandths ([`Decimal`](crate::Decimal)) and
/// products are computed in 128 bits, so nothing is rounded twice or overflows.
///
/// ```
/// use monobank_acquiring::basket::Basket;
/// use monobank_acquiring::invoice::InvoiceRequest;
/// use monobank_acquiring::order::BasketItem;
/// use monobank_acquiring::{Currency, Decimal, Money};
///
/// let amount = Money::new(42_00 + 28_50, Currency::UAH);
/// let info = Basket::new()
///     .item(BasketItem::new("Табуретка", Decimal::from(2), 21_00, "stool-1").unit("шт."))
///     .item(BasketItem::new("Цвяхи", "0.285".parse()?, 100_00, "nails-kg").unit("кг"))
///     .build(amount)?
///     .reference("order-1042");
/// assert_eq!(info.basket_order[1].total, Some(28_50));
/// let request = InvoiceRequest::new(amount).merchant_paym_info(info);
/// # let _ = request;
/// # Ok::<(), Box<dyn core::error::Error>>(())
/// ```
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[must_use]
#[doc(alias = "basketOrder")]
pub struct Basket {
    items: Vec<BasketItem>,
    discounts: Vec<Discount>,
}

impl Basket {
    /// An empty basket.
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds a line (`basketOrder[]`).
    pub fn item(mut self, item: BasketItem) -> Self {
        self.items.push(item);
        self
    }

    /// Adds a discount or extra charge on the whole basket (`discounts` of
    /// `merchantPaymInfo`). With one, [`build`](Self::build) does not compare the
    /// totals with the amount.
    pub fn discount(mut self, discount: Discount) -> Self {
        self.discounts.push(discount);
        self
    }

    /// Checks the basket against the invoice's `amount` and gives the order data with
    /// it: the lines with their totals, and the basket's discounts. Add the rest
    /// (`reference`, `destination`, ...) with the setters of [`MerchantPaymInfo`].
    ///
    /// Only `amount`'s minor units are compared: the lines are in the invoice's
    /// currency.
    ///
    /// # Errors
    ///
    /// [`BasketError`] naming the first line (from 0) that is wrong and how, or the
    /// totals that do not add up to `amount`. It converts into
    /// [`Error::InvalidRequest`] for `?` in a function returning the SDK's `Result`.
    pub fn build(self, amount: Money) -> Result<MerchantPaymInfo, BasketError> {
        if self.items.is_empty() {
            return Err(BasketError::new(None, BasketProblem::Empty));
        }
        let mut items = Vec::with_capacity(self.items.len());
        let mut sum: i128 = 0;
        for (index, item) in self.items.into_iter().enumerate() {
            let item =
                checked_line(item).map_err(|problem| BasketError::new(Some(index), problem))?;
            sum += i128::from(item.total.unwrap_or(0));
            items.push(item);
        }
        let discounted =
            !self.discounts.is_empty() || items.iter().any(|item| !item.discounts.is_empty());
        if !discounted && sum != i128::from(amount.minor()) {
            return Err(BasketError::new(
                None,
                BasketProblem::AmountMismatch {
                    lines: sum,
                    amount: amount.minor(),
                },
            ));
        }
        let mut info = MerchantPaymInfo::new();
        info.basket_order = items;
        info.discounts = self.discounts;
        Ok(info)
    }
}

/// [`Basket::build`]'s checks for the lines of an order made without it. No line at all
/// is an order without a basket. Nothing is filled in: a line without a `total` may be
/// rounded either way, so the amount must lie between the two sums. An amount of 0 (a
/// card check) is not compared.
pub(crate) fn check(info: &MerchantPaymInfo, amount: i64) -> Result<(), BasketError> {
    let lines = &info.basket_order;
    let (mut least, mut most) = (0_i128, 0_i128);
    for (index, item) in lines.iter().enumerate() {
        let total = line_total(item).map_err(|problem| BasketError::new(Some(index), problem))?;
        least += item.total.map_or(total.floor, i128::from);
        most += item.total.map_or(total.ceil, i128::from);
    }
    let discounted =
        !info.discounts.is_empty() || lines.iter().any(|item| !item.discounts.is_empty());
    let amount_i128 = i128::from(amount);
    if lines.is_empty() || discounted || amount == 0 || (least..=most).contains(&amount_i128) {
        return Ok(());
    }
    let lines = if amount_i128 < least { least } else { most };
    Err(BasketError::new(
        None,
        BasketProblem::AmountMismatch { lines, amount },
    ))
}

/// Checks one line and fills in its total.
fn checked_line(mut item: BasketItem) -> Result<BasketItem, BasketProblem> {
    let total = line_total(&item)?;
    if item.total.is_none() {
        item.total = Some(total.half_up);
    }
    Ok(item)
}

/// `qty × sum` of a line, rounded each way.
struct LineTotal {
    floor: i128,
    ceil: i128,
    half_up: i64,
}

/// Checks one line, its own `total` included.
fn line_total(item: &BasketItem) -> Result<LineTotal, BasketProblem> {
    if item.name.trim().is_empty() {
        return Err(BasketProblem::NoName);
    }
    if item.code.trim().is_empty() {
        return Err(BasketProblem::NoCode);
    }
    if item.qty.is_zero() {
        return Err(BasketProblem::ZeroQuantity);
    }
    if item.sum < 0 {
        return Err(BasketProblem::NegativePrice);
    }
    // qty < 10^15 thousandths and sum < 2^63: the product fits in 128 bits.
    let exact = i128::from(item.qty.thousandths()) * i128::from(item.sum);
    let floor = exact / 1000;
    let ceil = floor + i128::from(exact % 1000 != 0);
    if let Some(total) = item.total.map(i128::from)
        && total != floor
        && total != ceil
    {
        return Err(BasketProblem::WrongTotal);
    }
    let half_up = i64::try_from((exact + 500) / 1000).map_err(|_| BasketProblem::TooLarge)?;
    Ok(LineTotal {
        floor,
        ceil,
        half_up,
    })
}

/// Why [`Basket::build`] refused a basket.
///
/// `Display` names the line by its place (from 0) and the problem, never a sum, name,
/// code or anything else from the basket. The sums of an amount that does not match are
/// in [`BasketProblem::AmountMismatch`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BasketError {
    line: Option<usize>,
    problem: BasketProblem,
}

impl BasketError {
    fn new(line: Option<usize>, problem: BasketProblem) -> Self {
        Self { line, problem }
    }

    /// The line that is wrong, from 0; `None` for a problem of the whole basket.
    #[must_use]
    pub fn line(&self) -> Option<usize> {
        self.line
    }

    /// What is wrong.
    #[must_use]
    pub fn problem(&self) -> &BasketProblem {
        &self.problem
    }
}

/// What is wrong with a basket; see [`BasketError`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum BasketProblem {
    /// The basket has no lines.
    Empty,
    /// The line's `name` is blank.
    NoName,
    /// The line's `code` is blank; the fiscal receipt needs it.
    NoCode,
    /// The line's `qty` is 0.
    ZeroQuantity,
    /// The line's `sum` (the price of one unit) is negative.
    NegativePrice,
    /// The line's `total` is neither `qty × sum` rounded down nor rounded up.
    WrongTotal,
    /// The line's `qty × sum` does not fit in an `i64` of minor units.
    TooLarge,
    /// The lines' totals do not add up to the invoice's amount.
    AmountMismatch {
        /// The sum of the lines' totals, in minor units.
        lines: i128,
        /// The invoice's amount, in minor units.
        amount: i64,
    },
}

impl fmt::Display for BasketError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("invalid basket: ")?;
        if let Some(line) = self.line {
            write!(f, "line {line}: ")?;
        }
        match &self.problem {
            BasketProblem::Empty => f.write_str("it has no lines"),
            BasketProblem::NoName => f.write_str("the name is blank"),
            BasketProblem::NoCode => f.write_str("the code is blank (the fiscal receipt needs it)"),
            BasketProblem::ZeroQuantity => f.write_str("the quantity is 0"),
            BasketProblem::NegativePrice => f.write_str("the price of a unit is negative"),
            BasketProblem::WrongTotal => f.write_str("the total is not quantity times price"),
            BasketProblem::TooLarge => f.write_str("quantity times price is too large"),
            BasketProblem::AmountMismatch { .. } => {
                f.write_str("the lines do not add up to the invoice's amount")
            }
        }
    }
}

impl core::error::Error for BasketError {}

impl From<BasketError> for Error {
    fn from(error: BasketError) -> Self {
        InvalidRequest::new(error.to_string()).into()
    }
}

#[cfg(test)]
mod tests {
    use monobank_types::Currency;
    use proptest::prelude::*;

    use super::*;
    use crate::Decimal;
    use crate::order::{DiscountMode, DiscountType};

    fn uah(minor: i64) -> Money {
        Money::new(minor, Currency::UAH)
    }

    fn line(qty: &str, sum: i64) -> BasketItem {
        BasketItem::new("Товар", qty.parse().unwrap(), sum, "code-1")
    }

    fn problem(basket: Basket, amount: i64) -> (Option<usize>, BasketProblem) {
        let error = basket.build(uah(amount)).unwrap_err();
        (error.line(), error.problem().clone())
    }

    /// An error text names the field and the line, never a value: the sums are in
    /// [`BasketProblem::AmountMismatch`] for a caller that wants them.
    #[test]
    fn the_mismatch_text_has_no_sums() {
        let error = BasketError::new(
            None,
            BasketProblem::AmountMismatch {
                lines: 12_345,
                amount: 67_890,
            },
        );
        assert_eq!(
            error.to_string(),
            "invalid basket: the lines do not add up to the invoice's amount"
        );
        assert!(!Error::from(error).to_string().contains(char::is_numeric));
    }

    #[test]
    fn the_docs_example() {
        let info = Basket::new()
            .item(BasketItem::new(
                "Табуретка",
                Decimal::from(2),
                2100,
                "d21da1c4",
            ))
            .build(uah(4200))
            .unwrap();
        assert_eq!(info.basket_order[0].total, Some(4200));
    }

    #[test]
    fn totals_round_half_up_where_float_maths_did_not() {
        // go-monobank-sdk computed qty × sum in f64: 0.285 × 100 gave 28 and 0.145 × 100
        // gave 14, and it then refused the right totals 29 and 15.
        for (qty, sum, total) in [("0.285", 100, 29), ("0.145", 100, 15), ("1.5", 2999, 4499)] {
            let info = Basket::new()
                .item(line(qty, sum))
                .build(uah(total))
                .unwrap();
            assert_eq!(info.basket_order[0].total, Some(total), "{qty} × {sum}");
        }
    }

    #[test]
    fn a_given_total_may_be_rounded_either_way() {
        // 0.285 × 100 = 28.5: 28 and 29 are both right, 27 and 30 are not.
        for total in [28, 29] {
            assert!(
                Basket::new()
                    .item(line("0.285", 100).total(total))
                    .build(uah(total))
                    .is_ok()
            );
        }
        for total in [27, 30] {
            assert_eq!(
                problem(Basket::new().item(line("0.285", 100).total(total)), total),
                (Some(0), BasketProblem::WrongTotal)
            );
        }
        // An exact product has one right total.
        assert_eq!(
            problem(Basket::new().item(line("2", 2100).total(4201)), 4201),
            (Some(0), BasketProblem::WrongTotal)
        );
    }

    #[test]
    fn incomplete_lines() {
        let check = |item: BasketItem, expected: BasketProblem| {
            let basket = Basket::new().item(line("1", 100)).item(item);
            assert_eq!(problem(basket, 200), (Some(1), expected));
        };
        check(
            BasketItem::new(" ", Decimal::from(1), 100, "c"),
            BasketProblem::NoName,
        );
        check(
            BasketItem::new("n", Decimal::from(1), 100, ""),
            BasketProblem::NoCode,
        );
        check(
            BasketItem::new("n", Decimal::default(), 100, "c"),
            BasketProblem::ZeroQuantity,
        );
        check(
            BasketItem::new("n", Decimal::from(1), -1, "c"),
            BasketProblem::NegativePrice,
        );
        assert_eq!(problem(Basket::new(), 0), (None, BasketProblem::Empty));
        // A gift: price 0.
        assert!(
            Basket::new()
                .item(line("1", 100))
                .item(line("1", 0))
                .build(uah(100))
                .is_ok()
        );
    }

    #[test]
    fn overflow_is_an_error_not_a_wrapped_total() {
        // go-monobank-sdk turned 10^10 × 10^10 into i64::MIN and let it pass.
        let huge = BasketItem::new("n", Decimal::from(4_000_000_000), i64::MAX / 2, "c");
        assert_eq!(
            problem(Basket::new().item(huge), 1),
            (Some(0), BasketProblem::TooLarge)
        );
        // Two lines each near i64::MAX add up past it: a mismatch, not a wrap.
        let big = || BasketItem::new("n", Decimal::from(1), i64::MAX, "c");
        let (_, found) = problem(Basket::new().item(big()).item(big()), 1);
        assert_eq!(
            found,
            BasketProblem::AmountMismatch {
                lines: 2 * i128::from(i64::MAX),
                amount: 1
            }
        );
    }

    #[test]
    fn the_amount_is_checked_unless_there_are_discounts() {
        let basket = || Basket::new().item(line("2", 2100));
        assert_eq!(
            problem(basket(), 4000),
            (
                None,
                BasketProblem::AmountMismatch {
                    lines: 4200,
                    amount: 4000
                }
            )
        );
        let discount = || {
            Discount::new(
                DiscountType::Discount,
                DiscountMode::Percent,
                "5".parse().unwrap(),
            )
        };
        let info = basket().discount(discount()).build(uah(3990)).unwrap();
        assert_eq!(info.discounts.len(), 1);
        let item = line("2", 2100).discount(discount());
        assert!(Basket::new().item(item).build(uah(3990)).is_ok());
    }

    #[test]
    fn lines_given_without_the_builder_are_checked_alike() {
        let order = |lines: Vec<BasketItem>| {
            let mut info = MerchantPaymInfo::new();
            info.basket_order = lines;
            info
        };
        let refused = |info: &MerchantPaymInfo, amount| {
            let error = check(info, amount).unwrap_err();
            (error.line(), error.problem().clone())
        };
        assert_eq!(check(&order(vec![]), 4200), Ok(()));
        let good = order(vec![line("2", 2100), line("1", 0)]);
        assert_eq!(check(&good, 4200), Ok(()));
        // A card check takes no money, whatever it is for.
        assert_eq!(check(&good, 0), Ok(()));
        for amount in [4199, 4201] {
            let lines = 4200;
            assert_eq!(
                refused(&good, amount),
                (None, BasketProblem::AmountMismatch { lines, amount })
            );
        }
        for (bad, problem) in [
            (
                BasketItem::new(" ", Decimal::from(1), 1, "c"),
                BasketProblem::NoName,
            ),
            (
                BasketItem::new("n", Decimal::from(1), 1, " "),
                BasketProblem::NoCode,
            ),
            (line("0", 1), BasketProblem::ZeroQuantity),
            (line("1", -1), BasketProblem::NegativePrice),
            (line("2", 2100).total(4201), BasketProblem::WrongTotal),
        ] {
            assert_eq!(
                refused(&order(vec![line("1", 1), bad]), 2),
                (Some(1), problem)
            );
        }
        // 0.285 × 100 = 28.5, twice: 56 to 58, unless the line says which.
        let half = || line("0.285", 100);
        for (amount, fits) in [(55, false), (56, true), (57, true), (58, true), (59, false)] {
            assert_eq!(
                check(&order(vec![half(), half()]), amount).is_ok(),
                fits,
                "{amount}"
            );
        }
        let said = order(vec![half().total(28), half().total(28)]);
        assert!(check(&said, 56).is_ok() && check(&said, 57).is_err());
        // What a discount does to the amount is left open.
        let discount = Discount::new(
            DiscountType::Discount,
            DiscountMode::Percent,
            "5".parse().unwrap(),
        );
        let mut whole = good;
        whole.discounts.push(discount.clone());
        assert_eq!(check(&whole, 3990), Ok(()));
        assert_eq!(
            check(&order(vec![line("2", 2100).discount(discount)]), 3990),
            Ok(())
        );
    }

    proptest! {
        #[test]
        fn what_the_builder_makes_passes(
            lines in proptest::collection::vec((1_u32..5000, 0_i64..100_000), 1..6),
        ) {
            let quantity = |n: u32| format!("{}.{:03}", n / 1000, n % 1000);
            let basket = lines.iter().fold(Basket::new(), |basket, (qty, sum)| {
                basket.item(line(&quantity(*qty), *sum))
            });
            // Half up by hand: the builder's documented rule.
            let amount: i64 = lines
                .iter()
                .map(|(qty, sum)| (i64::from(*qty) * sum + 500) / 1000)
                .sum();
            let mut info = basket.build(uah(amount)).unwrap();
            prop_assert_eq!(check(&info, amount), Ok(()));
            for item in &mut info.basket_order {
                item.total = None;
            }
            prop_assert_eq!(check(&info, amount), Ok(()));
        }
    }

    #[test]
    fn errors_say_where_and_what_and_convert() {
        let error = Basket::new()
            .item(BasketItem::new(
                "Секретний товар",
                Decimal::from(1),
                100,
                "",
            ))
            .build(uah(100))
            .unwrap_err();
        let text = error.to_string();
        assert_eq!(
            text,
            "invalid basket: line 0: the code is blank (the fiscal receipt needs it)"
        );
        assert!(matches!(Error::from(error), Error::InvalidRequest(_)));
    }

    proptest! {
        #[test]
        fn a_filled_total_is_within_one_minor_unit_and_adds_up(
            lines in proptest::collection::vec((1_u64..10_000_000, 0_i64..10_000_000), 1..8),
        ) {
            let mut basket = Basket::new();
            let mut expected: i128 = 0;
            for (thousandths, sum) in &lines {
                let qty = Decimal::from_thousandths(*thousandths).unwrap();
                basket = basket.item(BasketItem::new("n", qty, *sum, "c"));
                expected += (i128::from(*thousandths) * i128::from(*sum) + 500) / 1000;
            }
            let amount = i64::try_from(expected).unwrap();
            let info = basket.build(uah(amount)).unwrap();
            for (item, (thousandths, sum)) in info.basket_order.iter().zip(&lines) {
                let exact = i128::from(*thousandths) * i128::from(*sum);
                let total = i128::from(item.total.unwrap()) * 1000;
                prop_assert!((total - exact).abs() <= 500);
            }
        }

        #[test]
        fn any_line_up_to_the_limits_is_a_total_or_too_large(
            thousandths in prop_oneof![1_u64..2000, 999_999_000_000_000_u64..=999_999_999_999_999],
            sum in prop_oneof![0_i64..1000, (i64::MAX - 1000)..=i64::MAX],
            given in proptest::option::of(prop_oneof![0_i64..1000, (i64::MAX - 1000)..=i64::MAX]),
        ) {
            let qty = Decimal::from_thousandths(thousandths).unwrap();
            let mut item = BasketItem::new("n", qty, sum, "c");
            item.total = given;
            let exact = i128::from(thousandths) * i128::from(sum);
            let half_up = (exact + 500) / 1000;
            let floor = exact / 1000;
            let ceil = floor + i128::from(exact % 1000 != 0);
            match (checked_line(item), given) {
                (Ok(line), None) => prop_assert_eq!(i128::from(line.total.unwrap()), half_up),
                (Ok(line), Some(total)) => {
                    prop_assert_eq!(line.total, Some(total));
                    prop_assert!(i128::from(total) == floor || i128::from(total) == ceil);
                }
                (Err(BasketProblem::TooLarge), None) => prop_assert!(half_up > i128::from(i64::MAX)),
                (Err(BasketProblem::WrongTotal), Some(total)) => {
                    prop_assert!(i128::from(total) != floor && i128::from(total) != ceil);
                }
                (other, _) => prop_assert!(false, "{other:?}"),
            }
        }

        #[test]
        fn any_other_amount_is_refused(
            thousandths in 1_u64..10_000_000,
            sum in 0_i64..10_000_000,
            delta in prop_oneof![-1000_i64..0, 1_i64..1000],
        ) {
            let qty = Decimal::from_thousandths(thousandths).unwrap();
            let total = i64::try_from((i128::from(thousandths) * i128::from(sum) + 500) / 1000).unwrap();
            let basket = Basket::new().item(BasketItem::new("n", qty, sum, "c"));
            let is_mismatch = matches!(
                basket.build(uah(total + delta)).unwrap_err().problem(),
                BasketProblem::AmountMismatch { .. }
            );
            prop_assert!(is_mismatch);
        }
    }
}
