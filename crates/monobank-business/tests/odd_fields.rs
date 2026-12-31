//! Fields of an answer that are not what the spec says: what the answer cannot do without
//! is an error, anything else is absent and the rest of the answer stays.

#![allow(
    clippy::panic,
    clippy::unwrap_used,
    reason = "helpers outside #[test] functions: clippy.toml allows these only inside them"
)]

use monobank_business::payslips::{
    Identification, ImportStatus, PayslipImport, PayslipUpload, PayslipsSent, Period,
};
use monobank_business::salary::{
    RecipientSearch, RecipientSearchResult, RegistryReference, RegistryStatus, RegistryTypeAlias,
    SalaryContactPage, SalaryRecipient, SalaryRegistryBatch, SalaryRegistryBatchAccepted,
    SalaryRegistryCreated, SalaryRegistryId, SalaryRegistryRequest, SalaryRegistryType,
};
use monobank_business::statement::StatementItem;
use monobank_business::{
    AmountError, Currency, DailyBalance, Error, Iban, IdempotencyKey, Inn, Money, Page, calls,
};
use monobank_core::{Answer, Call, Headers, StatusCode};
use serde::de::DeserializeOwned;

const ID: &str = "123e4567-e89b-12d3-a456-426614174000";

/// JSON values that are no text, no time and no known state.
const ODD: [&str; 6] = ["5", "1.5", "true", "[]", "{}", "[7]"];

fn read<T>(call: Call<T>, body: &[u8]) -> Result<T, Error> {
    let headers = Headers::new();
    call.finish(&Answer::new(StatusCode::OK, &headers, body), None)
}

fn from<T: DeserializeOwned>(json: &str) -> T {
    serde_json::from_str(json).unwrap_or_else(|error| panic!("{json}: {error}"))
}

fn refused<T: DeserializeOwned>(json: &str) {
    assert!(serde_json::from_str::<T>(json).is_err(), "{json}");
}

fn rows() -> Vec<SalaryRecipient> {
    vec![
        SalaryRecipient::new(
            Inn::new("3096889974").into(),
            Iban::new("UA213223130000026007233566001"),
            Money::new(100, Currency::UAH),
        )
        .full_name("Петренко Петро Петрович"),
    ]
}

fn create() -> Call<SalaryRegistryCreated> {
    let day = jiff::civil::date(2026, 1, 1);
    let registry = SalaryRegistryRequest::new(
        "Зарплата",
        Iban::new("UA293220010000026000000000001"),
        RegistryTypeAlias::new("salary"),
        day,
        day,
        rows(),
    );
    let key: IdempotencyKey = ID.parse().unwrap();
    calls::create_salary_registry(&registry, &key).unwrap()
}

fn batch() -> Call<SalaryRegistryBatchAccepted> {
    let day = jiff::civil::date(2026, 1, 1);
    let batch = SalaryRegistryBatch::new(
        RegistryReference::new("reg-1"),
        Iban::new("UA293220010000026000000000001"),
        RegistryTypeAlias::new("salary"),
        day,
        day,
        rows(),
    );
    let key: IdempotencyKey = ID.parse().unwrap();
    calls::submit_salary_registry_batch(&batch, &key).unwrap()
}

#[test]
fn an_odd_side_field_does_not_lose_the_id_of_what_was_made() {
    for odd in ODD {
        let body = format!(
            r#"{{"id": "{ID}", "state": {odd}, "createTimestamp": {odd},
                "registryReference": {odd}}}"#
        );
        let created = read(create(), body.as_bytes()).unwrap();
        assert_eq!(created.id.as_str(), ID, "{odd}");
        assert_eq!((created.state, created.created_at), (None, None), "{odd}");
        let accepted = read(batch(), body.as_bytes()).unwrap();
        assert_eq!(accepted.id.as_str(), ID, "{odd}");
        assert_eq!(accepted.state, None, "{odd}");
        assert_eq!(accepted.created_at, None, "{odd}");
        assert_eq!(accepted.registry_reference, None, "{odd}");
    }
    // A blank state says as little as a missing one.
    let blank = format!(r#"{{"id": "{ID}", "state": " "}}"#);
    assert_eq!(read(create(), blank.as_bytes()).unwrap().state, None);
    assert_eq!(read(batch(), blank.as_bytes()).unwrap().state, None);
}

