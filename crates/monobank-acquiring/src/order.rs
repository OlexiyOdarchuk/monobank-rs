//! What an order is made of: the order data of a payment (`merchantPaymInfo`), its
//! basket, discounts, and the goods of a refund or a hold capture for a fiscal receipt.

use alloc::collections::BTreeMap;
use core::fmt;

use monobank_core::{InvalidRequest, Result};
use serde::Serialize;

use crate::basket;
use crate::common::{Decimal, Email, SplitReceiverId};
use crate::prelude::*;
use crate::redact::{KeysOnly, Redacted, redact_opt};

/// The order behind a payment (`merchantPaymInfo`): your reference, the purpose, the
/// basket. Required when the merchant has a software cash register (ПРРО: Checkbox or
/// monopay) connected in the web cabinet, which makes the fiscal receipt from the basket.
///
/// ```
/// use monobank_acquiring::order::{BasketItem, MerchantPaymInfo};
/// use monobank_acquiring::Decimal;
///
/// let info = MerchantPaymInfo::new()
///     .reference("order-1042")
///     .destination("Табуретки")
///     .basket_item(BasketItem::new("Табуретка", Decimal::from(2), 21_00, "stool-1").unit("шт."));
/// # let _ = info;
/// ```
///
/// `Debug` hides the free text of `reference`, `destination` and `comment`, which may
/// name the buyer, the buyers' e-mails, and the values of `metadata` (its keys are
/// shown).
#[derive(Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
#[doc(alias = "merchantPaymInfo")]
#[doc(alias = "MerchantPaymInfoItem")]
pub struct MerchantPaymInfo {
    /// Your number of the order or receipt (`reference`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reference: Option<String>,
    /// The purpose of the payment (`destination`), shown to the buyer; at most 280
    /// characters.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub destination: Option<String>,
    /// A note for yourself (`comment`); at most 280 characters.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub comment: Option<String>,
    /// Where Checkbox sends the fiscal receipt (`customerEmails`), if it is connected.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub customer_emails: Vec<Email>,
    /// Discounts or extra charges on the whole basket for the fiscal receipt
    /// (`discounts`), if Checkbox is connected.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub discounts: Vec<Discount>,
    /// The goods (`basketOrder`): shown on the payment page, and required for the fiscal
    /// receipt and for split payments.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub basket_order: Vec<BasketItem>,
    /// Your own data about the order (`metadata`), returned in the statement
    /// ([`StatementItem::metadata`](crate::merchant::StatementItem::metadata)); at most
    /// 10 entries (the spec `v2412`; the request is refused before sending otherwise).
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub metadata: BTreeMap<String, String>,
}

impl fmt::Debug for MerchantPaymInfo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MerchantPaymInfo")
            .field("reference", &redact_opt(self.reference.as_ref()))
            .field("destination", &redact_opt(self.destination.as_ref()))
            .field("comment", &redact_opt(self.comment.as_ref()))
            .field("customer_emails", &self.customer_emails)
            .field("discounts", &self.discounts)
            .field("basket_order", &self.basket_order)
            .field(
                "metadata",
                &KeysOnly(self.metadata.keys().map(String::as_str).collect()),
            )
            .finish()
    }
}

impl MerchantPaymInfo {
    /// Empty order data; add what you have.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Sets your number of the order or receipt (`reference`).
    #[must_use]
    pub fn reference(mut self, reference: impl Into<String>) -> Self {
        self.reference = Some(reference.into());
        self
    }

    /// Sets the purpose of the payment (`destination`). The spec `v2412` allows 280
    /// characters; a longer one is refused before sending.
    #[must_use]
    pub fn destination(mut self, destination: impl Into<String>) -> Self {
        self.destination = Some(destination.into());
        self
    }

    /// Sets a note for yourself (`comment`). The spec `v2412` allows 280 characters; a
    /// longer one is refused before sending.
    #[must_use]
    pub fn comment(mut self, comment: impl Into<String>) -> Self {
        self.comment = Some(comment.into());
        self
    }

    /// Adds an address for the fiscal receipt (`customerEmails`).
    #[must_use]
    pub fn customer_email(mut self, email: impl Into<Email>) -> Self {
        self.customer_emails.push(email.into());
        self
    }

    /// Adds a discount or extra charge on the whole basket (`discounts`).
    #[must_use]
    pub fn discount(mut self, discount: Discount) -> Self {
        self.discounts.push(discount);
        self
    }

