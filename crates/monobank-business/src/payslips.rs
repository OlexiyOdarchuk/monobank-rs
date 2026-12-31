//! Payslips: upload the month's payslips, send them to the employees' app, and read
//! them back as PDF.

use core::fmt;
use core::str::FromStr;

use jiff::Timestamp;
use jiff::civil::Date;
use monobank_core::{
    ApiRequest, Call, DecodeError, Error, Method, Result, RetryClass, StatusCode, endpoints,
    id_type,
};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

#[cfg(feature = "blocking")]
use crate::blocking;
#[cfg(feature = "tokio")]
use crate::client::Client;
use crate::common::empty;
use crate::common::{
    has_control, has_control_but_lines, invalid, invalid_row, lenient, lenient_date, lenient_time,
    not_blank, null_as_default, require_id,
};
use crate::prelude::*;
use crate::redact::Redacted;

const BATCH: &str = "/ext/v1/payslips/batch";
const IMPORT_STATUS: &str = "/ext/v1/payslip-imports/status";
const IMPORT: &str = "/ext/v1/payslip-imports";
const SEND: &str = "/ext/v1/payslip-imports/send";
const PDF: &str = "/ext/v1/payslips/pdf";

/// The spec answers a delete with 204; go-monobank-sdk also takes 200, which carries
/// no body either.
const DELETED: &[StatusCode] = &[StatusCode::NO_CONTENT, StatusCode::OK];

/// The most employees one upload may have (`maxItems` of the spec).
pub const MAX_BATCH_EMPLOYEES: usize = 1000;

/// The longest `identification` of a payslip, in characters (`maxLength` of the spec).
const MAX_IDENTIFICATION_CHARS: usize = 50;

/// A month of payslips (`period`, written `YYYY-MM`).
///
/// ```
/// use monobank_business::payslips::Period;
///
/// let january: Period = "2026-01".parse()?;
/// assert_eq!(january, Period::new(2026, 1)?);
/// assert_eq!(january.to_string(), "2026-01");
/// assert_eq!(Period::try_from(jiff::civil::date(2026, 1, 31))?, january);
/// # Ok::<(), monobank_business::Error>(())
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[doc(alias = "YearMonth")]
pub struct Period {
    year: i16,
    month: i8,
}

impl Period {
    /// The month `month` (1 to 12) of `year` (1 to 9999).
    ///
    /// # Errors
    ///
    /// [`Error::InvalidRequest`] for a month or year out of range.
    pub fn new(year: i16, month: i8) -> Result<Self> {
        if (1..=9999).contains(&year) && (1..=12).contains(&month) {
            Ok(Self { year, month })
        } else {
            Err(invalid(
                "a payslip period is a month 1 to 12 of a year 1 to 9999",
            ))
        }
    }

    /// The year.
    #[must_use]
    pub fn year(self) -> i16 {
        self.year
    }

    /// The month, 1 to 12.
    #[must_use]
    pub fn month(self) -> i8 {
        self.month
    }
}

impl TryFrom<Date> for Period {
    type Error = Error;

    /// The month of `date`.
    ///
    /// # Errors
    ///
    /// [`Error::InvalidRequest`] for a date before year 1, which [`Period::new`] refuses
    /// too.
    fn try_from(date: Date) -> Result<Self> {
        Self::new(date.year(), date.month())
    }
}

impl fmt::Display for Period {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:04}-{:02}", self.year, self.month)
    }
}

impl FromStr for Period {
    type Err = Error;

    /// Reads `YYYY-MM`.
    ///
    /// # Errors
    ///
    /// [`Error::InvalidRequest`] for other text.
    fn from_str(s: &str) -> Result<Self> {
        let bad = || invalid("a payslip period is written YYYY-MM");
        let (year, month) = s.split_once('-').ok_or_else(bad)?;
        if year.len() != 4 || month.len() != 2 {
            return Err(bad());
        }
        let digits = |t: &str| t.bytes().all(|b| b.is_ascii_digit());
        if !digits(year) || !digits(month) {
            return Err(bad());
        }
        Self::new(
            year.parse().map_err(|_| bad())?,
            month.parse().map_err(|_| bad())?,
        )
    }
}

