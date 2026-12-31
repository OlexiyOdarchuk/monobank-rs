//! What every call that changes something tells its caller for each kind of answer, through
//! both clients (`monobank_core::write_answers` has the kinds and the rules).

#![cfg(all(feature = "tokio", feature = "blocking", feature = "rustls"))]

use std::path::Path;

use jiff::civil::date;
use monobank_core::write_answers::Repeat::{DeleteOne, Never};
use monobank_core::write_answers::{Bank, Reply, Table, hides_what_was_made, names_what_was_made};
use monobank_openbanking::consent::{
    AccessRight, AccountAccess, AccountReference, AccountRights, CreateConsentRequest, Recurrence,
};
use monobank_openbanking::payment::{
    CreatePaymentRequest, Creditor, CreditorIdType, PaymentProduct,
};
use monobank_openbanking::{
    CertificateDesk, CertificateRequest, Client, ConsentId, Csr, Currency, Environment, Iban,
    Money, PaymentId, Psu, blocking,
};

const PRODUCT: PaymentProduct = PaymentProduct::CreditTransfers;

#[tokio::test]
async fn every_write_says_whether_it_may_have_been_done() {
    let bank = Bank::default();
    let leaf = rcgen::generate_simple_self_signed(vec!["localhost".into()]).unwrap();
    let identity = || (leaf.cert.pem(), leaf.signing_key.serialize_pem());
    let (cert, key) = identity();
    let client = monobank_core::__client_of!(
        bank,
        Client::builder(Environment::Stage).identity(cert, key)
    );
    let (cert, key) = identity();
    let blocking = monobank_core::__client_of!(
        bank,
        blocking::Client::builder(Environment::Stage).identity(cert, key)
    );
    let iban = Iban::new("UA973220010000026204373247216");
    let own = AccountReference::new(iban.clone());
    let psu = || Psu::new("203.0.113.7".parse().unwrap()).person(iban.clone());
    let access = CreateConsentRequest::new(
        psu(),
        AccountAccess::new().card(AccountRights::new(own.clone(), [AccessRight::Balances])),
        Recurrence::Recurring,
        date(2027, 1, 1),
        4,
    );
    let order = CreatePaymentRequest::new(
        psu(),
        own,
        AccountReference::new(Iban::new("UA213223130000026007233566001")),
        Creditor::new("Отримувач", CreditorIdType::Usrc, "21133352"),
        Money::new(10_002, Currency::UAH),
    );
    let (consent, payment) = (ConsentId::new("c"), PaymentId::new("p"));
    let mut table = Table::default();
    monobank_core::__every_write_answers!(table, bank, client, blocking;
        create_consent(&access) => Never, 201, r#"{"consentId":"c"}"#;
        start_consent_authorisation(&consent) =>
            Never, 201, r#"{"authorisationId":"a","scaStatus":"received"}"#;
        revoke_consent(&consent) => DeleteOne, 204;
        create_payment(PRODUCT, &order) =>
            Never, 201, r#"{"paymentId":"p","transactionStatus":"RCVD"}"#;
        cancel_payment(PRODUCT, &payment) => DeleteOne, 204;
        start_payment_authorisation(PRODUCT, &payment, None) =>
            Never, 201, r#"{"authorisationId":"a","scaStatus":"received"}"#;
    );

    // The bank refuses, but sends the id of what it made. A consent's id is in the body only.
    let made = [Reply::new(201, r#"{"errCode":"X","paymentId":"made-1"}"#)];
    for (_, result, _) in
        monobank_core::__with_both!(bank, &made, client, blocking; create_payment(PRODUCT, &order))
    {
        names_what_was_made(&result, "paymentId");
    }
    for (status, body) in [
        (201, r#"{"errCode":"X","consentId":"made-1"}"#),
        (201, r#"{"consentId":["made-1"]}"#),
        (202, r#"{"consentId":"made-1"}"#),
        (400, r#"{"consentId":"made-1"}"#),
    ] {
        let made = [Reply::new(status, body)];
        for (_, result, _) in
            monobank_core::__with_both!(bank, &made, client, blocking; create_consent(&access))
        {
            hides_what_was_made(&result);
        }
    }

    let csr = Csr::from_base64("LS0tLS1CRUdJTiBDRVJUSUZJQ0FURSBSRVFVRVNULS0tLS0KTUlJQgotLS0tLUVORCBDRVJUSUZJQ0FURSBSRVFVRVNULS0tLS0K").unwrap();
    let application = CertificateRequest::new(
        "ТОВ Приклад",
        "Іваненко Іван",
        "+380501234567",
        "test@example.com",
        "Агрегація рахунків",
        "12345678",
        &csr,
    );
    let desk = monobank_core::__client_of!(bank, CertificateDesk::builder());
    let blocking = monobank_core::__client_of!(bank, blocking::CertificateDesk::builder());
    monobank_core::__every_write_answers!(table, bank, desk, blocking;
        request_certificate(&application) => Never, 201, r#"{"status":"PENDING"}"#;
    );
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    table.finish(
        &src,
        &[
            "accounts",
            "accounts_with_balances",
            "balances",
            "transactions",
            "consent",
            "consent_status",
            "payment_status",
            "payment",
            "payment_authorisations",
            "payment_authorisation_status",
        ],
        &["certificate_status"],
    );
}
