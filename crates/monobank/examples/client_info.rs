//! Your accounts and balances, with a personal token.
//!
//! ```sh
//! MONO_TOKEN=... cargo run -p monobank --example client_info
//! ```
//!
//! Get a token at <https://api.monobank.ua/>. The program prints the kind, currency and
//! balance of each account and nothing that identifies you: no name, id, IBAN or card
//! number. Keep it that way in your own programs; logs outlive the accounts.

// region: program
use monobank::Currency;
use monobank::personal::Client;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    // region: client
    // `new` does no I/O and cannot fail; a bad token shows up as an error of the first
    // call. Read it from the environment or a secret store, never from the source.
    let client = Client::new(std::env::var("MONO_TOKEN")?);
    // endregion

    // region: read
    // The bank allows one call per 60 seconds: keep `info` instead of asking again.
    let info = client.client_info().await?;
    for account in &info.accounts {
        // `None`: the bank left the balance or the currency out, which is not zero.
        match account.balance() {
            Some(balance) => println!("{:?}: {balance}", account.account_type),
            None => println!("{:?}: balance unknown", account.account_type),
        }
    }
    println!("{} jars", info.jars.len());
    // endregion

    // region: find
    // Pick the account you mean by what you know about it, not by its position.
    match info.accounts_by_currency(Currency::UAH).next() {
        Some(account) => println!("first hryvnia account: {:?}", account.account_type),
        None => println!("no hryvnia account"),
    }
    // endregion
    Ok(())
}
// endregion
