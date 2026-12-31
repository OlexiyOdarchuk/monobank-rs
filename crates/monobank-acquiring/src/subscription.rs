//! Regular payments (subscriptions): the buyer pays the first charge on a page, then the
//! bank charges the saved card at each interval by itself.

use core::fmt;
use core::time::Duration;

use jiff::Timestamp;
use monobank_core::{ApiRequest, InvalidRequest, Result, id_type};
use monobank_types::{Currency, Money};
use serde::{Deserialize, Serialize};

#[cfg(feature = "blocking")]
use crate::blocking;
#[cfg(feature = "tokio")]
use crate::client::Client;
use crate::common::empty;
use crate::common::{CardToken, WalletId, instant};
use crate::common::{require_id, require_positive};
use crate::invoice::WalletStatus;
use crate::prelude::*;
use crate::redact::{UrlOrigin, origin_opt};

const CREATE: &str = "/api/merchant/subscription/create";
const STATUS: &str = "/api/merchant/subscription/status";
const PAYMENTS: &str = "/api/merchant/subscription/payments";
const LIST: &str = "/api/merchant/subscription/list";
const REMOVE: &str = "/api/merchant/subscription/remove";
const EDIT: &str = "/api/merchant/subscription/edit";

id_type! {
    /// The id of a subscription (`subscriptionId`).
    #[doc(alias = "subscriptionId")]
    pub struct SubscriptionId;
}

/// How often a subscription charges (`interval`): `{number}{unit}`, such as `1m`.
///
/// ```
/// use monobank_acquiring::subscription::Interval;
///
/// assert_eq!(Interval::months(1).to_string(), "1m");
/// assert_eq!(Interval::weeks(2).to_string(), "2w");
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Interval {
    count: u32,
    unit: char,
}

impl Interval {
    /// Every `count` days (`{count}d`).
    #[must_use]
    pub const fn days(count: u32) -> Self {
        Self { count, unit: 'd' }
    }

    /// Every `count` weeks (`{count}w`).
    #[must_use]
    pub const fn weeks(count: u32) -> Self {
        Self { count, unit: 'w' }
    }

    /// Every `count` months (`{count}m`).
    #[must_use]
    pub const fn months(count: u32) -> Self {
        Self { count, unit: 'm' }
    }

    /// Every `count` years (`{count}y`).
    #[must_use]
    pub const fn years(count: u32) -> Self {
        Self { count, unit: 'y' }
    }
}

impl fmt::Display for Interval {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}{}", self.count, self.unit)
    }
}

impl Serialize for Interval {
    fn serialize<S: serde::Serializer>(
        &self,
        serializer: S,
    ) -> core::result::Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

/// Where the bank posts subscription events (`webHookUrls`).
///
/// The bank documents neither the body of these posts nor a signature on them: treat
/// one only as a sign to read [`Client::subscription_status`] and
/// [`Client::subscription_payments`].
///
/// `Debug` shows only the origin of each URL.
#[derive(Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
pub struct SubscriptionWebhooks {
    /// Told about each charge, paid or failed (`chargeUrl`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub charge_url: Option<String>,
    /// Told about the subscription's status (`statusUrl`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status_url: Option<String>,
}

impl fmt::Debug for SubscriptionWebhooks {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SubscriptionWebhooks")
            .field("charge_url", &origin_opt(self.charge_url.as_ref()))
            .field("status_url", &origin_opt(self.status_url.as_ref()))
            .finish()
    }
}

impl SubscriptionWebhooks {
    /// No addresses yet.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Sets the address for charges (`chargeUrl`).
    #[must_use]
    pub fn charge_url(mut self, url: impl Into<String>) -> Self {
        self.charge_url = Some(url.into());
        self
    }

    /// Sets the address for status changes (`statusUrl`).
    #[must_use]
    pub fn status_url(mut self, url: impl Into<String>) -> Self {
        self.status_url = Some(url.into());
        self
    }
}

/// A new subscription: what [`Client::create_subscription`] sends.
///
/// ```
/// use monobank_acquiring::subscription::{Interval, SubscriptionRequest};
/// use monobank_acquiring::{Currency, Money};
///
/// let monthly = SubscriptionRequest::new(Money::new(99_00, Currency::UAH), Interval::months(1))
///     .redirect_url("https://shop.example/account");
/// # let _ = monthly;
/// ```
///
/// `Debug` shows only the origin of each URL.
#[derive(Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
#[must_use]
#[doc(alias = "SubscriptionCreateRequest")]
pub struct SubscriptionRequest {
    amount: i64,
    ccy: Currency,
    #[serde(skip_serializing_if = "Option::is_none")]
    redirect_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    web_hook_urls: Option<SubscriptionWebhooks>,
    interval: Interval,
    #[serde(skip_serializing_if = "Option::is_none")]
    validity: Option<u64>,
}

