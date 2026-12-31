//! `Debug` of every type with personal data: fake values in, none of them out.

use std::fmt;
use std::net::{IpAddr, Ipv4Addr};

use jiff::civil::date;
use monobank_types::{Currency, Money};

use crate::account::{AccountDetails, BookingStatus, TransactionsPage, TransactionsQuery};
use crate::calls::TransactionsPager;
use crate::certificate::{CertificateRequest, CertificateStatus, Csr};
use crate::consent::{AccountAccess, AccountReference, CreateConsentRequest, Recurrence};
use crate::payment::{CreatePaymentRequest, Creditor, CreditorIdType, Payee, Payment};
use crate::{AccountId, AuthorisationId, ConsentId, Iban, PageId, Psu};

/// Fake personal data: an IBAN, a phone, a name, an e-mail, a tax number, an ЄДРПОУ code.
const IBAN: &str = "UA213223130000026007233566001";
const PHONE: &str = "+380671234567";
const NAME: &str = "Шевченко Тарас";
const EMAIL: &str = "taras@example.com";
const INN: &str = "3456789012";
const EDRPOU: &str = "12345678";

/// Checks that none of `hidden` is in `{:?}` or `{:#?}` of `value`, and all of `shown`
/// are in `{:?}`.
fn check<T: fmt::Debug>(value: &T, hidden: &[&str], shown: &[&str]) {
    let debug = format!("{value:?}");
    let pretty = format!("{value:#?}");
    for text in hidden {
        assert!(!debug.contains(text), "{text} in {debug}");
        assert!(!pretty.contains(text), "{text} in {pretty}");
    }
    for text in shown {
        assert!(debug.contains(text), "{text} not in {debug}");
    }
}

#[test]
fn certificate_applications_hide_the_applicant() {
    let csr = Csr::from_pem(
        "-----BEGIN CERTIFICATE REQUEST-----\nMIIB\n-----END CERTIFICATE REQUEST-----\n",
    )
    .unwrap();
    let request = CertificateRequest::new(&csr)
        .organization(format!("ФОП {NAME}"))
        .contact_person(NAME)
        .phone(PHONE)
        .email(EMAIL)
        .description("Особистий фінансовий помічник")
        .edrpou(EDRPOU);
    check(
        &request,
        &[NAME, "Тарас", PHONE, "4567", EMAIL, "помічник", EDRPOU],
        &["Ф***", "Ш***"],
    );
    let status: CertificateStatus = serde_json::from_str(&format!(
        r#"{{"status":"approved","certificate":"-----BEGIN CERTIFICATE-----\nCN={NAME}\n-----END CERTIFICATE-----"}}"#
    ))
    .unwrap();
    check(
        &status,
        &[NAME, "BEGIN CERTIFICATE"],
        &["certificate: Some(***)"],
    );
    // The operator's free text about the applicant.
    let refused: CertificateStatus = serde_json::from_str(&format!(
        r#"{{"status":"rejected","rejectReason":"Телефон {PHONE} не належить {NAME}"}}"#
    ))
    .unwrap();
    check(
        &refused,
        &[NAME, PHONE, "Телефон"],
        &["Rejected", "reject_reason: Some(***)"],
    );
}

#[test]
fn payments_and_consents_hide_people_accounts_and_redirect_paths() {
    let psu = Psu::new(IpAddr::V4(Ipv4Addr::new(203, 0, 113, 7))).person(Iban::new(IBAN));
    let payment = CreatePaymentRequest::new(
        psu.clone(),
        AccountReference::new(Iban::new(IBAN)),
        Payee::new(
            AccountReference::new(Iban::new("UA903052992990004149123456789")),
            Creditor::new(NAME, CreditorIdType::Rnrct, INN),
        ),
        Money::new(42_00, Currency::UAH),
    )
    .remittance_information(format!("Борг від {NAME}"))
    .redirect_uri("myapp://ob/return?code=AUTH-CODE-1");
    check(
        &payment,
        &[
            IBAN,
            NAME,
            "Тарас",
            INN,
            "203.0.113.7",
            "AUTH-CODE-1",
            "/return",
        ],
        &["UA***6001", "Ш***", "4200", "myapp://***"],
    );
    let consent = CreateConsentRequest::new(
        psu,
        AccountAccess::new(),
        Recurrence::Recurring,
        date(2027, 1, 1),
        4,
    )
    .redirect_uri("https://tpp.example/ob/return?code=AUTH-CODE-1");
    check(
        &consent,
        &[IBAN, "AUTH-CODE-1", "/return"],
        &["https://tpp.example/***", "2027-01-01"],
    );
}

