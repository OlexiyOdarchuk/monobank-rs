//! Account information: the accounts a consent covers, their balances and statements.
//!
//! Every call names the consent (`Consent-ID`), which must be
//! [`Valid`](crate::consent::ConsentStatus::Valid) and grant the right the call needs
//! ([`AccessRight`](crate::consent::AccessRight)). The consent id is also the key the
//! client's rate limiter counts these calls under, so
//! `IntervalLimiter::per_key(..)` paces each consent's `frequencyPerDay` on its own. Give
//! such a client `RetryPolicy::none()`: its repeats wait for the limiter's interval too,
//! which is hours here. Repeated reads may count towards the budget as well (the spec
//! does not say).
//!
//! When the customer is in front of your app, say so with
//! `Client::with_psu_ip_address`; for a refresh in the background, do not. The pure
//! forms ([`calls::accounts`](crate::calls::accounts) and the others) take the
//! customer's address as an argument instead, and [`calls::TransactionsPager`](crate::calls::TransactionsPager) walks a
//! statement page by page without I/O.

use alloc::collections::BTreeSet;
use core::fmt;
use core::net::IpAddr;

use jiff::Timestamp;
use jiff::civil::Date;
use monobank_core::{ApiRequest, Call, DecodeError, Error, ListOf, Result, Rows, in_place};
use monobank_core::{Method, StatusCode};
use monobank_types::Mcc;
use serde::{Deserialize, Serialize};

#[allow(unused_imports, reason = "only doc links use it")]
use crate::LinkClient as Client;
use crate::common::{
    AccountId, Amount, ConsentId, CurrencyCode, Href, Iban, Initial, PSU_IP_ADDRESS, PageId,
    Redacted, lenient_code_text, lenient_date, lenient_lines, lenient_timestamp, null_as_default,
    psu_ip_header, redact_opt, require,
};
use crate::prelude::*;

const ACCOUNTS: &str = "/v2/accounts";
const BALANCES: &str = "/v2/accounts/{accountId}/balances";
const TRANSACTIONS: &str = "/v2/accounts/{accountId}/transactions";

/// The consent header of the account calls.
const CONSENT_ID: &str = "Consent-ID";

monobank_core::string_enum! {
    /// The kind of a balance (`balanceType`). The spec has one today.
    #[doc(alias = "balanceType")]
    pub enum BalanceType {
        /// What can be spent now, including what is not booked yet.
        InterimAvailable = "interimAvailable",
    }
}

/// One balance of an account (`balance`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
#[doc(alias = "balance")]
pub struct Balance {
    /// The amount (`balanceAmount`).
    #[serde(rename = "balanceAmount")]
    pub balance_amount: Amount,
    /// What kind of balance (`balanceType`).
    #[serde(rename = "balanceType")]
    pub balance_type: BalanceType,
    /// Whether the credit limit is part of the amount (`creditLimitIncluded`): on a
    /// card it makes the balance look larger than the customer's own money.
    #[serde(
        rename = "creditLimitIncluded",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub credit_limit_included: Option<bool>,
}

/// One account a consent covers (`accountDetails`).
///
/// `Debug` masks the IBAN.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
#[doc(alias = "accountDetails")]
pub struct AccountDetails {
    /// The id the other account calls take (`resourceId`). Not the IBAN.
    #[serde(rename = "resourceId")]
    pub resource_id: AccountId,
    /// The IBAN (`iban`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub iban: Option<Iban>,
    /// The currency (`currency`).
    pub currency: CurrencyCode,
    /// The product, such as `"platinum"` (`product`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub product: Option<String>,
    /// Its balances, with [`Client::accounts_with_balances`] (`balances`). The spec
    /// does not say how this goes with the consent's rights, so an account may come
    /// without them.
    #[serde(
        default,
        skip_serializing_if = "Vec::is_empty",
        deserialize_with = "null_as_default"
    )]
    pub balances: Vec<Balance>,
}

/// The account a balance or statement answer is about (`accountReference`).
///
/// `Debug` masks the IBAN.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
#[doc(alias = "accountReference")]
pub struct AccountSummary {
    /// The IBAN (`iban`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub iban: Option<Iban>,
    /// The currency (`currency`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub currency: Option<CurrencyCode>,
    /// The product (`product`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub product: Option<String>,
}

/// The balances of an account: what [`Client::balances`] returns.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct Balances {
    /// The account (`account`).
    pub account: AccountSummary,
    /// Its balances (`balances`).
    #[serde(deserialize_with = "null_as_default")]
    pub balances: Vec<Balance>,
}

/// Which statement rows to read (`bookingStatus`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
#[doc(alias = "bookingStatus")]
pub enum BookingStatus {
    /// Booked rows only (`booked`).
    Booked,
    /// Rows not booked yet (`pending`).
    Pending,
    /// Both (`both`).
    Both,
}

impl BookingStatus {
    /// The value as the API writes it.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Booked => "booked",
            Self::Pending => "pending",
            Self::Both => "both",
        }
    }
}

/// What [`Client::transactions`] asks for: the rows (`bookingStatus`, required), the
/// period, and the page. `Debug` hides the page's cursor.
///
/// ```
/// use jiff::civil::date;
/// use monobank_openbanking::account::{BookingStatus, TransactionsQuery};
///
/// let query = TransactionsQuery::new(BookingStatus::Booked)
///     .date_from(date(2026, 11, 1))
///     .date_to(date(2026, 11, 30));
/// # let _ = query;
/// ```
#[derive(Clone, PartialEq, Eq)]
#[must_use]
pub struct TransactionsQuery {
    booking_status: BookingStatus,
    date_from: Option<Date>,
    date_to: Option<Date>,
    page: Option<PageId>,
}

