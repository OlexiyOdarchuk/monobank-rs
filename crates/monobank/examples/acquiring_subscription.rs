//! A subscription's life: create it, let the buyer pay the first charge, read its
//! charges to decide whether the buyer keeps access, list subscriptions, and stop one.
//! The example of the documentation page `guides/acquiring/subscriptions`.
//!
//! ```sh
//! export MONO_ACQUIRING_TEST_TOKEN=...   # a test token from https://api.monobank.ua/
//! cargo run -p monobank --features acquiring --example acquiring_subscription -- create 9900
//! cargo run -p monobank --features acquiring --example acquiring_subscription -- status s2_AbrCdXyZ13
//! cargo run -p monobank --features acquiring --example acquiring_subscription -- list
//! cargo run -p monobank --features acquiring --example acquiring_subscription -- cancel s2_AbrCdXyZ13
//! cargo run -p monobank --features acquiring --example acquiring_subscription -- remove s2_AbrCdXyZ13
//! ```
//!
//! `create` makes a monthly subscription of that many kopiykas and prints the page of
//! its first charge. `cancel` stops the charges (add an amount in kopiykas to refund it
//! too); `remove` deletes a subscription whose first charge was never paid. The client
//! is built with `Mode::Test` and the program reads no other token, so it takes no
//! money.

use std::error::Error;

use jiff::tz::TimeZone;
use jiff::{SignedDuration, Span};
use monobank::acquiring::subscription::{
    Interval, Pagination, Subscription, SubscriptionId, SubscriptionListQuery, SubscriptionPayment,
    SubscriptionPaymentStatus, SubscriptionPaymentsQuery, SubscriptionRequest, SubscriptionStatus,
    classify_charge,
};
use monobank::acquiring::{Client, Mode, Timestamp};
use monobank::{Currency, Money};

const TOKEN_VAR: &str = "MONO_ACQUIRING_TEST_TOKEN";

// region: access
/// Whether the buyer keeps what the subscription pays for.
#[derive(Debug, PartialEq, Eq)]
enum Access {
    /// A charge succeeded and the buyer keeps access.
    Grant,
    /// The latest charge failed after an earlier one went through, and the card is still
    /// saved: the bank charges again at the next interval, so give the buyer time to top
    /// up the card. The bank sets no end to this: how long to wait is your decision.
    Grace,
    /// Cancelled, but the last charge paid up to this instant: keep access until then.
    Ending(Timestamp),
    /// Over: the subscription is cancelled and its paid interval is past, or its card
    /// could not be saved (no call binds another card: cancel this subscription, then
    /// make a new one).
    Stop,
    /// No charge has gone through yet: the first is not paid, or every one failed.
    NotPaid,
}

/// Reads the subscription and its charges at `now`: its status first, which
/// `classify_charge` does not see, then the latest charge by `chargedAt`, wherever it is
/// in the list. Access needs at least one charge that went through.
fn access(subscription: &Subscription, payments: &[SubscriptionPayment], now: Timestamp) -> Access {
    let paid =
        |payment: &&SubscriptionPayment| payment.status == SubscriptionPaymentStatus::Success;
    if subscription.status == SubscriptionStatus::Cancelled {
        // No more charges: the last one that went through pays to the end of its
        // interval, even if an unpaid one came after it. The answer's `nextChargeDate` is
        // not documented after a cancel, so the end is counted from the charge.
        return payments
            .iter()
            .filter(paid)
            .filter_map(SubscriptionPayment::charged_at_timestamp)
            .max()
            .and_then(|at| paid_until(at, &subscription.interval))
            .filter(|until| *until > now)
            .map_or(Access::Stop, Access::Ending);
    }
    // A time that cannot be read sorts first (`None`), so it never counts as the latest.
    // With no charge listed, the next one is still to come: the same as `new`.
    let latest = payments
        .iter()
        .max_by_key(|payment| payment.charged_at_timestamp())
        .map_or(&SubscriptionPaymentStatus::New, |payment| &payment.status);
    let card = subscription
        .wallet_data
        .as_ref()
        .map(|wallet| &wallet.status);
    // `totalPaid` counts every charge ever paid, also those older than the ones read here:
    // it does not say that the current interval is paid. A paid charge counts even before
    // the summary does.
    let total_paid = if payments.iter().any(|payment| paid(&payment)) {
        1
    } else {
        subscription.summary.map_or(0, |summary| summary.total_paid)
    };
    let health = classify_charge(latest, card, total_paid);
    if health.terminal() {
        Access::Stop
    } else if !health.retain_access() {
        Access::NotPaid
    } else if health.grace_eligible() {
        Access::Grace
    } else {
        Access::Grant
    }
}