impl Serialize for Period {
    fn serialize<S: Serializer>(&self, serializer: S) -> core::result::Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for Period {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> core::result::Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        text.parse()
            .map_err(|_| serde::de::Error::custom("expected a period YYYY-MM"))
    }
}

id_type! {
    #[no_debug]
    /// How the bank finds an employee for a payslip (`identification`): the tax
    /// number (ІПН) or the passport number. Personal data: `Debug` prints
    /// `Identification(***)`.
    #[doc(alias = "identification")]
    pub struct Identification;
}

impl fmt::Debug for Identification {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Identification(***)")
    }
}

/// One line of a payslip (`BatchAttribute`): a name and a value, such as
/// "Базова зарплата" and "50000" with the suffix "грн". The name must not be empty
/// (`minLength: 1`), and [`value`](Self::value) must be called: a line without it is
/// refused before sending.
///
/// `Debug` hides the value.
#[derive(Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
#[must_use]
#[doc(alias = "BatchAttribute")]
pub struct PayslipAttribute {
    attribute_name: String,
    value: Option<String>,
    sort_order: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    attribute_suffix: Option<String>,
}

impl PayslipAttribute {
    /// A line named `name` (`attributeName`), shown in the order of `sort_order`
    /// (`sortOrder`, lower first). Add its [`value`](Self::value).
    pub fn new(name: impl Into<String>, sort_order: u32) -> Self {
        Self {
            attribute_name: name.into(),
            value: None,
            sort_order,
            attribute_suffix: None,
        }
    }

    /// What the line says (`value`, always text; it may be empty).
    pub fn value(mut self, value: impl Into<String>) -> Self {
        self.value = Some(value.into());
        self
    }

    /// A unit after the value (`attributeSuffix`, such as "грн", "днів").
    pub fn suffix(mut self, suffix: impl Into<String>) -> Self {
        self.attribute_suffix = Some(suffix.into());
        self
    }

    /// Each text may have lines and tabs: the spec calls the lines "довільні".
    fn has_control(&self) -> bool {
        core::iter::once(&self.attribute_name)
            .chain(&self.value)
            .chain(&self.attribute_suffix)
            .any(|text| has_control_but_lines(text))
    }
}

impl fmt::Debug for PayslipAttribute {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PayslipAttribute")
            .field("attribute_name", &self.attribute_name)
            .field("value", &Redacted)
            .field("sort_order", &self.sort_order)
            .field("attribute_suffix", &self.attribute_suffix)
            .finish()
    }
}

/// One employee's payslip (`BatchEmployee`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[must_use]
#[doc(alias = "BatchEmployee")]
pub struct PayslipEmployee {
    identification: Identification,
    attributes: Vec<PayslipAttribute>,
}

impl PayslipEmployee {
    /// The payslip of the employee `identification` (tax number or passport number,
    /// 1 to 50 characters), with at least one line. Checked by
    /// [`Client::upload_payslips`](crate::LinkClient::upload_payslips).
    pub fn new(identification: Identification, attributes: Vec<PayslipAttribute>) -> Self {
        Self {
            identification,
            attributes,
        }
    }
}

