//! No call takes the bank's refusal sent with a success status for an answer, whatever
//! stands beside its `errCode`: every pure call, which both clients run, is given one.

#![cfg(feature = "tokio")]

use jiff::civil::date;
use monobank_openbanking::account::{BookingStatus, TransactionsQuery};
use monobank_openbanking::consent::{
    AccessRight, AccountAccess, AccountReference, AccountRights, CreateConsentRequest, Recurrence,
};
use monobank_openbanking::payment::{
    CreatePaymentRequest, Creditor, CreditorIdType, Payee, PaymentProduct,
};
use monobank_openbanking::{
    AccountId, AuthorisationId, CertificateRequest, ConsentId, Csr, Currency, Iban, Money,
    PaymentId, Psu, calls,
};

const PRODUCT: PaymentProduct = PaymentProduct::CreditTransfers;

#[test]
fn every_call_tells_a_refusal_from_an_answer() {
    let iban = Iban::new("UA973220010000026204373247216");
    let psu = || Psu::new("203.0.113.7".parse().unwrap()).person(iban.clone());
    let own = AccountReference::new(iban.clone());
    let consent = ConsentId::new("c-1");
    let account = AccountId::new("acc-1");
    let payment = PaymentId::new("pay-1");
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
        Payee::new(
            AccountReference::new(Iban::new("UA213223130000026007233566001")),
            Creditor::new("Отримувач", CreditorIdType::Usrc, "21133352"),
        ),
        Money::new(10_002, Currency::UAH),
    );
    let csr = Csr::from_base64("LS0tLS1CRUdJTiBDRVJUSUZJQ0FURSBSRVFVRVNULS0tLS0KTUlJQgotLS0tLUVORCBDRVJUSUZJQ0FURSBSRVFVRVNULS0tLS0K").unwrap();
    let application = CertificateRequest::new(&csr)
        .organization("ТОВ Приклад")
        .contact_person("Іваненко Іван")
        .phone("+380501234567")
        .email("test@example.com")
        .description("Агрегація рахунків")
        .edrpou("12345678");
    monobank_core::__every_call_refuses!(calls;
        accounts(&consent, None),
        accounts_with_balances(&consent, None),
        balances(&consent, &account, None),
        transactions(&consent, &account, &TransactionsQuery::new(BookingStatus::Both), None),
        request_certificate(&application),
        certificate_status(&csr),
        create_consent(&access),
        start_consent_authorisation(&consent),
        consent(&consent),
        consent_status(&consent),
        revoke_consent(&consent),
        create_payment(PRODUCT, &order),
        payment_status(PRODUCT, &payment),
        payment(PRODUCT, &payment),
        cancel_payment(PRODUCT, &payment),
        start_payment_authorisation(PRODUCT, &payment, None),
        payment_authorisations(PRODUCT, &payment),
        payment_authorisation_status(PRODUCT, &payment, &AuthorisationId::new("a-1")),
    );
}
