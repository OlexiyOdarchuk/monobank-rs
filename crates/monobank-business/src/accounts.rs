//! The company's accounts and their balances.

use jiff::civil::Date;
use monobank_core::{ApiRequest, Call, ListOf, endpoints};
use monobank_types::{Currency, Money};
use serde::{Deserialize, Serialize};

#[cfg(feature = "blocking")]
use crate::blocking;
#[cfg(feature = "tokio")]
use crate::client::Client;
use crate::common::{
    AmountError, DecimalAmount, Iban, check_period, lenient_date, lenient_or_default, require_iban,
};
use crate::prelude::*;

const ACCOUNTS: &str = "/ext/v1/accounts";
const ACCOUNT: &str = "/ext/v1/accounts/{IBAN}";
const BALANCES: &str = "/ext/v1/accounts/{iban}/balances";

/// One of the company's accounts (`Account`), from [`Client::accounts`](crate::LinkClient::accounts) and
/// [`Client::account`](crate::LinkClient::account).
///
/// `Debug` shows the IBAN as its country and last 4 characters.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct Account {
    /// The account's IBAN (`iban`).
    pub iban: Iban,
    /// The account's currency (`currency`, an ISO 4217 number such as 980).
    /// `None` if the answer has none or sends what is no code, such as 0, so that one
    /// account does not lose the others.
    #[serde(
        default,
        deserialize_with = "monobank_core::serde_helpers::readable_or_noted",
        skip_serializing_if = "Option::is_none"
    )]
    pub currency: Option<Currency>,
    /// The current balance in whole currency units with a fraction (`balance`, such as
    /// `42.00`), exactly as the bank wrote it; see
    /// [`balance_money`](Self::balance_money).
    pub balance: DecimalAmount,
}

impl Account {
    /// The balance as [`Money`] in the account's currency.
    ///
    /// # Errors
    ///
    /// [`AmountError`]: the currency is missing, is not in the SDK's ISO 4217 table or has no minor
    /// unit there (its decimals are unknown), or the balance has more decimals than the currency or does not fit
    /// `i64` minor units.
    pub fn balance_money(&self) -> Result<Money, AmountError> {
        self.balance
            .to_money(self.currency.ok_or(AmountError::NoCurrency)?)
    }
}

/// The balance of an account at the end of one day (`BalancesResponse`), from
/// [`Client::account_balances`](crate::LinkClient::account_balances).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
#[doc(alias = "BalancesResponse")]
pub struct DailyBalance {
    /// The day (`date`); `None` if the bank leaves it out or writes something that is
    /// not a `YYYY-MM-DD` date, so that one row does not lose the others.
    #[serde(
        default,
        deserialize_with = "lenient_date",
        skip_serializing_if = "Option::is_none"
    )]
    pub date: Option<Date>,
    /// The balance on that day in whole currency units (`balance`), exactly as the
    /// bank wrote it; the currency is the account's. See
    /// [`balance_in`](Self::balance_in).
    pub balance: DecimalAmount,
    /// Whether the balance is final (`isFinal`): every operation of the day is done.
    /// `false` while operations of the day may still come.
    #[serde(default, deserialize_with = "lenient_or_default")]
    pub is_final: bool,
}

impl DailyBalance {
    /// The balance as [`Money`] in `currency`, the account's
    /// ([`Account::currency`]).
    ///
    /// # Errors
    ///
    /// As [`DecimalAmount::to_money`].
    pub fn balance_in(&self, currency: Currency) -> Result<Money, AmountError> {
        self.balance.to_money(currency)
    }
}

