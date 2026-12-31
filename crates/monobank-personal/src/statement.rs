//! A row of a statement, as `GET /personal/statement/...` and the webhook send it.

use core::fmt;

use jiff::Timestamp;
use monobank_core::ListOf;
use monobank_core::serde_helpers::unix_seconds;
use monobank_types::{Currency, Mcc, Money};
use serde::{Deserialize, Serialize};

use crate::client_info::Iban;
use crate::prelude::*;
use crate::redact::Redacted;

/// The rows of a statement answer, for reading them one by one. Public (hidden) for
/// `monobank-corporate`.
pub const STATEMENT_ROWS: [ListOf; 1] = [ListOf::new::<StatementItem>("").with_time(row_time)];

/// The time of a row that cannot be read: it keeps the walk's place.
fn row_time(row: &str) -> Option<i64> {
    #[derive(Deserialize)]
    struct Time {
        #[serde(with = "unix_seconds")]
        time: Timestamp,
    }
    Some(serde_json::from_str::<Time>(row).ok()?.time.as_second())
}

monobank_core::id_type! {
    /// The id of a statement row (`id`), unique per transaction.
    pub struct StatementItemId;
}

/// One transaction of an account's statement.
///
/// Amounts are in minor units (kopiyky, cents). Which currency each is in:
///
/// - [`operation_amount`](Self::operation_amount): the currency of the operation,
///   [`currency_code`](Self::currency_code); the method of the same name gives it as
///   [`Money`].
/// - [`amount`](Self::amount) and [`balance`](Self::balance): the currency of the
///   account, which is not in the row: take it from
///   [`Account::currency_code`](crate::Account::currency_code) and use
///   [`amount_in`](Self::amount_in), [`balance_in`](Self::balance_in).
/// - [`cashback_amount`](Self::cashback_amount): the account's cashback currency
///   ([`Account::cashback_type`](crate::Account::cashback_type)), hryvnias or miles.
/// - [`commission_rate`](Self::commission_rate): the spec does not say.
///
/// `currencyCode` is the operation's currency (checked live 2026-12-16; the spec says
/// account currency): on a row whose `currencyCode` differed from the account's,
/// `amount` and `operationAmount` differed too.
///
/// A row always has an id, a time, an amount and a currency. Any other field that the bank
/// leaves out, or sends in a form that cannot be read, is `None` (the description is
/// empty): one odd field does not cost the statement. `None` is not zero or `false`.
///
/// `Debug` hides the description, comment, receipt number, invoice id, balance and
/// counterparty. `Serialize` writes the SDK's JSON form (the bank's names), which
/// `Deserialize` reads back.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
pub struct StatementItem {
    /// The transaction's id (`id`).
    pub id: StatementItemId,
    /// When it happened (`time`, Unix seconds).
    #[serde(with = "unix_seconds")]
    pub time: Timestamp,
    /// What the bank's app shows as its title (`description`): for transfers, often a
    /// person's name.
    #[serde(default, deserialize_with = "crate::wire::readable_or_default")]
    pub description: String,
    /// The merchant category (`mcc`).
    #[serde(
        default,
        deserialize_with = "crate::wire::readable",
        skip_serializing_if = "Option::is_none"
    )]
    pub mcc: Option<Mcc>,
    /// The merchant category before the bank changed it (`originalMcc`).
    #[serde(
        default,
        deserialize_with = "crate::wire::readable",
        skip_serializing_if = "Option::is_none"
    )]
    pub original_mcc: Option<Mcc>,
    /// Whether the amount is only held, not yet settled (`hold`).
    #[serde(
        default,
        deserialize_with = "crate::wire::readable",
        skip_serializing_if = "Option::is_none"
    )]
    pub hold: Option<bool>,
    /// The amount in minor units of the account's currency (`amount`): negative for
    /// money out. See [`amount_in`](Self::amount_in).
    pub amount: i64,
    /// The amount in minor units of the operation's currency (`operationAmount`). See
    /// [`operation_amount()`](Self::operation_amount).
    #[serde(
        default,
        deserialize_with = "crate::wire::readable",
        skip_serializing_if = "Option::is_none"
    )]
    pub operation_amount: Option<i64>,
    /// The currency of the operation, that of `operationAmount` (`currencyCode`;
    /// corporate spec v261113, and checked live 2026-12-16; the personal spec `v261218`
    /// says account currency).
    pub currency_code: Currency,
    /// The commission in minor units (`commissionRate`).
    #[serde(
        default,
        deserialize_with = "crate::wire::readable",
        skip_serializing_if = "Option::is_none"
    )]
    pub commission_rate: Option<i64>,
    /// The cashback in minor units of the account's cashback currency
    /// (`cashbackAmount`).
    #[serde(
        default,
        deserialize_with = "crate::wire::readable",
        skip_serializing_if = "Option::is_none"
    )]
    pub cashback_amount: Option<i64>,
    /// The account's balance after the transaction, in minor units of the account's
    /// currency (`balance`). See [`balance_in`](Self::balance_in).
    #[serde(
        default,
        deserialize_with = "crate::wire::readable",
        skip_serializing_if = "Option::is_none"
    )]
    pub balance: Option<i64>,
    /// The comment the sender wrote (`comment`), if any.
    #[serde(
        default,
        deserialize_with = "crate::wire::readable",
        skip_serializing_if = "Option::is_none"
    )]
    pub comment: Option<String>,
    /// The receipt number for check.gov.ua (`receiptId`), if any.
    #[serde(
        default,
        deserialize_with = "crate::wire::readable",
        skip_serializing_if = "Option::is_none"
    )]
    pub receipt_id: Option<String>,
    /// `invoiceId`, only for money credited to a sole proprietor's (ФОП) account. The
    /// corporate spec v261113 calls it the id of an acquiring invoice; the personal
    /// spec `v261218` calls it the sole proprietor's receipt number.
    #[serde(
        default,
        deserialize_with = "crate::wire::readable",
        skip_serializing_if = "Option::is_none"
    )]
    pub invoice_id: Option<String>,
    /// The counterparty's EDRPOU code (`counterEdrpou`). May be absent; usually
    /// present for sole proprietor (ФОП) accounts (corporate spec v261113). A number is
    /// read as text.
    #[serde(
        default,
        deserialize_with = "crate::wire::text_or_number",
        skip_serializing_if = "Option::is_none"
    )]
    pub counter_edrpou: Option<String>,
    /// The counterparty's IBAN (`counterIban`). May be absent; usually present for
    /// sole proprietor (ФОП) accounts (corporate spec v261113).
    #[serde(
        default,
        deserialize_with = "crate::wire::readable",
        skip_serializing_if = "Option::is_none"
    )]
    pub counter_iban: Option<Iban>,
    /// The counterparty's name (`counterName`). May be absent; usually present for
    /// sole proprietor (ФОП) accounts (corporate spec v261113).
    #[serde(
        default,
        deserialize_with = "crate::wire::readable",
        skip_serializing_if = "Option::is_none"
    )]
    pub counter_name: Option<String>,
}