    /// Adds a line to the basket (`basketOrder`).
    ///
    /// The calls that send it refuse a line that cannot be right: no name, a quantity of
    /// 0, a negative price, a `total` that is not quantity times price. They do not check
    /// that the lines add up to the amount, or that a line has a `code`: the bank does not
    /// say that it refuses either. [`Basket`](crate::basket::Basket) checks both.
    #[must_use]
    pub fn basket_item(mut self, item: BasketItem) -> Self {
        self.basket_order.push(item);
        self
    }

    /// Adds a key and value of your own data (`metadata`; at most 10, see the
    /// [`metadata`](Self#structfield.metadata) field).
    #[must_use]
    pub fn metadata(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.metadata.insert(key.into(), value.into());
        self
    }
}

/// The longest `destination` and `comment` (`maxLength: 280`, in characters).
const MAX_TEXT_CHARS: usize = 280;
/// The most `metadata` entries (the spec v2412 says `maxItems: 10` of the object).
const MAX_METADATA: usize = 10;

impl MerchantPaymInfo {
    /// The rules of the spec v2412 that shape the order data: the length of
    /// `destination` and `comment`, the number of `metadata` entries, and each
    /// discount's value (see [`Discount::check`]); then the lines of the basket (see
    /// [`basket::check`]).
    pub(crate) fn check(&self) -> Result<()> {
        let too_long =
            |text: Option<&String>| text.is_some_and(|text| text.chars().count() > MAX_TEXT_CHARS);
        if too_long(self.destination.as_ref()) {
            return Err(InvalidRequest::new("destination is longer than 280 characters").into());
        }
        if too_long(self.comment.as_ref()) {
            return Err(InvalidRequest::new("comment is longer than 280 characters").into());
        }
        if self.metadata.len() > MAX_METADATA {
            return Err(InvalidRequest::new("metadata has more than 10 entries").into());
        }
        self.discounts
            .iter()
            .chain(self.basket_order.iter().flat_map(|line| &line.discounts))
            .try_for_each(Discount::check)?;
        Ok(basket::check(self)?)
    }
}

/// A line of the basket (`basketOrder[]`).
///
/// `sum` is the price of one unit in minor units of the invoice's currency. In lines given
/// without [`Basket`](crate::basket::Basket) the SDK does not compute `total` or compare
/// it with the invoice's amount: give it with [`total`](Self::total) if you know it.
///
/// `Debug` hides the name (a name of goods can be a buyer's: an engraving, a ticket) and
/// the free text of `header` and `footer`, and shows only whether there is an icon.
#[derive(Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
#[doc(alias = "basketOrder")]
pub struct BasketItem {
    /// The name of the goods (`name`).
    pub name: String,
    /// How many units (`qty`); weight goods may have up to three decimals.
    pub qty: Decimal,
    /// The price of one unit in minor units (`sum`).
    pub sum: i64,
    /// The price of all units in minor units (`total`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total: Option<i64>,
    /// A link to a picture of the goods (`icon`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    /// The unit (`unit`, `шт.`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
    /// Your code of the goods (`code`), required for the fiscal receipt.
    pub code: String,
    /// The barcode (`barcode`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub barcode: Option<String>,
    /// Text before the name on the receipt (`header`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub header: Option<String>,
    /// Text after the goods on the receipt (`footer`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub footer: Option<String>,
    /// Tax rates of the fiscal receipt (`tax`), for the cash register: optional with
    /// Checkbox, required with Вчасно.Каса; with a split terminal (MX), required on the
    /// lines of the split receivers that use Вчасно.Каса and optional on the others. The
    /// tax service's register applies no rates. The bank checks this, the SDK does not.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub tax: Vec<i64>,
    /// The УКТ ЗЕД code (`uktzed`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub uktzed: Option<String>,
    /// Discounts or extra charges on this line (`discounts`).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub discounts: Vec<Discount>,
    /// Who is paid for this line in a split payment (`splitReceiverId`; portal, not in
    /// the `ReDoc` spec `v2410`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub split_receiver_id: Option<SplitReceiverId>,
}

impl fmt::Debug for BasketItem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BasketItem")
            .field("name", &Redacted)
            .field("qty", &self.qty)
            .field("sum", &self.sum)
            .field("total", &self.total)
            .field("icon", &redact_opt(self.icon.as_ref()))
            .field("unit", &self.unit)
            .field("code", &self.code)
            .field("barcode", &self.barcode)
            .field("header", &redact_opt(self.header.as_ref()))
            .field("footer", &redact_opt(self.footer.as_ref()))
            .field("tax", &self.tax)
            .field("uktzed", &self.uktzed)
            .field("discounts", &self.discounts)
            .field("split_receiver_id", &self.split_receiver_id)
            .finish()
    }
}

