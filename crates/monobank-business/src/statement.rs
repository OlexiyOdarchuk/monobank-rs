//! The statement of an account: operations over a period, and one operation by id.

use core::fmt;

#[cfg(feature = "tokio")]
use futures_util::Stream;
#[cfg(feature = "tokio")]
use futures_util::future::Either;
use jiff::Timestamp;
use monobank_core::serde_helpers::{unix_seconds, unix_seconds_option};
use monobank_core::{ApiRequest, Call, ListOf, endpoints};
use monobank_types::{Currency, Money};
use serde::{Deserialize, Serialize};

#[cfg(feature = "blocking")]
use crate::blocking;
#[cfg(feature = "tokio")]
use crate::client::Client;
use crate::common::{
    ExternalReference, Iban, PaymentId, invalid, lenient, lenient_or_default, null_as_default,
    require_iban, require_id, text_or_number,
};
#[cfg(feature = "tokio")]
use crate::pages;
use crate::pages::{STATEMENT_PAGE_ROWS, STATEMENT_ROUTE};
use crate::prelude::*;
use crate::redact::{Initial, Redacted, initial_opt, redact_opt};

/// The rows of a statement answer, for reading them one by one.
pub(crate) const STATEMENT_ROWS: [ListOf; 1] =
    [ListOf::new::<StatementItem>("").with_time(row_time)];

/// The time of a row that cannot be read: it keeps the walk's place.
fn row_time(row: &str) -> Option<i64> {
    #[derive(Deserialize)]
    struct Time {
        #[serde(with = "unix_seconds")]
        time: Timestamp,
    }
    Some(serde_json::from_str::<Time>(row).ok()?.time.as_second())
}

const STATEMENT_FROM: &str = "/ext/v1/statement/{account}/{from}";
const STATEMENT_ITEM: &str = "/ext/v1/statement";

monobank_core::string_enum! {
    /// Where an operation is (`status`).
    pub enum OperationStatus {
        /// Done.
        Done = "DONE",
        /// Not done yet.
        Pending = "PENDING",
        /// Declined.
        Declined = "DECLINED",
    }
}

monobank_core::string_enum! {
    /// The order of [`Client::statement`](crate::LinkClient::statement)'s answer (`direction`).
    ///
    /// The spec (`1.0.2`) marks the parameter deprecated, defaults it to `DOWN`, and
    /// says "UP - Спочатку повертати нові операції, DOWN - спочатку повертати старі
    /// операції". Whether the bank still honours it is not confirmed.
    pub enum StatementDirection {
        /// Newest first.
        Up = "UP",
        /// Oldest first (the default).
        Down = "DOWN",
    }
}

/// Who really pays a budget payment, as the statement shows it (`ultimateDebit`).
///
/// `Debug` hides both fields: they can name a person.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
pub struct StatementUltimateDebit {
    /// The payer's name (`name`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// The payer's ЄДРПОУ, tax number or document (`idCode`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id_code: Option<String>,
}

impl fmt::Debug for StatementUltimateDebit {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StatementUltimateDebit")
            .field("name", &initial_opt(self.name.as_ref()))
            .field("id_code", &redact_opt(self.id_code.as_ref()))
            .finish()
    }
}

/// A time in Unix seconds, or `None` for anything else.
fn lenient_seconds<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<Timestamp>, D::Error> {
    let value = serde_json::Value::deserialize(deserializer)?;
    Ok(value
        .as_i64()
        .and_then(|second| Timestamp::from_second(second).ok()))
}

