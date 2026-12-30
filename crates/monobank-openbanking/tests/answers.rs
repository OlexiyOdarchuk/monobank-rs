//! How answers are read where the bank may stray from the spec, through the pure calls,
//! which both clients run.

#![allow(
    clippy::unwrap_used,
    reason = "helpers outside #[test] functions: clippy.toml allows unwrap only inside them"
)]

use jiff::civil::date;
use monobank_core::{Answer, Call, Headers, StatusCode};
use monobank_openbanking::account::{BookingStatus, TransactionsQuery};
use monobank_openbanking::consent::{
    AccessRight, AccountAccess, AccountReference, AccountRights, CreateConsentRequest, Recurrence,
};
use monobank_openbanking::payment::{
    CreatePaymentRequest, Creditor, CreditorIdType, PaymentProduct,
};
use monobank_openbanking::{
    AccountId, ConsentId, Currency, Error, Iban, Money, PaymentId, Psu, calls,
};

const IBAN: &str = "UA973220010000026204373247216";
const PRODUCT: PaymentProduct = PaymentProduct::CreditTransfers;

fn finish<T>(
    call: monobank_openbanking::Result<Call<T>>,
    status: u16,
    body: &str,
) -> Result<T, Error> {
    let headers = Headers::new();
    let answer = Answer::new(
        StatusCode::from_u16(status).unwrap(),
        &headers,
        body.as_bytes(),
    );
    call.unwrap().finish(&answer, None)
}

fn ok<T>(call: monobank_openbanking::Result<Call<T>>, body: &str) -> Result<T, Error> {
    finish(call, 200, body)
}

fn created<T>(call: monobank_openbanking::Result<Call<T>>, body: &str) -> Result<T, Error> {
    finish(call, 201, body)
}

fn psu() -> Psu {
    Psu::new("203.0.113.7".parse().unwrap()).person(Iban::new(IBAN))
}

fn consent() -> ConsentId {
    ConsentId::new("c-1")
}

fn account() -> AccountId {
    AccountId::new("acc-1")
}

fn payment() -> PaymentId {
    PaymentId::new("pay-1")
}

fn create_consent()
-> monobank_openbanking::Result<Call<monobank_openbanking::consent::CreatedConsent>> {
    calls::create_consent(&CreateConsentRequest::new(
        psu(),
        AccountAccess::new().card(AccountRights::new(
            AccountReference::new(Iban::new(IBAN)),
            [AccessRight::Balances],
        )),
        Recurrence::Recurring,
        date(2027, 1, 1),
        4,
    ))
}

fn create_payment()
-> monobank_openbanking::Result<Call<monobank_openbanking::payment::CreatedPayment>> {
    calls::create_payment(
        PRODUCT,
        &CreatePaymentRequest::new(
            psu(),
            AccountReference::new(Iban::new(IBAN)),
            AccountReference::new(Iban::new("UA213223130000026007233566001")),
            Creditor::new("Отримувач", CreditorIdType::Usrc, "21133352"),
            Money::new(100_02, Currency::UAH),
        ),
    )
}

fn statement() -> monobank_openbanking::Result<Call<monobank_openbanking::account::TransactionsPage>>
{
    calls::transactions(
        &consent(),
        &account(),
        &TransactionsQuery::new(BookingStatus::Both),
        None,
    )
}

// `null` in `_links` or in a list reads as empty (#448, item 1).

