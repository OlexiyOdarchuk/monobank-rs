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

use jiff::SignedDuration;
use monobank::acquiring::subscription::{
    Interval, Subscription, SubscriptionId, SubscriptionListQuery, SubscriptionPayment,
    SubscriptionPaymentsQuery, SubscriptionRequest, SubscriptionStatus, classify_charge,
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
    /// The latest charge failed, but the card is still saved: the bank charges again
    /// at the next interval, so give the buyer time to top up the card.
    Grace,
    /// Over: the subscription is cancelled, or its card could not be saved (no call
    /// binds another card; the buyer needs a new subscription).
    Stop,
    /// The first charge is not paid yet.
    NotStarted,
}

/// Reads the subscription and its charges; the latest charge by `chargedAt` counts.
fn access(subscription: &Subscription, payments: &[SubscriptionPayment]) -> Access {
    // Cancelled means no more charges: whatever the last one was, nothing pays for the
    // next period.
    if subscription.status == SubscriptionStatus::Cancelled {
        return Access::Stop;
    }
    // A time that cannot be read sorts first (`None`), so it never counts as the latest.
    let Some(latest) = payments
        .iter()
        .max_by_key(|payment| payment.charged_at_timestamp())
    else {
        return Access::NotStarted;
    };
    let card = subscription
        .wallet_data
        .as_ref()
        .map(|wallet| &wallet.status);
    let total_paid = subscription.summary.map_or(0, |summary| summary.total_paid);
    let health = classify_charge(&latest.status, card, total_paid);
    if health.terminal() {
        Access::Stop
    } else if !health.retain_access() {
        Access::NotStarted
    } else if health.grace_eligible() {
        Access::Grace
    } else {
        Access::Grant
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
    // The charges of the last 90 days: enough to find the latest of a monthly one.
    let since = Timestamp::now() - SignedDuration::from_hours(90 * 24);
    let page = client
        .subscription_payments(&SubscriptionPaymentsQuery::new(id, since).limit(100))
        .await?;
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
    println!("access: {:?}", access(&subscription, &page.payments));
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
            "interval": "1m", "walletData": wallet, "summary": {"totalPaid":1},
        }))
        .unwrap()
    }

    fn charge(status: &str, at: &str) -> SubscriptionPayment {
        serde_json::from_value(serde_json::json!({
            "amount": 9900, "ccy": 980, "status": status, "chargedAt": at,
        }))
        .unwrap()
    }

    #[test]
    fn absent_history_does_not_start_access() {
        let mut fresh = subscription("active", Some("created"));
        fresh.summary = None;
        for status in ["new", "failed", "future"] {
            assert_eq!(access(&fresh, &[charge(status, "")]), Access::NotStarted);
        }
        assert_eq!(access(&fresh, &[charge("success", "")]), Access::Grant);
    }

    #[test]
    fn the_latest_charge_decides_whatever_the_order_of_the_list() {
        let active = subscription("active", Some("created"));
        let paid_then_failed = [
            charge("failed", "2026-12-01T10:00:00Z"),
            charge("success", "2026-11-01T10:00:00Z"),
        ];
        assert_eq!(access(&active, &paid_then_failed), Access::Grace);
        let failed_then_paid = [
            charge("failed", "2026-11-01T10:00:00Z"),
            charge("success", "2026-12-01T10:00:00Z"),
        ];
        assert_eq!(access(&active, &failed_then_paid), Access::Grant);
    }

    #[test]
    fn a_card_that_could_not_be_saved_or_a_cancelled_subscription_stops_access() {
        let lost_card = subscription("active", Some("failed"));
        assert_eq!(
            access(&lost_card, &[charge("failed", "2026-12-01T10:00:00Z")]),
            Access::Stop
        );
        let cancelled = subscription("cancelled", Some("created"));
        assert_eq!(
            access(&cancelled, &[charge("success", "2026-12-01T10:00:00Z")]),
            Access::Stop
        );
    }

    #[test]
    fn no_charge_yet_is_not_started_and_unknown_values_keep_access() {
        let active = subscription("active", None);
        assert_eq!(access(&active, &[]), Access::NotStarted);
        // A value the bank may add later does not cut off a paying buyer.
        assert_eq!(
            access(&active, &[charge("on-hold", "2026-12-01T10:00:00Z")]),
            Access::Grant
        );
        assert_eq!(
            access(
                &subscription("paused", None),
                &[charge("success", "2026-12-01T10:00:00Z")]
            ),
            Access::Grant
        );
    }

    #[test]
    fn a_charge_whose_time_cannot_be_read_counts_as_the_oldest() {
        let active = subscription("active", Some("created"));
        let charges = [
            charge("failed", "not a time"),
            charge("success", "2026-12-01T10:00:00Z"),
        ];
        assert_eq!(access(&active, &charges), Access::Grant);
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
