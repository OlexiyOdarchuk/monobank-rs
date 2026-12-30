//! What the SDK makes of answers the spec does not promise: blank values, `null` where a
//! list or a flag is expected, odd dates. The pure calls are read directly: both clients
//! run them.

#![allow(
    clippy::panic,
    clippy::unwrap_used,
    reason = "helpers outside #[test] functions: clippy.toml allows these only inside them"
)]

use monobank_business::payments::{PaymentReceiver, PaymentRequest, PreparedPayment};
use monobank_business::payslips::{
    Identification, PayslipAttribute, PayslipBatch, PayslipEmployee, PayslipImport, PayslipUpload,
    Period,
};
use monobank_business::salary::{
    NewSalaryContact, RecipientError, RecipientSearchResult, RegistryRecipient, RegistryReference,
    RegistryStatus, RegistryTypeAlias, SalaryContactId, SalaryContactPage, SalaryRecipient,
    SalaryRegistryBatch, SalaryRegistryBatchAccepted, SalaryRegistryCreated, SalaryRegistryId,
    SalaryRegistryRequest, SalaryRegistryType,
};
use monobank_business::statement::StatementItem;
use monobank_business::{AmountError, DailyBalance, DecimalAmount, Document, DocumentType};
use monobank_business::{
    Currency, Error, ExternalReference, Iban, IdempotencyKey, Inn, Money, PaymentId, calls,
};
use monobank_core::{Answer, Call, Headers, StatusCode};

const ID: &str = "123e4567-e89b-12d3-a456-426614174000";
const APPLIED: &str = "may have been done";

fn read<T>(call: Call<T>, body: &str) -> Result<T, Error> {
    let headers = Headers::new();
    call.finish(
        &Answer::new(StatusCode::OK, &headers, body.as_bytes()),
        None,
    )
}

fn from<T: serde::de::DeserializeOwned>(json: &str) -> T {
    serde_json::from_str(json).unwrap_or_else(|error| panic!("{json}: {error}"))
}

/// The text of the decode error that `body` must give.
fn refused<T: std::fmt::Debug>(call: Call<T>, body: &str) -> String {
    match read(call, body) {
        Err(error @ Error::Decode(_)) => error.to_string(),
        other => panic!("{body}: {other:?}"),
    }
}

fn key() -> IdempotencyKey {
    ID.parse().unwrap()
}

fn recipient() -> SalaryRecipient {
    SalaryRecipient::new(
        Inn::new("3096889974").into(),
        Iban::new("UA213223130000026007233566001"),
        Money::new(100, Currency::UAH),
    )
    .full_name("Петренко Петро Петрович")
}

fn january() -> Period {
    Period::new(2026, 1).unwrap()
}

fn employee(identification: &str) -> PayslipEmployee {
    PayslipEmployee::new(
        Identification::new(identification),
        vec![PayslipAttribute::new("Базова зарплата", "50000", 1)],
    )
}

fn day() -> jiff::civil::Date {
    jiff::civil::date(2026, 1, 1)
}

fn prepare() -> Call<PreparedPayment> {
    let payment = PaymentRequest::new(
        Iban::new("UA293220010000026000000000001"),
        PaymentReceiver::new(
            Iban::new("UA213223130000026007233566001"),
            "21133352",
            "ТОВ Приклад",
        ),
        "Оплата за рахунком 42, без ПДВ",
        Money::new(150_000, Currency::UAH),
    );
    calls::prepare_payment(&payment, &key()).unwrap()
}

fn create() -> Call<SalaryRegistryCreated> {
    let registry = SalaryRegistryRequest::new(
        "Зарплата",
        Iban::new("UA293220010000026000000000001"),
        RegistryTypeAlias::new("salary"),
        day(),
        day(),
        vec![recipient()],
    );
    calls::create_salary_registry(&registry, &key()).unwrap()
}

fn batch() -> Call<SalaryRegistryBatchAccepted> {
    let batch = SalaryRegistryBatch::new(
        RegistryReference::new("reg-1"),
        Iban::new("UA293220010000026000000000001"),
        RegistryTypeAlias::new("salary"),
        day(),
        day(),
        vec![recipient()],
    );
    calls::submit_salary_registry_batch(&batch, &key()).unwrap()
}

