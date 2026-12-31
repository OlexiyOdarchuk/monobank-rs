//! How answers are read where the bank may stray from the spec, through the pure calls,
//! which both clients run.

#![allow(
    clippy::unwrap_used,
    reason = "helpers outside #[test] functions: clippy.toml allows unwrap only inside them"
)]

use jiff::civil::date;
use monobank_core::{Answer, Call, Headers, StatusCode};
use monobank_openbanking::account::{BookingStatus, Transaction, TransactionsQuery};
use monobank_openbanking::calls::TransactionsPager;
use monobank_openbanking::consent::{
    AccessRight, AccountAccess, AccountReference, AccountRights, CreateConsentRequest, Recurrence,
};
use monobank_openbanking::payment::{
    CreatePaymentRequest, Creditor, CreditorIdType, Payment, PaymentProduct,
};
use monobank_openbanking::{
    AccountId, Amount, CertificateRequest, ConsentId, Csr, Currency, Error, Iban, Mcc, Money,
    PaymentId, Psu, calls, client_messages,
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
            Money::new(10_002, Currency::UAH),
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

// An empty or blank id or status in the answer to a create is a decode error, as a
// missing one is (#448, item 2).

#[test]
fn a_blank_id_or_status_of_a_create_is_a_decode_error() {
    for blank in [r#""""#, r#""  ""#] {
        let results = [
            created(create_consent(), &format!(r#"{{"consentId":{blank}}}"#)).map(drop),
            created(
                create_payment(),
                &format!(r#"{{"paymentId":{blank},"transactionStatus":"RCVD"}}"#),
            )
            .map(drop),
            created(
                create_payment(),
                &format!(r#"{{"paymentId":"pay-1","transactionStatus":{blank}}}"#),
            )
            .map(drop),
            created(
                calls::start_consent_authorisation(&consent()),
                &format!(r#"{{"authorisationId":{blank},"scaStatus":"started"}}"#),
            )
            .map(drop),
            created(
                calls::start_payment_authorisation(PRODUCT, &payment(), None),
                &format!(r#"{{"authorisationId":"a-1","scaStatus":{blank}}}"#),
            )
            .map(drop),
        ];
        for (case, result) in results.into_iter().enumerate() {
            assert!(
                matches!(result, Err(Error::Decode(_))),
                "{case} {blank}: {result:?}"
            );
        }
    }
}

/// The spec requires no `consentStatus` in the answer, so a blank one is no status, and
/// the id is not lost with it.
#[test]
fn a_blank_consent_status_of_a_new_consent_is_none() {
    for blank in [r#""""#, r#""  ""#, "null"] {
        let made = created(
            create_consent(),
            &format!(r#"{{"consentId":"c-1","consentStatus":{blank}}}"#),
        )
        .unwrap();
        assert_eq!(made.consent_id, consent());
        assert_eq!(made.consent_status, None, "{blank}");
    }
}

/// Nor does the certificate desk require a `status`: an application filed with a blank
/// one must not look like a failure, which would invite a second application.
#[test]
fn a_blank_status_of_a_certificate_application_is_none() {
    let csr = Csr::from_pem(
        "-----BEGIN CERTIFICATE REQUEST-----\nMIIB\n-----END CERTIFICATE REQUEST-----\n",
    )
    .unwrap();
    let request = CertificateRequest::new("a", "b", "c", "d@example.com", "e", "12345678", &csr);
    for body in [r#"{"status":""}"#, r#"{"status":" "}"#, "{}"] {
        let status = created(calls::request_certificate(&request), body).unwrap();
        assert_eq!(status, None, "{body}");
    }
}

// `client_messages` reads the whole error body the client keeps, 64 KiB (#448, item 3).

/// An error body of `count` messages.
fn messages(count: usize) -> String {
    let list: Vec<String> = (0..count)
        .map(|i| {
            let text = "x".repeat(150);
            format!(r#"{{"category":"ERROR","code":"C{i}","text":"{text}-text-{i}"}}"#)
        })
        .collect();
    format!(r#"{{"apiClientMessages":[{}]}}"#, list.join(","))
}

#[test]
fn every_message_of_an_error_body_over_4_kib_is_read() {
    let body = messages(40);
    assert!(body.len() > 4 * 1024 && body.len() < 64 * 1024);
    let Err(Error::Api(error)) = finish(calls::consent_status(&consent()), 400, &body) else {
        panic!("an API error");
    };
    let read = client_messages(&error);
    assert_eq!(read.len(), 40);
    assert_eq!(read[39].code, "C39");
    assert_eq!(error.code(), Some("C0"));
    // `body` stays the first 4 KiB; `Debug` shows the first message only.
    assert_eq!(error.body().len(), 4 * 1024);
    assert!(!format!("{error:?}").contains("-text-1"));
}

/// An answer of 64 KiB or more may have been cut, so no message is read from it.
#[test]
fn no_message_is_read_from_an_error_body_of_64_kib() {
    let body = messages(400);
    assert!(body.len() >= 64 * 1024);
    let Err(Error::Api(error)) = finish(calls::consent_status(&consent()), 400, &body) else {
        panic!("an API error");
    };
    assert_eq!(client_messages(&error), []);
    assert_eq!(error.code(), None);
}

// A next link that cannot be followed is not the last page (#448, item 5).

/// Walks a statement whose first page is `page`: the rows' count and what came after.
fn walk(page: &str) -> (usize, Option<monobank_openbanking::Result<()>>) {
    let mut pager = TransactionsPager::new(
        consent(),
        account(),
        TransactionsQuery::new(BookingStatus::Booked),
        None,
    );
    let call = pager.next_call().unwrap().unwrap();
    let rows = pager.take(ok(Ok(call), page).unwrap()).len();
    let next = pager.next_call().map(|call| call.map(drop));
    assert!(pager.next_call().is_none() || matches!(next, Some(Ok(()))));
    (rows, next)
}

fn page_with(links: &str) -> String {
    format!(
        r#"{{"account":{{}},"transactions":{{"booked":[{{"transactionAmount":{{"currency":"UAH","amount":"1.00"}}}}],"_links":{links}}}}}"#
    )
}

#[test]
fn a_next_link_without_a_page_id_is_an_error_after_the_rows() {
    for next in [
        r#"{"href":"/ext/v2/accounts/acc-1/transactions?bookingStatus=booked&secret=S-9"}"#,
        r#"{"href":"/x?pageId="}"#,
        r#"{"href":"/x"}"#,
    ] {
        let (rows, after) = walk(&page_with(&format!(r#"{{"next":{next}}}"#)));
        assert_eq!(rows, 1, "{next}");
        let Some(Err(Error::Decode(error))) = after else {
            panic!("{next}: {after:?}");
        };
        let told = error.serde_error().to_string();
        assert!(told.contains("pageId"), "{told}");
        assert!(!told.contains("S-9") && !told.contains("/x"), "{told}");
    }
}

#[test]
fn a_page_without_a_next_link_is_the_last() {
    for links in [
        "{}",
        r#"{"next":null}"#,
        "null",
        r#"{"first":{"href":"/x"}}"#,
        // A link to nowhere is how a last page may look too.
        r#"{"next":{"href":""}}"#,
        r#"{"next":{"href":null}}"#,
        r#"{"next":{}}"#,
    ] {
        let (rows, after) = walk(&page_with(links));
        assert_eq!((rows, after.is_none()), (1, true), "{links}");
    }
}

// One odd field does not fail the page or the payment (#448, item 6).

/// The one row of a statement page with these members.
fn row(members: &str) -> monobank_openbanking::Result<Transaction> {
    let page = ok(
        statement(),
        &format!(r#"{{"account":{{}},"transactions":{{"booked":[{{{members}}}]}}}}"#),
    )?;
    Ok(page.rows().next().unwrap().clone())
}

fn amount_row(amount: &str) -> monobank_openbanking::Result<Transaction> {
    row(&format!(
        r#""transactionAmount":{{"currency":"UAH","amount":{amount}}}"#
    ))
}

#[test]
fn an_amount_that_comes_as_a_number_keeps_every_digit() {
    for (sent, text, minor) in [
        ("100.02", "100.02", Some(10_002)),
        ("-15.5", "-15.5", Some(-1_550)),
        ("0", "0", Some(0)),
        ("123456789012.345", "123456789012.345", None),
        ("1e2", "100", Some(10_000)),
    ] {
        let amount = amount_row(sent).unwrap().transaction_amount;
        assert_eq!(amount.amount, text, "{sent}");
        assert_eq!(
            amount.money(),
            minor.map(|minor| Money::new(minor, Currency::UAH)),
            "{sent}"
        );
    }
    let balances = ok(
        calls::balances(&consent(), &account(), None),
        r#"{"account":{},"balances":[{"balanceAmount":{"currency":"UAH","amount":100.02},
        "balanceType":"interimAvailable"}]}"#,
    )
    .unwrap();
    assert_eq!(balances.balances[0].balance_amount.amount, "100.02");
    let read = ok(
        calls::payment(PRODUCT, &payment()),
        r#"{"transactionStatus":"ACSC","paymentId":"pay-1",
        "instructedAmount":{"currency":"UAH","amount":100.02}}"#,
    )
    .unwrap();
    assert_eq!(read.instructed_amount.unwrap().amount, "100.02");
}

#[test]
fn an_amount_that_is_neither_text_nor_a_number_is_a_decode_error() {
    for sent in ["null", "true", "{}", "[1]"] {
        let result = amount_row(sent);
        assert!(
            matches!(result, Err(Error::Decode(_))),
            "{sent}: {result:?}"
        );
    }
    let missing = row(r#""transactionAmount":{"currency":"UAH"}"#);
    assert!(matches!(missing, Err(Error::Decode(_))), "{missing:?}");
}

#[test]
fn a_merchant_code_that_comes_as_a_number_is_kept() {
    for (sent, text, mcc) in [
        ("5411", Some("5411"), Some(Mcc::new(5411))),
        (r#""0742""#, Some("0742"), Some(Mcc::new(742))),
        // Not the spec's four digits.
        ("742", Some("742"), None),
        ("null", None, None),
        ("true", None, None),
        ("{}", None, None),
    ] {
        let card = row(&format!(
            r#""transactionAmount":{{"currency":"UAH","amount":"1.00"}},
            "cardTransaction":{{"merchantCategoryCode":{sent}}}"#
        ))
        .unwrap()
        .card_transaction
        .unwrap();
        assert_eq!(card.merchant_category_code.as_deref(), text, "{sent}");
        assert_eq!(card.mcc(), mcc, "{sent}");
    }
}

#[test]
fn a_purpose_that_is_not_a_list_is_kept_as_text() {
    for (sent, expected) in [
        (r#""Оплата""#, &["Оплата"][..]),
        ("7", &["7"]),
        ("false", &["false"]),
        (r#"{"a":1}"#, &[r#"{"a":1}"#]),
        (r#"["a",1,null]"#, &["a", "1"]),
        ("[]", &[]),
    ] {
        let read = row(&format!(
            r#""transactionAmount":{{"currency":"UAH","amount":"1.00"}},
            "remittanceInformationUnstructured":{sent}"#
        ))
        .unwrap();
        assert_eq!(read.remittance_information_unstructured, expected, "{sent}");
        assert!(!format!("{read:?}").contains("Оплата"));
    }
}

/// `Amount` is also read from a `serde_json::Value` by callers who store answers.
#[test]
fn an_amount_is_read_from_a_json_value_too() {
    for amount in [serde_json::json!("100.02"), serde_json::json!(100.02)] {
        let value = serde_json::json!({"currency": "UAH", "amount": amount});
        let read: Amount = serde_json::from_value(value).unwrap();
        assert_eq!(read.amount, "100.02");
    }
}

/// Where serde buffers the value first (`flatten`, a tagged enum) and from a
/// `serde_json::Value`, an application's own types read the public models too.
#[test]
fn an_amount_is_read_inside_flatten_a_tagged_enum_and_from_a_value() {
    #[derive(Debug, serde::Deserialize)]
    struct Row {
        #[serde(flatten)]
        transaction: Transaction,
    }
    #[derive(Debug, serde::Deserialize)]
    #[serde(tag = "kind")]
    enum Stored {
        Row(Transaction),
        Paid(Payment),
    }

    // Text is the spec's form; numbers are covered in tests/amounts.rs.
    for (sent, text) in [
        (r#""100.02""#, "100.02"),
        (r#""99999999999999.999""#, "99999999999999.999"),
        ("100", "100"),
        ("-9223372036854775808", "-9223372036854775808"),
        ("18446744073709551615", "18446744073709551615"),
    ] {
        let amount = format!(r#"{{"currency":"UAH","amount":{sent}}}"#);
        let row = format!(r#"{{"transactionAmount":{amount}}}"#);
        let flat: Row = serde_json::from_str(&row).unwrap();
        assert_eq!(flat.transaction.transaction_amount.amount, text);
        let tagged = format!(r#"{{"kind":"Row","transactionAmount":{amount}}}"#);
        let Stored::Row(tagged) = serde_json::from_str(&tagged).unwrap() else {
            panic!("a row");
        };
        assert_eq!(tagged.transaction_amount.amount, text);
        let paid = format!(
            r#"{{"kind":"Paid","transactionStatus":"ACSC","paymentId":"p","instructedAmount":{amount}}}"#
        );
        let Stored::Paid(paid) = serde_json::from_str(&paid).unwrap() else {
            panic!("a payment");
        };
        assert_eq!(paid.instructed_amount.unwrap().amount, text);
        let value: serde_json::Value = serde_json::from_str(&row).unwrap();
        let read: Transaction = serde_json::from_value(value).unwrap();
        assert_eq!(read.transaction_amount.amount, text);
    }
}

/// An answer to a change that leaves its outcome open says what to check, in words of
/// the call's own; a refusal says nothing of the kind.
#[test]
fn an_unknown_outcome_says_what_to_check() {
    fn check<T: std::fmt::Debug>(
        call: impl Fn() -> monobank_openbanking::Result<Call<T>>,
        note: &str,
    ) {
        for (status, body) in [(201, "{}"), (500, ""), (408, "")] {
            // A `DELETE` expects 204, so its 201 is an `Api` error too.
            let told = finish(call(), status, body).unwrap_err().to_string();
            assert!(told.contains(note), "{status}: {told}");
        }
        // The bank did not carry out what it answers with a 429 either.
        for refusal in [400, 429] {
            let refused = finish(call(), refusal, "").unwrap_err().to_string();
            assert!(!refused.contains("may have"), "{refused}");
            assert!(!refused.contains(note), "{refused}");
        }
    }
    check(create_consent, "no call lists consents");
    check(create_payment, "no call lists payments");
    check(
        || calls::start_consent_authorisation(&consent()),
        "read the consent's status",
    );
    check(
        || calls::start_payment_authorisation(PRODUCT, &payment(), None),
        "list the payment's authorisations",
    );
    check(
        || calls::revoke_consent(&consent()),
        "the consent may have been revoked",
    );
    check(
        || calls::cancel_payment(PRODUCT, &payment()),
        "the payment may have been cancelled",
    );
}

/// `_links` or a link in it that is not what the spec has (`{"href": "..."}`).
const ODD_LINKS: [&str; 5] = [
    r#""none""#,
    "5",
    r#"{"startAuthorisation":"/v2/x","scaStatus":"/v2/x"}"#,
    r#"{"startAuthorisation":{"href":5},"scaStatus":{"href":5}}"#,
    r#"{"startAuthorisation":[],"scaStatus":true}"#,
];

#[test]
fn a_link_the_sdk_does_not_need_does_not_lose_what_was_made() {
    for links in ODD_LINKS {
        let body = format!(r#"{{"consentId":"c-1","_links":{links}}}"#);
        let made = created(create_consent(), &body).unwrap();
        assert_eq!(made.consent_id, consent(), "{links}");
        assert_eq!(made.links.start_authorisation, None, "{links}");

        let body =
            format!(r#"{{"paymentId":"pay-1","transactionStatus":"RCVD","_links":{links}}}"#);
        let made = created(create_payment(), &body).unwrap();
        assert_eq!(made.payment_id, payment(), "{links}");
        assert_eq!(made.links.start_authorisation, None, "{links}");
    }
    // Of an authorisation, only `scaStatus` is not needed.
    for link in [r#""/v2/x""#, r#"{"href":5}"#, "[]", "true"] {
        let body = format!(
            r#"{{"authorisationId":"a-1","scaStatus":"started",
                "_links":{{"scaRedirect":{{"href":"https://b.example/1"}},"scaStatus":{link}}}}}"#
        );
        for call in [
            calls::start_consent_authorisation(&consent()),
            calls::start_payment_authorisation(PRODUCT, &payment(), None),
        ] {
            let started = created(call, &body).unwrap();
            assert_eq!(started.links.sca_status, None, "{link}");
            assert_eq!(
                started.links.sca_redirect.unwrap().href,
                "https://b.example/1"
            );
        }
    }
}

/// The id in a decode error, whose text must name it and say what to check.
#[allow(clippy::panic, reason = "the assertion of a test helper")]
fn named<T: std::fmt::Debug>(result: Result<T, Error>, field: &str, note: &str) -> String {
    match result {
        Err(Error::Decode(error)) => {
            let text = error.to_string();
            let id = error.id().unwrap_or_else(|| panic!("no id: {text}"));
            assert!(text.ends_with(&format!("{field} {id}")), "{text}");
            assert!(text.contains(note), "{text}");
            id.to_owned()
        }
        other => panic!("expected a decode error, got {other:?}"),
    }
}

#[test]
fn an_answer_that_cannot_be_used_still_names_what_was_made() {
    for body in [
        r#"{"paymentId":"pay-1"}"#,
        r#"{"paymentId":"pay-1","transactionStatus":null}"#,
        r#"{"paymentId":"pay-1","transactionStatus":" "}"#,
        r#"{"paymentId":"pay-1","transactionStatus":5,"_links":{}}"#,
    ] {
        let id = named(
            created(create_payment(), body),
            "paymentId",
            "may have been registered",
        );
        assert_eq!(id, "pay-1", "{body}");
    }
    for rest in ODD_REDIRECTS {
        let body = format!(r#"{{"authorisationId":"a-1",{rest}}}"#);
        let id = named(
            created(
                calls::start_payment_authorisation(PRODUCT, &payment(), None),
                &body,
            ),
            "authorisationId",
            "may have been started",
        );
        assert_eq!(id, "a-1", "{rest}");
    }
}

/// Without its link the customer cannot be sent to confirm.
const ODD_REDIRECTS: [&str; 8] = [
    r#""_links":{}"#,
    r#""scaStatus":"started","_links":{"scaRedirect":"https://b.example/1"}"#,
    r#""scaStatus":"started","_links":{"scaRedirect":{"href":5}}"#,
    r#""scaStatus":"started","_links":"https://b.example/1""#,
    r#""scaStatus":"started","_links":{"scaRedirect":{}}"#,
    r#""scaStatus":"started","_links":{"scaRedirect":{"href":null}}"#,
    r#""scaStatus":"started","_links":{"scaRedirect":{"href":" "}}"#,
    r#""scaStatus":"started","_links":{"scaRedirect":[]}"#,
];

/// An authorisation's id is taken for payments only.
#[test]
fn the_id_of_an_authorisation_is_taken_for_payments_only() {
    for rest in ODD_REDIRECTS {
        let body = format!(r#"{{"authorisationId":"authorisation-1",{rest}}}"#);
        let result = created(calls::start_consent_authorisation(&consent()), &body);
        let Err(Error::Decode(error)) = result else {
            panic!("expected a decode error for {rest}");
        };
        assert_eq!(error.id(), None);
        assert_eq!(error.body(), body);
        let text = format!("{error} {error:?}");
        assert!(text.contains("may have been started"), "{text}");
        assert!(!text.contains("authorisation-1"), "{text}");
    }
    let body = r#"{"errCode":"X","authorisationId":"authorisation-1"}"#;
    let result = created(calls::start_consent_authorisation(&consent()), body);
    let Err(Error::Api(error)) = result else {
        panic!("expected an API error");
    };
    assert_eq!(error.id(), None);
    assert!(!format!("{error} {error:?}").contains("authorisation-1"));
}

#[test]
fn a_payment_answer_about_another_payment_is_refused() {
    let answered = |asked: &str, id: &str| {
        let body = format!(r#"{{"transactionStatus":"ACSC","paymentId":"{id}"}}"#);
        ok(calls::payment(PRODUCT, &PaymentId::new(asked)), &body)
    };
    let uuid = "0b6f4e3a-5c2d-4f8e-9a1b-3c4d5e6f7a8b";
    answered("pay-1", "pay-1").unwrap();
    answered(uuid, &uuid.to_ascii_uppercase()).unwrap();
    for (asked, id) in [("pay-1", "pay-2"), ("pay-1", "PAY-1"), (uuid, "pay-1")] {
        let error = answered(asked, id).unwrap_err();
        assert!(matches!(error, Error::Decode(_)), "{error:?}");
    }
}

/// A consent's id is in the body only: an error goes into logs.
#[test]
fn the_id_of_a_consent_stays_out_of_the_error() {
    let body = r#"{"consentId":"c-secret","consentStatus":5}"#;
    let Err(Error::Decode(error)) = created(create_consent(), body) else {
        panic!("expected a decode error");
    };
    assert_eq!(error.id(), None);
    assert!(
        !format!("{error} {error:?}").contains("c-secret"),
        "{error:?}"
    );
    assert!(error.to_string().contains("may have been created"));
    assert_eq!(error.body(), body);
}

/// A lost answer of the desk leaves open whether the application was made.
#[test]
fn a_lost_application_says_what_to_check() {
    let csr = Csr::from_base64("LS0tLS1CRUdJTiBDRVJUSUZJQ0FURSBSRVFVRVNULS0tLS0KTUlJQgotLS0tLUVORCBDRVJUSUZJQ0FURSBSRVFVRVNULS0tLS0K").unwrap();
    let application = CertificateRequest::new("ТОВ", "І", "+380", "a@b.example", "x", "1", &csr);
    let call = || calls::request_certificate(&application);
    for status in [408, 500, 503, 200] {
        let text = finish(call(), status, "").unwrap_err().to_string();
        assert!(text.contains("may have been made"), "{status}: {text}");
        assert!(text.contains("certificate_status"), "{status}: {text}");
    }
    let text = created(call(), "<html>").unwrap_err().to_string();
    assert!(text.contains("certificate_status"), "{text}");
    for status in [400, 429] {
        let text = finish(call(), status, "").unwrap_err().to_string();
        assert!(!text.contains("may have"), "{status}: {text}");
    }
}

#[test]
fn an_approved_application_without_its_certificate_is_refused() {
    let csr = Csr::from_base64("LS0tLS1CRUdJTiBDRVJUSUZJQ0FURSBSRVFVRVNULS0tLS0KTUlJQgotLS0tLUVORCBDRVJUSUZJQ0FURSBSRVFVRVNULS0tLS0K").unwrap();
    for rest in [
        "",
        r#","certificate":null"#,
        r#","certificate":"""#,
        r#","certificate":" ""#,
    ] {
        let body = format!(r#"{{"status":"approved"{rest}}}"#);
        assert!(
            matches!(
                ok(calls::certificate_status(&csr), &body),
                Err(Error::Decode(_))
            ),
            "{body}"
        );
        for other in ["pending", "rejected", "new"] {
            let body = format!(r#"{{"status":"{other}"{rest}}}"#);
            ok(calls::certificate_status(&csr), &body).unwrap();
        }
    }
    let body = r#"{"status":"approved","certificate":"LS0t"}"#;
    ok(calls::certificate_status(&csr), body).unwrap();
}

/// A repeated `href` is an error that keeps the payment's id, and shows neither address.
#[test]
fn a_repeated_href_is_an_error() {
    for links in [
        r#"{"startAuthorisation":{"href":"https://a.example/x","href":"https://b.example/y"}}"#,
        r#"{"startAuthorisation":{"href":"https://a.example/x"},"startAuthorisation":{"href":"https://b.example/y"}}"#,
    ] {
        let field = if links.contains(r#"x","href"#) {
            "href"
        } else {
            "startAuthorisation"
        };
        let body =
            format!(r#"{{"transactionStatus":"RCVD","paymentId":"pay-1","_links":{links}}}"#);
        let error = created(create_payment(), &body).unwrap_err();
        let text = format!("{error} {error:?}");
        assert!(
            text.contains(&format!("a repeated field `{field}`")),
            "{text}"
        );
        assert!(!text.contains("example"), "{text}");
        assert!(error.may_have_been_done());
        let Error::Decode(error) = error else {
            panic!("{text}");
        };
        assert_eq!(error.id(), Some("pay-1"));
    }
}
