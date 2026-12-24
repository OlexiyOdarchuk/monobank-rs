//! Open Banking (PSD2, mutual TLS): ask a customer for consent to read one account, then
//! read its balances. Read-only: it initiates no payment. The client presents your
//! qualified certificate (QWAC); for the stage, the bank's `CertificateDesk` issues a
//! test one (see `monobank::openbanking::certificate`).
//!
//! First run: it creates a consent and prints the link where the customer agrees.
//!
//! ```sh
//! MONO_OPENBANKING_CERT_FILE=qwac.pem MONO_OPENBANKING_KEY_FILE=qwac.key \
//! MONO_OPENBANKING_IBAN=UA... MONO_OPENBANKING_PSU_IP=203.0.113.7 \
//!   cargo run -p monobank --example openbanking_accounts --features openbanking
//! ```
//!
//! For an account that is not in hryvnias, also set `MONO_OPENBANKING_CURRENCY` (alpha-3,
//! such as `USD`). Then run it again with `MONO_OPENBANKING_CONSENT_ID=<id>`. The stage is used unless
//! `MONO_OPENBANKING_ENVIRONMENT=production`. Dates come from `jiff`, the time crate of
//! the SDK's API.

use jiff::ToSpan as _;
use monobank::openbanking::consent::{
    AccessRight, AccountAccess, AccountReference, AccountRights, ConsentStatus,
    CreateConsentRequest, Recurrence,
};
use monobank::openbanking::{Client, ConsentId, Environment, Iban, Psu};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    // region: client
    let environment = match std::env::var("MONO_OPENBANKING_ENVIRONMENT").as_deref() {
        Ok("production") => Environment::Production,
        _ => Environment::Stage,
    };
    let client = Client::builder(environment)
        .identity(
            std::fs::read_to_string(std::env::var("MONO_OPENBANKING_CERT_FILE")?)?,
            std::fs::read_to_string(std::env::var("MONO_OPENBANKING_KEY_FILE")?)?,
        )
        .build()?;
    // endregion

    // region: consent
    let Ok(consent) = std::env::var("MONO_OPENBANKING_CONSENT_ID") else {
        let iban = Iban::new(std::env::var("MONO_OPENBANKING_IBAN")?);
        // The account's currency: the bank answers CURRENCY_MISMATCH to another. The
        // stage's test account is in hryvnias.
        let currency =
            std::env::var("MONO_OPENBANKING_CURRENCY").unwrap_or_else(|_| "UAH".to_owned());
        // The customer's own IP address, as the spec requires for a request they started.
        let psu = Psu::new(std::env::var("MONO_OPENBANKING_PSU_IP")?.parse()?).person(iban.clone());
        let valid_until = jiff::Timestamp::now()
            .to_zoned_datetime(jiff::tz::TimeZone::get("Europe/Kyiv")?)
            .date()
            .checked_add(90.days())?;
        let consent = client
            .create_consent(&CreateConsentRequest::new(
                psu,
                AccountAccess::new().card(AccountRights::new(
                    AccountReference::new(iban).currency(currency),
                    [AccessRight::Balances],
                )),
                Recurrence::Recurring,
                valid_until,
                // Account calls a day: the budget the consent asks for.
                4,
            ))
            .await?;
        let authorisation = client
            .start_consent_authorisation(&consent.consent_id)
            .await?;
        if let Some(link) = &authorisation.links.sca_redirect {
            println!("Send the customer to {}", link.href);
        }
        println!(
            "Then run again with MONO_OPENBANKING_CONSENT_ID={}",
            consent.consent_id
        );
        return Ok(());
    };
    let consent = ConsentId::new(consent);
    // endregion

    // region: accounts
    let status = client.consent_status(&consent).await?;
    if status != ConsentStatus::Valid {
        println!("The consent is {status}; the customer has not agreed, or it ended.");
        return Ok(());
    }
    for account in client.accounts_with_balances(&consent).await? {
        for balance in &account.balances {
            println!(
                "{} {} {} {}",
                account.resource_id,
                balance.balance_type,
                balance.balance_amount.amount,
                balance.balance_amount.currency
            );
        }
    }
    // endregion
    Ok(())
}