/// An answer that still cannot be read (the state comes twice) names the id it has.
#[test]
fn an_unreadable_answer_to_a_registry_names_its_id() {
    let body = format!(r#"{{"id": "{ID}", "state": "SAVED", "state": "SAVED"}}"#);
    let ids = [
        read(create(), body.as_bytes()).map(|_| ()),
        read(batch(), body.as_bytes()).map(|_| ()),
    ]
    .map(|answer| match answer {
        Err(Error::Decode(error)) => error.id().map(ToOwned::to_owned),
        other => panic!("{other:?}"),
    });
    assert_eq!(ids, [Some(ID.to_owned()), Some(ID.to_owned())]);
}

#[test]
fn a_payslip_is_a_pdf_or_an_error() {
    let call = || {
        calls::payslip_pdf(
            &Identification::new("3262002039"),
            Period::new(2026, 1).unwrap(),
        )
        .unwrap()
    };
    let pdf = b"%PDF-1.7\n%\xE2\xE3";
    assert_eq!(read(call(), pdf).unwrap(), pdf);
    for body in [
        "",
        " %PDF-1.7",
        "%PDF",
        "<html><body>Sign in</body></html>",
        r#"{"result": null}"#,
    ] {
        let answer = read(call(), body.as_bytes());
        assert!(matches!(answer, Err(Error::Decode(_))), "{body}");
    }
}

#[test]
fn a_list_that_did_not_come_is_not_an_empty_one() {
    let contacts = || calls::salary_contacts(Page::default()).unwrap();
    let search = || {
        let search = RecipientSearch::new(
            SalaryRegistryId::new(ID).into(),
            Inn::new("3096889974").into(),
        );
        calls::search_salary_registry_recipients(&search).unwrap()
    };
    let page = read(contacts(), br#"{"hasMore": false, "contacts": []}"#).unwrap();
    assert!(page.contacts.is_empty());
    let found = read(search(), br#"{"registryState": "DONE", "recipients": []}"#).unwrap();
    assert!(found.recipients.is_empty());
    for body in [
        "{}",
        r#"{"hasMore": false}"#,
        r#"{"hasMore": false, "contacts": null}"#,
        r#"{"hasMore": false, "contacts": {}}"#,
    ] {
        let answer = read(contacts(), body.as_bytes());
        assert!(matches!(answer, Err(Error::Decode(_))), "{body}");
    }
    for body in [
        r#"{"registryState": "DONE"}"#,
        r#"{"registryState": "DONE", "recipients": null}"#,
        r#"{"registryState": "DONE", "recipients": {}}"#,
    ] {
        let answer = read(search(), body.as_bytes());
        assert!(matches!(answer, Err(Error::Decode(_))), "{body}");
    }
}

/// What says whether the list goes on is never guessed.
#[test]
fn an_unreadable_has_more_is_an_error() {
    for odd in [r#""true""#, "1", "0", "[]"] {
        refused::<SalaryContactPage>(&format!(r#"{{"hasMore": {odd}, "contacts": []}}"#));
    }
}

#[test]
fn an_odd_optional_field_does_not_lose_the_answer() {
    for odd in ODD {
        let row: StatementItem = from(&format!(
            r#"{{"id": "p1", "time": 1719472805, "amount": -5, "description": {odd},
                "receiptId": {odd}, "counterIban": {odd}, "counterName": {odd},
                "status": {odd}, "ultimateDebit": {odd}}}"#
        ));
        assert_eq!((row.id.as_str(), row.amount), ("p1", -5));
        assert_eq!(row.description, "", "{odd}");
        assert_eq!(row.receipt_id, None, "{odd}");
        assert_eq!((row.counter_iban, row.counter_name), (None, None), "{odd}");
        assert_eq!(row.status, None, "{odd}");
        // An empty object or list may be a payer without a name and a code.
        let payer = row.ultimate_debit;
        assert!(
            payer.is_none_or(|payer| payer.name.is_none() && payer.id_code.is_none()),
            "{odd}"
        );

        let status: monobank_business::salary::SalaryRegistryStatus = from(&format!(
            r#"{{"status": "FAILED", "updatedAt": {odd}, "declineReason": {odd}}}"#
        ));
        assert_eq!(status.status, RegistryStatus::Failed);
        assert_eq!((status.updated_at, status.decline_reason), (None, None));

        let page: SalaryContactPage = from(&format!(
            r#"{{"hasMore": false, "contacts": [{{"id": "{ID}", "fullName": {odd}, "inn": {odd},
                "documentType": {odd}, "documentNumber": {odd}, "documentSeries": {odd},
                "iban": {odd}, "pan": {odd}}}]}}"#
        ));
        let contact = page.contacts.first().unwrap();
        assert_eq!(contact.id.as_str(), ID);
        assert_eq!((&contact.full_name, &contact.inn), (&None, &None), "{odd}");
        assert_eq!((&contact.iban, &contact.pan), (&None, &None), "{odd}");

        let found: RecipientSearchResult = from(&format!(
            r#"{{"registryState": "DONE", "recipients": [{{"status": "FAILED", "amount": 7,
                "fullName": {odd}, "receiptId": {odd}, "iban": {odd},
                "errors": [{{"description": {odd}}}]}}]}}"#
        ));
        let row = found.recipients.first().unwrap();
        assert_eq!((row.amount, &row.receipt_id), (Some(7), &None), "{odd}");
        assert_eq!(row.errors.len(), 1, "{odd}");

        let kind: SalaryRegistryType =
            from(&format!(r#"{{"alias": "salary", "description": {odd}}}"#));
        assert_eq!(kind.description, "", "{odd}");
    }
    let contact: monobank_business::salary::SalaryContact =
        from(&format!(r#"{{"id": "{ID}", "leClientID": "x"}}"#));
    assert_eq!(contact.le_client_id, None);
    let row = |field: &str| -> StatementItem {
        from(&format!(
            r#"{{"id": "p1", "time": 1719472805, "amount": -5, {field}}}"#
        ))
    };
    for odd in [r#""1719472805""#, "1.5", "99999999999999999", "{}"] {
        let row = row(&format!(r#""completedTime": {odd}"#));
        assert_eq!(row.completed_time, None, "{odd}");
    }
    assert_eq!(
        row(r#""completedTime": 1719577881"#)
            .completed_time
            .map(jiff::Timestamp::as_second),
        Some(1_719_577_881)
    );
    // A number is as good as its text for a code or your own id.
    assert_eq!(
        row(r#""counterEdrpou": 21133352"#)
            .counter_edrpou
            .as_deref(),
        Some("21133352")
    );
    assert_eq!(
        row(r#""externalReference": 1042"#)
            .external_reference
            .map(|reference| reference.to_string()),
        Some("1042".to_owned())
    );
    for odd in ["true", "{}", "[]"] {
        let row = row(&format!(
            r#""counterEdrpou": {odd}, "externalReference": {odd}"#
        ));
        assert_eq!((row.counter_edrpou, row.external_reference), (None, None));
    }
    // Unreadable is "not final": more may come.
    let day: DailyBalance = from(r#"{"date": "2026-01-15", "balance": 1, "isFinal": "yes"}"#);
    assert!(!day.is_final);
}

/// Money, ids and what a decision hangs on are never made up.
#[test]
fn what_decides_is_strict() {
    for odd in ODD {
        let row = |field: &str| {
            format!(r#"{{"id": "p1", "time": 1719472805, "amount": -5, {field}: {odd}}}"#)
        };
        if odd != "true" {
            refused::<StatementItem>(&row(r#""reverse""#));
        }
        refused::<StatementItem>(&format!(
            r#"{{"id": {odd}, "time": 1719472805, "amount": 1}}"#
        ));
        refused::<SalaryRegistryCreated>(&format!(r#"{{"id": {odd}}}"#));
    }
    for amount in ["1.5", r#""5""#, "true"] {
        refused::<StatementItem>(&format!(
            r#"{{"id": "p1", "time": 1719472805, "amount": {amount}}}"#
        ));
        refused::<RecipientSearchResult>(&format!(
            r#"{{"registryState": "DONE", "recipients": [{{"status": "DONE", "amount": {amount}}}]}}"#
        ));
    }
    for status in [r#""""#, r#"" ""#, "5", "null"] {
        refused::<RecipientSearchResult>(&format!(
            r#"{{"registryState": "DONE", "recipients": [{{"status": {status}}}]}}"#
        ));
        refused::<PayslipImport>(&format!(
            r#"{{"period": "2026-01", "status": {status}, "totalEmployees": 1,
                "totalSuccessEmployees": 1, "totalFailedEmployees": 0}}"#
        ));
        refused::<SalaryRegistryType>(&format!(r#"{{"alias": {status}}}"#));
        refused::<PayslipsSent>(&format!(
            r#"{{"period": "2026-01", "status": {status}, "employeesSent": 1}}"#
        ));
        refused::<PayslipUpload>(&format!(
            r#"{{"period": "2026-01", "status": {status},
                "batchStats": {{"employeesInBatch": 1, "successInBatch": 1, "failedInBatch": 0}},
                "overallStats": {{"totalEmployees": 1, "totalSuccessEmployees": 1,
                    "totalFailedEmployees": 0}}}}"#
        ));
    }
}

/// The payslips are sent by then: a count that did not come does not say otherwise.
#[test]
fn a_send_without_a_count_is_a_send() {
    for count in [
        "",
        r#", "employeesSent": null"#,
        r#", "employeesSent": "x""#,
    ] {
        let sent: PayslipsSent = from(&format!(
            r#"{{"period": "2026-01", "status": "SENT"{count}}}"#
        ));
        assert_eq!(sent.status, ImportStatus::Sent, "{count}");
    }
}

/// A registry that was made without a word of its state: the id is what must not be lost.
#[test]
fn an_answer_with_an_id_and_no_state_is_read() {
    let body = format!(r#"{{"id": "{ID}"}}"#);
    let created = read(create(), body.as_bytes()).unwrap();
    assert_eq!((created.id.as_str(), created.state), (ID, None));
    let accepted = read(batch(), body.as_bytes()).unwrap();
    assert_eq!((accepted.id.as_str(), accepted.state), (ID, None));
}

/// A blank code or reference of a row did not come.
#[test]
fn a_blank_code_of_a_statement_row_is_absent() {
    for blank in [r#""""#, r#"" ""#] {
        let row: StatementItem = from(&format!(
            r#"{{"id": "p1", "time": 1719472805, "amount": -5,
                "counterEdrpou": {blank}, "externalReference": {blank}}}"#
        ));
        assert_eq!((row.counter_edrpou, row.external_reference), (None, None));
    }
}

/// A code is a number from 1 to 999: a row with any other keeps the rest.
#[test]
fn a_currency_that_is_no_code_loses_only_itself() {
    for (code, want) in [
        ("1", Currency::new(1)),
        ("999", Currency::new(999)),
        (r#""036""#, Some(Currency::AUD)),
        (r#""UAH""#, Some(Currency::UAH)),
        ("0", None),
        ("1000", None),
        ("65535", None),
        ("-980", None),
        ("9.8e2", None),
        ("null", None),
        (r#""0""#, None),
        (r#""000""#, None),
        (r#""1000""#, None),
    ] {
        let account = format!(
            r#"{{"iban":"UA293220010000026000000000001","balance":1.5,"currency":{code}}}"#
        );
        let sound = account.replace(&format!(r#""currency":{code}"#), r#""currency":980"#);
        let list = format!("[{account},{sound}]");
        let accounts = read(calls::accounts().unwrap(), list.as_bytes()).unwrap();
        assert_eq!(accounts[0].currency, want, "{code}");
        assert_eq!(accounts[0].balance.as_str(), "1.5");
        if want.is_none() {
            assert_eq!(accounts[0].balance_money(), Err(AmountError::NoCurrency));
        }
        assert_eq!(
            accounts[1].balance_money(),
            Ok(Money::new(150, Currency::UAH))
        );

        let row = format!(r#"{{"id":"p","time":1,"amount":5,"currencyCode":{code}}}"#);
        let row: StatementItem = from(&row);
        assert_eq!(row.currency_code, want, "{code}");
        assert_eq!(row.amount(), want.map(|c| Money::new(5, c)), "{code}");
    }
}
