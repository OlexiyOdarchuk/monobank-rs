//! The progress of a public jar, without a token.
//!
//! ```sh
//! cargo run -p monobank --example jar_progress -- https://send.monobank.ua/jar/<id>
//! ```
//!
//! Prints the jar's name, balance and goal. The owner's name and picture are never
//! printed: they are personal data.

use monobank::Error;
use monobank::personal::jar::{JarClient, LongJarId, ShortJarId};

// region: percent
/// How much of the goal is reached, in whole percent, at most 100: for a progress bar.
/// Integers all the way: no float is needed.
fn progress_percent(amount: i64, goal: i64) -> i64 {
    if goal <= 0 {
        return 0;
    }
    let percent = i128::from(amount.max(0)) * 100 / i128::from(goal);
    i64::try_from(percent.min(100)).unwrap_or(100)
}
// endregion

// region: resolve
/// The long id of the jar behind a share link. Call it once per link and keep the
/// result: `send.monobank.ua` has the tightest limits of the bank's hosts.
async fn long_id_of(
    client: &JarClient,
    link: &str,
) -> Result<LongJarId, Box<dyn std::error::Error>> {
    let short = ShortJarId::from_link(link).ok_or("not a monobank jar link")?;
    let page = client.by_short_id(&short).await?;
    Ok(page.long_jar_id.ok_or("the link does not lead to a jar")?)
}
// endregion

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let link = std::env::args()
        .nth(1)
        .ok_or("usage: jar_progress <https://send.monobank.ua/jar/...>")?;
    let client = JarClient::new();
    let long_id = long_id_of(&client, &link).await?;

    // region: progress
    // As often as your cache expires (every minute or two), not once per visitor.
    match client.by_long_id(&long_id).await {
        Ok(jar) => {
            // `None`: the answer has no balance or no currency, which is not zero.
            let amount = jar.amount().ok_or("the bank did not send the balance")?;
            match jar.goal() {
                Some(goal) => {
                    let percent = progress_percent(amount.minor(), goal.minor());
                    println!("{}: {amount} of {goal} ({percent}%)", jar.title);
                }
                None => println!("{}: {amount}", jar.title),
            }
        }
        // region: failures
        // Too many calls: keep showing the last value you have.
        Err(Error::Api(e)) if e.is_rate_limited() => println!("busy, try again later"),
        // The bank answers an unknown id with HTTP 400 `invalid alias`, not 404: the
        // jar was deleted, or the id is wrong. Stop polling it.
        Err(Error::Api(e)) if e.status().as_u16() == 400 => println!("no such jar"),
        Err(e) => return Err(e.into()),
        // endregion
    }
    // endregion
    Ok(())
}