impl fmt::Debug for SubscriptionRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SubscriptionRequest")
            .field("amount", &self.amount)
            .field("ccy", &self.ccy)
            .field("redirect_url", &origin_opt(self.redirect_url.as_ref()))
            .field("web_hook_urls", &self.web_hook_urls)
            .field("interval", &self.interval)
            .field("validity", &self.validity)
            .finish()
    }
}

impl SubscriptionRequest {
    /// Charges `amount` (`amount`, `ccy`) every `interval` (`interval`).
    pub fn new(amount: Money, interval: Interval) -> Self {
        Self {
            amount: amount.minor(),
            ccy: amount.currency(),
            redirect_url: None,
            web_hook_urls: None,
            interval,
            validity: None,
        }
    }

    /// Where the buyer goes after paying the first charge (`redirectUrl`).
    pub fn redirect_url(mut self, url: impl Into<String>) -> Self {
        self.redirect_url = Some(url.into());
        self
    }

    /// Where the bank posts events (`webHookUrls`).
    pub fn webhooks(mut self, webhooks: SubscriptionWebhooks) -> Self {
        self.web_hook_urls = Some(webhooks);
        self
    }

    /// How long the first charge can be paid (`validity`, whole seconds; default 24
    /// hours, at most 30 days).
    pub fn validity(mut self, validity: Duration) -> Self {
        self.validity = Some(validity.as_secs());
        self
    }
}

/// A new subscription, from [`Client::create_subscription`]. `Debug` shows the page as
/// its origin.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
pub struct CreatedSubscription {
    /// The subscription's id (`subscriptionId`).
    pub subscription_id: SubscriptionId,
    /// The page where the buyer pays the first charge (`pageUrl`).
    pub page_url: String,
}

impl fmt::Debug for CreatedSubscription {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CreatedSubscription")
            .field("subscription_id", &self.subscription_id)
            .field("page_url", &UrlOrigin(&self.page_url))
            .finish()
    }
}

monobank_core::string_enum! {
    /// Whether a subscription still charges (`status`).
    pub enum SubscriptionStatus {
        /// It charges.
        Active = "active",
        /// It no longer charges.
        Cancelled = "cancelled",
    }
}

/// How many charges were paid and failed (`summary`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
pub struct SubscriptionSummary {
    /// Paid charges (`totalPaid`).
    #[serde(default)]
    pub total_paid: u64,
    /// Failed charges (`totalFailed`).
    #[serde(default)]
    pub total_failed: u64,
}

/// The saved card a subscription charges (`walletData`).
///
/// `Debug` hides the token.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
pub struct SubscriptionWalletData {
    /// The card's token (`cardToken`); `None` when the bank sends none, as it likely
    /// does when saving the card failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub card_token: Option<CardToken>,
    /// The wallet (`walletId`).
    pub wallet_id: WalletId,
    /// Where saving the card is (`status`).
    pub status: WalletStatus,
    /// Why it failed (`failureDescription`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failure_description: Option<String>,
}

/// A subscription, from [`Client::subscription_status`].
///
/// The dates stay text, as the bank sends them: the spec `v2412` calls them
/// `date-time` with RFC 3339 examples (`2024-06-01T14:15:22Z`), go-monobank-sdk's
/// samples have plain dates (`2026-01-01`), and nobody has seen the bank's real values.
/// The `*_timestamp()` helpers ([`start_date_timestamp`](Self::start_date_timestamp) and
/// the others) read a date-time with a UTC offset (RFC 3339, or the wider ISO 8601 forms
/// jiff reads) and give `None` for anything else. The bank gives no "paid until" date: read
/// [`next_charge_date`](Self::next_charge_date) right after a paid charge.
///
/// `Debug` hides the card token; `Serialize` writes it in clear, on purpose, so you can
/// store it. Treat that JSON as a credential.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
#[doc(alias = "SubscriptionStatusResponse")]
pub struct Subscription {
    /// The subscription's id (`subscriptionId`).
    pub subscription_id: SubscriptionId,
    /// Whether it still charges (`status`).
    pub status: SubscriptionStatus,
    /// The date of the first charge (`startDate`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_date: Option<String>,
    /// The date it ended (`endDate`); the docs describe it differently on two pages,
    /// and their samples set it on an active subscription.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_date: Option<String>,
    /// The amount of a charge in minor units (`amount`); see
    /// [`amount()`](Self::amount).
    pub amount: i64,
    /// The currency (`ccy`).
    pub ccy: Currency,
    /// How often it charges (`interval`, such as `1m`).
    pub interval: String,
    /// The date of the next charge (`nextChargeDate`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_charge_date: Option<String>,
    /// Why it was cancelled (`cancellationDesc`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cancellation_desc: Option<String>,
    /// Paid and failed charges (`summary`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<SubscriptionSummary>,
    /// The card it charges (`walletData`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wallet_data: Option<SubscriptionWalletData>,
}

