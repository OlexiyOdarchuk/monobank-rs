//! Exchange rates and conversion. Needs no token.
//!
//! Prints the bank's buy, sell and cross rates of the dollar and the euro against the
//! hryvnia, converts 100 dollars into hryvnias, then an amount given on the command line:
//!
//! ```sh
//! cargo run -p monobank --example rates                   # 100 USD in hryvnias, nothing more
//! cargo run -p monobank --example rates -- 250.50 EUR     # another amount and currency
//! cargo run -p monobank --example rates -- 1000 UAH USD   # into a currency of your choice
//! ```
//!
//! The target currency is the hryvnia, or the dollar for an amount in hryvnias. The bank
//! updates its table once in 5 minutes and answers more frequent calls with HTTP 429, so
//! run it at most that often.
//!
//! The pieces between `// region: name` and `// endregion` are shown on the
//! documentation site and in the Agent Skill (`skills/monobank`).

use std::error::Error;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::{Duration, Instant};

use monobank::personal::{PublicClient, Rates};
use monobank::{Currency, IntervalLimiter, Money, RetryPolicy};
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

/// What else to convert, from `AMOUNT FROM [TO]` on the command line; `None` without
/// arguments.
fn request(args: &[String]) -> Result<Option<(Money, Currency)>, Box<dyn Error>> {
    let currency = |text: &str| {
        // `Currency` reads capitals only ("USD"); a person may type "usd".
        text.to_ascii_uppercase()
            .parse::<Currency>()
            .map_err(|error| format!("{text}: {error}"))
    };
    let (amount, from, to) = match args {
        [] => return Ok(None),
        [amount, from] => (amount, currency(from)?, None),
        [amount, from, to] => (amount, currency(from)?, Some(currency(to)?)),
        _ => return Err("usage: rates [AMOUNT FROM [TO]], for example: rates 100 USD".into()),
    };
    // The amount is in major units ("250.50"), read as digits into an integer of minor
    // units: no float is involved, and a stray digit is an error, not a rounding.
    let amount = Money::parse_major(amount, from).map_err(|error| format!("{amount}: {error}"))?;
    let to = to.unwrap_or(if from == Currency::UAH {
        Currency::USD
    } else {
        Currency::UAH
    });
    Ok(Some((amount, to)))
}

/// A rate that the bank may not quote.
fn show(rate: Option<f64>) -> String {
    rate.map_or_else(|| "-".to_owned(), |rate| rate.to_string())
}

#[tokio::main]
async fn main() -> ExitCode {
    match run().await {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("error: {error}");
            ExitCode::FAILURE
        }
    }
}

async fn run() -> Result<(), Box<dyn Error>> {
    // Before the network: a typo in the arguments costs no request.
    let args: Vec<String> = std::env::args().skip(1).collect();
    let requested = request(&args)?;

    // region: limiter
    // A safety net on top of the cache: if some loop asks too often, the client waits
    // instead of the bank answering HTTP 429 (and, for a flood, blocking the address).
    // No repeats: they would wait for the limiter too, 5 minutes each.
    let client = PublicClient::builder()
        .retry(RetryPolicy::none())
        .rate_limiter(IntervalLimiter::new(Duration::from_secs(5 * 60)))
        .build()?;
    // endregion

    // region: fetch
    // Fails here, at start-up, if the bank cannot be reached.
    let cache = RateCache::start(client).await?;
    let snapshot = cache.latest();
    let rates = &snapshot.rates;
    println!("rates are {} s old", snapshot.age().as_secs());
    for currency in [Currency::USD, Currency::EUR] {
        // The bank quotes most currencies against the hryvnia: ask for USD/UAH, not
        // UAH/USD. It gives a buy and a sell rate for the currencies it trades itself,
        // a cross rate for the others; each of the three may be missing.
        match rates.pair(currency, Currency::UAH) {
            Some(row) => println!(
                "{currency}/UAH: buy {}, sell {}, cross {}",
                show(row.rate_buy),
                show(row.rate_sell),
                show(row.rate_cross),
            ),
            None => println!("{currency}/UAH: not in the bank's table"),
        }
    }
    // endregion

    // region: convert
    // An amount is a `Money`, an integer of minor units: this is 100.00 US dollars.
    // Selling dollars, the bank pays its buy rate. A pair without a row of its own, such
    // as EUR to PLN, goes through the hryvnia and is rounded once, at the end.
    let hundred = Money::new(10_000, Currency::USD);
    let converted = rates.convert(hundred, Currency::UAH)?;
    println!("{hundred} = {converted}");
    // endregion

    // The amount from the command line, if there is one.
    if let Some((amount, to)) = requested {
        println!("{amount} = {}", rates.convert(amount, to)?);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(text: &[&str]) -> Vec<String> {
        text.iter().map(|word| (*word).to_owned()).collect()
    }

    #[test]
    fn no_arguments_ask_for_nothing_more() {
        assert!(request(&[]).unwrap().is_none());
    }

    #[test]
    fn an_amount_and_a_currency_go_into_hryvnias_and_hryvnias_into_dollars() {
        let (amount, to) = request(&args(&["250.50", "eur"])).unwrap().unwrap();
        assert_eq!(amount, Money::new(25_050, Currency::EUR));
        assert_eq!(to, Currency::UAH);

        let (amount, to) = request(&args(&["1000", "UAH"])).unwrap().unwrap();
        assert_eq!(amount, Money::new(100_000, Currency::UAH));
        assert_eq!(to, Currency::USD);
    }

    #[test]
    fn the_target_currency_can_be_named() {
        let (_, to) = request(&args(&["50", "EUR", "PLN"])).unwrap().unwrap();
        assert_eq!(to, Currency::PLN);
    }

    #[test]
    fn a_bad_argument_names_itself_in_the_error() {
        for (words, quoted) in [
            (&["abc", "USD"][..], "abc"),
            (&["1.005", "USD"], "1.005"),
            (&["10", "XYZ"], "XYZ"),
            (&["10", "USD", "us"], "us"),
        ] {
            let message = request(&args(words)).unwrap_err().to_string();
            assert!(message.contains(quoted), "{words:?}: {message}");
        }
        for words in [&["100"][..], &["1", "USD", "UAH", "EUR"]] {
            assert!(request(&args(words)).is_err(), "{words:?}");
        }
    }
}
