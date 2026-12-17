//! The shortest working program: the bank's exchange rate for the dollar, converted.
//! Needs no token.
//!
//! ```sh
//! cargo run -p monobank --example quick_start
//! ```

// region: program
use monobank::personal::PublicClient;
use monobank::{Currency, Money};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    // Needs no account and no token.
    let rates = PublicClient::new().rates().await?;

    // 100.00 US dollars, as 10000 cents: amounts are integers, never floats.
    let dollars = Money::new(10_000, Currency::USD);
    let hryvnias = rates.convert(dollars, Currency::UAH)?;
    println!("{dollars} = {hryvnias}");
    Ok(())
}
// endregion