impl Subscription {
    /// [`start_date`](Self::start_date) as an instant, if it is a date-time with a UTC
    /// offset (RFC 3339, or the wider ISO 8601 forms jiff reads; a leap second reads as
    /// `:59`); `None` for anything else (a plain date included).
    #[must_use]
    pub fn start_date_timestamp(&self) -> Option<Timestamp> {
        instant(self.start_date.as_deref())
    }

    /// [`end_date`](Self::end_date) as an instant, if it is a date-time with a UTC offset
    /// (RFC 3339, or the wider ISO 8601 forms jiff reads; a leap second reads as `:59`);
    /// `None` for anything else (a plain date included).
    #[must_use]
    pub fn end_date_timestamp(&self) -> Option<Timestamp> {
        instant(self.end_date.as_deref())
    }

    /// [`next_charge_date`](Self::next_charge_date) as an instant, if it is a date-time
    /// with a UTC offset (RFC 3339, or the wider ISO 8601 forms jiff reads; a leap second
    /// reads as `:59`); `None` for anything else (a plain date included).
    #[must_use]
    pub fn next_charge_date_timestamp(&self) -> Option<Timestamp> {
        instant(self.next_charge_date.as_deref())
    }

    /// The amount of a charge as [`Money`].
    #[must_use]
    pub fn amount(&self) -> Money {
        Money::new(self.amount, self.ccy)
    }
}

/// Paging of a list (`pagination`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
pub struct Pagination {
    /// All items (`totalItems`).
    #[serde(default)]
    pub total_items: u64,
    /// Items on a page (`itemsPerPage`).
    #[serde(default)]
    pub items_per_page: u64,
    /// This page, from 1 (`currentPage`).
    #[serde(default)]
    pub current_page: u64,
    /// All pages (`totalPages`).
    #[serde(default)]
    pub total_pages: u64,
}

/// A page and its size in a subscription query (`limit`, `page`): both from 1.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
struct Paging {
    limit: Option<u32>,
    page: Option<u32>,
}

impl Paging {
    fn check(self) -> Result<()> {
        if self.limit == Some(0) || self.page == Some(0) {
            return Err(InvalidRequest::new("limit and page count from 1").into());
        }
        Ok(())
    }
}

/// An RFC 3339 date-time in whole seconds and UTC (`2024-06-26T15:12:44Z`), as the
/// subscription queries take it.
fn rfc3339(at: Timestamp) -> Result<String> {
    let whole = Timestamp::from_second(at.as_second()).map_err(|_| -> monobank_core::Error {
        InvalidRequest::new("a date out of range").into()
    })?;
    Ok(whole.to_string())
}

fn check_period(from: Timestamp, to: Option<Timestamp>) -> Result<()> {
    if to.is_some_and(|to| to < from) {
        return Err(InvalidRequest::new("the period ends before it starts").into());
    }
    Ok(())
}

/// Which charges of a subscription [`Client::subscription_payments`] reads.
#[derive(Debug, Clone, PartialEq, Eq)]
#[must_use]
pub struct SubscriptionPaymentsQuery {
    subscription: SubscriptionId,
    date_from: Timestamp,
    date_to: Option<Timestamp>,
    paging: Paging,
}

impl SubscriptionPaymentsQuery {
    /// The charges of `subscription` from `date_from` on (`subscriptionId`,
    /// `dateFrom`).
    pub fn new(subscription: SubscriptionId, date_from: Timestamp) -> Self {
        Self {
            subscription,
            date_from,
            date_to: None,
            paging: Paging::default(),
        }
    }

    /// Up to `date_to` (`dateTo`).
    pub fn date_to(mut self, date_to: Timestamp) -> Self {
        self.date_to = Some(date_to);
        self
    }

