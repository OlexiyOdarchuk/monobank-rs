//! The store's daily report of operations.

use jiff::civil::{Date, DateTime};
use monobank_core::{ApiRequest, Call, Error, ListOf, Result, Rows, in_place};
use monobank_types::Money;
use serde::{Deserialize, Deserializer, Serialize};

#[cfg(feature = "blocking")]
use crate::blocking;
#[cfg(feature = "tokio")]
use crate::client::Client;
// Doc links name `Client::x`; without the async client they go to the blocking client
// or the pure call.
#[cfg(not(feature = "tokio"))]
#[allow(unused_imports, reason = "only doc links use it")]
use crate::LinkClient as Client;
use crate::common::{
    BankTime, OrderId, lenient_civil_time, lenient_date, lenient_number, lenient_text, not_blank,
};
use crate::money::{Percent, uah_option};
use crate::order::read_only;
use crate::prelude::*;

const REPORT: &str = "/api/store/report";

/// The most a day's report may have: 32 MiB, as in go-monobank-sdk; about 100 000
/// operations. The API has no paging.
const MAX_REPORT_BYTES: usize = 32 * 1024 * 1024;

/// One operation of the daily report (`orders[]`).
///
/// A sum or an id that cannot be read, or a row with none of the three sums, fails the
/// report. Any other field that cannot be read is `None` (a date keeps its text), so one odd
/// field does not lose the day; a number in a string and a text sent as a number are read.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct ReportOrder {
    /// The order (`order_id`).
    #[serde(deserialize_with = "not_blank")]
    pub order_id: OrderId,
    /// The invoice's number (`invoice_number`).
    #[serde(
        default,
        deserialize_with = "lenient_text",
        skip_serializing_if = "Option::is_none"
    )]
    pub invoice_number: Option<String>,
    /// The invoice's date (`order_date`); a value that is not a plain date keeps its
    /// text ([`BankTime::Unread`]).
    #[serde(
        default,
        deserialize_with = "lenient_date",
        skip_serializing_if = "Option::is_none"
    )]
    pub order_date: Option<BankTime<Date>>,
    /// The number of monthly payments of the credit (`pay_parts`).
    #[serde(
        default,
        deserialize_with = "lenient_number",
        skip_serializing_if = "Option::is_none"
    )]
    pub pay_parts: Option<u32>,
    /// The store's commission rate, in percent (`commission_percent`).
    #[serde(
        default,
        deserialize_with = "lenient_number",
        skip_serializing_if = "Option::is_none"
    )]
    pub commission_percent: Option<Percent>,
    /// The credit, in hryvnias (`total_sum`).
    #[serde(default, with = "uah_option", skip_serializing_if = "Option::is_none")]
    pub total_sum: Option<Money>,
    /// What the bank paid the store, in hryvnias (`transferred_sum`).
    #[serde(default, with = "uah_option", skip_serializing_if = "Option::is_none")]
    pub transferred_sum: Option<Money>,
    /// The commission, in hryvnias (`commission`).
    #[serde(default, with = "uah_option", skip_serializing_if = "Option::is_none")]
    pub commission: Option<Money>,
    /// When, in Kyiv time as the bank writes it, without an offset
    /// (`operation_timestamp`).
    /// A value this SDK cannot read as such (with an offset or `Z`) keeps its text
    /// ([`BankTime::Unread`]), so one odd value does not fail the answer; offsets are
    /// never interpreted.
    #[serde(
        default,
        deserialize_with = "lenient_civil_time",
        skip_serializing_if = "Option::is_none"
    )]
    pub operation_timestamp: Option<BankTime<DateTime>>,
    /// The credit contract's number (`odb_contract_number`).
    #[serde(
        default,
        deserialize_with = "lenient_text",
        skip_serializing_if = "Option::is_none"
    )]
    pub odb_contract_number: Option<String>,
}

#[derive(Serialize)]
struct ReportBody {
    date: Date,
}

#[derive(Deserialize)]
pub(crate) struct Report {
    orders: Vec<Row>,
}

/// A row with at least one of its sums: without any, the report would leave the money of an
/// operation out without a word.
struct Row(ReportOrder);

impl<'de> Deserialize<'de> for Row {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> core::result::Result<Self, D::Error> {
        let row = ReportOrder::deserialize(deserializer)?;
        if row.total_sum.is_some() || row.transferred_sum.is_some() || row.commission.is_some() {
            Ok(Self(row))
        } else {
            Err(serde::de::Error::custom("an operation without a sum"))
        }
    }
}

const REPORT_ROWS: [ListOf; 1] = [ListOf::new::<Row>("orders")];