/// Payslips of one month to upload with [`Client::upload_payslips`](crate::LinkClient::upload_payslips)
/// (`BatchPayslipRequest`).
///
/// ```
/// use monobank_business::payslips::{
///     Identification, PayslipAttribute, PayslipBatch, PayslipEmployee, Period,
/// };
///
/// # fn run() -> monobank_business::Result<()> {
/// let batch = PayslipBatch::new(
///     Period::new(2026, 1)?,
///     vec![PayslipEmployee::new(
///         Identification::new("3262002039"),
///         vec![
///             PayslipAttribute::new("Базова зарплата", 1).value("50000").suffix("грн"),
///             PayslipAttribute::new("Премія", 2).value("10000").suffix("грн"),
///         ],
///     )],
/// );
/// # let _ = batch;
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[must_use]
#[doc(alias = "BatchPayslipRequest")]
pub struct PayslipBatch {
    period: Period,
    employees: Vec<PayslipEmployee>,
}

impl PayslipBatch {
    /// 1 to [`MAX_BATCH_EMPLOYEES`] employees' payslips for `period`.
    pub fn new(period: Period, employees: Vec<PayslipEmployee>) -> Self {
        Self { period, employees }
    }

    fn check(&self) -> Result<()> {
        if !(1..=MAX_BATCH_EMPLOYEES).contains(&self.employees.len()) {
            return Err(invalid("a payslip upload has 1 to 1000 employees"));
        }
        for (index, employee) in self.employees.iter().enumerate() {
            let bad = |rule| Err(invalid_row("employee", index, rule));
            let identification = employee.identification.as_str();
            if monobank_core::is_blank(identification) {
                return bad("the identification is empty");
            }
            if identification.chars().count() > MAX_IDENTIFICATION_CHARS {
                return bad("the identification is longer than 50 characters");
            }
            if has_control(identification) {
                return bad("the identification has a control character");
            }
            if employee.attributes.is_empty() {
                return bad("a payslip needs at least one line");
            }
            if let Some(line) = employee
                .attributes
                .iter()
                .position(|line| line.attribute_name.is_empty())
            {
                let row = format!("employee {}, line", index + 1);
                return Err(invalid_row(&row, line, "the name is empty"));
            }
            if let Some(line) = employee
                .attributes
                .iter()
                .position(|line| line.value.is_none())
            {
                let row = format!("employee {}, line", index + 1);
                return Err(invalid_row(&row, line, "the value is not set"));
            }
            if let Some(line) = employee
                .attributes
                .iter()
                .position(PayslipAttribute::has_control)
            {
                let row = format!("employee {}, line", index + 1);
                return Err(invalid_row(&row, line, "a text has a control character"));
            }
        }
        Ok(())
    }
}

monobank_core::string_enum! {
    /// Where the payslips of a month are (`status`).
    pub enum ImportStatus {
        /// Being loaded.
        Loading = "LOADING",
        /// Loaded.
        Loaded = "LOADED",
        /// Failed.
        Failed = "FAILED",
        /// Sent to the employees' app.
        Sent = "SENT",
        /// Deleted.
        Deleted = "DELETED",
    }
}

monobank_core::string_enum! {
    /// Why an employee's payslip was not taken (`reason`).
    pub enum FailureReason {
        /// No salary contact with this identification: add one first
        /// ([`Client::create_salary_contact`](crate::LinkClient::create_salary_contact)).
        ContactNotFound = "CONTACT_NOT_FOUND",
    }
}

/// An employee whose payslip was not taken (`FailedEmployee`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct FailedEmployee {
    /// Who (`identification`).
    pub identification: Identification,
    /// Why (`reason`).
    pub reason: FailureReason,
}

/// Counts of one upload (`BatchStats`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
pub struct BatchStats {
    /// Distinct employees in this upload (`employeesInBatch`).
    pub employees_in_batch: u32,
    /// Taken (`successInBatch`).
    pub success_in_batch: u32,
    /// Not taken (`failedInBatch`).
    pub failed_in_batch: u32,
}

/// Counts of every upload of the month (`OverallStats`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
pub struct OverallStats {
    /// Distinct employees (`totalEmployees`).
    pub total_employees: u32,
    /// Taken (`totalSuccessEmployees`).
    pub total_success_employees: u32,
    /// Not taken (`totalFailedEmployees`).
    pub total_failed_employees: u32,
}