    /// How many on a page (`limit`; the bank's default is 20).
    pub fn limit(mut self, limit: u32) -> Self {
        self.paging.limit = Some(limit);
        self
    }

    /// Which page, from 1 (`page`).
    pub fn page(mut self, page: u32) -> Self {
        self.paging.page = Some(page);
        self
    }
}

monobank_core::string_enum! {
    /// Where a charge is (`payments[].status`).
    pub enum SubscriptionPaymentStatus {
        /// Started; may still become paid or failed.
        New = "new",
        /// Paid.
        Success = "success",
        /// Failed.
        Failed = "failed",
    }
}

/// A charge of a subscription (`payments[]`).
///
/// The bank gives a charge no id: the subscription and
/// [`charged_at`](Self::charged_at) together name it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
pub struct SubscriptionPayment {
    /// The amount in minor units (`amount`).
    pub amount: i64,
    /// The currency (`ccy`).
    pub ccy: Currency,
    /// Where it is (`status`).
    pub status: SubscriptionPaymentStatus,
    /// When it was charged (`chargedAt`), as text (see [`Subscription`]); read it with
    /// [`charged_at_timestamp`](Self::charged_at_timestamp).
    #[serde(default)]
    pub charged_at: String,
}

impl SubscriptionPayment {
    /// [`charged_at`](Self::charged_at) as an instant, if it is a date-time with a UTC
    /// offset (RFC 3339, or the wider ISO 8601 forms jiff reads; a leap second reads as
    /// `:59`); `None` for anything else (a plain date or an empty value included).
    #[must_use]
    pub fn charged_at_timestamp(&self) -> Option<Timestamp> {
        instant(Some(&self.charged_at))
    }

    /// The amount as [`Money`].
    #[must_use]
    pub fn amount(&self) -> Money {
        Money::new(self.amount, self.ccy)
    }
}

/// A page of charges, from [`Client::subscription_payments`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct SubscriptionPayments {
    /// The charges (`payments`).
    #[serde(default, deserialize_with = "crate::common::null_as_default")]
    pub payments: Vec<SubscriptionPayment>,
    /// Paging (`pagination`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pagination: Option<Pagination>,
}

/// Which subscriptions [`Client::subscriptions`] reads.
#[derive(Debug, Clone, PartialEq, Eq)]
#[must_use]
pub struct SubscriptionListQuery {
    date_from: Timestamp,
    date_to: Option<Timestamp>,
    status: Option<SubscriptionStatus>,
    paging: Paging,
}

impl SubscriptionListQuery {
    /// Subscriptions from `date_from` on (`dateFrom`).
    pub fn new(date_from: Timestamp) -> Self {
        Self {
            date_from,
            date_to: None,
            status: None,
            paging: Paging::default(),
        }
    }

    /// Up to `date_to` (`dateTo`).
    pub fn date_to(mut self, date_to: Timestamp) -> Self {
        self.date_to = Some(date_to);
        self
    }

    /// Only active or only cancelled ones (`status`).
    pub fn status(mut self, status: SubscriptionStatus) -> Self {
        self.status = Some(status);
        self
    }

    /// How many on a page (`limit`; the bank's default is 20).
    pub fn limit(mut self, limit: u32) -> Self {
        self.paging.limit = Some(limit);
        self
    }

    /// Which page, from 1 (`page`).
    pub fn page(mut self, page: u32) -> Self {
        self.paging.page = Some(page);
        self
    }
}

/// A subscription in a list (`list[]`). The list has no currency per row: read
/// [`Client::subscription_status`] for it. The dates stay text (see [`Subscription`]);
/// the `*_timestamp()` helpers read them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
pub struct SubscriptionListItem {
    /// The subscription's id (`subscriptionId`).
    pub subscription_id: SubscriptionId,
    /// The amount of a charge in minor units (`amount`).
    pub amount: i64,
    /// How often it charges (`interval`).
    pub interval: String,
    /// When it starts (`startDate`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_date: Option<String>,
    /// When it was created (`created`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created: Option<String>,
    /// The date of the next charge (`nextChargeDate`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_charge_date: Option<String>,
    /// When it ends (`endDate`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_date: Option<String>,
    /// Whether it still charges (`status`).
    pub status: SubscriptionStatus,
}