#[test]
fn a_created_object_without_a_usable_id_is_an_error_that_says_it_may_exist() {
    for body in [
        "",
        "{}",
        r#"{"id": null}"#,
        r#"{"id": ""}"#,
        r#"{"id": " "}"#,
        "{\"id\": \"\u{a0}\"}",
    ] {
        for text in [
            refused(prepare(), body),
            refused(create(), body),
            refused(batch(), body),
        ] {
            assert!(text.contains(APPLIED), "{body}: {text}");
        }
    }
    assert_eq!(
        read(prepare(), r#"{"id": "p1"}"#).unwrap().id.as_str(),
        "p1"
    );
    let body = format!(r#"{{"id": "{ID}"}}"#);
    assert_eq!(read(create(), &body).unwrap().id.as_str(), ID);
    assert_eq!(read(batch(), &body).unwrap().id.as_str(), ID);
}

#[test]
fn a_blank_state_is_a_decode_error() {
    for body in [r"{}", r#"{"state": ""}"#, r#"{"state": " "}"#] {
        let by_id = calls::payment_state(&PaymentId::new(ID)).unwrap();
        let by_reference =
            calls::payment_state_by_reference(&ExternalReference::new("invoice-42")).unwrap();
        for text in [refused(by_id, body), refused(by_reference, body)] {
            assert!(!text.contains(APPLIED), "{text}");
        }
    }
    for body in [r"{}", r#"{"status": ""}"#, r#"{"status": "\t"}"#] {
        let call = calls::salary_registry_status(&SalaryRegistryId::new(ID)).unwrap();
        refused(call, body);
    }
}

#[test]
fn null_lists_and_flags_read_as_missing() {
    let page: SalaryContactPage = from(r#"{"hasMore": false, "contacts": null}"#);
    assert!(page.contacts.is_empty());

    let failed = r#"{"period": "2026-01", "status": "LOADED", "failedEmployees": null,
        "batchStats": {"employeesInBatch": 1, "successInBatch": 1, "failedInBatch": 0},
        "overallStats": {"totalEmployees": 1, "totalSuccessEmployees": 1,
            "totalFailedEmployees": 0},
        "totalEmployees": 1, "totalSuccessEmployees": 1, "totalFailedEmployees": 0}"#;
    assert!(from::<PayslipUpload>(failed).failed_employees.is_empty());
    assert!(from::<PayslipImport>(failed).failed_employees.is_empty());

    let found: RecipientSearchResult = from(r#"{"registryState": "DONE", "recipients": null}"#);
    assert!(found.recipients.is_empty());
    let row: RegistryRecipient = from(r#"{"status": "FAILED", "errors": null}"#);
    assert!(row.errors.is_empty());
    assert_eq!(
        from::<RecipientError>(r#"{"description": null}"#).description,
        ""
    );

    let item: StatementItem = from(
        r#"{"id": "p1", "time": 1719472805, "amount": 1, "description": null,
            "reverse": null}"#,
    );
    assert_eq!(item.description, "");
    assert!(!item.reverse);

    let day: DailyBalance = from(r#"{"date": "2026-01-15", "balance": 1, "isFinal": null}"#);
    assert!(!day.is_final);

    let kind: SalaryRegistryType =
        from(r#"{"alias": "salary", "description": null, "additionalPurposeAllowed": null}"#);
    assert_eq!(kind.description, "");
    assert!(!kind.additional_purpose_allowed);
}

/// Money is never made up from a `null`.
#[test]
fn a_null_amount_is_not_read() {
    for body in [
        r#"{"id": "p1", "time": 1719472805, "amount": null}"#,
        r#"{"id": "p1", "time": 1719472805}"#,
    ] {
        assert!(
            serde_json::from_str::<StatementItem>(body).is_err(),
            "{body}"
        );
    }
    let day = r#"{"date": "2026-01-15", "balance": null}"#;
    assert!(serde_json::from_str::<DailyBalance>(day).is_err());
}

#[test]
fn an_odd_date_does_not_lose_the_answer_to_a_write() {
    let upload = |period: &str| {
        let body = format!(
            r#"{{"result": {{{period} "status": "LOADED",
            "batchStats": {{"employeesInBatch": 1, "successInBatch": 1, "failedInBatch": 0}},
            "overallStats": {{"totalEmployees": 1, "totalSuccessEmployees": 1,
                "totalFailedEmployees": 0}}}}}}"#
        );
        let batch = PayslipBatch::new(january(), vec![employee("3262002039")]);
        read(calls::upload_payslips(&batch).unwrap(), &body).unwrap()
    };
    let send = |period: &str| {
        let body = format!(r#"{{"result": {{{period} "status": "SENT", "employeesSent": 3}}}}"#);
        read(calls::send_payslips(january()).unwrap(), &body).unwrap()
    };
    assert_eq!(upload(r#""period": "2026-01","#).period, Some(january()));
    assert_eq!(send(r#""period": "2026-01","#).period, Some(january()));
    for odd in [
        "",
        r#""period": null,"#,
        r#""period": "","#,
        r#""period": "2026-13","#,
        r#""period": "2026-01-31","#,
        r#""period": 202601,"#,
        r#""period": {},"#,
    ] {
        assert_eq!(upload(odd).period, None, "{odd}");
        assert_eq!(send(odd).employees_sent, 3, "{odd}");
        assert_eq!(send(odd).period, None, "{odd}");
    }
}

#[test]
fn an_odd_date_does_not_lose_the_other_balances() {
    let days: Vec<DailyBalance> = from(
        r#"[{"date": "2025-13-40", "balance": 1}, {"date": 20260115, "balance": 2},
            {"date": null, "balance": 3}, {"balance": 4},
            {"date": "2026-01-15", "balance": 5}]"#,
    );
    let dates: Vec<_> = days.iter().map(|d| d.date).collect();
    assert_eq!(
        dates,
        [None, None, None, None, Some(jiff::civil::date(2026, 1, 15))]
    );
}

#[test]
fn a_period_of_a_date_has_the_years_of_the_parser() {
    for (year, month) in [(1, 1), (2026, 12), (9999, 12)] {
        let period = Period::try_from(jiff::civil::date(year, month, 1)).unwrap();
        assert_eq!(period, Period::new(year, month).unwrap());
    }
    for year in [0, -1, -9999] {
        let refused = Period::try_from(jiff::civil::date(year, 1, 1));
        assert!(matches!(refused, Err(Error::InvalidRequest(_))), "{year}");
    }
}

#[test]
fn a_finished_registry_includes_the_old_spellings() {
    // (status, finished, failed)
    for (status, finished, failed) in [
        ("SAVED", false, false),
        ("IN_PROGRESS", false, false),
        ("PREPARED", false, false),
        ("CHANGE_REQUIRED", false, false),
        ("FAILED", true, true),
        ("FAIL", true, true),
        ("SUCCEEDED", true, false),
        ("PAYMENTS_DONE", true, false),
        ("fail", false, false),
        ("NEW", false, false),
    ] {
        let status = RegistryStatus::from(status);
        assert_eq!(status.is_final(), finished, "{status:?}");
        assert_eq!(status.is_failed(), failed, "{status:?}");
    }
}

#[test]
fn a_currency_without_a_minor_unit_gives_no_money() {
    let amount: DecimalAmount = from("1.25");
    // ISO 4217 list one: "N.A." as the minor unit.
    for code in [
        955, 956, 957, 958, 959, 960, 961, 962, 963, 964, 965, 994, 999,
    ] {
        assert_eq!(
            amount.to_money(Currency::new(code)),
            Err(AmountError::UnknownCurrency(Currency::new(code))),
            "{code}"
        );
    }
    assert_eq!(
        amount.to_money(Currency::UAH),
        Ok(Money::new(125, Currency::UAH))
    );
}

/// The text of a refusal made before sending.
fn invalid<T>(result: Result<T, Error>) -> String {
    match result.map(|_| ()) {
        Err(error @ Error::InvalidRequest(_)) => error.to_string(),
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_refused_row_is_named_by_its_position() {
    let good = recipient;
    let bad = || {
        SalaryRecipient::new(
            Inn::new("3096889974").into(),
            Iban::new(" "),
            Money::new(100, Currency::UAH),
        )
        .full_name("Секрет")
    };
    let nameless = SalaryRecipient::new(
        Inn::new("3096889974").into(),
        Iban::new("UA213223130000026007233566001"),
        Money::new(100, Currency::UAH),
    );
    let create = |rows: Vec<SalaryRecipient>| {
        let registry = SalaryRegistryRequest::new(
            "Зарплата",
            Iban::new("UA293220010000026000000000001"),
            RegistryTypeAlias::new("salary"),
            day(),
            day(),
            rows,
        );
        invalid(calls::create_salary_registry(&registry, &key()))
    };
    assert!(create(vec![good(), bad()]).contains("recipient 2:"));
    assert!(create(vec![good(), good(), nameless]).contains("recipient 3:"));
    let batch = SalaryRegistryBatch::new(
        RegistryReference::new("reg-1"),
        Iban::new("UA293220010000026000000000001"),
        RegistryTypeAlias::new("salary"),
        day(),
        day(),
        vec![bad(), good()],
    );
    let text = invalid(calls::submit_salary_registry_batch(&batch, &key()));
    assert!(text.contains("recipient 1:"), "{text}");

    let ids = [SalaryContactId::new(ID), SalaryContactId::new("s3cret")];
    let text = invalid(calls::delete_salary_contacts(&ids));
    assert!(text.contains("id 2:") && !text.contains("s3cret"), "{text}");

    let upload = |rows: Vec<PayslipEmployee>| {
        invalid(calls::upload_payslips(&PayslipBatch::new(january(), rows)))
    };
    let long = "9".repeat(51);
    let line = |name: &str| PayslipAttribute::new(name, "1", 1);
    for text in [
        upload(vec![employee("1"), employee(" ")]),
        upload(vec![employee("1"), employee(&long)]),
        upload(vec![
            employee("1"),
            PayslipEmployee::new(Identification::new("s3cret"), vec![]),
        ]),
    ] {
        assert!(text.contains("employee 2:"), "{text}");
        assert!(!text.contains("999") && !text.contains("s3cret"), "{text}");
    }
    let text = upload(vec![PayslipEmployee::new(
        Identification::new("s3cret"),
        vec![line("a"), line("")],
    )]);
    assert!(text.contains("employee 1, line 2:"), "{text}");
    let ids = [Identification::new("1"), Identification::new("")];
    let text = invalid(calls::delete_payslips(january(), &ids));
    assert!(text.contains("identification 2:"), "{text}");
}

fn body<T>(call: Result<Call<T>, Error>) -> serde_json::Value {
    let call = call.unwrap();
    serde_json::from_slice(call.request().body_bytes().unwrap()).unwrap()
}

fn id_card(number: &str) -> Document {
    Document::new(DocumentType::IdCard, number)
}

/// `SalaryContactRequest` requires neither `inn` nor a document, and forbids neither.
#[test]
fn a_contact_may_have_a_tax_number_a_document_both_or_neither() {
    let send = |contact: &NewSalaryContact| body(calls::create_salary_contact(contact));
    let neither = NewSalaryContact::without_person("Петренко", "Петро");
    assert_eq!(
        send(&neither),
        serde_json::json!({"lastName": "Петренко", "firstName": "Петро"})
    );
    let both = neither
        .clone()
        .inn(Inn::new("3096889974"))
        .document(id_card("000123456"));
    assert_eq!(
        send(&both),
        serde_json::json!({"lastName": "Петренко", "firstName": "Петро",
            "inn": "3096889974", "documentType": "ID_CARD", "documentNumber": "000123456"})
    );
    for blank in [
        neither.clone().inn(Inn::new(" ")),
        neither.clone().document(id_card("")),
        neither.document(Document::new(DocumentType::from(""), "1")),
        NewSalaryContact::new("Петренко", "Петро", Inn::new("3096889974").into())
            .document(id_card(" ")),
    ] {
        invalid(calls::create_salary_contact(&blank));
    }
}

/// `SalaryRecipientModel` (one call) has no rule on `inn` and the document;
/// `SalaryRegistryBatchRecipientModel` wants one of the two, never both.
#[test]
fn only_a_batch_needs_exactly_one_of_tax_number_and_document() {
    let row = || {
        SalaryRecipient::without_person(
            Iban::new("UA213223130000026007233566001"),
            Money::new(100, Currency::UAH),
        )
        .full_name("Петренко Петро Петрович")
    };
    let both = row()
        .inn(Inn::new("3096889974"))
        .document(id_card("000123456"));
    for recipient in [row(), both] {
        let registry = SalaryRegistryRequest::new(
            "Зарплата",
            Iban::new("UA293220010000026000000000001"),
            RegistryTypeAlias::new("salary"),
            day(),
            day(),
            vec![recipient.clone()],
        );
        assert!(calls::create_salary_registry(&registry, &key()).is_ok());
        let batch = SalaryRegistryBatch::new(
            RegistryReference::new("reg-1"),
            Iban::new("UA293220010000026000000000001"),
            RegistryTypeAlias::new("salary"),
            day(),
            day(),
            vec![recipient],
        );
        let text = invalid(calls::submit_salary_registry_batch(&batch, &key()));
        assert!(text.contains("recipient 1:"), "{text}");
    }
}

#[test]
fn a_blank_registry_state_of_a_search_is_refused() {
    for body in [r#"{"registryState": ""}"#, r#"{"registryState": " "}"#] {
        assert!(
            serde_json::from_str::<RecipientSearchResult>(body).is_err(),
            "{body}"
        );
    }
}
