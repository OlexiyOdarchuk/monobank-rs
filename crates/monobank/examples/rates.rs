//! Exchange rates and conversion. Needs no token.
//!
//! ```sh
//! cargo run -p monobank --example rates
//! ```
//!
//! The pieces between `// region: name` and `// endregion` are shown on the
//! documentation site and in the Agent Skill (`skills/monobank`).

use std::sync::Arc;
use std::time::{Duration, Instant};

use monobank::personal::{PublicClient, Rates};
use monobank::{Currency, IntervalLimiter, Money};
use tokio::sync::watch;

// region: cache
/// Rates and the moment they were fetched.
struct Snapshot {
    fetched_at: Instant,
    rates: Rates,
}

impl Snapshot {
    fn new(rates: Rates) -> Arc<Self> {
        Arc::new(Self {
            fetched_at: Instant::now(),
            rates,
        })
    }

    /// How old the rates are. Much more than `REFRESH_EVERY` means refreshes are failing.
    fn age(&self) -> Duration {
        self.fetched_at.elapsed()
    }
}

/// The bank's rates for the whole program. One background task asks the bank every
/// 5 minutes; readers take the latest copy and never wait for the bank, so a slow bank
/// or a failed refresh costs them nothing.
struct RateCache {
    latest: watch::Receiver<Arc<Snapshot>>,
}

impl RateCache {
    /// The bank updates its table at most once in 5 minutes.
    const REFRESH_EVERY: Duration = Duration::from_secs(5 * 60);

    /// Fetches once, so that a bad network or a blocked address fails here, at start-up,
    /// then keeps the rates fresh until the cache is dropped.
    async fn start(client: PublicClient) -> monobank::Result<Self> {
        let (publish, latest) = watch::channel(Snapshot::new(client.rates().await?));
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    () = tokio::time::sleep(Self::REFRESH_EVERY) => {}
                    () = publish.closed() => return, // every reader is gone
                }
                match client.rates().await {
                    Ok(rates) => {
                        publish.send_replace(Snapshot::new(rates));
                    }
                    // Keep serving the previous rates; `age()` tells readers how old they are.
                    Err(error) => eprintln!("rates refresh failed, keeping the old ones: {error}"),
                }
            }
        });
        Ok(Self { latest })
    }

    fn latest(&self) -> Arc<Snapshot> {
        Arc::clone(&self.latest.borrow())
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

    // region: fetch
    // Fails here, at start-up, if the bank cannot be reached.
    let cache = RateCache::start(client).await?;
    let snapshot = cache.latest();
    let rates = &snapshot.rates;
    println!("rates are {} s old", snapshot.age().as_secs());
    // The bank quotes most currencies against the hryvnia: ask for USD/UAH, not UAH/USD.
    if let Some(usd) = rates.pair(Currency::USD, Currency::UAH)
        && let (Some(buy), Some(sell)) = (usd.rate_buy, usd.rate_sell)
    {
        println!("USD/UAH: the bank buys at {buy}, sells at {sell}");
    }
    // endregion

    // region: convert
    // 100.00 US dollars, as 10000 cents: the amount is an integer.
    let dollars = Money::new(10_000, Currency::USD);
    // Selling dollars: the bank pays its buy rate.
    let hryvnias = rates.convert(dollars, Currency::UAH)?;
    println!("{dollars} = {hryvnias}");

    // No direct pair: the conversion goes through the hryvnia, rounded once at the end.
    let zloty = rates.convert(Money::new(5_000, Currency::EUR), Currency::PLN)?;
    println!("50.00 EUR = {zloty}");
    // endregion
    Ok(())
}