impl SubscriptionListItem {
    /// [`start_date`](Self::start_date) as an instant, if it is a date-time with a UTC
    /// offset (RFC 3339, or the wider ISO 8601 forms jiff reads; a leap second reads as
    /// `:59`); `None` for anything else (a plain date included).
    #[must_use]
    pub fn start_date_timestamp(&self) -> Option<Timestamp> {
        instant(self.start_date.as_deref())
    }

    /// [`created`](Self::created) as an instant, if it is a date-time with a UTC offset
    /// (RFC 3339, or the wider ISO 8601 forms jiff reads; a leap second reads as `:59`);
    /// `None` for anything else (a plain date included).
    #[must_use]
    pub fn created_timestamp(&self) -> Option<Timestamp> {
        instant(self.created.as_deref())
    }

    /// [`next_charge_date`](Self::next_charge_date) as an instant, if it is a date-time
    /// with a UTC offset (RFC 3339, or the wider ISO 8601 forms jiff reads; a leap second
    /// reads as `:59`); `None` for anything else (a plain date included).
    #[must_use]
    pub fn next_charge_date_timestamp(&self) -> Option<Timestamp> {
        instant(self.next_charge_date.as_deref())
    }

    /// [`end_date`](Self::end_date) as an instant, if it is a date-time with a UTC offset
    /// (RFC 3339, or the wider ISO 8601 forms jiff reads; a leap second reads as `:59`);
    /// `None` for anything else (a plain date included).
    #[must_use]
    pub fn end_date_timestamp(&self) -> Option<Timestamp> {
        instant(self.end_date.as_deref())
    }
}

/// A page of subscriptions, from [`Client::subscriptions`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct SubscriptionList {
    /// The subscriptions (`list`).
    #[serde(default, deserialize_with = "crate::common::null_as_default")]
    pub list: Vec<SubscriptionListItem>,
    /// Paging (`pagination`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pagination: Option<Pagination>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SubscriptionIdBody<'a> {
    subscription_id: &'a SubscriptionId,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct EditBody<'a> {
    subscription_id: &'a SubscriptionId,
    action: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    refund_amount: Option<i64>,
}

