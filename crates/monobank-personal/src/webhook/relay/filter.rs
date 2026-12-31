//! Which events a relay target gets: the filter of protocol `relay/1`.

use std::borrow::Cow;
use std::fmt;

use monobank_types::{Category, Currency, Mcc};
use serde::de::{self, MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::{Map, Value};

use super::raw::RawEvent;
use crate::client_info::AccountId;
use crate::webhook::{StatementEvent, WebhookEvent};

/// Every category name a filter accepts, as `Category::as_str` writes it (the shared MCC
/// table of monobank-types and go-monobank-sdk).
const CATEGORIES: [Category; 20] = [
    Category::Unknown,
    Category::Agriculture,
    Category::ContractedServices,
    Category::Transport,
    Category::Fuel,
    Category::Utilities,
    Category::Retail,
    Category::Groceries,
    Category::Clothing,
    Category::Entertainment,
    Category::Restaurants,
    Category::Hotels,
    Category::Health,
    Category::Education,
    Category::ProfessionalServices,
    Category::Financial,
    Category::MoneyTransfer,
    Category::Government,
    Category::Telecom,
    Category::Charity,
];

/// The largest currency code a filter accepts: ISO 4217 codes have three digits.
const MAX_CURRENCY_CODE: u16 = 999;
/// The largest merchant category code a filter accepts: four digits.
const MAX_MCC: u16 = 9999;
/// The largest `minAmount` and `maxAmount`: an amount is a signed 64-bit integer in
/// the bank's events and in go-monobank-sdk.
const MAX_AMOUNT: u64 = i64::MAX.unsigned_abs();

/// Whether money came in or went out: the `direction` of a [`Filter`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Direction {
    /// `"credit"`: money in, `amount > 0`.
    Credit,
    /// `"debit"`: money out, `amount < 0`.
    Debit,
}

impl Direction {
    /// The value on the wire: `"credit"` or `"debit"`.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Credit => "credit",
            Self::Debit => "debit",
        }
    }

    fn matches(self, amount: i64) -> bool {
        match self {
            Self::Credit => amount > 0,
            Self::Debit => amount < 0,
        }
    }
}

/// One entry of a filter's `mcc` list: a code, or a range of codes with both ends
/// included.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum MccEntry {
    Code(u16),
    Range(u16, u16),
}

impl MccEntry {
    fn bounds(self) -> (u16, u16) {
        match self {
            Self::Code(code) => (code, code),
            Self::Range(from, to) => (from, to),
        }
    }

    fn contains(self, code: u16) -> bool {
        let (from, to) = self.bounds();
        (from..=to).contains(&code)
    }

    fn overlaps(self, other: Self) -> bool {
        let (a_from, a_to) = self.bounds();
        let (b_from, b_to) = other.bounds();
        a_from <= b_to && b_from <= a_to
    }
}

impl Serialize for MccEntry {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match *self {
            Self::Code(code) => serializer.serialize_u16(code),
            Self::Range(from, to) => [from, to].serialize(serializer),
        }
    }
}