impl BasketItem {
    /// A line: name, quantity, price of one unit in minor units, your code.
    #[must_use]
    pub fn new(name: impl Into<String>, qty: Decimal, sum: i64, code: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            qty,
            sum,
            total: None,
            icon: None,
            unit: None,
            code: code.into(),
            barcode: None,
            header: None,
            footer: None,
            tax: Vec::new(),
            uktzed: None,
            discounts: Vec::new(),
            split_receiver_id: None,
        }
    }

    /// Sets the price of all units in minor units (`total`).
    #[must_use]
    pub fn total(mut self, total: i64) -> Self {
        self.total = Some(total);
        self
    }

    /// Sets a link to a picture (`icon`).
    #[must_use]
    pub fn icon(mut self, icon: impl Into<String>) -> Self {
        self.icon = Some(icon.into());
        self
    }

    /// Sets the unit (`unit`).
    #[must_use]
    pub fn unit(mut self, unit: impl Into<String>) -> Self {
        self.unit = Some(unit.into());
        self
    }

    /// Sets the barcode (`barcode`).
    #[must_use]
    pub fn barcode(mut self, barcode: impl Into<String>) -> Self {
        self.barcode = Some(barcode.into());
        self
    }

    /// Sets text before the name on the receipt (`header`).
    #[must_use]
    pub fn header(mut self, header: impl Into<String>) -> Self {
        self.header = Some(header.into());
        self
    }

    /// Sets text after the goods on the receipt (`footer`).
    #[must_use]
    pub fn footer(mut self, footer: impl Into<String>) -> Self {
        self.footer = Some(footer.into());
        self
    }

    /// Adds a Checkbox tax rate (`tax`).
    #[must_use]
    pub fn tax(mut self, rate: i64) -> Self {
        self.tax.push(rate);
        self
    }

    /// Sets the УКТ ЗЕД code (`uktzed`).
    #[must_use]
    pub fn uktzed(mut self, code: impl Into<String>) -> Self {
        self.uktzed = Some(code.into());
        self
    }

    /// Adds a discount or extra charge on this line (`discounts`).
    #[must_use]
    pub fn discount(mut self, discount: Discount) -> Self {
        self.discounts.push(discount);
        self
    }

    /// Names who is paid for this line in a split payment (`splitReceiverId`).
    #[must_use]
    pub fn split_receiver(mut self, receiver: SplitReceiverId) -> Self {
        self.split_receiver_id = Some(receiver);
        self
    }
}

monobank_core::string_enum! {
    /// A discount or an extra charge (`discounts[].type`).
    pub enum DiscountType {
        /// A discount.
        Discount = "DISCOUNT",
        /// An extra charge.
        ExtraCharge = "EXTRA_CHARGE",
    }
}

monobank_core::string_enum! {
    /// How the value of a discount counts (`discounts[].mode`).
    pub enum DiscountMode {
        /// Percent of `sum × qty`, with at most 2 decimals (the spec says the bank cuts
        /// off further digits; the SDK refuses them, so no discount changes silently).
        /// The bank rounds the resulting sum to a whole kopiyka.
        Percent = "PERCENT",
        /// A sum in kopiyky, a whole number (`300` is 3 UAH).
        Value = "VALUE",
    }
}

/// A discount or extra charge passed to Checkbox for the fiscal receipt (`discounts[]`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[non_exhaustive]
pub struct Discount {
    /// Discount or extra charge (`type`).
    #[serde(rename = "type")]
    pub kind: DiscountType,
    /// Percent or value (`mode`).
    pub mode: DiscountMode,
    /// The number (`value`): at least 0.01 with at most two decimals, and a whole
    /// number of kopiykas for [`DiscountMode::Value`] (the spec `v2412`; the request is
    /// refused before sending otherwise). For [`DiscountMode::Percent`] the bank rounds
    /// the discount it works out to whole kopiykas.
    pub value: Decimal,
    /// Tax rates of the fiscal receipt (`tax`): optional with Checkbox, required with
    /// Вчасно.Каса; the bank checks this, the SDK does not. The spec `v2412` gives no
    /// item type for a discount's list; the rates are integers, as on a basket line.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub tax: Vec<i64>,
}

impl Discount {
    /// A discount or extra charge of `value` in `mode`.
    #[must_use]
    pub fn new(kind: DiscountType, mode: DiscountMode, value: Decimal) -> Self {
        Self {
            kind,
            mode,
            value,
            tax: Vec::new(),
        }
    }

    /// Adds a tax rate of the fiscal receipt (`tax`).
    #[must_use]
    pub fn tax(mut self, rate: i64) -> Self {
        self.tax.push(rate);
        self
    }
}

