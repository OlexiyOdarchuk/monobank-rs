//! Calls to the real bank, run by hand: `cargo test -p monobank-personal --test live --
//! --ignored`. The public endpoints need no token. `LONG_JAR_ID` names a jar to read
//! (the long id from a jar's widget URL), `SHORT_JAR_ID` the short id of a share link,
//! `MONO_TOKEN` is a personal token; a test whose variable is not set passes without
//! calling the bank. Nothing personal is printed.
//!
//! Keep runs rare: the bank blocks IP addresses that call too often.

use monobank_personal::jar::{JarClient, LongJarId, ShortJarId};
use monobank_personal::{Client, PublicClient};

#[tokio::test]
#[ignore = "calls the real bank"]
async fn live_rates() {
    let rates = PublicClient::new().rates().await.unwrap();
    assert!(!rates.is_empty());
    let usd = rates
        .pair(
            monobank_personal::Currency::USD,
            monobank_personal::Currency::UAH,
        )
        .unwrap();
    assert!(usd.rate_buy.is_some() || usd.rate_cross.is_some());
}

#[tokio::test]
#[ignore = "calls the real bank"]
async fn live_server_key() {
    let key = PublicClient::new().server_key().await.unwrap();
    assert!(!key.key_id.as_str().is_empty());
    let skew = jiff::Timestamp::now().duration_since(key.server_time);
    assert!(skew.as_secs().abs() < 300, "clock skew {skew:?}");
}

#[tokio::test]
#[ignore = "calls the real bank; reads LONG_JAR_ID"]
async fn live_jar_by_long_id() {
    let Ok(id) = std::env::var("LONG_JAR_ID") else {
        eprintln!("LONG_JAR_ID is not set");
        return;
    };
    let jar = JarClient::new()
        .by_long_id(&LongJarId::new(id))
        .await
        .unwrap();
    assert!(!jar.jar_id.as_str().is_empty());
}

#[tokio::test]
#[ignore = "calls the real bank; reads SHORT_JAR_ID"]
async fn live_jar_by_short_id() {
    let Ok(id) = std::env::var("SHORT_JAR_ID") else {
        eprintln!("SHORT_JAR_ID is not set");
        return;
    };
    let page = JarClient::new()
        .by_short_id(&ShortJarId::new(id))
        .await
        .unwrap();
    assert!(page.long_jar_id.is_some());
}

/// Client info, then one statement window of the first account. Also prints how many
/// rows have a `currencyCode` other than the account's, and whether their `amount` and
/// `operationAmount` differ, to check which currency `currencyCode` is.
#[tokio::test]
#[ignore = "calls the real bank; reads MONO_TOKEN"]
async fn live_client_info_and_statement() {
    let Ok(token) = std::env::var("MONO_TOKEN") else {
        eprintln!("MONO_TOKEN is not set");
        return;
    };
    let client = Client::new(token);
    let info = client.client_info().await.unwrap();
    eprintln!(
        "{} accounts, {} jars, {} managed clients",
        info.accounts.len(),
        info.jars.len(),
        info.managed_clients.len()
    );
    let account = info.accounts.first().expect("the client has an account");

    let to = jiff::Timestamp::now();
    let from = to - jiff::SignedDuration::from_hours(31 * 24);
    let rows = client.statement(&account.id, from, Some(to)).await.unwrap();
    let foreign: Vec<_> = rows
        .iter()
        .filter(|row| row.currency_code != account.currency_code)
        .collect();
    let amounts_differ = foreign
        .iter()
        .filter(|row| row.amount != row.operation_amount)
        .count();
    eprintln!(
        "{} rows in 31 days; {} with currencyCode other than the account's, {} of them \
         with amount != operationAmount",
        rows.len(),
        foreign.len(),
        amounts_differ
    );
    // The request floors both ends to whole seconds.
    let seconds = from.as_second()..=to.as_second();
    assert!(
        rows.iter()
            .all(|row| seconds.contains(&row.time.as_second()))
    );
}