impl fmt::Debug for TransactionsQuery {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TransactionsQuery")
            .field("booking_status", &self.booking_status)
            .field("date_from", &self.date_from)
            .field("date_to", &self.date_to)
            .field("page", &redact_opt(self.page.as_ref()))
            .finish()
    }
}

impl TransactionsQuery {
    /// The rows of `booking_status` (`bookingStatus`), of the bank's default period.
    pub fn new(booking_status: BookingStatus) -> Self {
        Self {
            booking_status,
            date_from: None,
            date_to: None,
            page: None,
        }
    }

    /// The first day of the period (`dateFrom`).
    pub fn date_from(mut self, day: Date) -> Self {
        self.date_from = Some(day);
        self
    }

    /// The last day of the period (`dateTo`).
    pub fn date_to(mut self, day: Date) -> Self {
        self.date_to = Some(day);
        self
    }

    /// The page after the one this cursor came from (`pageId`); see
    /// [`TransactionsPage::next_page`].
    pub fn page(mut self, page: PageId) -> Self {
        self.page = Some(page);
        self
    }

    fn apply(&self, request: ApiRequest) -> ApiRequest {
        request
            .query("bookingStatus", self.booking_status.as_str())
            .query_opt("dateFrom", self.date_from.map(|d| d.to_string()))
            .query_opt("dateTo", self.date_to.map(|d| d.to_string()))
            .query_opt("pageId", self.page.as_ref().map(PageId::as_str))
    }
}

monobank_core::id_type! {
    /// The id of a statement row (`transactionId`).
    #[doc(alias = "transactionId")]
    pub struct TransactionId;
}

/// The other side of a statement row (`partyDescription`). `Debug` shows the first
/// letter of the name.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
#[doc(alias = "partyDescription")]
pub struct Party {
    /// The name (`name`, at most 140 characters).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

impl fmt::Debug for Party {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Party")
            .field("name", &self.name.as_deref().map(Initial))
            .finish()
    }
}

/// The card part of a statement row (`cardTransactionDetails`). `Debug` hides the
/// merchant's name: it tells what a person bought.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
#[doc(alias = "cardTransactionDetails")]
pub struct CardTransaction {
    /// When (`transactionDateTime`, RFC 3339 with nanoseconds). `None` also for a
    /// value that is not such a time, so one odd row does not fail a page.
    #[serde(
        rename = "transactionDateTime",
        default,
        deserialize_with = "lenient_timestamp",
        skip_serializing_if = "Option::is_none"
    )]
    pub transaction_date_time: Option<Timestamp>,
    /// The merchant's trading name (`tradeName`).
    #[serde(rename = "tradeName", default, skip_serializing_if = "Option::is_none")]
    pub trade_name: Option<String>,
    /// The merchant category code as sent (`merchantCategoryCode`); see
    /// [`mcc`](Self::mcc). A number, which the spec does not allow, is kept as its
    /// text; `None` also for a value of another type.
    #[serde(
        rename = "merchantCategoryCode",
        default,
        deserialize_with = "lenient_code_text",
        skip_serializing_if = "Option::is_none"
    )]
    pub merchant_category_code: Option<String>,
}

impl fmt::Debug for CardTransaction {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CardTransaction")
            .field("transaction_date_time", &self.transaction_date_time)
            .field("trade_name", &redact_opt(self.trade_name.as_ref()))
            .field("merchant_category_code", &self.merchant_category_code)
            .finish()
    }
}

impl CardTransaction {
    /// The merchant category code, if it is exactly four digits (the spec's form);
    /// `None` for anything else.
    #[must_use]
    pub fn mcc(&self) -> Option<Mcc> {
        let code = self.merchant_category_code.as_deref()?;
        if code.len() != 4 || !code.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        code.parse().ok().map(Mcc::new)
    }
}

/// One statement row (`transaction`).
///
/// `Debug` masks the parties' names and hides the payment's purpose.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
#[doc(alias = "transaction")]
pub struct Transaction {
    /// Its id (`transactionId`).
    #[serde(
        rename = "transactionId",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub transaction_id: Option<TransactionId>,
    /// The day it was booked (`bookingDate`). `None` also for a value that is not a
    /// plain date.
    #[serde(
        rename = "bookingDate",
        default,
        deserialize_with = "lenient_date",
        skip_serializing_if = "Option::is_none"
    )]
    pub booking_date: Option<Date>,
    /// The amount, negative for money out (`transactionAmount`).
    #[serde(rename = "transactionAmount")]
    pub transaction_amount: Amount,
    /// Who got the money (`creditor`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub creditor: Option<Party>,
    /// Who sent it (`debtor`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub debtor: Option<Party>,
    /// The card part, for card rows (`cardTransaction`).
    #[serde(
        rename = "cardTransaction",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub card_transaction: Option<CardTransaction>,
    /// The payment's purpose (`remittanceInformationUnstructured`): one line of at
    /// most 140 characters, in a list as the API sends it. A value that is not a list
    /// is kept as one line, and one that is not text as its JSON text.
    #[serde(
        rename = "remittanceInformationUnstructured",
        default,
        skip_serializing_if = "Vec::is_empty",
        deserialize_with = "lenient_lines"
    )]
    pub remittance_information_unstructured: Vec<String>,
}

