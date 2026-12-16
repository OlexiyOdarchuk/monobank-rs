//! Calls to the real bank, run by hand: `cargo test -p monobank-personal --test live --
//! --ignored`. The public endpoints need no token. `LONG_JAR_ID` names a jar to read
//! (the long id from a jar's widget URL), `SHORT_JAR_ID` the short id of a share link;
//! a test whose variable is not set passes without calling the bank.
//!
//! Keep runs rare: the bank blocks IP addresses that call too often.

use monobank_personal::PublicClient;
use monobank_personal::jar::{JarClient, LongJarId, ShortJarId};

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
