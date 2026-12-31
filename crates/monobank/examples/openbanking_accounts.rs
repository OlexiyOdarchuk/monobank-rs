//! Open Banking (PSD2, mutual TLS): ask a customer for consent to read one account, then
//! read its balances and transactions. Read-only: it initiates no payment. The client presents your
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
//! For an account that is not in hryvnias, also set `MONO_OPENBANKING_CURRENCY`
//! (alpha-3, such as `USD`). Then run it again with `MONO_OPENBANKING_CONSENT_ID=<id>`:
//! the second run reads the balances and the last 30 days of transactions. With
//! `MONO_ALLOW_OPENBANKING_REVOKE=yes-revoke-the-consent` it also revokes the consent at
//! the end. The stage is used unless `MONO_OPENBANKING_ENVIRONMENT=production`. Dates come from `jiff`, the time crate of
//! the SDK's API.

use futures_util::TryStreamExt as _;
use jiff::ToSpan as _;
use monobank::openbanking::account::{BookingStatus, TransactionsQuery};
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
                    [AccessRight::Balances, AccessRight::Transactions],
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
    let accounts = client.accounts_with_balances(&consent).await?;
    for account in &accounts {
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

    // region: transactions
    // The last 30 days of each account read above, page after page. The consent grants
    // `Transactions`. Each page is one more account call; the spec does not say which
    // calls count against `frequencyPerDay`.
    let today = jiff::Timestamp::now()
        .to_zoned_datetime(jiff::tz::TimeZone::get("Europe/Kyiv")?)
        .date();
    let query =
        TransactionsQuery::new(BookingStatus::Booked).date_from(today.checked_sub(30.days())?);
    for account in &accounts {
        let rows =
            client.transactions_stream(consent.clone(), account.resource_id.clone(), query.clone());
        let mut rows = std::pin::pin!(rows);
        let mut count = 0;
        while let Some(row) = rows.try_next().await? {
            // Amounts only: the other party's name is personal data.
            println!(
                "{} {}",
                row.transaction_amount.amount, row.transaction_amount.currency
            );
            count += 1;
        }
        println!("{count} booked transactions");
    }
    // endregion

    // region: revoke
    // When the customer leaves your service. Repeated after a temporary failure; after any error, read the state.
    if std::env::var("MONO_ALLOW_OPENBANKING_REVOKE").as_deref() == Ok("yes-revoke-the-consent") {
        client.revoke_consent(&consent).await?;
        println!("The consent is {}.", client.consent_status(&consent).await?);
    }
    // endregion
    Ok(())
}