monobank_core::endpoints! {
    pub(crate) mod calls;
    #[cfg(feature = "tokio")]
    impl Client via send;
    impl blocking::Client via send;
    /// Creates a subscription and returns the page where the buyer pays the first
    /// charge.
    ///
    /// `POST /api/merchant/subscription/create`.
    /// [Official docs](https://monobank.ua/api-docs/acquiring/methods/subscription/post--api--merchant--subscription--create).
    ///
    /// Not retried: a repeat after a lost answer would make a second subscription.
    ///
    /// # Errors
    ///
    /// - [`Error::Api`](crate::Error::Api): 400 `BAD_REQUEST`; 403 `FORBIDDEN`; 404
    ///   `NOT_FOUND`; 429 `TMR`; 500 `INTERNAL_ERROR`.
    /// - [`Error::InvalidRequest`](crate::Error::InvalidRequest): the amount is not
    ///   positive or the interval is 0; nothing was sent.
    /// - [`Error::Transport`](crate::Error::Transport): no answer; the subscription may
    ///   exist.
    /// - [`Error::Decode`](crate::Error::Decode),
    ///   [`Error::ResponseTooLarge`](crate::Error::ResponseTooLarge): the bank answered
    ///   with a success status, so the subscription exists; do not repeat, read
    ///   the list ([`subscriptions`](Client::subscriptions)).
    #[doc(alias = "/api/merchant/subscription/create")]
    pub fn create_subscription(&self,
        request: &SubscriptionRequest,
    ) -> CreatedSubscription {
        require_positive(request.amount, "the subscription amount must be positive")?;
        if request.interval.count == 0 {
            return Err(InvalidRequest::new("the subscription interval is 0").into());
        }
        ApiRequest::post(CREATE).json(request)?
    }

    /// A subscription: its status, dates, counters and card.
    ///
    /// `GET /api/merchant/subscription/status?subscriptionId=...`.
    /// [Official docs](https://monobank.ua/api-docs/acquiring/methods/subscription/get--api--merchant--subscription--status).
    ///
    /// Retried after a temporary failure (it only reads).
    ///
    /// # Errors
    ///
    /// - [`Error::Api`](crate::Error::Api): 400 `BAD_REQUEST`; 403 `FORBIDDEN`; 404
    ///   `NOT_FOUND`; 429 `TMR`; 500 `INTERNAL_ERROR`.
    /// - [`Error::InvalidRequest`](crate::Error::InvalidRequest): `subscription` is
    ///   blank; nothing was sent.
    /// - [`Error::Transport`](crate::Error::Transport),
    ///   [`Error::Decode`](crate::Error::Decode),
    ///   [`Error::ResponseTooLarge`](crate::Error::ResponseTooLarge).
    #[doc(alias = "/api/merchant/subscription/status")]
    pub fn subscription_status(&self, subscription: &SubscriptionId) -> Subscription {
        require_id(subscription.as_str(), "the subscription id is empty")?;
        ApiRequest::get(STATUS).query("subscriptionId", subscription.as_str())
    }

    /// A page of a subscription's charges.
    ///
    /// `GET /api/merchant/subscription/payments?subscriptionId=...&dateFrom=...`.
    /// [Official docs](https://monobank.ua/api-docs/acquiring/methods/subscription/get--api--merchant--subscription--payments).
    ///
    /// The dates go as RFC 3339 in UTC and whole seconds. Retried after a temporary
    /// failure (it only reads).
    ///
    /// # Errors
    ///
    /// As [`subscription_status`](Client::subscription_status); also
    /// [`Error::InvalidRequest`](crate::Error::InvalidRequest) when `dateTo` is before
    /// `dateFrom` or `limit` or `page` is 0.
    #[doc(alias = "/api/merchant/subscription/payments")]
    pub fn subscription_payments(&self,
        query: &SubscriptionPaymentsQuery,
    ) -> SubscriptionPayments {
        require_id(query.subscription.as_str(), "the subscription id is empty")?;
        check_period(query.date_from, query.date_to)?;
        query.paging.check()?;
        ApiRequest::get(PAYMENTS)
            .query("subscriptionId", query.subscription.as_str())
            .query("dateFrom", rfc3339(query.date_from)?)
            .query_opt("dateTo", query.date_to.map(rfc3339).transpose()?)
            .query_opt("limit", query.paging.limit.map(|n| n.to_string()))
            .query_opt("page", query.paging.page.map(|n| n.to_string()))
    }

    /// A page of the merchant's subscriptions.
    ///
    /// `GET /api/merchant/subscription/list?dateFrom=...`.
    /// [Official docs](https://monobank.ua/api-docs/acquiring/methods/subscription/get--api--merchant--subscription--list).
    ///
    /// The dates go as RFC 3339 in UTC and whole seconds. Retried after a temporary
    /// failure (it only reads).
    ///
    /// # Errors
    ///
    /// - [`Error::Api`](crate::Error::Api): 400 `BAD_REQUEST`; 403 `FORBIDDEN`; 429
    ///   `TMR`; 500 `INTERNAL_ERROR`.
    /// - [`Error::InvalidRequest`](crate::Error::InvalidRequest): `dateTo` is before
    ///   `dateFrom`, or `limit` or `page` is 0; nothing was sent.
    /// - [`Error::Transport`](crate::Error::Transport),
    ///   [`Error::Decode`](crate::Error::Decode),
    ///   [`Error::ResponseTooLarge`](crate::Error::ResponseTooLarge).
    #[doc(alias = "/api/merchant/subscription/list")]
    pub fn subscriptions(&self, query: &SubscriptionListQuery) -> SubscriptionList {
        check_period(query.date_from, query.date_to)?;
        query.paging.check()?;
        ApiRequest::get(LIST)
            .query_opt(
                "status",
                query.status.as_ref().map(SubscriptionStatus::as_str),
            )
            .query_opt("limit", query.paging.limit.map(|n| n.to_string()))
            .query_opt("page", query.paging.page.map(|n| n.to_string()))
            .query("dateFrom", rfc3339(query.date_from)?)
            .query_opt("dateTo", query.date_to.map(rfc3339).transpose()?)
    }

    /// Deletes a subscription that has no charges yet (its first payment was never
    /// made). Stop one with charges with
    /// [`cancel_subscription`](Client::cancel_subscription).
    ///
    /// `POST /api/merchant/subscription/remove`.
    /// [Official docs](https://monobank.ua/api-docs/acquiring/methods/subscription/post--api--merchant--subscription--remove).
    ///
    /// Not retried, being a `POST`.
    ///
    /// # Errors
    ///
    /// As [`subscription_status`](Client::subscription_status); also 400 `1001`: a
    /// payment has already been made for this subscription.
    #[doc(alias = "/api/merchant/subscription/remove")]
    pub fn remove_subscription(&self, subscription: &SubscriptionId) -> () {
        require_id(subscription.as_str(), "the subscription id is empty")?;
        let api = ApiRequest::post(REMOVE).json(&SubscriptionIdBody {
            subscription_id: subscription,
        })?;
        empty(api)
    }

    /// Stops a subscription's charges and, if `refund` is given, refunds that many
    /// minor units (`action: "cancel"`, `refundAmount`).
    ///
    /// `POST /api/merchant/subscription/edit`.
    /// [Official docs](https://monobank.ua/api-docs/acquiring/methods/subscription/post--api--merchant--subscription--edit).
    ///
    /// `None` refunds nothing. A refund of 0 or less is refused, not taken for "no
    /// refund". Not retried: a repeat could refund twice.
    ///
    /// # Errors
    ///
    /// As [`subscription_status`](Client::subscription_status); also
    /// [`Error::InvalidRequest`](crate::Error::InvalidRequest) for a refund of 0 or
    /// less.
    #[doc(alias = "/api/merchant/subscription/edit")]
    pub fn cancel_subscription(&self,
        subscription: &SubscriptionId,
        refund: Option<i64>,
    ) -> () {
        require_id(subscription.as_str(), "the subscription id is empty")?;
        if let Some(amount) = refund {
            require_positive(
                amount,
                "a refund must be positive; pass None to refund nothing",
            )?;
        }
        let api = ApiRequest::post(EDIT).json(&EditBody {
            subscription_id: subscription,
            action: "cancel",
            refund_amount: refund,
        })?;
        empty(api)
    }
}

