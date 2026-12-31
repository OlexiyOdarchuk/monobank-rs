//! The merchant behind a token: its details, the bank's key that signs webhooks, its
//! submerchants' terminals, its terminals in smartphones (T2P) and the status of a
//! payment one of them took. The example of the documentation page
//! `guides/acquiring/merchant`.
//!
//! ```sh
//! export MONO_ACQUIRING_TOKEN=...        # the shop's token, or:
//! export MONO_ACQUIRING_TEST_TOKEN=...   # a test token from https://api.monobank.ua/
//! cargo run -p monobank --features acquiring --example acquiring_merchant
//! cargo run -p monobank --features acquiring --example acquiring_merchant -- 18247112-4eac-4465-aa3c-c42c18f601eb
//! ```
//!
//! Every call here only reads. With an argument it also reads the T2P payment with
//! that id (your `externalPaymentId`).

use std::error::Error;

use monobank::acquiring::t2p::ExternalPaymentId;
use monobank::acquiring::{Client, Mode};

const TOKEN_VAR: &str = "MONO_ACQUIRING_TOKEN";
const TEST_TOKEN_VAR: &str = "MONO_ACQUIRING_TEST_TOKEN";

// region: client
/// The shop's token, or a test token with `Mode::Test`; not both, so which one is used
/// is never a guess.
fn client(var: impl Fn(&str) -> Option<String>) -> Result<Client, String> {
    let built = match (var(TOKEN_VAR), var(TEST_TOKEN_VAR)) {
        (Some(token), None) => Client::builder(token).build(),
        (None, Some(token)) => Client::builder(token).mode(Mode::Test).build(),
        (Some(_), Some(_)) => return Err(format!("set {TOKEN_VAR} or {TEST_TOKEN_VAR}, not both")),
        (None, None) => return Err(format!("set {TOKEN_VAR} or {TEST_TOKEN_VAR}")),
    };
    built.map_err(|error| error.to_string())
}
// endregion

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    let client = client(|name| std::env::var(name).ok())?;

    // region: details
    // The cheapest way to check a token. Only the id is printed: for a sole proprietor
    // the name and the tax number are a person's.
    let merchant = client.merchant_details().await?;
    println!("merchant {}", merchant.merchant_id);
    // endregion

    // region: pubkey
    // Keep it, and fetch it again only when a signature does not verify: it changes
    // rarely. The webhook receiver does both by itself.
    let key = client.pubkey().await?;
    println!("webhook key: {} characters of base64", key.key.len());
    // endregion

    // region: terminals
    // For the few merchants who must name a submerchant's terminal in an invoice.
    for submerchant in client.submerchants().await? {
        println!("submerchant terminal {}", submerchant.code);
    }
    for terminal in client.t2p_terminals().await? {
        // Only the id: a terminal's name may be its cashier's.
        let id = terminal.terminal.as_deref().unwrap_or("no id");
        println!("T2P terminal {id} ({})", terminal.code);
    }
    // endregion

    // region: t2p
    if let Some(id) = std::env::args().nth(1) {
        // A fallback for a missed callback; the bank asks for at most one request in
        // 5 seconds per payment.
        let payment = client
            .t2p_payment_status(&ExternalPaymentId::new(id))
            .await?;
        let status = payment
            .status
            .as_ref()
            .map_or_else(|| "no status".to_owned(), ToString::to_string);
        let amount = payment
            .amount()
            .map_or_else(|| "no amount".to_owned(), |m| m.to_string());
        println!("T2P payment: {status}, {amount}");
        if let Some(reason) = &payment.error_message {
            println!("why: {reason}");
        }
    }
    // endregion
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;

    fn vars<'a>(pairs: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<String> + 'a {
        let map: HashMap<_, _> = pairs.iter().copied().collect();
        move |name| map.get(name).map(|value| (*value).to_owned())
    }

    #[test]
    fn one_token_picks_the_mode_and_two_or_none_are_refused() {
        assert_eq!(
            client(vars(&[(TOKEN_VAR, "t")])).unwrap().mode(),
            Mode::Production
        );
        assert_eq!(
            client(vars(&[(TEST_TOKEN_VAR, "t")])).unwrap().mode(),
            Mode::Test
        );
        let both = client(vars(&[(TOKEN_VAR, "t"), (TEST_TOKEN_VAR, "t")]))
            .err()
            .unwrap();
        assert!(
            both.contains(TOKEN_VAR) && both.contains(TEST_TOKEN_VAR),
            "{both}"
        );
        let none = client(vars(&[])).err().unwrap();
        assert!(
            none.contains(TOKEN_VAR) && none.contains(TEST_TOKEN_VAR),
            "{none}"
        );
    }

    #[test]
    fn no_error_repeats_a_token() {
        let both = client(vars(&[
            (TOKEN_VAR, "secret-1"),
            (TEST_TOKEN_VAR, "secret-2"),
        ]))
        .err()
        .unwrap();
        assert!(
            !both.contains("secret-1") && !both.contains("secret-2"),
            "{both}"
        );
    }
}