endpoints! {
    /// The pure forms of the accounts endpoints, gathered in [`calls`](crate::calls).
    pub(crate) mod accounts_calls;
    #[cfg(feature = "tokio")]
    impl Client via send;
    impl blocking::Client via send;

    /// Every account of the company, one row per account (a company may hold several in
    /// one currency).
    ///
    /// `GET /ext/v1/accounts`.
    /// [Official docs](https://corp-api.monobank.ua/docs/#tag/account-details/operation/get-all-accounts).
    ///
    /// Retried after a temporary failure (it only reads).
    ///
    /// # Errors
    ///
    /// - [`Error::Api`](crate::Error::Api): 403 for a wrong or revoked token; 429 when
    ///   the company's limit is spent; also 400, 404 and 406, which the spec lists
    ///   without saying when.
    /// - [`Error::InvalidRequest`](crate::Error::InvalidRequest): the token is empty or
    ///   not a valid header; nothing was sent.
    /// - [`Error::Transport`](crate::Error::Transport),
    ///   [`Error::Decode`](crate::Error::Decode) (an empty body included),
    ///   [`Error::ResponseTooLarge`](crate::Error::ResponseTooLarge).
    ///
    /// # Examples
    ///
    /// ```
    /// use monobank_business::calls;
    ///
    /// # fn main() -> monobank_business::Result<()> {
    /// // The async client sends it: `for account in client.accounts().await? { .. }`, and
    /// // `account.balance_money()?` reads each balance.
    /// let call = calls::accounts()?;
    /// assert_eq!(call.request().path_and_query()?, "/ext/v1/accounts");
    /// # Ok(())
    /// # }
    /// ```
    #[doc(alias = "/ext/v1/accounts")]
    #[doc(alias = "get-all-accounts")]
    pub fn accounts(&self) -> Vec<Account> {
        Call::json(ApiRequest::get(ACCOUNTS)).naming_rows([ListOf::new::<Account>("")])
    }

    /// One account by its IBAN.
    ///
    /// `GET /ext/v1/accounts/{IBAN}`.
    /// [Official docs](https://corp-api.monobank.ua/docs/#tag/account-details/operation/get-account).
    ///
    /// Retried after a temporary failure (it only reads). The IBAN travels in the path
    /// but never reaches errors or logs, which carry the path template only.
    ///
    /// # Errors
    ///
    /// - [`Error::Api`](crate::Error::Api): 404 for an IBAN that is not the company's;
    ///   otherwise as [`accounts`](crate::LinkClient::accounts).
    /// - [`Error::InvalidRequest`](crate::Error::InvalidRequest): `iban` is not an IBAN;
    ///   nothing was sent.
    /// - As [`accounts`](crate::LinkClient::accounts).
    #[doc(alias = "/ext/v1/accounts/{IBAN}")]
    #[doc(alias = "get-account")]
    pub fn account(&self, iban: &Iban) -> Account {
        require_iban(iban, "the account")?;
        ApiRequest::get(ACCOUNT).param("IBAN", iban.as_str())
    }

    /// The account's balance at the end of each day from `from` to `to`, both
    /// included.
    ///
    /// `GET /ext/v1/accounts/{iban}/balances?dateFrom=YYYY-MM-DD&dateTo=YYYY-MM-DD`.
    /// [Official docs](https://corp-api.monobank.ua/docs/#tag/account-details/operation/get-account-balances).
    ///
    /// The spec states no longest period. Retried after a temporary failure (it only
    /// reads).
    ///
    /// # Errors
    ///
    /// - [`Error::InvalidRequest`](crate::Error::InvalidRequest): `iban` is not an IBAN,
    ///   `to` is before `from`, or a year is not 1 to 9999; nothing was sent.
    /// - As [`account`](crate::LinkClient::account).
    ///
    /// # Examples
    ///
    /// ```
    /// use jiff::civil::date;
    /// use monobank_business::{Iban, calls};
    ///
    /// # fn main() -> monobank_business::Result<()> {
    /// let iban = Iban::new("UA293220010000026002700000002");
    /// // The async client: `client.account_balances(&iban, from, to).await?`, then
    /// // `day.balance_in(currency)?` for each day (`currency` of the `client.account`).
    /// let call = calls::account_balances(&iban, date(2025, 1, 1), date(2025, 1, 31))?;
    /// assert_eq!(
    ///     call.request().query_string().as_deref(),
    ///     Some("dateFrom=2025-01-01&dateTo=2025-01-31")
    /// );
    /// # Ok(())
    /// # }
    /// ```
    #[doc(alias = "/ext/v1/accounts/{iban}/balances")]
    #[doc(alias = "get-account-balances")]
    pub fn account_balances(
        &self,
        iban: &Iban,
        from: Date,
        to: Date,
    ) -> Vec<DailyBalance> {
        require_iban(iban, "the account")?;
        check_period(from, to, "the balance period ends before it starts")?;
        let request = ApiRequest::get(BALANCES)
            .param("iban", iban.as_str())
            .query("dateFrom", from.to_string())
            .query("dateTo", to.to_string());
        Call::json(request).naming_rows([ListOf::new::<DailyBalance>("")])
    }
}