/// Which events a relay target gets (protocol `relay/1`, the same filter as
/// go-monobank-sdk's relay).
///
/// Within one field the values are alternatives (any may match); the fields set must
/// all match. A field not set matches everything, so `Filter::default()` (the empty
/// filter, `{}`) passes every event.
///
/// | Builder | JSON | Matches |
/// |---|---|---|
/// | [`accounts`](Self::accounts) | `accounts` | the event's `account`: a card account or a jar |
/// | [`direction`](Self::direction) | `direction` | `"credit"`: `amount > 0`; `"debit"`: `amount < 0`; an amount of 0 matches neither |
/// | [`min_amount`](Self::min_amount), [`max_amount`](Self::max_amount) | `minAmount`, `maxAmount` | the absolute `amount` in minor units of the account's currency, both ends included |
/// | [`currency_codes`](Self::currency_codes) | `currencyCodes` | `currencyCode` of the item as the bank sent it (0 to 999) |
/// | [`mcc_codes`](Self::mcc_codes), [`mcc_range`](Self::mcc_range) | `mcc`: `5411` or `[5811, 5814]` | the item's `mcc` (not `originalMcc`), 0 to 9999 |
/// | [`categories`](Self::categories) | `categories` | the [`Category`] of the item's `mcc`, by name (`"Groceries"`, case-sensitive) |
/// | [`hold`](Self::hold) | `hold` | the item's `hold` |
///
/// An event whose `type` is not `StatementItem` matches only the empty filter.
///
/// A relay reads these keys from the event's body as the bank sent it, not from the
/// SDK's typed event. A key that is missing, of another JSON type (a `currencyCode`
/// sent as text, a fractional `amount`, `null`), out of range or repeated in its object
/// fails the filters that test it, and only those: the empty filter, and filters on
/// other keys, still pass the event, even one the SDK cannot parse.
///
/// The protocol refuses (`BAD_FILTER`) a list with no values, `minAmount` above
/// `maxAmount`, and amounts above `i64::MAX`; a filter built in code with them is
/// refused when the receiver is built.
///
/// Filtering selects events, it never changes them: a target gets the bank's body as
/// it came.
///
/// ```
/// use monobank_personal::webhook::relay::{Direction, Filter};
/// use monobank_personal::{Category, Currency};
///
/// // Hryvnia payments into one jar of at least 100 UAH.
/// let jar = Filter::default()
///     .accounts(["jar-id"])
///     .direction(Direction::Credit)
///     .min_amount(100_00)
///     .currency_codes([Currency::UAH]);
///
/// // Spending in shops and cafés.
/// let food = Filter::default()
///     .direction(Direction::Debit)
///     .categories([Category::Groceries, Category::Restaurants]);
///
/// // The same filter as JSON, the form a relay's HTTP API takes.
/// let json = serde_json::to_string(&food)?;
/// assert_eq!(json, r#"{"direction":"debit","categories":["Groceries","Restaurants"]}"#);
/// assert_eq!(Filter::from_json(json.as_bytes())?, food);
/// # let _ = jar;
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// `Debug` hides the account ids.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Filter {
    accounts: Option<Vec<AccountId>>,
    direction: Option<Direction>,
    min_amount: Option<u64>,
    max_amount: Option<u64>,
    currency_codes: Option<Vec<u16>>,
    mcc: Option<Vec<MccEntry>>,
    categories: Option<Vec<Category>>,
    hold: Option<bool>,
}

impl fmt::Debug for Filter {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Filter")
            .field("accounts", &self.accounts.as_ref().map(Vec::len))
            .field("direction", &self.direction)
            .field("min_amount", &self.min_amount)
            .field("max_amount", &self.max_amount)
            .field("currency_codes", &self.currency_codes)
            .field("mcc", &self.mcc)
            .field("categories", &self.categories)
            .field("hold", &self.hold)
            .finish()
    }
}

impl Filter {
    /// Only events of these accounts or jars (`accounts`). Replaces the list set
    /// before. A jar's id goes in as `AccountId::from(jar_id)`, or as text.
    #[must_use]
    pub fn accounts<I>(mut self, accounts: I) -> Self
    where
        I: IntoIterator,
        I::Item: Into<AccountId>,
    {
        self.accounts = Some(accounts.into_iter().map(Into::into).collect());
        self
    }

    /// Only money in or only money out (`direction`).
    #[must_use]
    pub fn direction(mut self, direction: Direction) -> Self {
        self.direction = Some(direction);
        self
    }

    /// Only events whose absolute amount, in minor units of the account's currency, is
    /// at least `min` (`minAmount`).
    #[must_use]
    pub fn min_amount(mut self, min: u64) -> Self {
        self.min_amount = Some(min);
        self
    }

    /// Only events whose absolute amount, in minor units of the account's currency, is
    /// at most `max` (`maxAmount`).
    #[must_use]
    pub fn max_amount(mut self, max: u64) -> Self {
        self.max_amount = Some(max);
        self
    }

    /// Only events whose item has one of these `currencyCode`s, as the bank sent it
    /// (`currencyCodes`). Replaces the list set before. Codes above 999 are refused when
    /// the receiver is built.
    #[must_use]
    pub fn currency_codes(mut self, currencies: impl IntoIterator<Item = Currency>) -> Self {
        self.currency_codes = Some(currencies.into_iter().map(Currency::numeric).collect());
        self
    }