/// One `interval` (`{count}{unit}`: `d`, `w`, `m` or `y`, such as `1m`) after `from`, on
/// the UTC calendar; `None` for an interval it cannot read.
fn paid_until(from: Timestamp, interval: &str) -> Option<Timestamp> {
    let span = interval_span(interval)?;
    from.to_zoned_datetime(TimeZone::UTC)
        .checked_add(span)
        .ok()
        .map(|zoned| zoned.timestamp())
}

/// Whether another page of charges follows page `page` (from 1), which had `got` charges
/// of at most `limit`.
fn more_pages(page: u32, limit: u32, got: usize, pagination: Option<&Pagination>) -> bool {
    let full = usize::try_from(limit).is_ok_and(|limit| got >= limit);
    got > 0 && pagination.map_or(full, |pages| u64::from(page) < pages.total_pages)
}

/// Where to start reading charges: two intervals back, so the latest charge and the one
/// before it are in the list; 400 days, past any yearly charge, if the interval cannot
/// be read.
fn window_start(now: Timestamp, interval: &str) -> Timestamp {
    let zoned = now.to_zoned_datetime(TimeZone::UTC);
    interval_span(interval)
        .and_then(|span| span.checked_mul(-2).ok())
        .and_then(|back| zoned.checked_add(back).ok())
        .map_or_else(
            || now - SignedDuration::from_hours(400 * 24),
            |start| start.timestamp(),
        )
}

fn interval_span(interval: &str) -> Option<Span> {
    let unit = interval.chars().last()?;
    let digits = interval.strip_suffix(unit)?;
    if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let count: i64 = digits.parse().ok().filter(|count| *count > 0)?;
    match unit {
        'd' => Span::new().try_days(count).ok(),
        'w' => Span::new().try_weeks(count).ok(),
        'm' => Span::new().try_months(count).ok(),
        'y' => Span::new().try_years(count).ok(),
        _ => None,
    }
}
// endregion

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let token = std::env::var(TOKEN_VAR)
        .map_err(|_| format!("set {TOKEN_VAR} to a test token from api.monobank.ua"))?;
    let client = Client::builder(token).mode(Mode::Test).build()?;
    match args.as_slice() {
        [command, amount] if command == "create" => create(&client, amount.parse()?).await,
        [command, id] if command == "status" => status(&client, id).await,
        [command] if command == "list" => list(&client).await,
        [command, id] if command == "cancel" => cancel(&client, id, None).await,
        [command, id, refund] if command == "cancel" => {
            cancel(&client, id, Some(refund.parse()?)).await
        }
        [command, id] if command == "remove" => {
            client
                .remove_subscription(&SubscriptionId::new(id.as_str()))
                .await?;
            println!("removed");
            Ok(())
        }
        _ => Err(
            "usage: acquiring_subscription create <kopiykas> | status|cancel|remove <id> | list"
                .into(),
        ),
    }
}

async fn create(client: &Client, amount: i64) -> Result<(), Box<dyn Error>> {
    // region: create
    let request = SubscriptionRequest::new(Money::new(amount, Currency::UAH), Interval::months(1))
        .redirect_url("https://shop.example/account/subscription");
    // Sent once: a repeat after a lost answer would make a second subscription.
    let created = client.create_subscription(&request).await?;
    println!(
        "subscription {}: pay the first charge at {}",
        created.subscription_id, created.page_url
    );
    // endregion
    Ok(())
}

async fn status(client: &Client, id: &str) -> Result<(), Box<dyn Error>> {
    // region: status
    let id = SubscriptionId::new(id);
    let subscription = client.subscription_status(&id).await?;
    let since = window_start(Timestamp::now(), &subscription.interval);
    // Every page: the bank documents no order, so the latest charge may be on any of them.
    let (limit, mut page, mut charges) = (100, 1, Vec::new());
    loop {
        let query = SubscriptionPaymentsQuery::new(id.clone(), since)
            .limit(limit)
            .page(page);
        let read = client.subscription_payments(&query).await?;
        let more = more_pages(page, limit, read.payments.len(), read.pagination.as_ref());
        charges.extend(read.payments);
        if !more {
            break;
        }
        page += 1;
    }
    println!(
        "{}: {} every {}, next charge {}",
        subscription.status,
        subscription.amount(),
        subscription.interval,
        subscription
            .next_charge_date
            .as_deref()
            .unwrap_or("not given")
    );
    println!(
        "access: {:?}",
        access(&subscription, &charges, Timestamp::now())
    );
    // endregion
    Ok(())
}

