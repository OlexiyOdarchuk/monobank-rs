//! Every endpoint of this crate as a [`Call`]: the request to send and the step that
//! reads its answer, without I/O.
//!
//! [`Client`](crate::LinkClient) runs these same calls; a front-end of your own (a blocking
//! HTTP client, a device) can run them too. It sends [`Call::request`] to
//! `https://corp-api.monobank.ua` with the company's token as `X-Token`, repeats it as
//! [`RetryPolicy`](crate::RetryPolicy) decides, and hands the last answer to
//! [`Call::finish`].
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