    /// Adds single merchant category codes to the `mcc` list. Codes above 9999, or no
    /// codes at all with no range added, are refused when the receiver is built.
    #[must_use]
    pub fn mcc_codes<I>(mut self, codes: I) -> Self
    where
        I: IntoIterator,
        I::Item: Into<Mcc>,
    {
        self.mcc.get_or_insert_with(Vec::new).extend(
            codes
                .into_iter()
                .map(|code| MccEntry::Code(code.into().code())),
        );
        self
    }

    /// Adds a range of merchant category codes, both ends included, to the `mcc` list:
    /// `mcc_range(5811, 5814)` is `[5811, 5814]`. A range whose `from` is above its
    /// `to`, or either end above 9999, is refused when the receiver is built.
    #[must_use]
    pub fn mcc_range(mut self, from: impl Into<Mcc>, to: impl Into<Mcc>) -> Self {
        self.mcc
            .get_or_insert_with(Vec::new)
            .push(MccEntry::Range(from.into().code(), to.into().code()));
        self
    }

    /// Only events whose item's `mcc` falls in one of these categories
    /// (`categories`). Replaces the list set before.
    #[must_use]
    pub fn categories(mut self, categories: impl IntoIterator<Item = Category>) -> Self {
        self.categories = Some(categories.into_iter().collect());
        self
    }

    /// Only held (`true`) or only settled (`false`) items (`hold`).
    #[must_use]
    pub fn hold(mut self, hold: bool) -> Self {
        self.hold = Some(hold);
        self
    }

    /// Whether no field is set: the filter passes every event, including those of a
    /// `type` other than `StatementItem`.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// Whether `event` passes the filter. An event of a `type` other than
    /// `StatementItem` passes only the empty filter. An
    /// [`Unparsed`](WebhookEvent::Unparsed) one is read from its body, as a relay reads
    /// it.
    ///
    /// This reads the event as the SDK parsed it, so a `currencyCode` the bank sent as
    /// text (`"980"`) counts here as the code 980. A relay decides on the body as the
    /// bank sent it instead: there such a `currencyCode` matches no
    /// [`currency_codes`](Self::currency_codes), and an event the SDK cannot parse at
    /// all still reaches the filters that do not test the broken key.
    #[must_use]
    pub fn matches(&self, event: &WebhookEvent) -> bool {
        self.matches_raw(&RawEvent::from_event(event))
    }

    /// Whether a transaction passes the filter. See [`matches`](Self::matches).
    #[must_use]
    pub fn matches_statement(&self, event: &StatementEvent) -> bool {
        self.matches_raw(&RawEvent::from_statement(event))
    }

    /// Whether an event passes the filter, by the keys filters read. A key the event
    /// does not have in a readable form fails every filter that tests it, and only
    /// those (protocol `relay/1`, "Filters").
    pub(crate) fn matches_raw(&self, event: &RawEvent<'_>) -> bool {
        if self.is_empty() {
            return true;
        }
        if !event.statement_item {
            return false;
        }
        let amount = event.amount;
        let magnitude = amount.map(i64::unsigned_abs);
        self.accounts.as_ref().is_none_or(|accounts| {
            event
                .account
                .as_deref()
                .is_some_and(|account| accounts.iter().any(|a| a.as_str() == account))
        }) && self
            .direction
            .is_none_or(|direction| amount.is_some_and(|amount| direction.matches(amount)))
            && self
                .min_amount
                .is_none_or(|min| magnitude.is_some_and(|amount| amount >= min))
            && self
                .max_amount
                .is_none_or(|max| magnitude.is_some_and(|amount| amount <= max))
            && self.currency_codes.as_ref().is_none_or(|codes| {
                event
                    .currency_code
                    .is_some_and(|code| codes.contains(&code))
            })
            && self.mcc.as_ref().is_none_or(|mcc| {
                event
                    .mcc
                    .is_some_and(|code| mcc.iter().any(|entry| entry.contains(code)))
            })
            && self.categories.as_ref().is_none_or(|categories| {
                event
                    .mcc
                    .is_some_and(|code| categories.contains(&Mcc::new(code).category()))
            })
            && self
                .hold
                .is_none_or(|hold| event.hold.is_some_and(|held| held == hold))
    }