/// One operation of an account's statement (`StatementItem`).
///
/// `Debug` hides the receipt id, purpose, counterparty and real payer.
/// The spec marks no field required; `id`, `time` and `amount` are read as required all the same,
/// as a row without them cannot be told apart or placed in time. `reverse` must be a flag if
/// it comes. Any other field of an unexpected form is absent, and the row stays.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
pub struct StatementItem {
    /// The payment's id (`id`).
    pub id: PaymentId,
    /// Your id of the payment, if you gave one (`externalReference`).
    #[serde(
        default,
        deserialize_with = "text_or_number",
        skip_serializing_if = "Option::is_none"
    )]
    pub external_reference: Option<ExternalReference>,
    /// When it was created (`time`, Unix seconds).
    #[serde(with = "unix_seconds")]
    pub time: Timestamp,
    /// When it was carried out (`completedTime`, Unix seconds).
    #[serde(
        default,
        serialize_with = "unix_seconds_option::serialize",
        deserialize_with = "lenient_seconds",
        skip_serializing_if = "Option::is_none"
    )]
    pub completed_time: Option<Timestamp>,
    /// The purpose of the payment (`description`).
    #[serde(default, deserialize_with = "lenient_or_default")]
    pub description: String,
    /// The amount in minor units of the account's currency (`amount`): negative for
    /// money out. See [`amount()`](Self::amount).
    pub amount: i64,
    /// The currency (`currencyCode`). The spec documents the ISO number as text
    /// (`"980"`); go-monobank-sdk saw the letter code (`"UAH"`). Both are read;
    /// `None` if the field is missing or neither (`"0"` and `"1000"` are no codes), so
    /// one odd row cannot fail a page.
    #[serde(
        default,
        deserialize_with = "monobank_core::serde_helpers::readable_or_noted",
        skip_serializing_if = "Option::is_none"
    )]
    pub currency_code: Option<Currency>,
    /// The receipt number for check.gov.ua (`receiptId`), if any.
    #[serde(
        default,
        deserialize_with = "lenient",
        skip_serializing_if = "Option::is_none"
    )]
    pub receipt_id: Option<String>,
    /// The counterparty's ЄДРПОУ (`counterEdrpou`): who paid in, or who was paid.
    #[serde(
        default,
        deserialize_with = "text_or_number",
        skip_serializing_if = "Option::is_none"
    )]
    pub counter_edrpou: Option<String>,
    /// The counterparty's IBAN (`counterIban`).
    #[serde(
        default,
        deserialize_with = "lenient",
        skip_serializing_if = "Option::is_none"
    )]
    pub counter_iban: Option<Iban>,
    /// The counterparty's name (`counterName`).
    #[serde(
        default,
        deserialize_with = "lenient",
        skip_serializing_if = "Option::is_none"
    )]
    pub counter_name: Option<String>,
    /// Whether this is a reversal (`reverse`).
    #[serde(default, deserialize_with = "null_as_default")]
    pub reverse: bool,
    /// Where the operation is (`status`); `None` if the bank leaves it out (the spec
    /// marks no field required) or sends something that is not a text.
    #[serde(
        default,
        deserialize_with = "lenient",
        skip_serializing_if = "Option::is_none"
    )]
    pub status: Option<OperationStatus>,
    /// Who really pays, for budget payments (`ultimateDebit`).
    #[serde(
        default,
        deserialize_with = "lenient",
        skip_serializing_if = "Option::is_none"
    )]
    pub ultimate_debit: Option<StatementUltimateDebit>,
}

impl StatementItem {
    /// The amount as [`Money`], if the currency is known.
    #[must_use]
    pub fn amount(&self) -> Option<Money> {
        Some(Money::new(self.amount, self.currency_code?))
    }
}

impl fmt::Debug for StatementItem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StatementItem")
            .field("id", &self.id)
            .field("external_reference", &self.external_reference)
            .field("time", &self.time)
            .field("completed_time", &self.completed_time)
            .field("description", &Redacted)
            .field("amount", &self.amount)
            .field("currency_code", &self.currency_code)
            .field("receipt_id", &redact_opt(self.receipt_id.as_ref()))
            .field("counter_edrpou", &redact_opt(self.counter_edrpou.as_ref()))
            .field("counter_iban", &self.counter_iban)
            .field("counter_name", &self.counter_name.as_deref().map(Initial))
            .field("reverse", &self.reverse)
            .field("status", &self.status)
            .field("ultimate_debit", &self.ultimate_debit)
            .finish()
    }
}

/// Which operations [`Client::statement`](crate::LinkClient::statement) reads: from a time, to a time or now, at most
/// `limit` of them.
///
/// ```
/// use jiff::{Timestamp, ToSpan};
/// use monobank_business::statement::StatementQuery;
///
/// let now = Timestamp::now();
/// let day = StatementQuery::since(now - 24.hours()).to(now).limit(500);
/// # let _ = day;
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
#[must_use]
pub struct StatementQuery {
    from: Timestamp,
    to: Option<Timestamp>,
    limit: Option<u16>,
    direction: Option<StatementDirection>,
}

impl StatementQuery {
    /// Operations from `from` on (`{from}`, whole Unix seconds, included). It must not
    /// be before 1970-01-01T00:00:00Z.
    pub fn since(from: Timestamp) -> Self {
        Self {
            from,
            to: None,
            limit: None,
            direction: None,
        }
    }

    /// Operations up to `to` (`{to}`, whole Unix seconds, included as far as the
    /// spec's example shows). Without it the bank reads up to now.
    pub fn to(mut self, to: Timestamp) -> Self {
        self.to = Some(to);
        self
    }