async fn list(client: &Client) -> Result<(), Box<dyn Error>> {
    // region: list
    let since = Timestamp::now() - SignedDuration::from_hours(30 * 24);
    let query = SubscriptionListQuery::new(since).status(SubscriptionStatus::Active);
    let page = client.subscriptions(&query).await?;
    for item in &page.list {
        println!(
            "{} {} every {}",
            item.subscription_id, item.amount, item.interval
        );
    }
    if let Some(pages) = &page.pagination {
        println!("page {} of {}", pages.current_page, pages.total_pages);
    }
    // endregion
    Ok(())
}

async fn cancel(client: &Client, id: &str, refund: Option<i64>) -> Result<(), Box<dyn Error>> {
    // region: cancel
    // Stops the charges; `Some(kopiykas)` also refunds that much. Sent once.
    // After an error that leaves the outcome open (`Error::Transport`, `Error::Decode`,
    // `Error::ResponseTooLarge`, a 5xx `Error::Api`), read `subscription_status` first:
    // it says whether the subscription is cancelled, but no field says whether the refund
    // was made, so never send the amount again blindly.
    client
        .cancel_subscription(&SubscriptionId::new(id), refund)
        .await?;
    println!("cancelled");
    // endregion
    Ok(())
}

#[cfg(test)]
mod tests {
    use monobank::acquiring::subscription::SubscriptionHealth;

    use super::*;

    fn subscription(status: &str, wallet_status: Option<&str>) -> Subscription {
        let wallet = wallet_status.map(|status| {
            serde_json::json!({ "cardToken": "67XZtXdR4NpKU3", "walletId": "w1", "status": status })
        });
        serde_json::from_value(serde_json::json!({
            "subscriptionId": "s2_AbrCdXyZ13", "status": status, "amount": 9900, "ccy": 980,
            "interval": "1m", "walletData": wallet,
        }))
        .unwrap()
    }

    /// The time every test reads as now.
    fn now() -> Timestamp {
        "2026-12-10T12:00:00Z".parse().unwrap()
    }

    fn at(text: &str) -> Timestamp {
        text.parse().unwrap()
    }

    fn charge(status: &str, at: &str) -> SubscriptionPayment {
        serde_json::from_value(serde_json::json!({
            "amount": 9900, "ccy": 980, "status": status, "chargedAt": at,
        }))
        .unwrap()
    }

    #[test]
    fn absent_history_does_not_start_access() {
        let fresh = subscription("active", Some("created"));
        for status in ["new", "failed", "future"] {
            assert_eq!(
                access(&fresh, &[charge(status, "")], now()),
                Access::NotPaid
            );
        }
        assert_eq!(
            access(&fresh, &[charge("success", "")], now()),
            Access::Grant
        );
    }

    #[test]
    fn the_latest_charge_decides_whatever_the_order_of_the_list() {
        let active = subscription("active", Some("created"));
        let paid_then_failed = [
            charge("failed", "2026-12-01T10:00:00Z"),
            charge("success", "2026-11-01T10:00:00Z"),
        ];
        assert_eq!(access(&active, &paid_then_failed, now()), Access::Grace);
        let failed_then_paid = [
            charge("failed", "2026-11-01T10:00:00Z"),
            charge("success", "2026-12-01T10:00:00Z"),
        ];
        assert_eq!(access(&active, &failed_then_paid, now()), Access::Grant);
    }

    #[test]
    fn a_card_that_could_not_be_saved_or_a_cancelled_subscription_stops_access() {
        let lost_card = subscription("active", Some("failed"));
        assert_eq!(
            access(
                &lost_card,
                &[
                    charge("success", "2026-11-01T10:00:00Z"),
                    charge("failed", "2026-12-01T10:00:00Z"),
                ],
                now()
            ),
            Access::Stop
        );
        let cancelled = subscription("cancelled", Some("created"));
        // Paid on 2026-10-01 for a month: that month is over on `now()`.
        assert_eq!(
            access(
                &cancelled,
                &[charge("success", "2026-10-01T10:00:00Z")],
                now()
            ),
            Access::Stop
        );
    }

    #[test]
    fn no_charge_yet_is_not_started_and_unknown_values_keep_access() {
        let active = subscription("active", None);
        assert_eq!(access(&active, &[], now()), Access::NotPaid);
        // A value the bank may add later does not cut off a buyer who has paid.
        assert_eq!(
            access(
                &active,
                &[
                    charge("success", "2026-11-01T10:00:00Z"),
                    charge("on-hold", "2026-12-01T10:00:00Z"),
                ],
                now()
            ),
            Access::Grant
        );
        assert_eq!(
            access(
                &subscription("paused", None),
                &[charge("success", "2026-12-01T10:00:00Z")],
                now()
            ),
            Access::Grant
        );
    }