    /// Whether the two filters can never both match an event because of one field:
    /// their accounts, currencies, codes or categories have nothing in common, their
    /// directions or `hold` differ, or their amount ranges do not overlap.
    ///
    /// A relay refuses to register a target whose filter is disjoint from its key's
    /// scope (`403 OUT_OF_SCOPE`): the program would get nothing. When this is
    /// `false`, the two may still exclude each other through two fields together (a
    /// category and a code outside it).
    #[must_use]
    pub fn is_disjoint(&self, other: &Self) -> bool {
        fn none_shared<T: PartialEq>(a: Option<&Vec<T>>, b: Option<&Vec<T>>) -> bool {
            match (a, b) {
                (Some(a), Some(b)) => !a.iter().any(|x| b.contains(x)),
                _ => false,
            }
        }
        fn differ<T: PartialEq>(a: Option<T>, b: Option<T>) -> bool {
            matches!((a, b), (Some(a), Some(b)) if a != b)
        }
        let min = self.min_amount.max(other.min_amount).unwrap_or(0);
        let max = match (self.max_amount, other.max_amount) {
            (Some(a), Some(b)) => a.min(b),
            (a, b) => a.or(b).unwrap_or(u64::MAX),
        };
        let mcc_disjoint = match (&self.mcc, &other.mcc) {
            (Some(a), Some(b)) => !a.iter().any(|x| b.iter().any(|y| x.overlaps(*y))),
            _ => false,
        };
        none_shared(self.accounts.as_ref(), other.accounts.as_ref())
            || differ(self.direction, other.direction)
            || min > max
            || none_shared(self.currency_codes.as_ref(), other.currency_codes.as_ref())
            || mcc_disjoint
            || none_shared(self.categories.as_ref(), other.categories.as_ref())
            || differ(self.hold, other.hold)
    }

    /// Reads a filter from JSON, as a relay's HTTP API receives it, with the protocol's
    /// rules: an unknown field, a key that appears twice in any object, a value of the
    /// wrong type or out of range, a list with no values, an unknown category name,
    /// an `mcc` range whose `from` is above its `to`, or `minAmount` above `maxAmount`
    /// is an error ([`FilterError`], `BAD_FILTER`), so a typo never widens what a
    /// program gets. `null` is a wrong value too, not "unset": leave the field out. So
    /// is a string with a lone surrogate (`"\ud800"`), which I-JSON (RFC 7493,
    /// section 2.1) forbids.
    ///
    /// ```
    /// use monobank_personal::webhook::relay::Filter;
    ///
    /// let filter = Filter::from_json(br#"{"mcc": [5411, [5811, 5814]], "hold": false}"#)?;
    /// assert!(!filter.is_empty());
    ///
    /// let unknown = Filter::from_json(br#"{"unknown_key": "credit"}"#).unwrap_err();
    /// assert_eq!(unknown.code(), "BAD_FILTER");
    /// // The name cut to 64 characters, then escaped as a JSON string, with invisible and
    /// // direction marks written as `\uXXXX` too.
    /// assert_eq!(unknown.to_string(), r#"unknown field "unknown_key""#);
    /// # Ok::<(), monobank_personal::webhook::relay::FilterError>(())
    /// ```
    ///
    /// # Errors
    ///
    /// [`FilterError`] as above, and for text that is not JSON or not an object.
    pub fn from_json(json: &[u8]) -> Result<Self, FilterError> {
        let value = serde_json::from_slice::<Strict>(json).map_err(|error| {
            // The only data error `Strict` makes is a repeated key; the rest are
            // syntax and end-of-input errors.
            if error.is_data() {
                FilterError::new(DUPLICATE_KEY)
            } else {
                FilterError::new("the filter is not valid JSON")
            }
        })?;
        Self::from_value(&value.0)
    }