/// Access after a subscription charge, as decided by [`classify_charge`].
///
/// Only a successful charge starts access. After a failed renewal the buyer
/// may top up the card before the next interval. The bank does not say whether
/// it retries sooner. If the card could not be saved, the buyer needs a new
/// subscription because no endpoint binds another card to an existing one. Cancel the old
/// one first: the bank does not document that its charges stop.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum SubscriptionHealth {
    /// No charge has succeeded yet. Wait without granting access or grace.
    AwaitingFirstPayment,
    /// This charge succeeded or a renewal is pending on a usable card.
    Active,
    /// The charge failed, the card is fine: give a grace period rather than cutting
    /// access at once. [`retain_access`](SubscriptionHealth::retain_access) stays
    /// `true`: the SDK does not count failed charges or time, so how long the grace
    /// period lasts and when it ends is up to you.
    ChargeFailed,
    /// The card could not be saved (`walletData.status` is `failed`): the subscription
    /// cannot charge it. The docs say only that tokenizing the card failed; read
    /// [`Client::subscription_status`] before acting on it.
    WalletFailed,
    /// A status this version does not know: do not cut access on it alone.
    Unknown,
}

impl SubscriptionHealth {
    /// Whether this is a failure worth a grace period: [`ChargeFailed`](Self::ChargeFailed).
    #[must_use]
    pub fn grace_eligible(self) -> bool {
        self == Self::ChargeFailed
    }

    /// Whether this ends the billing: [`WalletFailed`](Self::WalletFailed).
    #[must_use]
    pub fn terminal(self) -> bool {
        self == Self::WalletFailed
    }

    /// Keep access for a paying buyer unless the card has failed.
    /// A new status alone does not cut off a paying buyer.
    #[must_use]
    pub fn retain_access(self) -> bool {
        !matches!(self, Self::AwaitingFirstPayment | Self::WalletFailed)
    }
}

