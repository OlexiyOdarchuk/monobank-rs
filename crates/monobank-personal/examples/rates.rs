//! Exchange rates and conversion. Needs no token.
//!
//! ```sh
//! cargo run -p monobank-personal --example rates
//! ```
//!
//! The pieces between `// region: name` and `// endregion` are shown on the
//! documentation site and in the Agent Skill (`skills/monobank`).

use std::time::{Duration, Instant};

use monobank_personal::{Currency, IntervalLimiter, Money, PublicClient, Rates};
use tokio::sync::Mutex;

// region: cache
/// The bank's rates, shared by the whole program: one call to the bank per 5 minutes,
/// however many readers there are.
struct RateCache {
    client: PublicClient,
    cached: Mutex<Option<(Instant, Rates)>>,
}

impl RateCache {
    /// The bank updates its table at most once in 5 minutes.
    const MAX_AGE: Duration = Duration::from_secs(5 * 60);

    fn new(client: PublicClient) -> Self {
        Self {
            client,
            cached: Mutex::new(None),
        }
    }

    async fn get(&self) -> monobank_personal::Result<Rates> {
        // Held across the call on purpose: a second reader waits for the first one's
        // answer instead of sending its own request.
        let mut cached = self.cached.lock().await;
        if let Some((fetched_at, rates)) = cached.as_ref()
            && fetched_at.elapsed() < Self::MAX_AGE
        {
            return Ok(rates.clone());
        }
        let fresh = self.client.rates().await?;
        *cached = Some((Instant::now(), fresh.clone()));
        Ok(fresh)
    }
}
// endregion

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    // region: limiter
    // A safety net on top of the cache: if some loop asks too often, the client waits
    // instead of the bank answering HTTP 429 (and, for a flood, blocking the address).
    let client = PublicClient::builder()
        .rate_limiter(IntervalLimiter::new(Duration::from_secs(5 * 60)))
        .build()?;
    // endregion
    let cache = RateCache::new(client);

    // region: fetch
    let rates = cache.get().await?;
    // The bank quotes most currencies against the hryvnia: ask for USD/UAH, not UAH/USD.
    if let Some(usd) = rates.pair(Currency::USD, Currency::UAH)
        && let (Some(buy), Some(sell)) = (usd.rate_buy, usd.rate_sell)
    {
        println!("USD/UAH: the bank buys at {buy}, sells at {sell}");
    }
    // endregion

    // region: convert
    // 100.00 US dollars, as 10000 cents: the amount is an integer.
    let dollars = Money::new(100_00, Currency::USD);
    // Selling dollars: the bank pays its buy rate.
    let hryvnias = rates.convert(dollars, Currency::UAH)?;
    println!("{dollars} = {hryvnias}");

    // No direct pair: the conversion goes through the hryvnia, rounded once at the end.
    let zloty = rates.convert(Money::new(50_00, Currency::EUR), Currency::PLN)?;
    println!("50.00 EUR = {zloty}");
    // endregion
    Ok(())
}