    /// At most `limit` operations (`limit`, 1 to 500; the bank's default is 10).
    pub fn limit(mut self, limit: u16) -> Self {
        self.limit = Some(limit);
        self
    }

    /// The order of the answer (`direction`, deprecated by the spec; see
    /// [`StatementDirection`]).
    pub fn direction(mut self, direction: StatementDirection) -> Self {
        self.direction = Some(direction);
        self
    }
}

/// Which operation [`Client::statement_payment`](crate::LinkClient::statement_payment) reads: by the bank's id or by yours.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum PaymentLookup {
    /// By the bank's id (`id`).
    Id(PaymentId),
    /// By your id (`externalReference`).
    ExternalReference(ExternalReference),
}

impl From<PaymentId> for PaymentLookup {
    fn from(id: PaymentId) -> Self {
        Self::Id(id)
    }
}

impl From<ExternalReference> for PaymentLookup {
    fn from(reference: ExternalReference) -> Self {
        Self::ExternalReference(reference)
    }
}

endpoints! {
    /// The pure forms of the statement endpoints, gathered in [`calls`](crate::calls).
    pub(crate) mod statement_calls;
    #[cfg(feature = "tokio")]
    impl Client via send;
    impl blocking::Client via send;

    /// The operations of an account in a period, as one call returns them.
    ///
    /// `GET /ext/v1/statement/{account}/{from}/{to}?limit=..&direction=..`, or
    /// without `/{to}` when the query has no end (the bank then reads up to now).
    /// [Official docs](https://corp-api.monobank.ua/docs/#tag/statement-operations/operation/get-statement).
    ///
    /// `to` must be at least one second after `from` once both are cut to whole
    /// seconds, as they go on the wire. go-monobank-sdk saw the bank
    /// refuse `from == to` with 400 (not confirmed here), so the SDK refuses it before
    /// sending, as go-monobank-sdk does. [`statement_stream`]
    /// never sends it either.
    ///
    /// One call returns at most `limit` operations (the bank's default is 10, the
    /// maximum 500) and says nothing of the ones it left out. For a whole period use
    /// [`statement_stream`]. The spec states no longest
    /// period. Retried after a temporary failure (it only reads).
    ///
    /// # Errors
    ///
    /// - [`Error::InvalidRequest`](crate::Error::InvalidRequest): `account` is not an
    ///   IBAN, `from` is before 1970, `to` is not after `from` in whole seconds (`to ==
    ///   from` included), or `limit` is not 1 to 500; nothing was sent.
    /// - [`Error::Api`](crate::Error::Api): 400 for a period or account the bank
    ///   refuses; 403 for a wrong token; 404 for an account that is not the
    ///   company's; 429 when the company's limit is spent.
    /// - [`Error::Transport`](crate::Error::Transport),
    ///   [`Error::Decode`](crate::Error::Decode),
    ///   [`Error::ResponseTooLarge`](crate::Error::ResponseTooLarge).
    ///
    /// # Examples
    ///
    /// ```
    /// use monobank_business::statement::StatementQuery;
    /// use monobank_business::{Iban, Timestamp, calls};
    ///
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// let iban = Iban::new("UA293220010000026000000000001");
    /// let since = Timestamp::from_second(1_767_225_600)?;
    /// // The async client: `for row in client.statement(&iban, &query).await? { .. }`.
    /// let call = calls::statement(&iban, &StatementQuery::since(since).limit(500))?;
    /// assert_eq!(call.request().query_string().as_deref(), Some("limit=500"));
    /// # Ok(())
    /// # }
    /// ```
    ///
    #[doc(alias = "/ext/v1/statement/{account}/{from}/{to}")]
    #[cfg_attr(
        any(feature = "tokio", feature = "blocking"),
        doc = "[`statement_stream`]: crate::LinkClient::statement_stream"
    )]
    #[cfg_attr(
        not(any(feature = "tokio", feature = "blocking")),
        doc = concat!(
            "[`statement_stream`]: https://docs.rs/monobank-business/",
            env!("CARGO_PKG_VERSION"),
            "/monobank_business/struct.Client.html#method.statement_stream"
        )
    )]
    #[doc(alias = "get-statement")]
    pub fn statement(
        &self,
        account: &Iban,
        query: &StatementQuery,
    ) -> Vec<StatementItem> {
        require_iban(account, "the account")?;
        let from = query.from.as_second();
        if from < 0 {
            return Err(invalid("the statement must not start before 1970"));
        }
        let to = query.to.map(Timestamp::as_second);
        // Whole seconds, as on the wire: the bank refuses `from == to` (Go's B8).
        if to.is_some_and(|to| to <= from) {
            return Err(invalid(
                "the statement must end at least a second after it starts",
            ));
        }
        if query
            .limit
            .is_some_and(|limit| !(1..=STATEMENT_PAGE_ROWS).contains(&limit))
        {
            return Err(invalid("a statement limit must be 1 to 500"));
        }
        let request = match to {
            Some(to) => ApiRequest::get(STATEMENT_ROUTE).param("to", to.to_string()),
            None => ApiRequest::get(STATEMENT_FROM),
        };
        let request = request
            .param("account", account.as_str())
            .param("from", from.to_string())
            .query_opt(
                "direction",
                query.direction.as_ref().map(StatementDirection::as_str),
            )
            .query_opt("limit", query.limit.map(|limit| limit.to_string()));
        Call::json(request).naming_rows(STATEMENT_ROWS)
    }

    /// One operation of the statement, by the bank's id or by yours: to check that a
    /// payment you prepared has reached the statement, and how it ended.
    ///
    /// `GET /ext/v1/statement?id=...` or `GET /ext/v1/statement?externalReference=...`.
    /// [Official docs](https://corp-api.monobank.ua/docs/#tag/statement-operations/operation/get-payment-from-statement).
    ///
    /// The spec marks both query parameters required but says each is needed only
    /// without the other; one is sent. Retried after a temporary failure (it only
    /// reads).
    ///
    /// # Errors
    ///
    /// - [`Error::InvalidRequest`](crate::Error::InvalidRequest): the id is empty
    ///   or blank; nothing was sent.
    /// - [`Error::Api`](crate::Error::Api): 404 when no such operation is in the
    ///   statement (yet); 400, 403, 406 as the spec lists them.
    /// - [`Error::Transport`](crate::Error::Transport),
    ///   [`Error::Decode`](crate::Error::Decode),
    ///   [`Error::ResponseTooLarge`](crate::Error::ResponseTooLarge).
    ///
    /// # Examples
    ///
    /// ```
    /// use monobank_business::{ExternalReference, calls};
    ///
    /// # fn main() -> monobank_business::Result<()> {
    /// // The async client: `let row = client.statement_payment(&lookup).await?;`.
    /// let call = calls::statement_payment(&ExternalReference::new("invoice-2025-0042").into())?;
    /// assert_eq!(
    ///     call.request().path_and_query()?,
    ///     "/ext/v1/statement?externalReference=invoice-2025-0042"
    /// );
    /// # Ok(())
    /// # }
    /// ```
    #[doc(alias = "/ext/v1/statement")]
    #[doc(alias = "get-payment-from-statement")]
    pub fn statement_payment(&self, lookup: &PaymentLookup) -> StatementItem {
        match lookup {
            PaymentLookup::Id(id) => {
                require_id(id.as_str(), "the payment id")?;
                ApiRequest::get(STATEMENT_ITEM).query("id", id.as_str())
            }
            PaymentLookup::ExternalReference(reference) => {
                require_id(reference.as_str(), "the external reference")?;
                ApiRequest::get(STATEMENT_ITEM).query("externalReference", reference.as_str())
            }
        }
    }
}