/// The answer to [`Client::upload_payslips`](crate::LinkClient::upload_payslips) (`BatchPayslipResponse`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
#[doc(alias = "BatchPayslipResponse")]
pub struct PayslipUpload {
    /// The month (`period`).
    ///
    /// `None` if the bank leaves it out or writes something that is not `YYYY-MM`:
    /// the change is made by then, and the rest of the answer is worth having.
    #[serde(
        default,
        deserialize_with = "lenient_date",
        skip_serializing_if = "Option::is_none"
    )]
    pub period: Option<Period>,
    /// Its status (`status`, always `LOADED` here).
    #[serde(deserialize_with = "not_blank")]
    pub status: ImportStatus,
    /// Counts of this upload (`batchStats`).
    pub batch_stats: BatchStats,
    /// Counts of every upload of the month (`overallStats`).
    pub overall_stats: OverallStats,
    /// Employees of this upload not taken (`failedEmployees`).
    #[serde(default, deserialize_with = "null_as_default")]
    pub failed_employees: Vec<FailedEmployee>,
    /// When the month's first upload came (`createdAt`); `None` if not RFC 3339.
    #[serde(
        default,
        with = "lenient_time",
        skip_serializing_if = "Option::is_none"
    )]
    pub created_at: Option<Timestamp>,
    /// When this upload came (`updatedAt`); `None` if not RFC 3339.
    #[serde(
        default,
        with = "lenient_time",
        skip_serializing_if = "Option::is_none"
    )]
    pub updated_at: Option<Timestamp>,
}

/// The payslips of a month (`ImportStatusResponse`), from
/// [`Client::payslip_import_status`](crate::LinkClient::payslip_import_status).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
#[doc(alias = "ImportStatusResponse")]
pub struct PayslipImport {
    /// The month (`period`).
    pub period: Period,
    /// Where it is (`status`).
    #[serde(deserialize_with = "not_blank")]
    pub status: ImportStatus,
    /// Employees (`totalEmployees`).
    pub total_employees: u32,
    /// Taken (`totalSuccessEmployees`).
    pub total_success_employees: u32,
    /// Not taken (`totalFailedEmployees`).
    pub total_failed_employees: u32,
    /// Who was not taken (`failedEmployees`).
    #[serde(default, deserialize_with = "null_as_default")]
    pub failed_employees: Vec<FailedEmployee>,
    /// When the first upload came (`createdAt`); `None` if not RFC 3339.
    #[serde(
        default,
        with = "lenient_time",
        skip_serializing_if = "Option::is_none"
    )]
    pub created_at: Option<Timestamp>,
    /// When it last changed (`updatedAt`); `None` if not RFC 3339.
    #[serde(
        default,
        with = "lenient_time",
        skip_serializing_if = "Option::is_none"
    )]
    pub updated_at: Option<Timestamp>,
}

/// The answer to [`Client::send_payslips`](crate::LinkClient::send_payslips).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
pub struct PayslipsSent {
    /// The month (`period`).
    ///
    /// `None` if the bank leaves it out or writes something that is not `YYYY-MM`:
    /// the change is made by then, and the rest of the answer is worth having.
    #[serde(
        default,
        deserialize_with = "lenient_date",
        skip_serializing_if = "Option::is_none"
    )]
    pub period: Option<Period>,
    /// Its status (`status`, `SENT`).
    #[serde(deserialize_with = "not_blank")]
    pub status: ImportStatus,
    /// To how many employees they were sent (`employeesSent`). The spec does not say
    /// they were delivered or read. `None` if missing or not a count: the payslips are
    /// sent by then.
    #[serde(
        default,
        deserialize_with = "lenient",
        skip_serializing_if = "Option::is_none"
    )]
    pub employees_sent: Option<u32>,
}

