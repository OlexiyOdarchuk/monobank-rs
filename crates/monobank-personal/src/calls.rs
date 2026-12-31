//! Every endpoint of this crate as a [`Call`]: the request to send and the step that
//! reads its answer, without I/O.
//!
//! [`Client`](crate::Client), [`PublicClient`](crate::PublicClient) and
//! [`JarClient`](crate::jar::JarClient) run these same calls; a front-end of your own
//! (a blocking HTTP client, a device) can run them too. It sends
//! [`Call::request`] with the credentials it needs (`X-Token` for the personal API,
//! none for rates, the bank key and jars; [`by_short_id`] goes to
//! `https://send.monobank.ua`, the rest to `https://api.monobank.ua`), repeats it as
//! [`RetryPolicy`](crate::RetryPolicy) decides, and hands the last answer to
//! [`Call::finish`].
//!
//! ```
//! use monobank_personal::calls;
//!
//! # fn main() -> monobank_personal::Result<()> {
//! let call = calls::rates()?;
//! assert_eq!(call.request().path_and_query()?, "/bank/currency");
//! # Ok(())
//! # }
//! ```
//!
//! What needs a clock takes it as an argument ([`statement`] takes `now`), so the same
//! input always gives the same call.

pub use monobank_core::Call;

pub use crate::client::client_calls::*;
pub use crate::jar::jar_calls::*;
pub use crate::pages::StatementPager;
pub use crate::public::public_calls::*;

use jiff::Timestamp;
use monobank_core::{ApiRequest, Result, RowError, Rows};

use crate::client_info::AccountId;
use crate::pages::{ROUTE, check_window};
use crate::prelude::*;
use crate::statement::{STATEMENT_ROWS, StatementItem};

/// The limiter key of every statement call: the bank counts the limit per token
/// (monobank's support, 2026-12-23), not per account.
const STATEMENT_KEY: &str = "/personal/statement";

/// The transactions of an account or jar from `from` to `to`, at most 31 days and 1
/// hour (2 682 000 s), as one call returns them; the pure form of
/// [`Client::statement`](crate::Client::statement), which documents the call.
///
/// `GET /personal/statement/{account}/{from}/{to}`.
/// [Official docs](https://api.monobank.ua/docs/index.html#tag/Kliyentski-personalni-dani/paths/~1personal~1statement~1{account}~1{from}~1{to}/get).
///
/// `now` stands for the bank's clock: with `to = None` the bank reads `{to}` as now, so
/// the period is checked against it. For the rate limiter every statement call has the
/// same key, `/personal/statement`, whatever the account.
///
/// # Errors
///
/// [`Error::InvalidRequest`](crate::Error::InvalidRequest), before anything is sent:
/// `to` (or `now`, with `to = None`) is not after `from`, or more than 2 682 000 s
/// after it. A row that cannot be read fails the call
/// ([`DecodeError::row`](crate::DecodeError::row) says which); [`StatementPager`] gives the
/// other rows.
///
/// ```
/// use monobank_personal::{AccountId, Timestamp, calls};
///
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let now = Timestamp::from_second(1_767_225_600)?;
/// let from = Timestamp::from_second(1_766_000_000)?;
/// let call = calls::statement(&AccountId::default_account(), from, None, now)?;
/// assert_eq!(call.request().path()?, "/personal/statement/0/1766000000");
/// # Ok(())
/// # }
/// ```
#[doc(alias = "/personal/statement/{account}/{from}/{to}")]
pub fn statement(
    account: &AccountId,
    from: Timestamp,
    to: Option<Timestamp>,
    now: Timestamp,
) -> Result<Call<Vec<StatementItem>>> {
    let from = from.as_second();
    check_window(from, to.map(Timestamp::as_second), now.as_second())?;
    let Some(to) = to else {
        let request = ApiRequest::get("/personal/statement/{account}/{from}")
            .param("account", account.as_str())
            .param("from", from.to_string())
            .limiter_key(STATEMENT_KEY);
        return Ok(Call::json(request).naming_rows(STATEMENT_ROWS));
    };
    let request = statement_request(account, from, to.as_second());
    Ok(Call::json(request).naming_rows(STATEMENT_ROWS))
}

/// One call for `[from, to]` in Unix seconds, `from < to`, within the bank's limit: a
/// window of the statement stream, its rows read one by one.
pub(crate) fn statement_window(
    account: &AccountId,
    from: i64,
    to: i64,
) -> Call<Rows<Vec<StatementItem>>> {
    Call::json_rows(statement_request(account, from, to), STATEMENT_ROWS)
}

fn statement_request(account: &AccountId, from: i64, to: i64) -> ApiRequest {
    ApiRequest::get(ROUTE)
        .param("account", account.as_str())
        .param("from", from.to_string())
        .param("to", to.to_string())
        .limiter_key(STATEMENT_KEY)
}

/// One row of a statement answer from its JSON text, for a program that reads an answer row
/// by row to hold one at a time and gives each to [`StatementPager::row`]: `number` is its
/// place in the answer, from 1.
///
/// # Errors
///
/// The row cannot be read. Give the error to the pager as well, as it counts the rows.
///
/// ```
/// use monobank_personal::calls::statement_row;
///
/// let row = statement_row(1, br#"{"id":"a","time":1767225600,"amount":-100,"currencyCode":980}"#);
/// assert_eq!(row.unwrap().amount, -100);
/// let lost = statement_row(2, br#"{"id":"b","time":1767225600}"#).unwrap_err();
/// assert_eq!((lost.number(), lost.field()), (2, Some("amount")));
/// ```
pub fn statement_row(number: usize, json: &[u8]) -> core::result::Result<StatementItem, RowError> {
    let [list] = STATEMENT_ROWS;
    list.read(number, json)
}