    /// Reads a filter from a JSON value already checked for repeated keys (a [`Value`]
    /// keeps one of each, so the repeat the protocol refuses cannot be seen here).
    /// Not public for that reason: text from outside goes through
    /// [`from_json`](Self::from_json) or `Deserialize`, which check for repeats.
    pub(crate) fn from_value(value: &Value) -> Result<Self, FilterError> {
        let Value::Object(fields) = value else {
            return Err(FilterError::new("the filter must be a JSON object"));
        };
        let mut filter = Self::default();
        for (name, value) in fields {
            filter.read_field(name, value)?;
        }
        filter.check()?;
        Ok(filter)
    }

    fn read_field(&mut self, name: &str, value: &Value) -> Result<(), FilterError> {
        match name {
            "accounts" => {
                let accounts = list(name, value, |v| v.as_str().map(AccountId::from))?;
                self.accounts = Some(accounts);
            }
            "direction" => {
                self.direction = Some(match value.as_str() {
                    Some("credit") => Direction::Credit,
                    Some("debit") => Direction::Debit,
                    _ => return Err(FilterError::field(name, "\"credit\" or \"debit\"")),
                });
            }
            "minAmount" => self.min_amount = Some(amount(name, value)?),
            "maxAmount" => self.max_amount = Some(amount(name, value)?),
            "currencyCodes" => {
                let codes = list(name, value, |v| small(v, MAX_CURRENCY_CODE))?;
                self.currency_codes = Some(codes);
            }
            "mcc" => {
                let entries = list(name, value, |v| match v {
                    Value::Array(pair) => match pair.as_slice() {
                        [from, to] => {
                            Some(MccEntry::Range(small(from, MAX_MCC)?, small(to, MAX_MCC)?))
                        }
                        _ => None,
                    },
                    other => small(other, MAX_MCC).map(MccEntry::Code),
                })?;
                self.mcc = Some(entries);
            }
            "categories" => {
                let categories = list(name, value, |v| {
                    let name = v.as_str()?;
                    CATEGORIES.into_iter().find(|c| c.as_str() == name)
                })?;
                self.categories = Some(categories);
            }
            "hold" => {
                let Some(hold) = value.as_bool() else {
                    return Err(FilterError::field(name, "true or false"));
                };
                self.hold = Some(hold);
            }
            unknown => return Err(FilterError::unknown(unknown)),
        }
        Ok(())
    }

    /// The rules of the protocol that code can break through the builders: ranges, and
    /// lists with no values. Of more than one broken, the field first in the protocol's
    /// table is named, as go-monobank-sdk does.
    pub(crate) fn check(&self) -> Result<(), FilterError> {
        has_values("accounts", self.accounts.as_deref())?;
        for (name, amount) in [
            ("minAmount", self.min_amount),
            ("maxAmount", self.max_amount),
        ] {
            if amount.is_some_and(|amount| amount > MAX_AMOUNT) {
                return Err(FilterError::field(name, AMOUNT_EXPECTED));
            }
        }
        if let (Some(min), Some(max)) = (self.min_amount, self.max_amount)
            && min > max
        {
            return Err(FilterError::new(
                "the field \"minAmount\" is above \"maxAmount\"",
            ));
        }
        has_values("currencyCodes", self.currency_codes.as_deref())?;
        if let Some(codes) = &self.currency_codes
            && codes.iter().any(|&code| code > MAX_CURRENCY_CODE)
        {
            return Err(FilterError::field(
                "currencyCodes",
                "a list of integers from 0 to 999",
            ));
        }
        has_values("mcc", self.mcc.as_deref())?;
        for entry in self.mcc.iter().flatten() {
            let (from, to) = entry.bounds();
            if from > MAX_MCC || to > MAX_MCC {
                return Err(FilterError::field("mcc", MCC_EXPECTED));
            }
            if from > to {
                return Err(FilterError::new(
                    "the field \"mcc\" has a range whose first code is above its last",
                ));
            }
        }
        has_values("categories", self.categories.as_deref())
    }
}