impl Discount {
    /// `value`: `minimum: 0.01` and `multipleOf: 0.01`, and for `VALUE` a whole number
    /// of kopiykas. The spec says the bank drops digits past the second for a percent;
    /// refusing keeps the bank from changing a discount silently. A mode the SDK does
    /// not know gets the first two rules only.
    pub(crate) fn check(&self) -> Result<()> {
        let thousandths = self.value.thousandths();
        if thousandths < 10 || !thousandths.is_multiple_of(10) {
            return Err(InvalidRequest::new(
                "a discount's value must be at least 0.01, with at most two decimals",
            )
            .into());
        }
        if self.mode.as_str() == DiscountMode::Value.as_str() && !thousandths.is_multiple_of(1000) {
            return Err(
                InvalidRequest::new("a VALUE discount is a whole number of kopiykas").into(),
            );
        }
        Ok(())
    }
}

/// Goods on the fiscal receipt of a refund or of a hold captured for less
/// (`items[]` of [`CancelRequest`](crate::invoice::CancelRequest) and
/// [`FinalizeRequest`](crate::invoice::FinalizeRequest)).
///
/// `Debug` hides the name and the free text of `header` and `footer`.
#[derive(Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
#[doc(alias = "FiscalizationItem")]
pub struct FiscalItem {
    /// The name of the goods (`name`).
    pub name: String,
    /// How many units (`qty`).
    pub qty: Decimal,
    /// The price of one unit in minor units (`sum`).
    pub sum: i64,
    /// Your code of the goods (`code`).
    pub code: String,
    /// The barcode (`barcode`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub barcode: Option<String>,
    /// Text before the name on the receipt (`header`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub header: Option<String>,
    /// Text after the goods on the receipt (`footer`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub footer: Option<String>,
    /// Tax rates of the fiscal receipt (`tax`), for the cash register: optional with
    /// Checkbox, required with Вчасно.Каса. The tax service's register applies no rates.
    /// The bank checks this, the SDK does not.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub tax: Vec<i64>,
    /// The УКТ ЗЕД code (`uktzed`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub uktzed: Option<String>,
    /// Who was paid for this line in a split payment (`splitReceiverId`): the portal
    /// requires it, with name, qty, sum and code, in a partial refund of a split
    /// payment. Not in the `ReDoc` spec `v2410`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub split_receiver_id: Option<SplitReceiverId>,
}

impl fmt::Debug for FiscalItem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FiscalItem")
            .field("name", &Redacted)
            .field("qty", &self.qty)
            .field("sum", &self.sum)
            .field("code", &self.code)
            .field("barcode", &self.barcode)
            .field("header", &redact_opt(self.header.as_ref()))
            .field("footer", &redact_opt(self.footer.as_ref()))
            .field("tax", &self.tax)
            .field("uktzed", &self.uktzed)
            .field("split_receiver_id", &self.split_receiver_id)
            .finish()
    }
}

impl FiscalItem {
    /// Goods: name, quantity, price of one unit in minor units, your code.
    #[must_use]
    pub fn new(name: impl Into<String>, qty: Decimal, sum: i64, code: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            qty,
            sum,
            code: code.into(),
            barcode: None,
            header: None,
            footer: None,
            tax: Vec::new(),
            uktzed: None,
            split_receiver_id: None,
        }
    }

    /// Sets the barcode (`barcode`).
    #[must_use]
    pub fn barcode(mut self, barcode: impl Into<String>) -> Self {
        self.barcode = Some(barcode.into());
        self
    }

    /// Sets text before the name (`header`).
    #[must_use]
    pub fn header(mut self, header: impl Into<String>) -> Self {
        self.header = Some(header.into());
        self
    }

    /// Sets text after the goods (`footer`).
    #[must_use]
    pub fn footer(mut self, footer: impl Into<String>) -> Self {
        self.footer = Some(footer.into());
        self
    }

    /// Adds a Checkbox tax rate (`tax`).
    #[must_use]
    pub fn tax(mut self, rate: i64) -> Self {
        self.tax.push(rate);
        self
    }

    /// Sets the УКТ ЗЕД code (`uktzed`).
    #[must_use]
    pub fn uktzed(mut self, code: impl Into<String>) -> Self {
        self.uktzed = Some(code.into());
        self
    }

    /// Names who was paid for this line in a split payment (`splitReceiverId`).
    #[must_use]
    pub fn split_receiver(mut self, receiver: SplitReceiverId) -> Self {
        self.split_receiver_id = Some(receiver);
        self
    }
}
