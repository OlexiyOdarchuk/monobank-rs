//! Calls to the bank's stage, run by hand:
//! `cargo test -p monobank-openbanking --test live -- --ignored`.
//!
//! `MONO_OB_CERT` and `MONO_OB_KEY` are paths to the PEM certificate (with its chain)
//! and key of a test QWAC from the certificate desk; `MONO_OB_PSU_IP` is the address
//! sent as `PSU-IP-Address` (the stage does not check it). A test passes without
//! calling the bank when they are not set. The consent is for the stage's test account
//! `UA973220010000026204373247216`. Nothing personal is printed.

#![cfg(all(feature = "tokio", any(feature = "rustls", feature = "native-tls")))]
#![allow(
    clippy::unwrap_used,
    reason = "helpers outside #[test] functions: clippy.toml allows unwrap only inside them"
)]

use jiff::ToSpan;
use monobank_openbanking::consent::{
    AccessRight, AccountAccess, AccountReference, AccountRights, ConsentStatus,
    CreateConsentRequest, Recurrence,
};
use monobank_openbanking::{Client, Environment, Iban, Psu};

const TEST_ACCOUNT: &str = "UA973220010000026204373247216";

fn client() -> Option<(Client, Psu)> {
    let (Ok(cert), Ok(key), Ok(ip)) = (
        std::env::var("MONO_OB_CERT"),
        std::env::var("MONO_OB_KEY"),
        std::env::var("MONO_OB_PSU_IP"),
    ) else {
        eprintln!("MONO_OB_CERT, MONO_OB_KEY or MONO_OB_PSU_IP is not set");
        return None;
    };
    let client = Client::builder(Environment::Stage)
        .identity(
            std::fs::read_to_string(cert).unwrap(),
            std::fs::read_to_string(key).unwrap(),
        )
        .build()
        .unwrap();
    Some((client, Psu::new(ip.parse().unwrap())))
}

#[tokio::test]
#[ignore = "calls the bank's stage; reads MONO_OB_CERT, MONO_OB_KEY and MONO_OB_PSU_IP"]
async fn live_consent_round_trip() {
    let Some((client, psu)) = client() else {
        return;
    };
    let iban = Iban::new(TEST_ACCOUNT);
    let valid_to = jiff::tz::TimeZone::UTC
        .to_datetime(jiff::Timestamp::now())
        .date()
        .checked_add(30.days())
        .unwrap();
    let created = client
        .create_consent(&CreateConsentRequest::new(
            psu.person(iban.clone()),
            AccountAccess::new().card(AccountRights::new(
                AccountReference::new(iban).currency("UAH"),
                [AccessRight::Balances],
            )),
            Recurrence::OneOff,
            valid_to,
            1,
        ))
        .await
        .unwrap();
    let authorisation = client
        .start_consent_authorisation(&created.consent_id)
        .await
        .unwrap();
    eprintln!(
        "authorisation {:?}, redirect link: {}",
        authorisation.sca_status,
        authorisation.links.sca_redirect.is_some()
    );
    let status = client.consent_status(&created.consent_id).await.unwrap();
    eprintln!("consent status {status:?}");
    client.revoke_consent(&created.consent_id).await.unwrap();
    let status = client.consent_status(&created.consent_id).await.unwrap();
    assert!(
        status.is_final() || status == ConsentStatus::Received,
        "{status:?}"
    );
}
