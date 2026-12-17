//! Split payments against the real bank, with a test token you can spare.
//!
//! ```sh
//! MONO_ACQUIRING_TEST_TOKEN=... MONO_ALLOW_SPLIT=yes-switch-split-on-for-good \
//!     cargo run -p monobank --features acquiring --example acquiring_split_live
//! ```
//!
//! **This switches split mode on for the token, for good.** Developers report that it
//! cannot be switched off on a test token: after one split invoice, or one call of
//! `split-receiver/list`, every later invoice needs `basketOrder`, and a new test token
//! does not undo it. So a test client refuses these calls unless it says outright that
//! the token can be spared (`allow_split_on_test_token`), and this program does not run
//! until `MONO_ALLOW_SPLIT` has the value above. Use a token from
//! <https://api.monobank.ua/> that nothing else depends on.
//!
//! The program lists the split receivers of the token, makes one invoice of 1 UAH with
//! a basket line paid out to the first of them, prints the payment page and removes the
//! invoice unpaid. Nothing is charged. Names, tax numbers and IBANs of the receivers
//! are never read, let alone printed.

use std::process::ExitCode;
use std::time::Duration;

use monobank::acquiring::basket::Basket;
use monobank::acquiring::invoice::InvoiceRequest;
use monobank::acquiring::order::BasketItem;
use monobank::acquiring::{Client, Decimal, Mode};
use monobank::{Currency, Money};

// region: consent
/// The variable that says the token may be spent, and the one value that does.
const CONSENT_VAR: &str = "MONO_ALLOW_SPLIT";
const CONSENT: &str = "yes-switch-split-on-for-good";
const TOKEN_VAR: &str = "MONO_ACQUIRING_TEST_TOKEN";

/// The test token, if the person running the program agreed to what it does. The token is
/// not even read before that, so no client can be built without the agreement.
///
/// The error is what to tell them.
fn token_if_agreed(var: impl Fn(&str) -> Option<String>) -> Result<String, String> {
    if var(CONSENT_VAR).as_deref() != Some(CONSENT) {
        return Err(format!(
            "This program switches split mode on for the token in {TOKEN_VAR}, and that cannot \
             be switched off again: every later invoice of the token will need a basket, and a \
             new test token does not undo it.\n\
             To go on with a test token you can spare, set {CONSENT_VAR}={CONSENT} and run it \
             again."
        ));
    }
    var(TOKEN_VAR).ok_or_else(|| format!("set {TOKEN_VAR} to a test token from api.monobank.ua"))
}
// endregion

#[tokio::main]
async fn main() -> Result<ExitCode, Box<dyn std::error::Error>> {
    let token = match token_if_agreed(|name| std::env::var(name).ok()) {
        Ok(token) => token,
        Err(text) => {
            eprintln!("{text}");
            return Ok(ExitCode::FAILURE);
        }
    };

    // region: client
    // The declared mode is what makes the SDK refuse the split calls on a test token.
    // The opt-out is the line that says this token may be spent.
    let client = Client::builder(token)
        .mode(Mode::Test)
        .allow_split_on_test_token()
        .build()?;
    // endregion

    // region: receivers
    let receivers = client.split_receivers().await?;
    println!("{} split receiver(s)", receivers.len());
    let Some(receiver) = receivers.first() else {
        println!("The token has no split receivers; nothing to pay out to.");
        return Ok(ExitCode::SUCCESS);
    };
    // endregion

    // region: invoice
    // One line paid out to the receiver. A basket is also what every later invoice of
    // this token needs.
    let amount = Money::new(100, Currency::UAH);
    let order = Basket::new()
        .item(
            BasketItem::new("Test line", Decimal::from(1), 100, "split-live-1")
                .split_receiver(receiver.id.clone()),
        )
        .build(amount)?
        .reference("split-live");
    let invoice = client
        .create_invoice(
            &InvoiceRequest::new(amount)
                .merchant_paym_info(order)
                .validity(Duration::from_secs(600)),
        )
        .await?;
    println!("payment page (do not pay it): {}", invoice.page_url);
    // endregion

    // Nobody pays it: take the invoice away again.
    client.remove_invoice(&invoice.invoice_id).await?;
    println!("invoice removed");
    Ok(ExitCode::SUCCESS)
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::collections::HashMap;

    use super::*;

    /// A fake environment that remembers which variables were read.
    fn env<'a>(
        vars: &'a [(&'a str, &'a str)],
        read: &'a RefCell<Vec<String>>,
    ) -> impl Fn(&str) -> Option<String> + 'a {
        let vars: HashMap<_, _> = vars.iter().copied().collect();
        move |name| {
            read.borrow_mut().push(name.to_owned());
            vars.get(name).map(|value| (*value).to_owned())
        }
    }

    #[test]
    fn without_consent_the_token_is_not_even_read() {
        for vars in [
            vec![],
            vec![(TOKEN_VAR, "token")],
            vec![(TOKEN_VAR, "token"), (CONSENT_VAR, "yes")],
            vec![(TOKEN_VAR, "token"), (CONSENT_VAR, "")],
            vec![
                (TOKEN_VAR, "token"),
                (CONSENT_VAR, "Yes-switch-split-on-for-good "),
            ],
        ] {
            let read = RefCell::new(Vec::new());
            let text = token_if_agreed(env(&vars, &read)).unwrap_err();
            // Only the consent was looked at: the token is read after it, to build the
            // client, so no client can exist before the agreement.
            assert_eq!(*read.borrow(), [CONSENT_VAR], "{vars:?}");
            assert!(text.contains("cannot be switched off again"), "{text}");
            assert!(text.contains(&format!("{CONSENT_VAR}={CONSENT}")), "{text}");
        }
    }

    #[test]
    fn with_consent_the_token_comes_out() {
        let read = RefCell::new(Vec::new());
        let vars = [(CONSENT_VAR, CONSENT), (TOKEN_VAR, "the-token")];
        assert_eq!(token_if_agreed(env(&vars, &read)).unwrap(), "the-token");
        assert_eq!(*read.borrow(), [CONSENT_VAR, TOKEN_VAR]);

        let read = RefCell::new(Vec::new());
        let vars = [(CONSENT_VAR, CONSENT)];
        let text = token_if_agreed(env(&vars, &read)).unwrap_err();
        assert!(text.contains(TOKEN_VAR), "{text}");
    }
}