impl fmt::Debug for Transaction {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Transaction")
            .field("transaction_id", &self.transaction_id)
            .field("booking_date", &self.booking_date)
            .field("transaction_amount", &self.transaction_amount)
            .field("creditor", &self.creditor)
            .field("debtor", &self.debtor)
            .field("card_transaction", &self.card_transaction)
            .field(
                "remittance_information_unstructured",
                &self
                    .remittance_information_unstructured
                    .iter()
                    .map(|_| Redacted)
                    .collect::<Vec<_>>(),
            )
            .finish()
    }
}

/// The links of a statement page (`accountReportLinks`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
#[doc(alias = "accountReportLinks")]
pub struct ReportLinks {
    /// The first page (`first`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first: Option<Href>,
    /// The next page, while there is one (`next`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next: Option<Href>,
}

/// The rows of a statement page (`accountReport`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
#[doc(alias = "accountReport")]
pub struct AccountReport {
    /// Booked rows (`booked`).
    #[serde(
        default,
        skip_serializing_if = "Vec::is_empty",
        deserialize_with = "null_as_default"
    )]
    pub booked: Vec<Transaction>,
    /// Rows not booked yet (`pending`). Not in the spec, which lists only `booked`
    /// although `bookingStatus` can ask for pending rows; this is where the Berlin
    /// Group puts them. Empty if the bank sends none here.
    #[serde(
        default,
        skip_serializing_if = "Vec::is_empty",
        deserialize_with = "null_as_default"
    )]
    pub pending: Vec<Transaction>,
    /// The pages (`_links`).
    #[serde(rename = "_links", default, deserialize_with = "null_as_default")]
    pub links: ReportLinks,
}

/// One page of a statement: what [`Client::transactions`] returns.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct TransactionsPage {
    /// The account (`account`).
    pub account: AccountSummary,
    /// The rows; absent when the page has none (`transactions`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transactions: Option<AccountReport>,
}

impl TransactionsPage {
    /// The cursor of the next page: the `pageId` of `_links.next`, or `None` on the
    /// last page. The link may be absolute or relative to the API's host; only its
    /// query is read, as a form (`+` is a space, `%XX` a byte).
    ///
    /// `None` also for a `next` link whose `href` has no `pageId`, where the statement
    /// is not complete: [`TransactionsPager`] and `transactions_stream` end with an
    /// error there. A loop of your own can tell by [`ReportLinks::next`], which then
    /// has a non-empty `href`. An empty `href` is the end of the statement.
    #[must_use]
    pub fn next_page(&self) -> Option<PageId> {
        let next = self.transactions.as_ref()?.links.next.as_ref()?;
        let page = query_value(&next.href, "pageId")?;
        (!page.is_empty()).then(|| PageId::new(page))
    }

    /// Whether `_links.next` leads anywhere: an empty (or `null`) `href` does not, as
    /// a last page may look like that.
    fn has_next_link(&self) -> bool {
        self.transactions
            .as_ref()
            .and_then(|report| report.links.next.as_ref())
            .is_some_and(|next| !next.href.is_empty())
    }

    /// The rows of the page, booked then pending.
    pub fn rows(&self) -> impl Iterator<Item = &Transaction> {
        self.transactions
            .iter()
            .flat_map(|report| report.booked.iter().chain(&report.pending))
    }
}

const BOOKED: &str = "transactions.booked";
const PENDING: &str = "transactions.pending";

/// The lists of a statement page.
const TRANSACTION_ROWS: [ListOf; 2] = [
    ListOf::new::<Transaction>(BOOKED),
    ListOf::new::<Transaction>(PENDING),
];

#[derive(Deserialize)]
pub(crate) struct AccountsBody {
    #[serde(deserialize_with = "null_as_default")]
    accounts: Vec<AccountDetails>,
}

/// The value of the first `name` in the query of `href` (after `?`, before `#`), read
/// as `application/x-www-form-urlencoded`: names and values decoded, `+` as a space,
/// `%XX` as a byte, a `%` without two hex digits kept, bytes that are not UTF-8 as
/// U+FFFD. Without a URL parser, so that it builds for every chip.
pub(crate) fn query_value(href: &str, name: &str) -> Option<String> {
    // As the URL standard reads a URL: spaces and controls cut at both ends, tabs and
    // newlines dropped anywhere.
    let href: String = href
        .trim_matches(|c: char| c <= ' ')
        .chars()
        .filter(|c| !matches!(c, '\t' | '\n' | '\r'))
        .collect();
    let before_fragment = href.split('#').next().unwrap_or_default();
    let (_, query) = before_fragment.split_once('?')?;
    query
        .split('&')
        .filter(|pair| !pair.is_empty())
        .map(|pair| pair.split_once('=').unwrap_or((pair, "")))
        .find(|(key, _)| form_decode(key) == name)
        .map(|(_, value)| form_decode(value))
}