/// The `{"result": ...}` around the payslip answers.
#[derive(Deserialize)]
pub(crate) struct Wrapped<T> {
    result: T,
}

endpoints! {
    /// The pure forms of the payslips endpoints, gathered in [`calls`](crate::calls).
    pub(crate) mod payslips_calls;
    #[cfg(feature = "tokio")]
    impl Client via send;
    impl blocking::Client via send;

    /// Uploads a month's payslips, all at once or in parts of up to 1000 employees.
    ///
    /// `POST /ext/v1/payslips/batch`.
    /// [Official docs](https://corp-api.monobank.ua/docs/#tag/payslips/operation/batchUploadPayslips).
    ///
    /// Every upload of one month goes into one import: an employee already there is
    /// updated, a new one added; within one upload the last duplicate wins. The answer
    /// comes when the upload is processed. An employee needs a salary contact first
    /// ([`FailureReason::ContactNotFound`]).
    ///
    /// Sent once, never repeated by the SDK: it changes data and the spec gives it no
    /// idempotency key. A repeat would update the same employees with the same data,
    /// so after [`Error::Transport`] or a 5xx you may send the same upload again, or
    /// read [`payslip_import_status`](crate::LinkClient::payslip_import_status) first.
    ///
    /// The spec lists no `X-Token` for the payslip endpoints; the SDK sends it as for
    /// every corp-api call (so does go-monobank-sdk).
    ///
    /// # Errors
    ///
    /// - [`Error::InvalidRequest`]: no employees or more than 1000, an identification
    ///   that is empty or longer than 50 characters, a payslip without lines, a line
    ///   with an empty name, or a control character in a text (a payslip's lines may
    ///   have line breaks and tabs); nothing was sent.
    /// - [`Error::Api`]: 400 for data the bank refuses; 401 for a wrong token (the spec
    ///   says 401 here, not 403); 500.
    /// - [`Error::Transport`], [`Error::Decode`], [`Error::ResponseTooLarge`].
    ///
    /// # Examples
    ///
    /// ```
    /// use monobank_business::calls;
    /// use monobank_business::payslips::{
    ///     Identification, PayslipAttribute, PayslipBatch, PayslipEmployee, Period,
    /// };
    ///
    /// # fn main() -> monobank_business::Result<()> {
    /// let january = Period::new(2026, 1)?;
    /// let batch = PayslipBatch::new(
    ///     january,
    ///     vec![PayslipEmployee::new(
    ///         Identification::new("3262002039"),
    ///         vec![PayslipAttribute::new("Базова зарплата", 1).value("50000").suffix("грн")],
    ///     )],
    /// );
    /// // The async client: `let upload = client.upload_payslips(&batch).await?;`, then
    /// // `client.send_payslips(january).await?` makes them visible.
    /// let call = calls::upload_payslips(&batch)?;
    /// assert_eq!(call.request().path_and_query()?, "/ext/v1/payslips/batch");
    /// # Ok(())
    /// # }
    /// ```
    #[doc(alias = "/ext/v1/payslips/batch")]
    #[doc(alias = "batchUploadPayslips")]
    pub fn upload_payslips(&self, batch: &PayslipBatch) -> PayslipUpload {
        batch.check()?;
        let request = ApiRequest::post(BATCH).json(batch)?;
        Call::json(request)
            .map(|wrapped: Wrapped<PayslipUpload>| wrapped.result)
    }

    /// Deletes the payslips of some employees from a month's import. Employees not in
    /// it are ignored.
    ///
    /// `DELETE /ext/v1/payslips/batch` with `{"period": "YYYY-MM", "identifications":
    /// [...]}`.
    /// [Official docs](https://corp-api.monobank.ua/docs/#tag/payslips/operation/batchDeletePayslips).
    ///
    /// Repeated after a lost connection, 429 and a temporary 5xx, as the client's
    /// [`RetryPolicy`](crate::RetryPolicy) says: the spec says employees that are not in
    /// the import are ignored. A 404 (no import for the month) stays an error; after an
    /// earlier attempt that went out, its text says that the outcome is unknown: read
    /// [`payslip_import_status`](crate::LinkClient::payslip_import_status). So after
    /// [`Error::Transport`] or a 5xx too.
    ///
    /// # Errors
    ///
    /// - [`Error::InvalidRequest`]: `identifications` is empty or has an empty one;
    ///   nothing was sent.
    /// - [`Error::Api`]: 404 for a month with no import; 400, 401, 500 as the spec
    ///   lists them.
    /// - [`Error::Transport`], [`Error::ResponseTooLarge`].
    #[doc(alias = "/ext/v1/payslips/batch")]
    #[doc(alias = "batchDeletePayslips")]
    pub fn delete_payslips(
        &self,
        period: Period,
        identifications: &[Identification],
    ) -> () {
        if identifications.is_empty() {
            return Err(invalid("no employees to delete payslips of"));
        }
        if let Some(index) = identifications
            .iter()
            .position(|id| monobank_core::is_blank(id.as_str()))
        {
            return Err(invalid_row(
                "identification",
                index,
                "the identification is empty",
            ));
        }
        #[derive(Serialize)]
        struct Body<'a> {
            period: Period,
            identifications: &'a [Identification],
        }
        let request = ApiRequest::delete(BATCH)
            .json(&Body {
                period,
                identifications,
            })?
            .expect(DELETED)
            // Repeating a delete is safe, but the path names no one object.
            .retry(RetryClass::Safe)
            .changes_state(None)
            .unknown_if_repeated(
                "an earlier attempt may have deleted them, so the outcome is unknown: read \
                 the import's status before you try again",
            );
        empty(request)
    }

    /// The status and counts of a month's payslips, without the payslips.
    ///
    /// `GET /ext/v1/payslip-imports/status?period=YYYY-MM`.
    /// [Official docs](https://corp-api.monobank.ua/docs/#tag/payslips/operation/getImportStatus).
    ///
    /// Retried after a temporary failure (it only reads).
    ///
    /// # Errors
    ///
    /// - [`Error::Api`]: 404 for a month with no import; 400, 401, 500 as the spec
    ///   lists them.
    /// - [`Error::InvalidRequest`]: the token cannot be sent; nothing was sent.
    /// - [`Error::Transport`], [`Error::Decode`], [`Error::ResponseTooLarge`].
    #[doc(alias = "/ext/v1/payslip-imports/status")]
    #[doc(alias = "getImportStatus")]
    pub fn payslip_import_status(&self, period: Period) -> PayslipImport {
        let request = ApiRequest::get(IMPORT_STATUS).query("period", period.to_string());
        Call::json(request).map(|wrapped: Wrapped<PayslipImport>| wrapped.result)
    }

    /// Deletes a month's import with every payslip in it. It cannot be undone.
    ///
    /// `DELETE /ext/v1/payslip-imports?period=YYYY-MM`.
    /// [Official docs](https://corp-api.monobank.ua/docs/#tag/payslips/operation/deleteImport).
    ///
    /// Repeated after a lost connection, 429 and a temporary 5xx, as the client's
    /// [`RetryPolicy`](crate::RetryPolicy) says. A 404 on a repeat is success: an earlier
    /// attempt deleted the import, or there was none. A 404 on the first attempt is an
    /// error. After any other error, read
    /// [`payslip_import_status`](crate::LinkClient::payslip_import_status).
    ///
    /// # Errors
    ///
    /// - [`Error::Api`]: 404 for a month with no import; 401, 500 as the spec lists
    ///   them.
    /// - [`Error::InvalidRequest`]: the token cannot be sent; nothing was sent.
    /// - [`Error::Transport`], [`Error::ResponseTooLarge`].
    #[doc(alias = "/ext/v1/payslip-imports")]
    #[doc(alias = "deleteImport")]
    pub fn delete_payslip_import(&self, period: Period) -> () {
        let request = ApiRequest::delete(IMPORT)
            .query("period", period.to_string())
            .expect(DELETED)
            // The month's one import: a 404 after a repeat means it is gone.
            .retry(RetryClass::Safe)
            .changes_state(None)
            .gone_if_repeated();
        empty(request)
    }

    /// Makes a month's payslips visible to the employees in the mobile app; the import
    /// becomes [`ImportStatus::Sent`].
    ///
    /// `POST /ext/v1/payslip-imports/send?period=YYYY-MM`.
    /// [Official docs](https://corp-api.monobank.ua/docs/#tag/payslips/operation/sendToMobile).
    ///
    /// Sent once: the spec does not say what a repeat does. After
    /// [`Error::Transport`], read [`payslip_import_status`](crate::LinkClient::payslip_import_status).
    ///
    /// # Errors
    ///
    /// - [`Error::Api`]: 404 for a month with no import; 400, 401, 500 as the spec
    ///   lists them.
    /// - [`Error::InvalidRequest`]: the token cannot be sent; nothing was sent.
    /// - [`Error::Transport`], [`Error::Decode`], [`Error::ResponseTooLarge`]: the
    ///   payslips may have been sent.
    #[doc(alias = "/ext/v1/payslip-imports/send")]
    #[doc(alias = "sendToMobile")]
    pub fn send_payslips(&self, period: Period) -> PayslipsSent {
        let request = ApiRequest::post(SEND).query("period", period.to_string());
        Call::json(request)
            .map(|wrapped: Wrapped<PayslipsSent>| wrapped.result)
    }

    /// One employee's payslip for a month, as a PDF document.
    ///
    /// `GET /ext/v1/payslips/pdf?identification=...&period=YYYY-MM` with `Accept:
    /// application/pdf`.
    /// [Official docs](https://corp-api.monobank.ua/docs/#tag/payslips/operation/generatePayslipPdfByIdentification).
    ///
    /// The identification travels in the URL but never reaches errors or logs.
    /// Retried after a temporary failure (it only reads).
    ///
    /// # Errors
    ///
    /// - [`Error::InvalidRequest`]: `identification` is empty; nothing was sent.
    /// - [`Error::Api`]: 404 when there is no such payslip; 400, 401, 500 as the spec
    ///   lists them.
    /// - [`Error::Decode`]: the body does not begin with `%PDF-` (empty, a page, JSON).
    /// - [`Error::Transport`]; [`Error::ResponseTooLarge`] for a document past 8 MiB.
    ///
    /// # Examples
    ///
    /// ```
    /// use monobank_business::calls;
    /// use monobank_business::payslips::{Identification, Period};
    ///
    /// # fn main() -> monobank_business::Result<()> {
    /// // The async client returns the document's bytes:
    /// // `let pdf = client.payslip_pdf(&id, period).await?;`
    /// let call = calls::payslip_pdf(&Identification::new("3262002039"), Period::new(2026, 1)?)?;
    /// assert_eq!(call.request().headers().get_str("accept"), Some("application/pdf"));
    /// # Ok(())
    /// # }
    /// ```
    #[doc(alias = "/ext/v1/payslips/pdf")]
    #[doc(alias = "generatePayslipPdfByIdentification")]
    pub fn payslip_pdf(
        &self,
        identification: &Identification,
        period: Period,
    ) -> Vec<u8> {
        require_id(
            identification.as_str(),
            "the employee's identification",
        )?;
        let request = ApiRequest::get(PDF)
            .query("identification", identification.as_str())
            .query("period", period.to_string())
            .header("accept", "application/pdf");
        // A page or an error in JSON with a 200 must not be saved as a payslip.
        Call::bytes(request).and_then(|body| {
            if body.starts_with(b"%PDF-") {
                return Ok(body);
            }
            let source = <serde_json::Error as serde::de::Error>::custom(
                "expected a PDF document (the body does not begin with %PDF-)",
            );
            Err(Error::Decode(DecodeError::new(
                Method::GET,
                PDF,
                StatusCode::OK,
                source,
                &body,
            )))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn periods() {
        assert_eq!(
            "2026-01".parse::<Period>().unwrap(),
            Period::new(2026, 1).unwrap()
        );
        assert_eq!(Period::new(2026, 12).unwrap().to_string(), "2026-12");
        assert_eq!(Period::new(987, 3).unwrap().to_string(), "0987-03");
        for bad in [
            "2026-1",
            "2026-13",
            "2026-00",
            "26-01",
            "2026/01",
            "+026-01",
            "2026-01-01",
            "",
        ] {
            assert!(bad.parse::<Period>().is_err(), "{bad}");
        }
        assert!(Period::new(2026, 0).is_err());
        assert_eq!(
            serde_json::to_string(&Period::new(2026, 1).unwrap()).unwrap(),
            "\"2026-01\""
        );
    }

    #[test]
    fn batches_are_checked() {
        let p = Period::new(2026, 1).unwrap();
        assert!(PayslipBatch::new(p, Vec::new()).check().is_err());
        let line = PayslipAttribute::new("Премія", 1).value("1");
        let ok = PayslipEmployee::new(Identification::new("1"), vec![line.clone()]);
        assert!(PayslipBatch::new(p, vec![ok.clone()]).check().is_ok());
        let no_lines = PayslipEmployee::new(Identification::new("1"), Vec::new());
        assert!(PayslipBatch::new(p, vec![no_lines]).check().is_err());
        let no_id = PayslipEmployee::new(Identification::new(" "), vec![line]);
        assert!(PayslipBatch::new(p, vec![no_id]).check().is_err());
        assert!(PayslipBatch::new(p, vec![ok; 1001]).check().is_err());
    }

    /// The spec: `BatchEmployee.identification` has `minLength: 1` and
    /// `maxLength: 50`, counted in characters; `BatchAttribute.attributeName` has
    /// `minLength: 1`.
    #[test]
    fn identification_and_line_name_lengths() {
        let p = Period::new(2026, 1).unwrap();
        let line = PayslipAttribute::new("Премія", 1).value("1");
        let batch = |id: String, lines: Vec<PayslipAttribute>| {
            PayslipBatch::new(
                p,
                vec![PayslipEmployee::new(Identification::new(id), lines)],
            )
        };
        for ok in ["1".repeat(50), "Ж".repeat(50)] {
            assert!(
                batch(ok.clone(), vec![line.clone()]).check().is_ok(),
                "{ok}"
            );
        }
        for long in ["1".repeat(51), "Ж".repeat(51)] {
            let err = batch(long.clone(), vec![line.clone()]).check().unwrap_err();
            let text = err.to_string();
            assert!(text.contains("50"), "{text}");
            assert!(!text.contains(&long), "{text}");
        }

        let unnamed = PayslipAttribute::new("", 1).value("50000");
        let err = batch("3262002039".into(), vec![line, unnamed])
            .check()
            .unwrap_err()
            .to_string();
        assert!(
            !err.contains("50000") && !err.contains("3262002039"),
            "{err}"
        );
        // A space is a character: `minLength: 1` lets it through.
        let spaced = PayslipAttribute::new(" ", 1).value("1");
        assert!(batch("1".into(), vec![spaced]).check().is_ok());
    }

    #[test]
    fn debug_hides_salaries_and_ids() {
        let employee = PayslipEmployee::new(
            Identification::new("3262002039"),
            vec![PayslipAttribute::new("Базова зарплата", 1).value("50000")],
        );
        let debug = format!("{employee:?}");
        assert!(
            !debug.contains("3262002039") && !debug.contains("50000"),
            "{debug}"
        );
    }
}
