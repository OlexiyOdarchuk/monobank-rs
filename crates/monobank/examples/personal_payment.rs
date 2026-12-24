//! Asks the token's owner to pay 1 UAH from their own card, follows the payment and can
//! cancel it. The example of the documentation page `guides/personal/payments`.
//!
//! ```sh
//! MONO_TOKEN=... MONO_PAYEE_IBAN=UA... MONO_ALLOW_PAYMENT=yes-ask-to-pay-real-money \
//!     cargo run -p monobank --example personal_payment            # create and follow
//! ...  cargo run -p monobank --example personal_payment -- cancel # create and cancel
//! ```
//!
//! **This moves real money** once the owner confirms it in the monobank app, so it does
//! not run until `MONO_ALLOW_PAYMENT` has the value above. Payments have to be enabled
//! for the token at <https://api.monobank.ua/>. The calls follow the spec `v250818`;
//! they have not been confirmed against the live bank.

use std::process::ExitCode;
use std::time::Duration;

use monobank::personal::payment::{ExternalId, IbanPayee, Payee, PaymentRequest, PaymentState};
use monobank::personal::{Client, Iban};
use monobank::{Currency, Money};

// region: consent
/// The variable that says a real payment may be asked for, and the one value that does.
const CONSENT_VAR: &str = "MONO_ALLOW_PAYMENT";
const CONSENT: &str = "yes-ask-to-pay-real-money";

/// The token and the payee's IBAN, if the person running the program agreed to what it
/// does. Neither is read before that. The error is what to tell them.
fn settings_if_agreed(var: impl Fn(&str) -> Option<String>) -> Result<(String, String), String> {
    if var(CONSENT_VAR).as_deref() != Some(CONSENT) {
        return Err(format!(
            "This program asks the owner of MONO_TOKEN to pay 1 UAH of real money to \
             MONO_PAYEE_IBAN. To go on, set {CONSENT_VAR}={CONSENT} and run it again."
        ));
    }
    let token = var("MONO_TOKEN").ok_or("set MONO_TOKEN")?;
    let iban = var("MONO_PAYEE_IBAN").ok_or("set MONO_PAYEE_IBAN to the payee's IBAN")?;
    Ok((token, iban))
}
// endregion

// region: final
/// Whether the payment will not change any more. A state this SDK does not know yet is
/// taken as not final: keep asking until the confirmation's deadline has passed.
fn is_final(state: &PaymentState) -> bool {
    matches!(
        state,
        PaymentState::Success
            | PaymentState::PartiallyCompleted
            | PaymentState::Failed
            | PaymentState::Declined
            | PaymentState::Expired
            | PaymentState::Cancelled
    )
}
// endregion

/// An id of this attempt, at most 50 characters and new for every run.
fn new_external_id() -> Result<ExternalId, getrandom::Error> {
    let mut bytes = [0_u8; 8];
    getrandom::fill(&mut bytes)?;
    Ok(ExternalId::new(format!(
        "example-{:016x}",
        u64::from_be_bytes(bytes)
    )))
}

#[tokio::main]
async fn main() -> Result<ExitCode, Box<dyn std::error::Error>> {
    let (token, iban) = match settings_if_agreed(|name| std::env::var(name).ok()) {
        Ok(settings) => settings,
        Err(text) => {
            eprintln!("{text}");
            return Ok(ExitCode::FAILURE);
        }
    };
    let cancel = std::env::args().nth(1).as_deref() == Some("cancel");
    let client = Client::new(token);

    // region: create
    let external_id = new_external_id()?;
    // Printed before the call: after a timeout the payment may exist, and repeating the
    // request with the same id is safe for 24 hours.
    println!("externalId {}", external_id.as_str());
    let request = PaymentRequest::new(
        external_id,
        Payee::Iban(IbanPayee::new(Iban::new(iban))),
        Money::new(100, Currency::UAH),
        "Тестовий платіж",
    );
    let created = client.create_payment(&request).await?;
    println!(
        "payment {}: {}, confirm it in the app",
        created.payment_id.as_str(),
        created.status
    );
    // endregion

    if cancel {
        // region: cancel
        // Only a payment that still waits for confirmation can be cancelled.
        let cancelled = client.cancel_payment(&created.payment_id).await?;
        println!("{}", cancelled.status);
        // endregion
        return Ok(ExitCode::SUCCESS);
    }

    // region: follow
    // The confirmation lives 3 minutes; ask a little longer than that.
    for _ in 0..48 {
        tokio::time::sleep(Duration::from_secs(5)).await;
        let payment = client.payment_status(&created.payment_id).await?;
        println!("{}", payment.status);
        if is_final(&payment.status) {
            return Ok(ExitCode::SUCCESS);
        }
    }
    eprintln!("no final status yet: ask again with payment_status");
    // endregion
    Ok(ExitCode::FAILURE)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_is_read_without_the_exact_consent() {
        for consent in [None, Some("yes"), Some("yes-ask-to-pay-real-money ")] {
            let result = settings_if_agreed(|name| match name {
                CONSENT_VAR => consent.map(str::to_owned),
                other => panic!("{other} read without consent"),
            });
            assert!(result.unwrap_err().contains(CONSENT), "{consent:?}");
        }
    }

    #[test]
    fn with_consent_the_token_and_the_payee_are_needed() {
        let with = |missing: &'static str| {
            settings_if_agreed(move |name| {
                (name != missing).then(|| match name {
                    CONSENT_VAR => CONSENT.to_owned(),
                    other => other.to_owned(),
                })
            })
        };
        assert!(with("").is_ok());
        assert!(with("MONO_TOKEN").is_err());
        assert!(with("MONO_PAYEE_IBAN").is_err());
    }

    #[test]
    fn only_an_outcome_is_final() {
        for state in [
            "success",
            "partially_completed",
            "failed",
            "declined",
            "expired",
            "cancelled",
        ] {
            assert!(is_final(&PaymentState::from(state)), "{state}");
        }
        for state in [
            "awaiting_confirmation",
            "confirmed",
            "processing",
            "something_new",
        ] {
            assert!(!is_final(&PaymentState::from(state)), "{state}");
        }
    }
}
