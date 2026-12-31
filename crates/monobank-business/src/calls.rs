//! Every endpoint of this crate as a [`Call`]: the request to send and the step that
//! reads its answer, without I/O.
//!
//! [`Client`](crate::LinkClient) runs these same calls; a front-end of your own (a blocking
//! HTTP client, a device) can run them too. It sends [`Call::request`] to
//! `https://corp-api.monobank.ua` with the company's token as `X-Token`, repeats it as
//! [`RetryPolicy`](crate::RetryPolicy) decides, and hands the last answer to
//! [`Call::finish`]. After an attempt that may have reached the bank (a timeout, a broken
//! answer, a 5xx), the answer to a repeat goes to [`Call::finish_repeated`] instead: an import
//! or a contact that the earlier attempt deleted then answers 404, which is a success.
//!
//! ```
//! use monobank_business::calls;
//!
//! # fn main() -> monobank_business::Result<()> {
//! let call = calls::accounts()?;
//! assert_eq!(call.request().path_and_query()?, "/ext/v1/accounts");
//! # Ok(())
//! # }
//! ```
//!
//! The statement walk is [`StatementPager`]: it gives the calls of a period one by one
//! and reads their answers, as [`Client::statement_stream`] does.
//!
#![cfg_attr(
    any(feature = "tokio", feature = "blocking"),
    doc = "[`Client::statement_stream`]: crate::LinkClient::statement_stream"
)]
#![cfg_attr(
    not(any(feature = "tokio", feature = "blocking")),
    doc = concat!(
        "[`Client::statement_stream`]: https://docs.rs/monobank-business/",
        env!("CARGO_PKG_VERSION"),
        "/monobank_business/struct.Client.html#method.statement_stream"
    )
)]

pub use monobank_core::Call;

pub use crate::accounts::accounts_calls::*;
pub use crate::pages::StatementPager;
pub use crate::payments::payments_calls::*;
pub use crate::payslips::payslips_calls::*;
pub use crate::salary::salary_calls::*;
pub use crate::statement::statement_calls::*;
#[cfg(feature = "std")]
pub use crate::webhooks::webhooks_calls::*;

use monobank_core::ApiRequest;

use crate::common::Iban;
use crate::pages::{STATEMENT_PAGE_ROWS, STATEMENT_ROUTE};
use crate::prelude::*;
use crate::statement::StatementItem;

/// One call of the statement walk: `[from, to]` in Unix seconds, `from < to`, a page
/// of the most rows the spec allows, in the bank's default order.
pub(crate) fn statement_window(account: &Iban, from: i64, to: i64) -> Call<Vec<StatementItem>> {
    Call::json(
        ApiRequest::get(STATEMENT_ROUTE)
            .param("account", account.as_str())
            .param("from", from.to_string())
            .param("to", to.to_string())
            .query("limit", STATEMENT_PAGE_ROWS.to_string()),
    )
}

/// A decoded corp-api response and its rate limit at the time of that response.
/// Concurrent requests can complete in any order.
///
/// Only a successful answer becomes a `Response`: an error carries no count, and the
/// statement and contact streams give none.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq)]
pub struct Response<T> {
    /// The same value as the ordinary call returns.
    pub value: T,
    /// Requests remaining according to `X-Rate-Limit-Remaining`. Missing,
    /// repeated or malformed values yield `None`. Zero is a valid count.
    pub rate_limit_remaining: Option<u64>,
}

/// Keep rate-limit metadata from the successful answer to a [corp-api](https://corp-api.monobank.ua/docs/) call.
/// A failed answer is the same error as without it, with no count.
///
/// ```
/// use monobank_business::calls;
///
/// # fn run() -> monobank_business::Result<()> {
/// let call = calls::with_metadata(calls::accounts()?);
/// assert_eq!(call.request().path()?, "/ext/v1/accounts");
/// # Ok(())
/// # }
/// ```
pub fn with_metadata<T: 'static>(call: Call<T>) -> Call<Response<T>> {
    call.map_with_headers(|value, headers| Response {
        value,
        rate_limit_remaining: remaining(headers),
    })
}

fn remaining(headers: &monobank_core::Headers) -> Option<u64> {
    let mut values = headers.get_all("x-rate-limit-remaining");
    let text = values.next()?.to_str().ok()?.trim();
    if values.next().is_some() || !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    text.parse().ok()
}