#[test]
fn null_links_do_not_lose_the_id_of_what_was_created() {
    for links in ["null", r#"{"startAuthorisation":null}"#] {
        let made = created(
            create_consent(),
            &format!(r#"{{"consentId":"c-1","consentStatus":"received","_links":{links}}}"#),
        )
        .unwrap();
        assert_eq!(made.consent_id, consent());
        assert_eq!(made.links.start_authorisation, None);

        let paid = created(
            create_payment(),
            &format!(r#"{{"transactionStatus":"RCVD","paymentId":"pay-1","_links":{links}}}"#),
        )
        .unwrap();
        assert_eq!(paid.payment_id, payment());
        assert_eq!(paid.links.start_authorisation, None);
    }
    for links in ["null", r#"{"scaRedirect":null,"scaStatus":null}"#] {
        let body = format!(r#"{{"authorisationId":"a-1","scaStatus":"started","_links":{links}}}"#);
        for call in [
            calls::start_consent_authorisation(&consent()),
            calls::start_payment_authorisation(PRODUCT, &payment(), None),
        ] {
            let started = created(call, &body).unwrap();
            assert_eq!(started.authorisation_id.as_str(), "a-1");
            assert_eq!(started.links.sca_redirect, None);
        }
    }
}

#[test]
fn a_link_with_a_null_href_is_read() {
    let made = created(
        create_consent(),
        r#"{"consentId":"c-1","_links":{"startAuthorisation":{"href":null}}}"#,
    )
    .unwrap();
    assert_eq!(made.links.start_authorisation.unwrap().href, "");
}

#[test]
fn null_lists_of_a_consent_are_empty() {
    let body = r#"{"access":{"cards":null,"payments":null,"savings":null,"loans":null},
        "consentType":"detailed","recurringIndicator":true,"validTo":"2027-01-01",
        "frequencyPerDay":4,"consentStatus":"valid"}"#;
    let read = ok(calls::consent(&consent()), body).unwrap();
    assert_eq!(read.access, AccountAccess::new());

    let body = r#"{"access":{"cards":[{"account":{},"rights":null}]},
        "consentType":"detailed","recurringIndicator":true,"validTo":"2027-01-01",
        "frequencyPerDay":4,"consentStatus":"valid"}"#;
    let read = ok(calls::consent(&consent()), body).unwrap();
    assert!(read.access.cards[0].rights.is_empty());
}

#[test]
fn null_lists_of_accounts_and_statements_are_empty() {
    let accounts = ok(calls::accounts(&consent(), None), r#"{"accounts":null}"#).unwrap();
    assert!(accounts.is_empty());
    let accounts = ok(
        calls::accounts_with_balances(&consent(), None),
        r#"{"accounts":[{"resourceId":"acc-1","currency":"UAH","balances":null}]}"#,
    )
    .unwrap();
    assert!(accounts[0].balances.is_empty());
    let balances = ok(
        calls::balances(&consent(), &account(), None),
        r#"{"account":{},"balances":null}"#,
    )
    .unwrap();
    assert!(balances.balances.is_empty());

    for report in [
        r#"{"booked":null,"pending":null,"_links":null}"#,
        r#"{"_links":{"first":null,"next":null}}"#,
    ] {
        let page = ok(
            statement(),
            &format!(r#"{{"account":{{}},"transactions":{report}}}"#),
        )
        .unwrap();
        assert_eq!(page.rows().count(), 0);
        assert_eq!(page.next_page(), None);
    }
    let page = ok(
        statement(),
        r#"{"account":{},"transactions":{"booked":[{"transactionAmount":{"currency":"UAH","amount":"1.00"},
        "remittanceInformationUnstructured":null}]}}"#,
    )
    .unwrap();
    let row = page.rows().next().unwrap();
    assert!(row.remittance_information_unstructured.is_empty());
}

#[test]
fn a_null_list_of_authorisations_is_empty() {
    let ids = ok(
        calls::payment_authorisations(PRODUCT, &payment()),
        r#"{"authorisationIds":null}"#,
    )
    .unwrap();
    assert!(ids.is_empty());
}

#[test]
fn a_required_list_must_still_be_there() {
    for result in [
        ok(calls::accounts(&consent(), None), "{}").map(drop),
        ok(
            calls::balances(&consent(), &account(), None),
            r#"{"account":{}}"#,
        )
        .map(drop),
        ok(calls::payment_authorisations(PRODUCT, &payment()), "{}").map(drop),
    ] {
        assert!(matches!(result, Err(Error::Decode(_))), "{result:?}");
    }
}