    #[test]
    fn nobody_gets_access_before_one_charge_has_gone_through() {
        let active = subscription("active", Some("created"));
        // The first charge is still `new`: nothing is paid.
        assert_eq!(
            access(&active, &[charge("new", "2026-12-01T10:00:00Z")], now()),
            Access::NotPaid
        );
        // The first charge failed with the card saved: no grace for what was never paid.
        assert_eq!(
            access(&active, &[charge("failed", "2026-12-01T10:00:00Z")], now()),
            Access::NotPaid
        );
        assert_eq!(
            access(
                &active,
                &[
                    charge("failed", "2026-11-01T10:00:00Z"),
                    charge("failed", "2026-12-01T10:00:00Z"),
                ],
                now()
            ),
            Access::NotPaid
        );
    }

    #[test]
    fn a_cancelled_subscription_keeps_access_to_the_end_of_the_paid_interval() {
        let cancelled = subscription("cancelled", Some("created"));
        // Paid on 2026-12-01 for a month (`1m`): paid up to 2027-01-01, 10:00 UTC.
        assert_eq!(
            access(
                &cancelled,
                &[charge("success", "2026-12-01T10:00:00Z")],
                now()
            ),
            Access::Ending(at("2027-01-01T10:00:00Z"))
        );
        // Paid on 2026-11-01 for a month, and the next charge failed: that month is over.
        let paid_then_failed = [
            charge("success", "2026-11-01T10:00:00Z"),
            charge("failed", "2026-12-01T10:00:00Z"),
        ];
        assert_eq!(access(&cancelled, &paid_then_failed, now()), Access::Stop);
        // Never paid: nothing to keep.
        assert_eq!(access(&cancelled, &[], now()), Access::Stop);
    }

    #[test]
    fn a_later_unpaid_charge_does_not_take_away_the_paid_interval() {
        let cancelled = subscription("cancelled", Some("created"));
        // Paid on 2026-12-01 for a month; what came on the 2nd was not paid.
        for later in ["failed", "new"] {
            let charges = [
                charge("success", "2026-12-01T10:00:00Z"),
                charge(later, "2026-12-02T10:00:00Z"),
            ];
            assert_eq!(
                access(&cancelled, &charges, now()),
                Access::Ending(at("2027-01-01T10:00:00Z")),
                "{later}"
            );
        }
    }

    #[test]
    fn with_no_charge_listed_the_summary_and_the_card_decide() {
        let paid = |card: &str, total: u64| {
            let mut subscription = subscription("active", Some(card));
            subscription.summary =
                serde_json::from_value(serde_json::json!({ "totalPaid": total })).unwrap();
            subscription
        };
        assert_eq!(access(&paid("created", 3), &[], now()), Access::Grant);
        assert_eq!(access(&paid("created", 0), &[], now()), Access::NotPaid);
        assert_eq!(access(&paid("failed", 0), &[], now()), Access::Stop);
        assert_eq!(access(&paid("failed", 3), &[], now()), Access::Stop);
    }

    #[test]
    fn an_interval_it_cannot_read_ends_a_cancelled_subscription_at_once() {
        let mut cancelled = subscription("cancelled", Some("created"));
        cancelled.interval = "monthly".to_owned();
        assert_eq!(
            access(
                &cancelled,
                &[charge("success", "2026-12-01T10:00:00Z")],
                now()
            ),
            Access::Stop
        );
    }

    #[test]
    fn paid_until_adds_one_interval_on_the_utc_calendar() {
        let from = at("2026-11-01T10:00:00Z");
        assert_eq!(paid_until(from, "1m"), Some(at("2026-12-01T10:00:00Z")));
        assert_eq!(paid_until(from, "7d"), Some(at("2026-11-08T10:00:00Z")));
        assert_eq!(paid_until(from, "2w"), Some(at("2026-11-15T10:00:00Z")));
        assert_eq!(paid_until(from, "1y"), Some(at("2027-11-01T10:00:00Z")));
        assert_eq!(paid_until(from, "3m"), Some(at("2027-02-01T10:00:00Z")));
        // A month from the 31st ends on the last day of a shorter month.
        assert_eq!(
            paid_until(at("2027-01-31T10:00:00Z"), "1m"),
            Some(at("2027-02-28T10:00:00Z"))
        );
        // A year from 29 February ends on 28 February.
        assert_eq!(
            paid_until(at("2028-02-29T10:00:00Z"), "1y"),
            Some(at("2029-02-28T10:00:00Z"))
        );
    }