#[cfg(feature = "tokio")]
impl Client {
    /// Every operation of an account from `from` to `to`, one at a time.
    ///
    /// Calls `GET /ext/v1/statement/{account}/{from}/{to}?limit=500` (see
    /// [`statement`](Self::statement)) as often as needed.
    /// [Official docs](https://corp-api.monobank.ua/docs/#tag/statement-operations/operation/get-statement).
    ///
    /// The endpoint has no cursor, so the stream narrows the period past the
    /// operations it has:
    ///
    /// - A period longer than 31 days is read in parts of 31 days, the oldest part
    ///   first (the spec gives no limit for this endpoint; the personal API's is 31
    ///   days and 1 hour).
    /// - Each answer is sorted by time, oldest first or newest first; the stream reads
    ///   which from the answers (the spec says oldest first by default, which nobody
    ///   has confirmed) and yields each part's operations in the bank's order.
    /// - A full answer (500 operations) is followed by a call for the rest of the
    ///   part, from the second where it was cut, which is asked again; the
    ///   operations already yielded are dropped there: one for each yielded, an equal one
    ///   or one that changed since (a hold that closed) with the same id, second and
    ///   [`reverse`](StatementItem::reverse). If the bank then has more operations with these
    ///   three the same than were yielded, one of them is new and nothing says which: those
    ///   that changed come twice, so that none is lost.
    /// - 500 or more operations in one second cannot be told apart by time: the
    ///   stream reads the rest of the period on both sides of that second, then ends
    ///   with [`Error::PageOverflow`](crate::Error::PageOverflow).
    /// - Whether the bank includes `{from}` and `{to}` is not documented (the spec's
    ///   example suggests it includes `{to}`). The stream asks for one second more on
    ///   each side and drops the operations there; once an
    ///   answer shows that the bank includes a bound, it sends that bound exactly. It
    ///   does not ask for a second yet to come, unless a single second is read. It
    ///   never sends `from == to`: one second goes out with a neighbouring second,
    ///   whose operations are dropped.
    ///
    /// `from` and `to` are included, in whole seconds (a fraction is dropped).
    /// `to = None` means the moment the stream is first polled. A `to` more than an hour
    /// after that moment is cut to that hour: no operation can be later, and the walk, oldest
    /// first, would otherwise spend a call on every 31 days up to it (a `to` ten years
    /// ahead: about 118 empty calls). If the computer's clock is behind by more than an
    /// hour, newer operations are left out without an error. Nothing is fetched until the
    /// stream is polled, at most one answer is held, and dropping the stream stops it.
    /// There is no pacing of its own: the calls go through the client's rate limiter.
    /// The walk itself is [`calls::StatementPager`](crate::calls::StatementPager), which a
    /// front-end of your own runs the same way.
    ///
    /// To go on later, start the next stream at `to`, or at the time just before the
    /// first poll if that is earlier or `to` is `None`; not at the second after it, as an
    /// operation may still come in that second. Skip the operations you already have. If
    /// the bank leaves `{to}` out, the operations of that second come only then.
    /// If your clock may be ahead of the bank's, start a little earlier: you skip the
    /// rows you already have anyway.
    ///
    /// What the stream cannot see: an answer with fewer than 500 operations is taken
    /// as all the bank has for the period asked, and a bank that left out `{from}`
    /// would never return operations of second 0 (1970-01-01T00:00:00Z).
    ///
    /// # Errors
    ///
    /// An error is the stream's last item; the operations before it are correct.
    ///
    /// - [`Error::InvalidRequest`](crate::Error::InvalidRequest): `to` is before
    ///   `from`, or `from` is more than an hour in the future (in the future with
    ///   `to = None`), or `from` is before 1970, or `account` is not an IBAN;
    ///   nothing was sent.
    /// - [`Error::PageOverflow`](crate::Error::PageOverflow): 500 or more operations
    ///   share one second, so some of them may be missing.
    ///   [`at`](crate::PageOverflow::at) is the first such second the stream met; a
    ///   later one may be incomplete too. Every operation of every other second was
    ///   yielded. At second 0 (1970-01-01T00:00:00Z), which can only be asked
    ///   together with second 1, `at` may hold less than a page.
    /// - [`Error::Decode`](crate::Error::Decode): an answer is not sorted by time or
    ///   has an operation outside the period asked, or a full one has operations without a
    ///   time that can be read, so the stream cannot know what it missed.
    /// - The errors of [`statement`](Self::statement), from any of its calls.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use futures_util::TryStreamExt;
    /// use jiff::{Timestamp, ToSpan};
    /// use monobank_business::{Client, Iban};
    ///
    /// # async fn run() -> Result<(), Box<dyn std::error::Error>> {
    /// let client = Client::new("token");
    /// let iban = Iban::new("UA293220010000026000000000001");
    /// // 90 days: three calls or more.
    /// let from = Timestamp::now() - 2160.hours();
    /// let rows = client.statement_stream(&iban, from, None);
    /// let mut rows = std::pin::pin!(rows);
    /// while let Some(row) = rows.try_next().await? {
    ///     println!("{} {:?}", row.time, row.amount());
    /// }
    /// # Ok(())
    /// # }
    /// ```
    #[doc(alias = "/ext/v1/statement/{account}/{from}/{to}")]
    pub fn statement_stream(
        &self,
        account: &Iban,
        from: Timestamp,
        to: Option<Timestamp>,
    ) -> impl Stream<Item = monobank_core::Result<StatementItem>> + Send + 'static {
        // Before the period, as `calls::StatementPager::new` and the blocking client do.
        if let Err(refused) = require_iban(account, "the account") {
            return Either::Left(futures_util::stream::once(core::future::ready(Err(
                refused,
            ))));
        }
        let client = self.clone();
        let account = account.clone();
        Either::Right(pages::statement_rows(
            from.as_second(),
            to.map(Timestamp::as_second),
            usize::from(STATEMENT_PAGE_ROWS),
            move |from, to| {
                let client = client.clone();
                let account = account.clone();
                async move {
                    client
                        .send(crate::calls::statement_window(&account, from, to))
                        .await
                }
            },
        ))
    }
}