/// One name or value of a form: `+` is a space, `%XX` a byte (a `%` without two hex
/// digits stays), then UTF-8 with U+FFFD for bytes that are not.
fn form_decode(text: &str) -> String {
    fn hex(byte: u8) -> Option<u8> {
        char::from(byte)
            .to_digit(16)
            .and_then(|d| u8::try_from(d).ok())
    }
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while let Some(&byte) = bytes.get(i) {
        let escaped = (byte == b'%')
            .then(|| Some((hex(*bytes.get(i + 1)?)? << 4) | hex(*bytes.get(i + 2)?)?))
            .flatten();
        match (byte, escaped) {
            (_, Some(decoded)) => {
                out.push(decoded);
                i += 3;
            }
            (b'+', None) => {
                out.push(b' ');
                i += 1;
            }
            (other, None) => {
                out.push(other);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// The pure forms of the account calls, gathered in [`calls`](crate::calls). Written by
/// hand: they take the customer's address, which the clients pin on a view
/// (`Client::with_psu_ip_address`).
pub(crate) mod account_calls {
    use super::*;

    /// The accounts `consent` covers.
    ///
    /// `GET /v2/accounts`, with `Consent-ID`, and `PSU-IP-Address` when
    /// `psu_ip_address` is given (the customer is in front of your app).
    /// [Official docs](https://ob.mono.bank/#tag/Informaciya-pro-rahunki/paths/~1v2~1accounts/get).
    ///
    /// The pure form of [`Client::accounts`]: it builds the request and the step that
    /// reads its answer and sends nothing. Repeat it after a temporary failure (it
    /// only reads).
    ///
    /// # Errors
    ///
    /// [`Error::InvalidRequest`](crate::Error::InvalidRequest): `consent` is blank, or
    /// `psu_ip_address` is IPv6; the errors of the answer come from
    /// [`Call::finish`](monobank_core::Call::finish).
    #[doc(alias = "/v2/accounts")]
    #[doc(alias = "getAccountList")]
    pub fn accounts(
        consent: &ConsentId,
        psu_ip_address: Option<IpAddr>,
    ) -> Result<Call<Vec<AccountDetails>>> {
        account_list(consent, false, psu_ip_address)
    }

    /// The accounts `consent` covers, each with its balances (`withBalance=true`).
    ///
    /// `GET /v2/accounts?withBalance=true`, with `Consent-ID` (and `PSU-IP-Address`
    /// when given).
    /// [Official docs](https://ob.mono.bank/#tag/Informaciya-pro-rahunki/paths/~1v2~1accounts/get).
    ///
    /// The pure form of [`Client::accounts_with_balances`].
    ///
    /// # Errors
    ///
    /// As [`accounts`].
    #[doc(alias = "/v2/accounts")]
    #[doc(alias = "withBalance")]
    pub fn accounts_with_balances(
        consent: &ConsentId,
        psu_ip_address: Option<IpAddr>,
    ) -> Result<Call<Vec<AccountDetails>>> {
        account_list(consent, true, psu_ip_address)
    }

    /// The balances of one account.
    ///
    /// `GET /v2/accounts/{accountId}/balances`, with `Consent-ID` (and
    /// `PSU-IP-Address` when given).
    /// [Official docs](https://ob.mono.bank/#tag/Informaciya-pro-rahunki/paths/~1v2~1accounts~1{accountId}~1balances/get).
    ///
    /// The pure form of [`Client::balances`].
    ///
    /// # Errors
    ///
    /// [`Error::InvalidRequest`](crate::Error::InvalidRequest): `consent` is
    /// blank, or `psu_ip_address` is IPv6. A blank `account` is not refused here but
    /// when the path is built, by [`ApiRequest::path`](monobank_core::ApiRequest::path)
    /// of the call's request; nothing can be sent before that.
    #[doc(alias = "/v2/accounts/{accountId}/balances")]
    #[doc(alias = "getBalances")]
    pub fn balances(
        consent: &ConsentId,
        account: &AccountId,
        psu_ip_address: Option<IpAddr>,
    ) -> Result<Call<Balances>> {
        let request = ApiRequest::get(BALANCES).param("accountId", account.as_str());
        let request = account_request(request, consent, psu_ip_address)?;
        Ok(Call::json(request).naming_rows([ListOf::new::<Balance>("balances")]))
    }

    /// One page of an account's statement.
    ///
    /// `GET /v2/accounts/{accountId}/transactions`, with `Consent-ID`,
    /// `bookingStatus` and optionally `dateFrom`, `dateTo`, `pageId` (and
    /// `PSU-IP-Address` when given).
    /// [Official docs](https://ob.mono.bank/#tag/Informaciya-pro-rahunki/paths/~1v2~1accounts~1{accountId}~1transactions/get).
    ///
    /// The pure form of [`Client::transactions`]; [`TransactionsPager`] walks the
    /// pages.
    ///
    /// # Errors
    ///
    /// As [`balances`].
    #[doc(alias = "/v2/accounts/{accountId}/transactions")]
    #[doc(alias = "getTransactionList")]
    pub fn transactions(
        consent: &ConsentId,
        account: &AccountId,
        query: &TransactionsQuery,
        psu_ip_address: Option<IpAddr>,
    ) -> Result<Call<TransactionsPage>> {
        let request = transactions_request(consent, account, query, psu_ip_address)?;
        Ok(Call::json(request).naming_rows(TRANSACTION_ROWS))
    }

    /// [`transactions`] for the walk: the rows read one by one.
    pub(super) fn transaction_rows(
        consent: &ConsentId,
        account: &AccountId,
        query: &TransactionsQuery,
        psu_ip_address: Option<IpAddr>,
    ) -> Result<Call<Rows<TransactionsPage>>> {
        let request = transactions_request(consent, account, query, psu_ip_address)?;
        Ok(Call::json_rows(request, TRANSACTION_ROWS))
    }

    fn transactions_request(
        consent: &ConsentId,
        account: &AccountId,
        query: &TransactionsQuery,
        psu_ip_address: Option<IpAddr>,
    ) -> Result<ApiRequest> {
        let request = ApiRequest::get(TRANSACTIONS).param("accountId", account.as_str());
        account_request(query.apply(request), consent, psu_ip_address)
    }

    fn account_list(
        consent: &ConsentId,
        with_balance: bool,
        psu_ip_address: Option<IpAddr>,
    ) -> Result<Call<Vec<AccountDetails>>> {
        let request =
            ApiRequest::get(ACCOUNTS).query_opt("withBalance", with_balance.then_some("true"));
        let request = account_request(request, consent, psu_ip_address)?;
        let call: Call<AccountsBody> =
            Call::json(request).naming_rows([ListOf::new::<AccountDetails>("accounts")]);
        Ok(call.map(|body| body.accounts))
    }

    /// Adds `Consent-ID`, the customer's address if given, and the limiter key.
    fn account_request(
        request: ApiRequest,
        consent: &ConsentId,
        psu_ip_address: Option<IpAddr>,
    ) -> Result<ApiRequest> {
        require(consent.as_str(), "the consent id is empty")?;
        let request = request
            .try_header(CONSENT_ID, consent.as_str())?
            .limiter_key(consent.as_str());
        match psu_ip_address {
            Some(ip) => request.try_header(PSU_IP_ADDRESS, &psu_ip_header(ip)?),
            None => Ok(request),
        }
    }
}

/// An account's statement walked page by page, without I/O: the state of
/// `transactions_stream` of the clients, for a front-end of your own (a device).
///
/// Ask [`next_call`](Self::next_call) for the next page's call, run it, and hand its
/// answer to [`take`](Self::take), which gives the page's rows, booked then pending, an
/// [`Error::Row`] in the place of one that cannot be read, and remembers the next cursor.
/// The walk ends when `next_call` gives `None`. A next
/// cursor that was already followed (the bank looping), or a next link without a
/// `pageId` (an empty `href` is the end instead), ends it with one [`Error::Decode`]
/// from `next_call`, after that page's rows. If a call fails, stop: the pager has
/// nothing to repeat.
///
/// ```
/// use monobank_openbanking::account::{BookingStatus, TransactionsQuery};
/// use monobank_openbanking::calls::TransactionsPager;
/// use monobank_openbanking::{AccountId, ConsentId};
///
/// # fn run() -> monobank_openbanking::Result<()> {
/// let mut pager = TransactionsPager::new(
///     ConsentId::new("2409105jHHToBoHe3Lqw"),
///     AccountId::new("hH1eKFyoPmfLkhAuMB0ynA"),
///     TransactionsQuery::new(BookingStatus::Booked),
///     None,
/// );
/// while let Some(call) = pager.next_call() {
///     let call = call?;
///     // Send `call.request()` (with an `X-Request-ID`), then:
///     # type Page = monobank_openbanking::account::TransactionsPage;
///     # let page: Page = serde_json::from_str(r#"{"account":{}}"#).unwrap();
///     # let page = page.into();
///     for row in pager.take(page) {
///         match row {
///             Ok(row) => println!("{:?}", row.transaction_amount),
///             // One row is missing, and the walk goes on.
///             Err(error) => eprintln!("{error}"),
///         }
///     }
/// }
/// # Ok(())
/// # }
/// ```
pub struct TransactionsPager {
    consent: ConsentId,
    account: AccountId,
    psu_ip_address: Option<IpAddr>,
    /// The next page to ask for; `None` when there is none.
    query: Option<TransactionsQuery>,
    /// The query of the call `next_call` gave last, until its page is taken.
    pending: Option<TransactionsQuery>,
    /// The cursors already followed (the starting one too).
    seen: BTreeSet<PageId>,
    /// Why the last page's next link cannot be followed, until `next_call` says so.
    stuck: Option<&'static str>,
}

impl fmt::Debug for TransactionsPager {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TransactionsPager")
            .field("consent", &self.consent)
            .field("account", &self.account)
            // Personal data, masked as in the clients' `Debug`.
            .field("psu_ip_address", &redact_opt(self.psu_ip_address.as_ref()))
            .field("query", &self.query)
            .field("pending", &self.pending)
            // How many, not which: they are page cursors.
            .field("seen", &self.seen.len())
            .field("stuck", &self.stuck)
            .finish()
    }
}

impl TransactionsPager {
    /// A walk of `account`'s statement under `consent`, from `query`'s page (or the
    /// first); `psu_ip_address` as for [`calls::transactions`](crate::calls::transactions).
    #[must_use]
    pub fn new(
        consent: ConsentId,
        account: AccountId,
        query: TransactionsQuery,
        psu_ip_address: Option<IpAddr>,
    ) -> Self {
        let seen = query.page.iter().cloned().collect();
        Self {
            consent,
            account,
            psu_ip_address,
            query: Some(query),
            pending: None,
            seen,
            stuck: None,
        }
    }

    /// The call of the next page, `None` when the walk is over.
    ///
    /// # Errors
    ///
    /// Once, then `None`: [`Error::InvalidRequest`] if the call cannot be made (a blank
    /// consent id, an IPv6 address); [`Error::Decode`] if the last page's next cursor
    /// was already followed, or it had a next link without a `pageId`. A blank account id is refused later, when the path of the
    /// call's request is built ([`ApiRequest::path`](monobank_core::ApiRequest::path)).
    pub fn next_call(&mut self) -> Option<Result<Call<Rows<TransactionsPage>>>> {
        if let Some(why) = self.stuck.take() {
            return Some(Err(unfollowable(why)));
        }
        let query = self.query.take()?;
        let call = account_calls::transaction_rows(
            &self.consent,
            &self.account,
            &query,
            self.psu_ip_address,
        );
        if call.is_ok() {
            self.pending = Some(query);
        }
        Some(call)
    }

    /// The rows of `page`, the answer to the last call, booked then pending, with an
    /// [`Error::Row`] in the place of each that cannot be read; its next cursor is the next
    /// call's.
    pub fn take(&mut self, page: Rows<TransactionsPage>) -> Vec<Result<Transaction>> {
        let (page, lost) = page.into_parts();
        if let Some(query) = self.pending.take() {
            match page.next_page() {
                Some(next) if self.seen.insert(next.clone()) => {
                    self.query = Some(query.page(next));
                }
                Some(_) => self.stuck = Some(LOOPED),
                None if page.has_next_link() => self.stuck = Some(NO_PAGE_ID),
                None => {}
            }
        }
        let AccountReport {
            booked, pending, ..
        } = page.transactions.unwrap_or_default();
        let (lost_pending, lost_booked): (Vec<_>, Vec<_>) = lost
            .into_iter()
            .partition(|row| row.list() == Some("pending"));
        in_place(booked, lost_booked)
            .chain(in_place(pending, lost_pending))
            .map(|row| row.map_err(Error::from))
            .collect()
    }
}

const LOOPED: &str = "the bank's next statement page was already read; stopping instead of looping";
const NO_PAGE_ID: &str = "the bank's next statement page link has no pageId; \
     stopping, as the statement is not complete";

/// The bank sent a next-page link the walk cannot follow, so a decode error (no body
/// is kept: it holds personal data).
fn unfollowable(why: &'static str) -> Error {
    use serde::de::Error as _;
    Error::Decode(DecodeError::new(
        Method::GET,
        TRANSACTIONS,
        StatusCode::OK,
        serde_json::Error::custom(why),
        b"",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page(json: &str) -> TransactionsPage {
        serde_json::from_str(json).unwrap()
    }

    #[test]
    fn next_page_reads_the_cursor() {
        let next = page(
            r#"{"account":{},"transactions":{"_links":{"next":{"href":"https://ob.example/ext/v2/accounts/a/transactions?bookingStatus=booked&pageId=Fo-TMxv%2B1"}}}}"#,
        );
        assert_eq!(next.next_page(), Some(PageId::new("Fo-TMxv+1")));
        let relative = page(
            r#"{"account":{},"transactions":{"_links":{"next":{"href":"/ext/v2/accounts/a/transactions?pageId=abc"}}}}"#,
        );
        assert_eq!(relative.next_page(), Some(PageId::new("abc")));
        for last in [
            r#"{"account":{}}"#,
            r#"{"account":{},"transactions":{}}"#,
            r#"{"account":{},"transactions":{"_links":{"first":{"href":"/x?pageId=1"}}}}"#,
            r#"{"account":{},"transactions":{"_links":{"next":{"href":"/x?pageId="}}}}"#,
            r#"{"account":{},"transactions":{"_links":{"next":{"href":"/x"}}}}"#,
        ] {
            assert_eq!(page(last).next_page(), None, "{last}");
        }
    }

    /// A page with one booked row (`row` as its `transactionId`) and the next cursor.
    fn page_with(row: &str, next: Option<&str>) -> Rows<TransactionsPage> {
        let links = next.map_or(String::new(), |next| {
            format!(
                r#","_links":{{"next":{{"href":"/v2/accounts/a/transactions?pageId={next}"}}}}"#
            )
        });
        page(&format!(
            r#"{{"account":{{}},"transactions":{{"booked":[{{"transactionId":"{row}","transactionAmount":{{"amount":"1.00","currency":"UAH"}}}}]{links}}}}}"#
        ))
        .into()
    }

    fn pager(start: Option<&str>) -> TransactionsPager {
        let mut query = TransactionsQuery::new(BookingStatus::Booked);
        if let Some(start) = start {
            query = query.page(PageId::new(start));
        }
        TransactionsPager::new(ConsentId::new("c1"), AccountId::new("a"), query, None)
    }

    /// As the docs of the pure calls say: the consent id is refused by the call, the
    /// account id by the path, so nothing can be sent to `/v2/accounts//balances`.
    #[test]
    fn a_blank_account_id_is_refused_when_the_path_is_built() {
        let (consent, blank) = (ConsentId::new("c1"), AccountId::new(" "));
        let call = account_calls::balances(&consent, &blank, None).unwrap();
        assert!(matches!(
            call.request().path(),
            Err(Error::InvalidRequest(_))
        ));
        assert!(matches!(
            call.request().path_and_query(),
            Err(Error::InvalidRequest(_))
        ));
        let consent = ConsentId::new(" ");
        assert!(matches!(
            account_calls::balances(&consent, &AccountId::new("a"), None),
            Err(Error::InvalidRequest(_))
        ));
    }

    /// As both clients do with the address pinned by `with_psu_ip_address`.
    #[test]
    fn debug_of_the_pager_hides_the_customers_address_and_account() {
        let pager = |ip: Option<&str>| {
            TransactionsPager::new(
                ConsentId::new("c1"),
                AccountId::new("acc-1"),
                TransactionsQuery::new(BookingStatus::Booked),
                ip.map(|ip| ip.parse().unwrap()),
            )
        };
        let with = pager(Some("203.0.113.7"));
        for debug in [format!("{with:?}"), format!("{with:#?}")] {
            assert!(!debug.contains("203.0.113.7"), "{debug}");
            // Both ids are masked as everywhere.
            assert!(!debug.contains("acc-1"), "{debug}");
            assert!(!debug.contains("c1"), "{debug}");
        }
        assert!(format!("{with:?}").contains("psu_ip_address: Some(***)"));
        // Whether there is an address stays visible.
        let without = format!("{:?}", pager(None));
        assert!(without.contains("psu_ip_address: None"), "{without}");
    }

    /// The path and query of the pager's next call, `None` at the end.
    fn next_path(pager: &mut TransactionsPager) -> Option<String> {
        let call = pager.next_call()?.unwrap();
        Some(call.request().path_and_query().unwrap())
    }

    fn row_ids(rows: &[Result<Transaction>]) -> Vec<String> {
        rows.iter()
            .map(|row| match row {
                Ok(row) => row.transaction_id.as_ref().unwrap().as_str().to_owned(),
                Err(Error::Row(row)) => format!("!{}", row.number()),
                Err(error) => panic!("{error:?}"),
            })
            .collect()
    }

    /// Both lists of a page read row by row, each row in its place, and the walk goes on.
    #[test]
    fn a_row_that_cannot_be_read_does_not_cost_the_others() {
        let good = |id: &str| {
            format!(
                r#"{{"transactionId":"{id}","transactionAmount":{{"amount":"1.00","currency":"UAH"}}}}"#
            )
        };
        for bad in [
            "null",
            "[]",
            r#"{"transactionId":"x"}"#,
            r#"{"transactionId":"x","transactionAmount":{"amount":"1.00","amount":"2.00","currency":"UAH"}}"#,
        ] {
            let body = format!(
                r#"{{"account":{{}},"transactions":{{"pending":[{},{bad}],"booked":[{bad},{},{},{bad}],
                "_links":{{"next":{{"href":"/x?pageId=p2"}}}}}}}}"#,
                good("p"),
                good("a"),
                good("b"),
            );
            let headers = monobank_core::Headers::new();
            let answer = monobank_core::Answer::new(StatusCode::OK, &headers, body.as_bytes());
            let mut pager = pager(None);
            let page = pager.next_call().unwrap().unwrap().finish(&answer, None);
            let rows = pager.take(page.unwrap());
            assert_eq!(row_ids(&rows), ["!1", "a", "b", "!4", "p", "!2"], "{bad}");
            let list = |at: usize| match &rows[at] {
                Err(Error::Row(row)) => row.list(),
                _ => None,
            };
            assert_eq!((list(0), list(5)), (Some("booked"), Some("pending")));
            // The bank gives the same page and cursor again: the end, with the reason.
            let page = pager.next_call().unwrap().unwrap().finish(&answer, None);
            assert_eq!(pager.take(page.unwrap()).len(), 6);
            assert!(matches!(pager.next_call(), Some(Err(Error::Decode(_)))));
            assert!(pager.next_call().is_none());
            // One page by hand: all or nothing.
            let page = account_calls::transactions(
                &ConsentId::new("c1"),
                &AccountId::new("a"),
                &TransactionsQuery::new(BookingStatus::Booked),
                None,
            );
            let Err(Error::Decode(error)) = page.unwrap().finish(&answer, None) else {
                panic!("{bad}");
            };
            assert_eq!(error.row().map(monobank_core::RowError::number), Some(1));
        }
    }

    #[test]
    fn the_pager_follows_the_cursors_to_the_last_page() {
        let mut pager = pager(None);
        assert_eq!(
            next_path(&mut pager).as_deref(),
            Some("/v2/accounts/a/transactions?bookingStatus=booked")
        );
        // Nothing more to ask until the page is in.
        assert!(pager.next_call().is_none());
        assert_eq!(row_ids(&pager.take(page_with("r1", Some("p2")))), ["r1"]);
        assert_eq!(
            next_path(&mut pager).as_deref(),
            Some("/v2/accounts/a/transactions?bookingStatus=booked&pageId=p2")
        );
        assert_eq!(row_ids(&pager.take(page_with("r2", None))), ["r2"]);
        assert!(pager.next_call().is_none());
        assert!(pager.next_call().is_none());
    }

    #[test]
    fn the_pager_calls_carry_the_consent_and_the_customer() {
        let ip = IpAddr::from([203, 0, 113, 7]);
        let query = TransactionsQuery::new(BookingStatus::Booked);
        let mut pager =
            TransactionsPager::new(ConsentId::new("c1"), AccountId::new("a"), query, Some(ip));
        let call = pager.next_call().unwrap().unwrap();
        let headers = call.request().headers();
        assert_eq!(headers.get_str("consent-id"), Some("c1"));
        assert_eq!(headers.get_str("psu-ip-address"), Some("203.0.113.7"));
    }

    #[test]
    fn a_cursor_already_followed_ends_the_walk_after_its_rows() {
        let mut pager = pager(None);
        next_path(&mut pager);
        assert_eq!(row_ids(&pager.take(page_with("r1", Some("p2")))), ["r1"]);
        next_path(&mut pager);
        // The bank sends p2 again: the rows come, then one error, then the end.
        assert_eq!(row_ids(&pager.take(page_with("r2", Some("p2")))), ["r2"]);
        let error = pager.next_call().unwrap().unwrap_err();
        assert!(matches!(error, Error::Decode(_)), "{error:?}");
        assert!(pager.next_call().is_none());
    }

    #[test]
    fn the_starting_cursor_counts_as_followed() {
        let mut pager = pager(Some("p1"));
        assert_eq!(
            next_path(&mut pager).as_deref(),
            Some("/v2/accounts/a/transactions?bookingStatus=booked&pageId=p1")
        );
        assert_eq!(row_ids(&pager.take(page_with("r1", Some("p1")))), ["r1"]);
        assert!(matches!(pager.next_call(), Some(Err(Error::Decode(_)))));
        assert!(pager.next_call().is_none());
    }

    #[test]
    fn a_call_that_cannot_be_made_is_the_one_error() {
        let query = TransactionsQuery::new(BookingStatus::Booked);
        let mut pager =
            TransactionsPager::new(ConsentId::new(""), AccountId::new("a"), query, None);
        assert!(matches!(
            pager.next_call(),
            Some(Err(Error::InvalidRequest(_)))
        ));
        assert!(pager.next_call().is_none());
        let ipv6 = TransactionsQuery::new(BookingStatus::Booked);
        let mut pager = TransactionsPager::new(
            ConsentId::new("c1"),
            AccountId::new("a"),
            ipv6,
            Some(IpAddr::from([0u16, 0, 0, 0, 0, 0, 0, 1])),
        );
        assert!(matches!(
            pager.next_call(),
            Some(Err(Error::InvalidRequest(_)))
        ));
        assert!(pager.next_call().is_none());
    }

    #[test]
    fn a_page_taken_without_a_call_moves_nothing() {
        let mut pager = pager(None);
        // Rows of a page nobody asked for are given back, its cursor is not followed.
        assert_eq!(row_ids(&pager.take(page_with("r0", Some("p9")))), ["r0"]);
        assert_eq!(
            next_path(&mut pager).as_deref(),
            Some("/v2/accounts/a/transactions?bookingStatus=booked")
        );
    }

    /// The query is read as a form, by the rules of the URL standard's
    /// `application/x-www-form-urlencoded` parser.
    #[test]
    fn query_value_reads_the_query_as_a_form() {
        for (href, want) in [
            ("https://ob.example/x?pageId=abc", Some("abc")),
            ("/x?a=1&pageId=Fo-TMxv%2B1&b=2", Some("Fo-TMxv+1")),
            ("/x?pageId=a+b", Some("a b")),
            ("/x?pageId=%zz", Some("%zz")),
            ("/x?pageId=%4", Some("%4")),
            ("/x?pageId=100%", Some("100%")),
            ("/x?pageId=%D0%B0", Some("а")),
            ("/x?pageId=%FF", Some("\u{FFFD}")),
            ("/x?pageId=a=b", Some("a=b")),
            ("/x?pageId", Some("")),
            ("/x?pageId=", Some("")),
            ("/x?pageId=a#pageId=b", Some("a")),
            ("/x#?pageId=a", None),
            ("/x?pageId=first&pageId=second", Some("first")),
            ("/x?page%49d=encoded-name", Some("encoded-name")),
            ("/x?page+Id=no", None),
            ("/x?&&pageId=after-empty", Some("after-empty")),
            ("/x?pageid=case", None),
            ("/x", None),
            ("", None),
            ("?pageId=bare", Some("bare")),
            // The URL standard drops tabs and newlines anywhere, and spaces and controls
            // at both ends, before it reads a URL.
            ("/x?pageId=a\tb\nc\r", Some("abc")),
            ("/x?pageId=ab  ", Some("ab")),
            ("  /x?pageId=ab", Some("ab")),
            ("/x?pageId=a b", Some("a b")),
        ] {
            assert_eq!(query_value(href, "pageId").as_deref(), want, "{href}");
        }
    }

    /// The same values as the `url` crate's `query_pairs` on links the bank could
    /// send: an independent reader of the same standard.
    #[cfg(feature = "std")]
    #[test]
    fn query_value_agrees_with_the_url_parser() {
        let base = url::Url::parse("https://openbanking.invalid/").unwrap();
        for query in [
            "pageId=abc",
            "bookingStatus=booked&pageId=Fo-TMxv%2B1",
            "pageId=a+b%20c",
            "pageId=%zz%4%",
            "pageId=%D0%B0%D0%B1",
            "pageId=%FF%FE",
            "x=1&&pageId=2&pageId=3",
            "page%49d=4",
            "pageId",
            "pageId=",
            "pageId=a=b=c",
            "pageId=a;b",
            "pageId=%2B%26%3D",
            "pageId=a\tb\n",
            "pageId=a b",
            "pageId=\u{0456}%D1%97",
            "pageId=%EF%BB%BFx",
        ] {
            for prefix in [
                "https://ob.example/ext/v2/accounts/a/transactions?",
                "/ext/x?",
                "x?",
            ] {
                let href = format!("{prefix}{query}#frag");
                let parsed = url::Url::parse(&href)
                    .or_else(|_| base.join(&href))
                    .unwrap();
                let want = parsed
                    .query_pairs()
                    .find(|(name, _)| name == "pageId")
                    .map(|(_, value)| value.into_owned());
                assert_eq!(query_value(&href, "pageId"), want, "{href}");
            }
        }
    }

    #[test]
    fn mcc_is_four_digits_only() {
        let card = |code: &str| CardTransaction {
            transaction_date_time: None,
            trade_name: None,
            merchant_category_code: Some(code.to_owned()),
        };
        assert_eq!(card("5411").mcc(), Some(Mcc::new(5411)));
        assert_eq!(card("0742").mcc(), Some(Mcc::new(742)));
        for bad in ["12", "+123", "54111", "54a1", "", " 541"] {
            assert_eq!(card(bad).mcc(), None, "{bad:?}");
        }
    }

    #[test]
    fn debug_hides_names_and_purpose() {
        let row: Transaction = serde_json::from_str(
            r#"{"transactionAmount":{"currency":"UAH","amount":"-100.02"},
                "creditor":{"name":"Іваненко Іван"},
                "cardTransaction":{"tradeName":"Аптека Здоров'я","merchantCategoryCode":"5912"},
                "remittanceInformationUnstructured":["Оплата за послуги згідно рахунку 314415"]}"#,
        )
        .unwrap();
        let debug = format!("{row:?}");
        for hidden in ["Іваненко", "Аптека", "314415"] {
            assert!(!debug.contains(hidden), "{debug}");
        }
        assert!(debug.contains("-100.02"), "{debug}");
    }
}