impl StatementItem {
    /// The amount in the operation's currency as [`Money`], if the row has one.
    #[must_use]
    pub fn operation_amount(&self) -> Option<Money> {
        Some(Money::new(self.operation_amount?, self.currency_code))
    }

    /// The amount as [`Money`] in `account_currency`, the
    /// [`currency_code`](crate::Account::currency_code) of the account the statement is
    /// for.
    #[must_use]
    pub fn amount_in(&self, account_currency: Currency) -> Money {
        Money::new(self.amount, account_currency)
    }

    /// The balance after the transaction as [`Money`] in `account_currency` (see
    /// [`amount_in`](Self::amount_in)), if the row has one.
    #[must_use]
    pub fn balance_in(&self, account_currency: Currency) -> Option<Money> {
        Some(Money::new(self.balance?, account_currency))
    }
}

impl fmt::Debug for StatementItem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let hidden = |value: &Option<String>| value.as_ref().map(|_| Redacted);
        f.debug_struct("StatementItem")
            .field("id", &self.id)
            .field("time", &self.time)
            .field("description", &Redacted)
            .field("mcc", &self.mcc)
            .field("original_mcc", &self.original_mcc)
            .field("hold", &self.hold)
            .field("amount", &self.amount)
            .field("operation_amount", &self.operation_amount)
            .field("currency_code", &self.currency_code)
            .field("commission_rate", &self.commission_rate)
            .field("cashback_amount", &self.cashback_amount)
            .field("balance", &self.balance.map(|_| Redacted))
            .field("comment", &hidden(&self.comment))
            .field("receipt_id", &hidden(&self.receipt_id))
            .field("invoice_id", &hidden(&self.invoice_id))
            .field("counter_edrpou", &hidden(&self.counter_edrpou))
            .field("counter_iban", &self.counter_iban)
            .field("counter_name", &hidden(&self.counter_name))
            .finish()
    }
}