#[test]
fn responses_hide_people_accounts_texts_and_link_paths() {
    let read: Payment = serde_json::from_str(&format!(
        r#"{{"transactionStatus":"ACSC","paymentId":"pay-1","creditorAccount":{{"iban":"{IBAN}"}},
        "creditor":{{"name":"{NAME}","creditorId":"{INN}","creditorIdType":"RNRCT"}}}}"#
    ))
    .unwrap();
    check(&read, &[IBAN, NAME, INN], &["pay-1", "UA***6001"]);
    let account: AccountDetails = serde_json::from_str(&format!(
        r#"{{"resourceId":"acc-1","iban":"{IBAN}","currency":"UAH","balances":[]}}"#
    ))
    .unwrap();
    check(&account, &[IBAN, "acc-1"], &["AccountId(***)", "UA***6001"]);
    let page: TransactionsPage = serde_json::from_str(&format!(
        r#"{{"account":{{"iban":"{IBAN}"}},"transactions":{{"booked":[{{"transactionId":"tx-1",
        "transactionAmount":{{"currency":"UAH","amount":"42.00"}},"creditor":{{"name":"{NAME}"}},
        "debtor":{{"name":"Петренко Іван"}},"cardTransaction":{{"tradeName":"Кав'ярня {NAME}"}},
        "remittanceInformationUnstructured":["Борг {PHONE}"]}}],
        "_links":{{"next":{{"href":"https://api.example/accounts/acc-1/transactions?page=SESSION-9"}}}}}}}}"#
    ))
    .unwrap();
    check(
        &page,
        &[IBAN, NAME, "Тарас", "Петренко", PHONE, "SESSION-9"],
        &["tx-1", "42.00", "https://api.example/***"],
    );
}

#[test]
fn a_consent_id_shows_its_end_only() {
    let id = ConsentId::new("2409105jHHToBoHe3Lqw");
    assert_eq!(format!("{id:?}"), "ConsentId(***3Lqw)");
    // Too short to show a part of.
    assert_eq!(
        format!("{:?}", ConsentId::new("12345678")),
        "ConsentId(***)"
    );
}

/// A cursor leads on into a customer's statement, and a one-letter name is the whole
/// name (#448, item 7).
#[test]
fn page_cursors_and_one_letter_names_stay_out() {
    let query = TransactionsQuery::new(BookingStatus::Booked).page(PageId::new("SECRET-CURSOR"));
    check(&query, &["SECRET-CURSOR"], &["Booked", "Some(***)"]);
    let mut pager =
        TransactionsPager::new(ConsentId::new("c-1"), AccountId::new("a-1"), query, None);
    check(&pager, &["SECRET-CURSOR", "c-1"], &[]);
    // With the call made, then with the next page's cursor.
    let _call = pager.next_call();
    check(&pager, &["SECRET-CURSOR"], &[]);
    let page: TransactionsPage = serde_json::from_str(
        r#"{"account":{},"transactions":{"_links":{"next":{"href":"/x?pageId=NEXT-CURSOR"}}}}"#,
    )
    .unwrap();
    pager.take(page);
    check(&pager, &["SECRET-CURSOR", "NEXT-CURSOR"], &[]);

    let page: TransactionsPage = serde_json::from_str(
        r#"{"account":{},"transactions":{"booked":[{"transactionAmount":{"currency":"UAH",
        "amount":"1.00"},"creditor":{"name":"Я"},"debtor":{"name":"Ян"}}]}}"#,
    )
    .unwrap();
    let creditor = "creditor: Some(Party { name: Some(***) })";
    check(&page, &[], &[creditor, "name: Some(Я***)"]);
}

#[test]
fn an_authorisations_id_shows_its_end_only() {
    check(
        &AuthorisationId::new("2409105jHHToBoHe3Lqw"),
        &["2409105", "HHToBoHe"],
        &["AuthorisationId(***3Lqw)"],
    );
    check(
        &AuthorisationId::new("12345678"),
        &["1234", "5678"],
        &["***"],
    );
}