const NO_LIST: &str = "the answer has no usable list of operations, which does not mean that \
     the day had none";

fn report_request(date: Date) -> Result<ApiRequest> {
    let request = ApiRequest::post(REPORT).json(&ReportBody { date })?;
    Ok(read_only(request).max_body(MAX_REPORT_BYTES))
}

monobank_core::endpoints! {
    pub(crate) mod report_calls;
    #[cfg(feature = "tokio")]
    impl Client via send;
    impl blocking::Client via send;

    /// Every operation of the store on `date`: credits, returns, commissions.
    ///
    /// `POST /api/store/report`.
    /// [Official docs](https://monobank.ua/api-docs/chast/servisy/zvitnist/post--api--store--report).
    ///
    /// Reads answers up to 32 MiB, about 100 000 operations; a larger one fails with
    /// [`Error::ResponseTooLarge`](crate::Error::ResponseTooLarge) rather than coming
    /// back cut. Repeated after a temporary failure (it only reads).
    ///
    /// # Errors
    ///
    /// - [`Error::Api`](crate::Error::Api): 400; 401; 500.
    /// - [`Error::InvalidRequest`](crate::Error::InvalidRequest): the credentials cannot
    ///   be sent; nothing sent.
    /// - [`Error::Decode`](crate::Error::Decode): also an answer without `orders`, or an
    ///   operation without its `order_id`, without any sum or with a sum that cannot be
    ///   read ([`DecodeError::row`](crate::DecodeError::row) says which, and
    ///   [`daily_report_rows`](crate::LinkClient::daily_report_rows) gives the others); the
    ///   list is then unusable, which does
    ///   not mean that the day had none. A day without operations is expected to come as
    ///   `"orders":[]`; the bank's real answer for such a day has not been seen.
    /// - [`Error::Transport`](crate::Error::Transport),
    ///   [`Error::ResponseTooLarge`](crate::Error::ResponseTooLarge).
    ///
    /// # Examples
    ///
    /// ```
    /// use jiff::civil::date;
    /// use monobank_installment::calls;
    ///
    /// # fn main() -> monobank_installment::Result<()> {
    /// // With the async client:
    /// // `for row in client.daily_report(date(2024, 1, 15)).await? { ... }`
    /// let call = calls::daily_report(date(2024, 1, 15))?;
    /// assert_eq!(call.request().body_bytes(), Some(br#"{"date":"2024-01-15"}"#.as_slice()));
    /// # Ok(())
    /// # }
    /// ```
    #[doc(alias = "/api/store/report")]
    #[doc(alias = "getDailyReport")]
    pub fn daily_report(&self, date: Date) -> Vec<ReportOrder> {
        Call::json(report_request(date)?)
            .naming_rows(REPORT_ROWS)
            .with_decode_note(NO_LIST)
            .map(|report: Report| report.orders.into_iter().map(|Row(row)| row).collect())
    }

    /// Every operation of the store on `date` that can be read, in the bank's order, and an
    /// [`Error::Row`](crate::Error::Row) in the place of each that cannot.
    ///
    /// `POST /api/store/report`.
    /// [Official docs](https://monobank.ua/api-docs/chast/servisy/zvitnist/post--api--store--report).
    ///
    /// [`daily_report`](crate::LinkClient::daily_report) fails as a whole then, as a report
    /// for sums has to be complete. Take this one to see the other operations of such a day,
    /// not to reconcile it: with an error among them the day is not complete. Reads as much,
    /// and is repeated in the same cases.
    ///
    /// # Errors
    ///
    /// Those of [`daily_report`](crate::LinkClient::daily_report), but for the operation that
    /// cannot be read.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// # async fn run(client: monobank_installment::Client) -> monobank_installment::Result<()> {
    /// use monobank_installment::Error;
    ///
    /// for order in client.daily_report_rows(jiff::civil::date(2024, 1, 15)).await? {
    ///     match order {
    ///         Ok(order) => println!("{:?} {:?}", order.order_id, order.total_sum),
    ///         Err(Error::Row(row)) => eprintln!("operation {}: {row}", row.number()),
    ///         Err(error) => return Err(error),
    ///     }
    /// }
    /// # Ok(())
    /// # }
    /// ```
    #[doc(alias = "/api/store/report")]
    pub fn daily_report_rows(&self, date: Date) -> Vec<Result<ReportOrder>> {
        Call::json_rows(report_request(date)?, REPORT_ROWS)
            .with_decode_note(NO_LIST)
            .map(|report: Rows<Report>| {
                let (report, lost) = report.into_parts();
                in_place(report.orders, lost)
                    .map(|row| row.map(|Row(order)| order).map_err(Error::from))
                    .collect()
            })
    }
}
