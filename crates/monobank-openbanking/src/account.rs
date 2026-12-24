//! Account information: the accounts a consent covers, their balances and statements.
//!
//! Every call names the consent (`Consent-ID`), which must be
//! [`Valid`](crate::consent::ConsentStatus::Valid) and grant the right the call needs
//! ([`AccessRight`](crate::consent::AccessRight)). The consent id is also the key the
//! client's rate limiter counts these calls under, so
//! `IntervalLimiter::per_key(..)` paces each consent's `frequencyPerDay` on its own.
//!
//! When the customer is in front of your app, say so with
//! [`Client::with_psu_ip_address`]; for a refresh in the background, do not.

use std::collections::{HashSet, VecDeque};
use std::fmt;

use futures_util::Stream;
use jiff::Timestamp;
use jiff::civil::Date;
use monobank_core::{ApiRequest, DecodeError, Error, Result};
use monobank_core::{Method, StatusCode};
use monobank_types::Mcc;
use serde::{Deserialize, Serialize};
use url::Url;

use crate::Client;
use crate::common::{
    AccountId, Amount, ConsentId, CurrencyCode, Href, Iban, Initial, PSU_IP_ADDRESS, PageId,
    Redacted, lenient_date, lenient_timestamp, psu_ip_header, redact_opt, require,
};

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
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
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
/// period, and the page.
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
#[derive(Debug, Clone, PartialEq, Eq)]
#[must_use]
pub struct TransactionsQuery {
    booking_status: BookingStatus,
    date_from: Option<Date>,
    date_to: Option<Date>,
    page: Option<PageId>,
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
    /// [`mcc`](Self::mcc).
    #[serde(
        rename = "merchantCategoryCode",
        default,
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
    /// most 140 characters, in a list as the API sends it.
    #[serde(
        rename = "remittanceInformationUnstructured",
        default,
        skip_serializing_if = "Vec::is_empty"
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
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub booked: Vec<Transaction>,
    /// Rows not booked yet (`pending`). Not in the spec, which lists only `booked`
    /// although `bookingStatus` can ask for pending rows; this is where the Berlin
    /// Group puts them. Empty if the bank sends none here.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pending: Vec<Transaction>,
    /// The pages (`_links`).
    #[serde(rename = "_links", default)]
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
    /// last page (also when the link cannot be read: that means stop, not retry).
    #[must_use]
    pub fn next_page(&self) -> Option<PageId> {
        let next = self.transactions.as_ref()?.links.next.as_ref()?;
        // The link may be relative to the API's host.
        let url = Url::parse(&next.href)
            .or_else(|_| {
                Url::parse("https://openbanking.invalid/").and_then(|b| b.join(&next.href))
            })
            .ok()?;
        let page = url
            .query_pairs()
            .find(|(name, _)| name == "pageId")
            .map(|(_, value)| value.into_owned())?;
        (!page.is_empty()).then(|| PageId::new(page))
    }

    /// The rows of the page, booked then pending.
    pub fn rows(&self) -> impl Iterator<Item = &Transaction> {
        self.transactions
            .iter()
            .flat_map(|report| report.booked.iter().chain(&report.pending))
    }

    fn into_rows(self) -> impl Iterator<Item = Transaction> {
        self.transactions
            .into_iter()
            .flat_map(|report| report.booked.into_iter().chain(report.pending))
    }
}

#[derive(Deserialize)]
pub(crate) struct AccountsBody {
    accounts: Vec<AccountDetails>,
}

impl Client {
    /// The accounts `consent` covers.
    ///
    /// `GET /v2/accounts`, with `Consent-ID`.
    /// [Official docs](https://ob.mono.bank/#tag/Informaciya-pro-rahunki/paths/~1v2~1accounts/get).
    ///
    /// [`AccountDetails::resource_id`] is what [`balances`](Self::balances) and
    /// [`transactions`](Self::transactions) take. Repeated after a temporary failure.
    ///
    /// # Errors
    ///
    /// - [`Error::Api`](crate::Error::Api): 400, 401 (the certificate, or a consent
    ///   that is not valid), 500.
    /// - [`Error::InvalidRequest`](crate::Error::InvalidRequest): `consent` is empty;
    ///   nothing sent.
    /// - [`Error::Transport`](crate::Error::Transport),
    ///   [`Error::Decode`](crate::Error::Decode),
    ///   [`Error::ResponseTooLarge`](crate::Error::ResponseTooLarge).
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use monobank_openbanking::account::{BookingStatus, TransactionsQuery};
    /// use monobank_openbanking::{Client, ConsentId};
    ///
    /// # async fn run(client: Client) -> monobank_openbanking::Result<()> {
    /// let consent = ConsentId::new("2409105jHHToBoHe3Lqw");
    /// for account in client.accounts(&consent).await? {
    ///     let balances = client.balances(&consent, &account.resource_id).await?;
    ///     let page = client
    ///         .transactions(&consent, &account.resource_id, &TransactionsQuery::new(BookingStatus::Booked))
    ///         .await?;
    ///     println!("{} balances, {} rows", balances.balances.len(), page.rows().count());
    /// }
    /// # Ok(())
    /// # }
    /// ```
    #[doc(alias = "/v2/accounts")]
    #[doc(alias = "getAccountList")]
    pub async fn accounts(&self, consent: &ConsentId) -> Result<Vec<AccountDetails>> {
        self.account_list(consent, false).await
    }