/// Refuses a list set to no values: it would match nothing, and is mostly a mistake.
fn has_values<T>(name: &str, list: Option<&[T]>) -> Result<(), FilterError> {
    if list.is_some_and(<[T]>::is_empty) {
        return Err(FilterError {
            message: Cow::Owned(format!(
                "the field \"{name}\" must have at least one value (leave it out to match all)"
            )),
        });
    }
    Ok(())
}

const MCC_EXPECTED: &str = "a list of codes from 0 to 9999 and [from, to] ranges";
const AMOUNT_EXPECTED: &str = "an integer from 0 to 9223372036854775807";
const DUPLICATE_KEY: &str = "the filter has a key more than once";

/// A list whose every item `item` reads, or the field's error.
fn list<T>(
    name: &str,
    value: &Value,
    item: impl Fn(&Value) -> Option<T>,
) -> Result<Vec<T>, FilterError> {
    let expected = match name {
        "accounts" => "a list of account or jar ids",
        "currencyCodes" => "a list of integers from 0 to 999",
        "mcc" => MCC_EXPECTED,
        _ => "a list of category names of the MCC table",
    };
    let Value::Array(values) = value else {
        return Err(FilterError::field(name, expected));
    };
    values
        .iter()
        .map(|v| item(v).ok_or_else(|| FilterError::field(name, expected)))
        .collect()
}

/// A non-negative integer of at most `max`; `None` for anything else (a float, a
/// string, a negative number).
fn small(value: &Value, max: u16) -> Option<u16> {
    let n = u16::try_from(value.as_u64()?).ok()?;
    (n <= max).then_some(n)
}

fn amount(name: &str, value: &Value) -> Result<u64, FilterError> {
    value
        .as_u64()
        .filter(|&amount| amount <= MAX_AMOUNT)
        .ok_or_else(|| FilterError::field(name, AMOUNT_EXPECTED))
}

/// A JSON value read with a check that no object in it has a key twice: `serde_json`
/// keeps the last one, and the protocol refuses the filter instead, so two readers
/// can never pick different values.
struct Strict(Value);

impl<'de> Deserialize<'de> for Strict {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(StrictVisitor).map(Strict)
    }
}

struct StrictVisitor;

impl<'de> Visitor<'de> for StrictVisitor {
    type Value = Value;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a JSON value")
    }

    fn visit_bool<E>(self, v: bool) -> Result<Value, E> {
        Ok(Value::Bool(v))
    }

    fn visit_i64<E>(self, v: i64) -> Result<Value, E> {
        Ok(Value::from(v))
    }

    fn visit_u64<E>(self, v: u64) -> Result<Value, E> {
        Ok(Value::from(v))
    }

    fn visit_f64<E>(self, v: f64) -> Result<Value, E> {
        Ok(Value::from(v))
    }

    fn visit_str<E>(self, v: &str) -> Result<Value, E> {
        Ok(Value::String(v.to_owned()))
    }

    fn visit_string<E>(self, v: String) -> Result<Value, E> {
        Ok(Value::String(v))
    }

    fn visit_unit<E>(self) -> Result<Value, E> {
        Ok(Value::Null)
    }

    fn visit_none<E>(self) -> Result<Value, E> {
        Ok(Value::Null)
    }

    fn visit_some<D: Deserializer<'de>>(self, deserializer: D) -> Result<Value, D::Error> {
        Strict::deserialize(deserializer).map(|value| value.0)
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Value, A::Error> {
        let mut values = Vec::new();
        while let Some(Strict(value)) = seq.next_element()? {
            values.push(value);
        }
        Ok(Value::Array(values))
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Value, A::Error> {
        let mut fields = Map::new();
        while let Some(key) = map.next_key::<String>()? {
            if fields.contains_key(&key) {
                return Err(de::Error::custom(DUPLICATE_KEY));
            }
            let Strict(value) = map.next_value()?;
            fields.insert(key, value);
        }
        Ok(Value::Object(fields))
    }
}