/// Reads a subscription charge (`payments[].status` of
/// [`Client::subscription_payments`]) and the status of the card it charges
/// (`walletData.status` of [`Client::subscription_status`], if you have it) as a
/// [`SubscriptionHealth`].
///
/// Pass `summary.totalPaid` from [`Client::subscription_status`] as `total_paid`.
/// It counts successful charges. Use zero when the summary is missing. The summary may
/// lag: if [`Client::subscription_payments`] shows a successful charge, pass at least 1.
/// The count covers the subscription's whole life: it does not show that the current
/// interval is paid.
///
/// Check [`Subscription::status`] first: this function does not see a
/// [`Cancelled`](SubscriptionStatus::Cancelled) subscription, which pays for nothing
/// after its last paid interval.
///
/// | Card | Charge | Successful charges | Health |
/// |---|---|---|---|
/// | any | `success` | any | [`Active`](SubscriptionHealth::Active) |
/// | `failed` | any other | any | [`WalletFailed`](SubscriptionHealth::WalletFailed) |
/// | other or absent | any other | zero | [`AwaitingFirstPayment`](SubscriptionHealth::AwaitingFirstPayment) |
/// | other or absent | `failed` | one or more | [`ChargeFailed`](SubscriptionHealth::ChargeFailed) |
/// | other or absent | `new` | one or more | [`Active`](SubscriptionHealth::Active) |
/// | other or absent | unknown | one or more | [`Unknown`](SubscriptionHealth::Unknown) |
///
/// A pure function, for the moment the bank calls the subscription's `chargeUrl`.
///
/// ```
/// use monobank_acquiring::invoice::WalletStatus;
/// use monobank_acquiring::subscription::{SubscriptionPaymentStatus, classify_charge};
///
/// let health = classify_charge(&SubscriptionPaymentStatus::Failed, Some(&WalletStatus::Created), 1);
/// assert!(health.grace_eligible());
/// assert!(health.retain_access());
/// ```
#[must_use]
pub fn classify_charge(
    payment: &SubscriptionPaymentStatus,
    wallet: Option<&WalletStatus>,
    total_paid: u64,
) -> SubscriptionHealth {
    // A charge that went through is paid, whatever is said about the card.
    if *payment == SubscriptionPaymentStatus::Success {
        return SubscriptionHealth::Active;
    }
    if wallet == Some(&WalletStatus::Failed) {
        return SubscriptionHealth::WalletFailed;
    }
    if total_paid == 0 {
        return SubscriptionHealth::AwaitingFirstPayment;
    }
    match payment {
        SubscriptionPaymentStatus::Failed => SubscriptionHealth::ChargeFailed,
        SubscriptionPaymentStatus::Success | SubscriptionPaymentStatus::New => {
            SubscriptionHealth::Active
        }
        SubscriptionPaymentStatus::Unknown(_) => SubscriptionHealth::Unknown,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_are_whole_seconds_in_utc() {
        let at: Timestamp = "2024-06-26T18:12:44.987+03:00".parse().unwrap();
        assert_eq!(rfc3339(at).unwrap(), "2024-06-26T15:12:44Z");
    }

    #[test]
    fn first_and_later_charges() {
        use SubscriptionHealth as H;
        use SubscriptionPaymentStatus as P;
        use WalletStatus as W;
        for (charge, first, later, lost) in [
            (P::Success, H::Active, H::Active, H::Active),
            (P::New, H::AwaitingFirstPayment, H::Active, H::WalletFailed),
            (
                P::Failed,
                H::AwaitingFirstPayment,
                H::ChargeFailed,
                H::WalletFailed,
            ),
            (
                P::Unknown("future".into()),
                H::AwaitingFirstPayment,
                H::Unknown,
                H::WalletFailed,
            ),
        ] {
            for (count, expected) in [(0, first), (1, later)] {
                for card in [
                    None,
                    Some(W::New),
                    Some(W::Created),
                    Some(W::Unknown("future".into())),
                ] {
                    assert_eq!(classify_charge(&charge, card.as_ref(), count), expected);
                }
                assert_eq!(classify_charge(&charge, Some(&W::Failed), count), lost);
            }
        }
        assert!(!H::AwaitingFirstPayment.retain_access());
        assert!(!H::AwaitingFirstPayment.grace_eligible());
        assert!(!H::AwaitingFirstPayment.terminal());
    }

    #[test]
    fn charge_health() {
        use SubscriptionHealth as H;
        use SubscriptionPaymentStatus as P;
        let unknown = P::Unknown("refunded".to_owned());
        let created = WalletStatus::Created;
        let failed = WalletStatus::Failed;
        let cases = [
            (P::Success, None, H::Active),
            (P::New, Some(&created), H::Active),
            (P::Failed, None, H::ChargeFailed),
            (P::Failed, Some(&created), H::ChargeFailed),
            (P::Success, Some(&failed), H::Active),
            (P::New, Some(&failed), H::WalletFailed),
            (P::Failed, Some(&failed), H::WalletFailed),
            (unknown.clone(), None, H::Unknown),
            (unknown, Some(&failed), H::WalletFailed),
        ];
        for (payment, wallet, health) in cases {
            assert_eq!(
                classify_charge(&payment, wallet, 1),
                health,
                "{payment} {wallet:?}"
            );
        }
        assert!(H::ChargeFailed.grace_eligible() && H::ChargeFailed.retain_access());
        assert!(H::WalletFailed.terminal() && !H::WalletFailed.retain_access());
        assert!(H::Unknown.retain_access() && !H::Unknown.terminal());
        assert!(!H::Active.grace_eligible() && H::Active.retain_access());
    }
}