    /// The accounts `consent` covers, each with its balances (`withBalance=true`): one
    /// call instead of one more per account.
    ///
    /// `GET /v2/accounts?withBalance=true`, with `Consent-ID`.
    /// [Official docs](https://ob.mono.bank/#tag/Informaciya-pro-rahunki/paths/~1v2~1accounts/get).
    ///
    /// The spec does not say how this goes with the consent's rights: an account may
    /// come without balances. Repeated after a temporary failure.
    ///
    /// # Errors
    ///
    /// As [`accounts`](Self::accounts).
    #[doc(alias = "/v2/accounts")]
    #[doc(alias = "withBalance")]
    pub async fn accounts_with_balances(&self, consent: &ConsentId) -> Result<Vec<AccountDetails>> {
        self.account_list(consent, true).await
    }

    async fn account_list(
        &self,
        consent: &ConsentId,
        with_balance: bool,
    ) -> Result<Vec<AccountDetails>> {
        let call =
            ApiRequest::get(ACCOUNTS).query_opt("withBalance", with_balance.then_some("true"));
        let call = self.account_call(call, consent)?;
        Ok(self.send::<AccountsBody>(call).await?.body.accounts)
    }

    /// The balances of one account.
    ///
    /// `GET /v2/accounts/{accountId}/balances`, with `Consent-ID`.
    /// [Official docs](https://ob.mono.bank/#tag/Informaciya-pro-rahunki/paths/~1v2~1accounts~1{accountId}~1balances/get).
    ///
    /// The consent must grant [`AccessRight::Balances`](crate::consent::AccessRight)
    /// on the account. Repeated after a temporary failure.
    ///
    /// # Errors
    ///
    /// - [`Error::Api`](crate::Error::Api): 400, 401, 500.
    /// - [`Error::InvalidRequest`](crate::Error::InvalidRequest): `consent` or
    ///   `account` is empty; nothing sent.
    /// - [`Error::Transport`](crate::Error::Transport),
    ///   [`Error::Decode`](crate::Error::Decode),
    ///   [`Error::ResponseTooLarge`](crate::Error::ResponseTooLarge).
    #[doc(alias = "/v2/accounts/{accountId}/balances")]
    #[doc(alias = "getBalances")]
    pub async fn balances(&self, consent: &ConsentId, account: &AccountId) -> Result<Balances> {
        let call = ApiRequest::get(BALANCES).param("accountId", account.as_str());
        let call = self.account_call(call, consent)?;
        Ok(self.send(call).await?.body)
    }

    /// One page of an account's statement.
    ///
    /// `GET /v2/accounts/{accountId}/transactions`, with `Consent-ID`, `bookingStatus`
    /// and optionally `dateFrom`, `dateTo`, `pageId`.
    /// [Official docs](https://ob.mono.bank/#tag/Informaciya-pro-rahunki/paths/~1v2~1accounts~1{accountId}~1transactions/get).
    ///
    /// The consent must grant [`AccessRight::Transactions`](crate::consent::AccessRight)
    /// on the account. For the next page, ask again with
    /// [`TransactionsQuery::page`] and [`TransactionsPage::next_page`], or let
    /// [`transactions_stream`](Self::transactions_stream) do it. Repeated after a
    /// temporary failure.
    ///
    /// # Errors
    ///
    /// - [`Error::Api`](crate::Error::Api): the spec lists no error answers for this
    ///   call; expect those of the others (400, 401, 500).
    /// - [`Error::InvalidRequest`](crate::Error::InvalidRequest): `consent` or
    ///   `account` is empty; nothing sent.
    /// - [`Error::Transport`](crate::Error::Transport),
    ///   [`Error::Decode`](crate::Error::Decode),
    ///   [`Error::ResponseTooLarge`](crate::Error::ResponseTooLarge).
    #[doc(alias = "/v2/accounts/{accountId}/transactions")]
    #[doc(alias = "getTransactionList")]
    pub async fn transactions(
        &self,
        consent: &ConsentId,
        account: &AccountId,
        query: &TransactionsQuery,
    ) -> Result<TransactionsPage> {
        let call = query.apply(ApiRequest::get(TRANSACTIONS).param("accountId", account.as_str()));
        let call = self.account_call(call, consent)?;
        Ok(self.send(call).await?.body)
    }

