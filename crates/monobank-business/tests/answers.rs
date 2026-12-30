//! What the SDK makes of answers the spec does not promise: blank values, `null` where a
//! list or a flag is expected, odd dates. The pure calls are read directly: both clients
//! run them.

use monobank_business::DailyBalance;
use monobank_business::payments::{PaymentReceiver, PaymentRequest, PreparedPayment};
use monobank_business::payslips::{PayslipImport, PayslipUpload};
use monobank_business::salary::{
    RecipientError, RecipientSearchResult, RegistryRecipient, RegistryReference, RegistryTypeAlias,
    SalaryContactPage, SalaryRecipient, SalaryRegistryBatch, SalaryRegistryBatchAccepted,
    SalaryRegistryCreated, SalaryRegistryId, SalaryRegistryRequest, SalaryRegistryType,
};
use monobank_business::statement::StatementItem;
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