    #[test]
    fn paid_until_refuses_what_is_not_a_count_and_a_unit() {
        let from = at("2026-11-01T10:00:00Z");
        for interval in [
            "",
            "m",
            "1",
            "0m",
            "-1m",
            "+1m",
            "1.5m",
            "1M",
            "1x",
            "m1",
            "99999999999999999999d",
        ] {
            assert_eq!(paid_until(from, interval), None, "{interval:?}");
        }
    }

    #[test]
    fn every_page_is_read() {
        let of = |total: u64| -> Pagination {
            serde_json::from_value(serde_json::json!({
                "totalItems": total * 100, "itemsPerPage": 100, "currentPage": 1,
                "totalPages": total,
            }))
            .unwrap()
        };
        assert!(!more_pages(1, 100, 0, Some(&of(0))));
        assert!(!more_pages(1, 100, 100, Some(&of(1))));
        assert!(more_pages(1, 100, 100, Some(&of(2))));
        assert!(!more_pages(2, 100, 100, Some(&of(2))));
        // An empty page ends the reading, whatever the total says.
        assert!(!more_pages(2, 100, 0, Some(&of(9))));
        // No `pagination`: a full page may have more after it.
        assert!(more_pages(1, 100, 100, None));
        assert!(!more_pages(1, 100, 99, None));
    }

    #[test]
    fn the_latest_paid_charge_is_found_by_date_not_by_place() {
        // The bank documents no order of the charges.
        let cancelled = subscription("cancelled", Some("created"));
        let mut charges = vec![
            charge("success", "2026-11-01T10:00:00Z"),
            charge("success", "2026-12-01T10:00:00Z"),
            charge("success", "2026-10-01T10:00:00Z"),
        ];
        for _ in 0..charges.len() {
            assert_eq!(
                access(&cancelled, &charges, now()),
                Access::Ending(at("2027-01-01T10:00:00Z"))
            );
            charges.rotate_left(1);
        }
    }

    #[test]
    fn the_window_reaches_two_intervals_back() {
        assert_eq!(window_start(now(), "1m"), at("2026-10-10T12:00:00Z"));
        // A yearly subscriber's latest charge may be eleven months old.
        assert_eq!(window_start(now(), "1y"), at("2024-12-10T12:00:00Z"));
        // An interval it cannot read: 400 days, past any yearly charge.
        assert_eq!(window_start(now(), "?"), at("2025-11-05T12:00:00Z"));
    }

    #[test]
    fn a_paid_charge_older_than_the_ones_read_still_counts() {
        // `summary.totalPaid` counts the paid charges, also those before the window.
        let mut active = subscription("active", Some("created"));
        active.summary =
            serde_json::from_value(serde_json::json!({ "totalPaid": 5, "totalFailed": 2 }))
                .unwrap();
        let failed = [
            charge("failed", "2026-11-01T10:00:00Z"),
            charge("failed", "2026-12-01T10:00:00Z"),
        ];
        assert_eq!(access(&active, &failed, now()), Access::Grace);
        // A summary that counts none changes nothing.
        active.summary =
            serde_json::from_value(serde_json::json!({ "totalPaid": 0, "totalFailed": 2 }))
                .unwrap();
        assert_eq!(access(&active, &failed, now()), Access::NotPaid);
    }

    #[test]
    fn a_first_charge_whose_card_was_not_saved_needs_a_new_subscription() {
        let lost_card = subscription("active", Some("failed"));
        assert_eq!(
            access(
                &lost_card,
                &[charge("failed", "2026-12-01T10:00:00Z")],
                now()
            ),
            Access::Stop
        );
    }

    #[test]
    fn a_charge_whose_time_cannot_be_read_counts_as_the_oldest() {
        let active = subscription("active", Some("created"));
        let charges = [
            charge("failed", "not a time"),
            charge("success", "2026-12-01T10:00:00Z"),
        ];
        assert_eq!(access(&active, &charges, now()), Access::Grant);
    }

    #[test]
    fn the_sdks_reading_of_a_failed_charge_is_a_grace_period() {
        assert!(classify_charge(&charge("failed", "").status, None, 1).grace_eligible());
        assert_eq!(
            classify_charge(&charge("success", "").status, None, 1),
            SubscriptionHealth::Active
        );
    }
}