    /// Every row of an account's statement, page after page from `query`'s page (or
    /// the first), as a stream: booked rows, then pending ones, of each page.
    ///
    /// Calls `GET /v2/accounts/{accountId}/transactions`, with `Consent-ID`.
    /// [Official docs](https://ob.mono.bank/#tag/Informaciya-pro-rahunki/paths/~1v2~1accounts~1{accountId}~1transactions/get).
    ///
    /// Each page is one [`transactions`](Self::transactions) call, made when the
    /// stream needs it; dropping the stream stops. An error ends the stream after the
    /// rows before it. A page whose next cursor was already read (the bank looping)
    /// ends it, after that page's rows, with [`Error::Decode`](crate::Error::Decode)
    /// instead of looping. Each page gets its own `X-Request-ID`: one pinned with
    /// [`with_request_id`](Self::with_request_id) is not used here, as it would name
    /// several requests.
    ///
    /// # Errors
    ///
    /// An error is the stream's last item; the rows before it are correct.
    ///
    /// - [`Error::Decode`](crate::Error::Decode): the bank gave a next-page cursor that
    ///   was already followed.
    /// - The errors of [`transactions`](Self::transactions), from any of its calls.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use futures_util::TryStreamExt;
    /// use monobank_openbanking::account::{BookingStatus, TransactionsQuery};
    /// use monobank_openbanking::{AccountId, Client, ConsentId};
    ///
    /// # async fn run(client: Client) -> monobank_openbanking::Result<()> {
    /// let rows: Vec<_> = client
    ///     .transactions_stream(
    ///         ConsentId::new("2409105jHHToBoHe3Lqw"),
    ///         AccountId::new("hH1eKFyoPmfLkhAuMB0ynA"),
    ///         TransactionsQuery::new(BookingStatus::Booked),
    ///     )
    ///     .try_collect()
    ///     .await?;
    /// println!("{} rows", rows.len());
    /// # Ok(())
    /// # }
    /// ```
    #[doc(alias = "/v2/accounts/{accountId}/transactions")]
    pub fn transactions_stream(
        &self,
        consent: ConsentId,
        account: AccountId,
        query: TransactionsQuery,
    ) -> impl Stream<Item = Result<Transaction>> + Send + 'static {
        let seen = query.page.iter().cloned().collect();
        let pager = Pager {
            client: self.without_request_id(),
            consent,
            account,
            query: Some(query),
            rows: VecDeque::new(),
            seen,
            looped: false,
        };
        futures_util::stream::unfold(pager, |mut pager| async move {
            loop {
                if let Some(row) = pager.rows.pop_front() {
                    return Some((Ok(row), pager));
                }
                if pager.looped {
                    pager.looped = false;
                    return Some((Err(looped()), pager));
                }
                let query = pager.query.take()?;
                if let Err(e) = pager.fetch(&query).await {
                    return Some((Err(e), pager));
                }
            }
        })
    }

    /// Adds `Consent-ID`, the customer's address if pinned, and the limiter key.
    fn account_call(&self, call: ApiRequest, consent: &ConsentId) -> Result<ApiRequest> {
        require(consent.as_str(), "the consent id is empty")?;
        let call = call
            .try_header(CONSENT_ID, consent.as_str())?
            .limiter_key(consent.as_str());
        match self.psu_ip_address() {
            Some(ip) => call.try_header(PSU_IP_ADDRESS, &psu_ip_header(ip)?),
            None => Ok(call),
        }
    }
}

/// The state of [`Client::transactions_stream`].
struct Pager {
    client: Client,
    consent: ConsentId,
    account: AccountId,
    /// The next page to fetch; `None` when there is none (or after an error).
    query: Option<TransactionsQuery>,
    rows: VecDeque<Transaction>,
    /// The cursors already followed (the starting one too): a bank that sends one again
    /// would loop forever.
    seen: HashSet<PageId>,
    /// The last page's next cursor was already followed: once its rows are out, the
    /// stream ends with [`looped`].
    looped: bool,
}

impl Pager {
    async fn fetch(&mut self, query: &TransactionsQuery) -> Result<()> {
        let page = self
            .client
            .transactions(&self.consent, &self.account, query)
            .await?;
        if let Some(next) = page.next_page() {
            if self.seen.insert(next.clone()) {
                self.query = Some(query.clone().page(next));
            } else {
                self.looped = true;
            }
        }
        self.rows.extend(page.into_rows());
        Ok(())
    }
}

/// The bank sent a next-page cursor that was already followed: an answer the stream
/// cannot use, so a decode error (no body is kept: it holds personal data).
fn looped() -> Error {
    use serde::de::Error as _;
    Error::Decode(DecodeError::new(
        Method::GET,
        TRANSACTIONS,
        StatusCode::OK,
        serde_json::Error::custom(
            "the bank's next statement page was already read; stopping instead of looping",
        ),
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