impl Serialize for Filter {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        #[derive(Serialize)]
        #[serde(rename_all = "camelCase")]
        struct Wire<'a> {
            #[serde(skip_serializing_if = "Option::is_none")]
            accounts: Option<&'a [AccountId]>,
            #[serde(skip_serializing_if = "Option::is_none")]
            direction: Option<&'static str>,
            #[serde(skip_serializing_if = "Option::is_none")]
            min_amount: Option<u64>,
            #[serde(skip_serializing_if = "Option::is_none")]
            max_amount: Option<u64>,
            #[serde(skip_serializing_if = "Option::is_none")]
            currency_codes: Option<&'a [u16]>,
            #[serde(skip_serializing_if = "Option::is_none")]
            mcc: Option<&'a [MccEntry]>,
            #[serde(skip_serializing_if = "Option::is_none")]
            categories: Option<Vec<&'static str>>,
            #[serde(skip_serializing_if = "Option::is_none")]
            hold: Option<bool>,
        }
        Wire {
            accounts: self.accounts.as_deref(),
            direction: self.direction.map(Direction::as_str),
            min_amount: self.min_amount,
            max_amount: self.max_amount,
            currency_codes: self.currency_codes.as_deref(),
            mcc: self.mcc.as_deref(),
            categories: self
                .categories
                .as_ref()
                .map(|categories| categories.iter().map(|c| c.as_str()).collect()),
            hold: self.hold,
        }
        .serialize(serializer)
    }
}

/// With the rules of [`Filter::from_json`], a key repeated in any object included.
impl<'de> Deserialize<'de> for Filter {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let Strict(value) = Strict::deserialize(deserializer)?;
        Self::from_value(&value).map_err(de::Error::custom)
    }
}

/// A filter that breaks the rules of protocol `relay/1`: `errCode` `BAD_FILTER`
/// (HTTP 400) in a relay's answer.
///
/// The message names the field and what it takes, never a value from the filter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FilterError {
    message: Cow<'static, str>,
}

impl FilterError {
    /// The `errCode` of the protocol: `"BAD_FILTER"`.
    pub const CODE: &'static str = "BAD_FILTER";

    fn new(message: &'static str) -> Self {
        Self {
            message: Cow::Borrowed(message),
        }
    }

    fn field(name: &str, expected: &str) -> Self {
        Self {
            message: Cow::Owned(format!("the field \"{name}\" must be {expected}")),
        }
    }

    fn unknown(name: &str) -> Self {
        Self {
            message: Cow::Owned(unknown_field_text(name)),
        }
    }

    /// The `errCode` of the protocol: `"BAD_FILTER"`.
    #[must_use]
    pub fn code(&self) -> &'static str {
        Self::CODE
    }
}

/// The text of an unknown field, the same in filter and body errors and in
/// go-monobank-sdk (#421, #498, #500): `unknown field "<name>"`, the name cut to 64 characters,
/// then escaped as a JSON string, so a quote, a backtick or a control character cannot
/// make the text ambiguous. The characters the bank's error text hides
/// ([`monobank_core::is_hidden_char`]: controls, line and paragraph separators, invisible
/// and direction marks, interlinear annotations) are written as `\uXXXX` with lowercase
/// hex, a surrogate pair beyond the BMP, so none of them can change how the text reads
/// and the name stays valid JSON. The name is the sender's own text: kept short.
pub(crate) fn unknown_field_text(name: &str) -> String {
    use std::fmt::Write as _;

    let cut: String = name.chars().take(64).collect();
    // A `String` always serializes; the fallback is never used.
    let json = serde_json::to_string(&cut).unwrap_or_else(|_| "\"\"".to_owned());
    // serde_json escapes only what JSON requires (below U+0020, `"`, `\`); the rest of
    // the set is left raw, and its escapes hold no character of the set themselves.
    let mut text = String::with_capacity("unknown field ".len() + json.len());
    text.push_str("unknown field ");
    for c in json.chars() {
        if monobank_core::is_hidden_char(c) {
            for unit in c.encode_utf16(&mut [0; 2]) {
                // Writing to a `String` cannot fail.
                let _ = write!(text, "\\u{unit:04x}");
            }
        } else {
            text.push(c);
        }
    }
    text
}

impl fmt::Display for FilterError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for FilterError {}

#[cfg(test)]
pub(super) fn all_categories() -> [Category; 20] {
    CATEGORIES
}
