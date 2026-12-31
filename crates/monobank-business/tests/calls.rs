//! The pure `calls` layer: what each call would send, checked against corp-api's spec
//! (1.0.2), and answers built from the spec's examples read by its parse step. No
//! server: the async client runs the same calls (`tests/accounts.rs`, `salary.rs` and
//! `payslips.rs` check it against a mock server).

#![allow(
    clippy::unwrap_used,
    reason = "helpers outside #[test] functions: clippy.toml allows unwrap only inside them"
)]

use jiff::civil::date;
use monobank_business::payments::{PaymentReceiver, PaymentRequest};
use monobank_business::payslips::{
    Identification, PayslipAttribute, PayslipBatch, PayslipEmployee, Period,
};
use monobank_business::salary::{
    NewSalaryContact, RecipientSearch, RegistryReference, RegistryTypeAlias, SalaryContactId,
    SalaryRecipient, SalaryRegistryBatch, SalaryRegistryId, SalaryRegistryRequest,
};
use monobank_business::statement::{PaymentLookup, StatementDirection, StatementQuery};
#[cfg(feature = "std")]
use monobank_business::webhooks::WebhookSettings;
use monobank_business::{
    Currency, Error, ExternalReference, Iban, IdempotencyKey, Inn, Money, Page, PaymentId,
    Timestamp, calls,
};
use monobank_core::{Answer, Call, Headers, Method, StatusCode};
use serde_json::{Value, json};

const IBAN: &str = "UA293220010000026002700000002";
const ACCOUNT_EXAMPLE: &str =
    r#"{"iban": "UA293220010000026002700000002", "currency": 980, "balance": 42.0}"#;
const STATEMENT_EXAMPLE: &str = r#"[{"id": "ea4f9218-d134-431a-9169-88acab4454c9", "time": 1719472805, "amount": 12345, "currencyCode": "980", "status": "DONE"}]"#;
const KEY: &str = "123e4567-e89b-12d3-a456-426614174000";

/// An answer with `status` and `body`, read by `call`.
fn finish_with<T>(call: Call<T>, status: StatusCode, body: &str) -> monobank_business::Result<T> {
    let headers = Headers::new();
    call.finish(&Answer::new(status, &headers, body.as_bytes()), None)
}

fn finish<T>(call: Call<T>, body: &str) -> monobank_business::Result<T> {
    finish_with(call, StatusCode::OK, body)
}

fn body_json<T>(call: &Call<T>) -> Value {
    serde_json::from_slice(call.request().body_bytes().unwrap()).unwrap()
}

fn header<T>(call: &Call<T>, name: &str) -> Option<String> {
    call.request().headers().get_str(name).map(str::to_owned)
}

/// Method, path with query, and the path template errors carry.
fn assert_request<T>(call: &Call<T>, method: Method, path_and_query: &str, route: &str) {
    let request = call.request();
    assert_eq!(*request.method(), method);
    assert_eq!(request.path_and_query().unwrap(), path_and_query);
    assert_eq!(request.route(), route);
}

/// A GET with no body and no header of its own: `X-Token` comes from the front-end.
fn assert_plain_get<T>(call: &Call<T>, path_and_query: &str, route: &str) {
    assert_request(call, Method::GET, path_and_query, route);
    assert!(call.request().body_bytes().is_none());
    assert!(call.request().headers().is_empty());
    assert!(call.request().is_replay_safe());
}

fn invalid<T>(result: &monobank_business::Result<T>) -> bool {
    matches!(result, Err(Error::InvalidRequest(_)))
}

fn uah(minor: i64) -> Money {
    Money::new(minor, Currency::UAH)
}

#[test]
fn accounts_calls() {
    let call = calls::accounts().unwrap();
    assert_plain_get(&call, "/ext/v1/accounts", "/ext/v1/accounts");
    let accounts = finish(call, &format!("[{ACCOUNT_EXAMPLE}]")).unwrap();
    assert_eq!(accounts[0].iban.as_str(), IBAN);
    assert_eq!(accounts[0].balance.as_str(), "42.0");

    let call = calls::account(&Iban::new(IBAN)).unwrap();
    assert_plain_get(
        &call,
        &format!("/ext/v1/accounts/{IBAN}"),
        "/ext/v1/accounts/{IBAN}",
    );
    assert_eq!(
        finish(call, ACCOUNT_EXAMPLE).unwrap().currency,
        Some(Currency::UAH)
    );
    assert!(invalid(&calls::account(&Iban::new(""))));

    let call =
        calls::account_balances(&Iban::new(IBAN), date(2025, 1, 1), date(2025, 1, 31)).unwrap();
    assert_plain_get(
        &call,
        &format!("/ext/v1/accounts/{IBAN}/balances?dateFrom=2025-01-01&dateTo=2025-01-31"),
        "/ext/v1/accounts/{iban}/balances",
    );
    let days = finish(
        call,
        r#"[{"date": "2025-01-01", "balance": 1234.56, "isFinal": true}]"#,
    )
    .unwrap();
    assert_eq!(days[0].balance.as_str(), "1234.56");
    assert!(invalid(&calls::account_balances(
        &Iban::new(IBAN),
        date(2025, 1, 2),
        date(2025, 1, 1)
    )));
}

#[test]
fn statement_calls() {
    let from = Timestamp::from_second(1_719_000_000).unwrap();
    let to = Timestamp::from_second(1_719_500_000).unwrap();
    let query = StatementQuery::since(from)
        .to(to)
        .limit(500)
        .direction(StatementDirection::Up);
    let call = calls::statement(&Iban::new(IBAN), &query).unwrap();
    assert_plain_get(
        &call,
        &format!("/ext/v1/statement/{IBAN}/1719000000/1719500000?direction=UP&limit=500"),
        "/ext/v1/statement/{account}/{from}/{to}",
    );
    let rows = finish(call, STATEMENT_EXAMPLE).unwrap();
    assert_eq!(rows[0].time.as_second(), 1_719_472_805);

    let call = calls::statement(&Iban::new(IBAN), &StatementQuery::since(from)).unwrap();
    assert_plain_get(
        &call,
        &format!("/ext/v1/statement/{IBAN}/1719000000"),
        "/ext/v1/statement/{account}/{from}",
    );
    // The bank refuses `from == to` (go-monobank-sdk's B8).
    assert!(invalid(&calls::statement(
        &Iban::new(IBAN),
        &StatementQuery::since(from).to(from)
    )));
    assert!(invalid(&calls::statement(
        &Iban::new(IBAN),
        &StatementQuery::since(from).limit(501)
    )));

    let call =
        calls::statement_payment(&PaymentLookup::Id(PaymentId::new("ea4f9218-d134"))).unwrap();
    assert_plain_get(
        &call,
        "/ext/v1/statement?id=ea4f9218-d134",
        "/ext/v1/statement",
    );
    let call = calls::statement_payment(&PaymentLookup::ExternalReference(ExternalReference::new(
        "invoice-42",
    )))
    .unwrap();
    assert_plain_get(
        &call,
        "/ext/v1/statement?externalReference=invoice-42",
        "/ext/v1/statement",
    );
    assert!(invalid(&calls::statement_payment(&PaymentLookup::Id(
        PaymentId::new("")
    ))));
}

#[test]
fn payment_calls() {
    let payment = PaymentRequest::new(
        Iban::new("UA293220010000026000000000001"),
        PaymentReceiver::new(
            Iban::new("UA213223130000026007233566001"),
            "21133352",
            "ТОВ \"Приклад\"",
        ),
        "Оплата за рахунком 42, без ПДВ",
        uah(150_000),
    );
    let key: IdempotencyKey = KEY.parse().unwrap();
    let call = calls::prepare_payment(&payment, &key).unwrap();
    assert_request(
        &call,
        Method::POST,
        "/ext/v1/payment/prepare",
        "/ext/v1/payment/prepare",
    );
    assert_eq!(header(&call, "idempotency-key").as_deref(), Some(KEY));
    assert_eq!(
        header(&call, "content-type").as_deref(),
        Some("application/json")
    );
    // With its key the payment may be sent again.
    assert!(call.request().is_replay_safe());
    assert_eq!(
        body_json(&call),
        json!({
            "senderIban": "UA293220010000026000000000001",
            "receiver": {
                "iban": "UA213223130000026007233566001",
                "edrpou": "21133352",
                "name": "ТОВ \"Приклад\""
            },
            "destination": "Оплата за рахунком 42, без ПДВ",
            "amount": 150000,
            // The spec types it as a string.
            "currency": "980"
        })
    );
    let prepared = finish(call, r#"{"id": "ea4f9218-d134-431a-9169-88acab4454c9"}"#).unwrap();
    assert_eq!(prepared.id.as_str(), "ea4f9218-d134-431a-9169-88acab4454c9");
    let dollars = PaymentRequest::new(
        Iban::new("UA293220010000026000000000001"),
        PaymentReceiver::new(
            Iban::new("UA213223130000026007233566001"),
            "21133352",
            "ТОВ",
        ),
        "Оплата за рахунком 42",
        Money::new(100, Currency::USD),
    );
    assert!(invalid(&calls::prepare_payment(&dollars, &key)));

    let call = calls::payment_state(&PaymentId::new("p-1")).unwrap();
    assert_plain_get(
        &call,
        "/ext/v1/payment/p-1/state",
        "/ext/v1/payment/{id}/state",
    );
    assert!(invalid(&calls::payment_state(&PaymentId::new(""))));
    let call = calls::payment_state_by_reference(&ExternalReference::new("invoice-42")).unwrap();
    assert_plain_get(
        &call,
        "/ext/v1/payment/state?externalReference=invoice-42",
        "/ext/v1/payment/state",
    );
}

#[test]
fn salary_contact_calls() {
    let call = calls::salary_contacts(Page::new(50, 100)).unwrap();
    assert_plain_get(
        &call,
        "/ext/v1/salary-contacts?limit=50&offset=100",
        "/ext/v1/salary-contacts",
    );
    assert!(invalid(&calls::salary_contacts(Page::new(501, 0))));
    let call = calls::search_salary_contacts("Петренко", Page::new(10, 0)).unwrap();
    assert_request(
        &call,
        Method::GET,
        "/ext/v1/salary-contacts/search?query=%D0%9F%D0%B5%D1%82%D1%80%D0%B5%D0%BD%D0%BA%D0%BE&limit=10&offset=0",
        "/ext/v1/salary-contacts/search",
    );

    let id = SalaryContactId::new(KEY);
    let call = calls::salary_contact(&id).unwrap();
    assert_plain_get(
        &call,
        &format!("/ext/v1/salary-contacts/{KEY}"),
        "/ext/v1/salary-contacts/{id}",
    );

    let contact = NewSalaryContact::new(Inn::new("3096889974").into())
        .last_name("Петренко")
        .first_name("Петро")
        .iban(Iban::new("UA213223130000026007233566001"));
    let call = calls::create_salary_contact(&contact).unwrap();
    assert_request(
        &call,
        Method::POST,
        "/ext/v1/salary-contacts",
        "/ext/v1/salary-contacts",
    );
    assert_eq!(
        header(&call, "content-type").as_deref(),
        Some("application/json")
    );
    // A new contact without a key is sent once.
    assert!(!call.request().is_replay_safe());
    assert_eq!(body_json(&call)["lastName"], "Петренко");
    // The spec documents the answer as `{}`; any body of a success is fine.
    finish(call, "{}").unwrap();

    let call = calls::delete_salary_contact(&id).unwrap();
    assert_request(
        &call,
        Method::DELETE,
        &format!("/ext/v1/salary-contacts/{KEY}"),
        "/ext/v1/salary-contacts/{id}",
    );
    finish(call, "").unwrap();
    let call = calls::delete_salary_contacts(&[id]).unwrap();
    assert_request(
        &call,
        Method::DELETE,
        "/ext/v1/salary-contacts/batch",
        "/ext/v1/salary-contacts/batch",
    );
    assert_eq!(body_json(&call), json!({"ids": [KEY]}));
    assert!(invalid(&calls::delete_salary_contacts(&[])));
}

#[test]
fn salary_registry_calls() {
    let recipient = SalaryRecipient::new(
        Inn::new("3096889974").into(),
        Iban::new("UA213223130000026007233566001"),
        uah(1_100_000),
    )
    // A registry made in one call needs each recipient's full name.
    .full_name("Петренко Петро Петрович");
    let key: IdempotencyKey = KEY.parse().unwrap();

    let call = calls::salary_registry_types().unwrap();
    assert_plain_get(
        &call,
        "/ext/v1/payments/salary/registries/types",
        "/ext/v1/payments/salary/registries/types",
    );
    let call = calls::salary_registry_status(&SalaryRegistryId::new(KEY)).unwrap();
    assert_plain_get(
        &call,
        &format!("/ext/v1/payments/salary/registries/{KEY}/status"),
        "/ext/v1/payments/salary/registries/{id}/status",
    );

    let registry = SalaryRegistryRequest::new(
        "Заробітна плата за серпень 2025",
        Iban::new("UA293220010000026000000000001"),
        RegistryTypeAlias::new("SALARY_ADVANCE"),
        date(2025, 8, 1),
        date(2025, 8, 31),
        vec![recipient.clone()],
    );
    let call = calls::create_salary_registry(&registry, &key).unwrap();
    assert_request(
        &call,
        Method::POST,
        "/ext/v1/payments/salary/registries",
        "/ext/v1/payments/salary/registries",
    );
    assert_eq!(header(&call, "idempotency-key").as_deref(), Some(KEY));
    assert!(call.request().is_replay_safe());
    // The registry endpoints type the key as a UUID.
    let order_key: IdempotencyKey = "order-1042".parse().unwrap();
    assert!(invalid(&calls::create_salary_registry(
        &registry, &order_key
    )));

    let reference = RegistryReference::new("salary-2026-09-acme-001");
    let batch = SalaryRegistryBatch::new(
        reference.clone(),
        Iban::new("UA293220010000026000000000001"),
        RegistryTypeAlias::new("SALARY_ADVANCE"),
        date(2026, 9, 1),
        date(2026, 9, 30),
        vec![recipient],
    );
    let call = calls::submit_salary_registry_batch(&batch, &key).unwrap();
    assert_request(
        &call,
        Method::POST,
        "/ext/v2/payments/salary/registries",
        "/ext/v2/payments/salary/registries",
    );
    assert_eq!(header(&call, "idempotency-key").as_deref(), Some(KEY));

    let call = calls::finalize_salary_registry(&reference).unwrap();
    assert_request(
        &call,
        Method::POST,
        "/ext/v2/payments/salary/registries/finalize",
        "/ext/v2/payments/salary/registries/finalize",
    );
    assert!(!call.request().is_replay_safe());
    assert_eq!(
        body_json(&call),
        json!({"registryReference": "salary-2026-09-acme-001"})
    );
    finish(call, "").unwrap();

    let search = RecipientSearch::new(
        SalaryRegistryId::new(KEY).into(),
        Inn::new("3096889974").into(),
    );
    let call = calls::search_salary_registry_recipients(&search).unwrap();
    assert_request(
        &call,
        Method::POST,
        "/ext/v2/payments/salary/registries/recipients/search",
        "/ext/v2/payments/salary/registries/recipients/search",
    );
    // A POST that only reads: repeated like a GET.
    assert!(call.request().is_replay_safe());
}

#[test]
fn payslip_calls() {
    let january = Period::new(2026, 1).unwrap();
    let batch = PayslipBatch::new(
        january,
        vec![PayslipEmployee::new(
            Identification::new("3262002039"),
            vec![PayslipAttribute::new("Премія", 1).value("10000")],
        )],
    );
    let call = calls::upload_payslips(&batch).unwrap();
    assert_request(
        &call,
        Method::POST,
        "/ext/v1/payslips/batch",
        "/ext/v1/payslips/batch",
    );
    assert_eq!(body_json(&call)["period"], "2026-01");
    // The answer comes wrapped in `result`.
    let upload = finish(
        call,
        r#"{"result": {"period": "2026-01", "status": "LOADED",
 "batchStats": {"employeesInBatch": 1, "successInBatch": 1, "failedInBatch": 0},
 "overallStats": {"totalEmployees": 1, "totalSuccessEmployees": 1, "totalFailedEmployees": 0},
 "failedEmployees": [], "createdAt": "2026-01-15T10:30:00Z", "updatedAt": "2026-01-15T10:35:00Z"}}"#,
    )
    .unwrap();
    assert_eq!(upload.period, Some(january));

    let call = calls::delete_payslips(january, &[Identification::new("3262002039")]).unwrap();
    assert_request(
        &call,
        Method::DELETE,
        "/ext/v1/payslips/batch",
        "/ext/v1/payslips/batch",
    );
    // The spec answers 204.
    assert!(call.request().expects(StatusCode::NO_CONTENT));
    finish_with(call, StatusCode::NO_CONTENT, "").unwrap();
    assert!(invalid(&calls::delete_payslips(january, &[])));

    let call = calls::payslip_import_status(january).unwrap();
    assert_plain_get(
        &call,
        "/ext/v1/payslip-imports/status?period=2026-01",
        "/ext/v1/payslip-imports/status",
    );
    let call = calls::delete_payslip_import(january).unwrap();
    assert_request(
        &call,
        Method::DELETE,
        "/ext/v1/payslip-imports?period=2026-01",
        "/ext/v1/payslip-imports",
    );
    assert!(call.request().expects(StatusCode::NO_CONTENT));
    let call = calls::send_payslips(january).unwrap();
    assert_request(
        &call,
        Method::POST,
        "/ext/v1/payslip-imports/send?period=2026-01",
        "/ext/v1/payslip-imports/send",
    );

    let call = calls::payslip_pdf(&Identification::new("3262002039"), january).unwrap();
    assert_request(
        &call,
        Method::GET,
        "/ext/v1/payslips/pdf?identification=3262002039&period=2026-01",
        "/ext/v1/payslips/pdf",
    );
    assert_eq!(header(&call, "accept").as_deref(), Some("application/pdf"));
    // The body as it came.
    assert_eq!(finish(call, "%PDF-1.7").unwrap(), b"%PDF-1.7");
    assert!(invalid(&calls::payslip_pdf(
        &Identification::new(""),
        january
    )));
}

#[test]
#[cfg(feature = "std")]
fn save_webhook_call() {
    let settings = WebhookSettings::new("client-id")
        .token_secret(monobank_business::Secret::new("token-secret"))
        .signing_secret(monobank_business::Secret::new("signing-secret"))
        .token_url("https://api.company.example/webhooks/token")
        .hook_url("https://api.company.example/webhooks/payments");
    let call = calls::save_webhook(&settings).unwrap();
    assert_request(&call, Method::POST, "/ext/v1/webhooks", "/ext/v1/webhooks");
    assert_eq!(
        header(&call, "content-type").as_deref(),
        Some("application/json")
    );
    assert!(!call.request().is_replay_safe());
    // `login` is the `client_id` the company's token endpoint takes (`WebhookRequest`).
    assert_eq!(body_json(&call)["login"], "client-id");
    finish(call, "").unwrap();
}

#[test]
fn the_pager_walks_with_the_statement_call() {
    let now = Timestamp::from_second(1_767_225_600).unwrap();
    let from = Timestamp::from_second(1_767_000_000).unwrap();
    let mut pager = calls::StatementPager::new(&Iban::new(IBAN), from, None, now).unwrap();
    let call = pager.next_call().unwrap().unwrap();
    // One second more before the period: whether the bank includes the bounds is unknown.
    // The one after it is yet to come (the period ends now), so it is not asked for.
    assert_plain_get(
        &call,
        &format!("/ext/v1/statement/{IBAN}/1766999999/1767225600?limit=500"),
        "/ext/v1/statement/{account}/{from}/{to}",
    );
    let answer = finish(
        call,
        r#"[{"id": "a", "time": 1767100000, "amount": 1, "currencyCode": "980", "status": "DONE"}]"#,
    )
    .unwrap();
    let rows = pager.take(answer).unwrap();
    assert_eq!(rows.len(), 1);
    assert!(pager.next_call().is_none());

    assert!(invalid(&calls::StatementPager::new(
        &Iban::new(""),
        from,
        None,
        now
    )));
    assert!(invalid(&calls::StatementPager::new(
        &Iban::new(IBAN),
        now,
        Some(from),
        now
    )));
}

#[test]
fn remaining_is_optional_and_belongs_to_the_successful_answer() {
    for (values, expected) in [
        (vec!["0"], Some(0)),
        (vec!["4999"], Some(4999)),
        (vec![], None),
        (vec![""], None),
        (vec!["-1"], None),
        (vec!["+1"], None),
        (vec!["1", "2"], None),
        (vec!["18446744073709551616"], None),
    ] {
        let mut headers = Headers::new();
        for value in values {
            headers.append("X-Rate-Limit-Remaining", value);
        }
        let call = calls::with_metadata(calls::accounts().unwrap());
        let response = call
            .finish(&Answer::new(StatusCode::OK, &headers, b"[]"), None)
            .unwrap();
        assert!(response.value.is_empty());
        assert_eq!(response.rate_limit_remaining, expected);
        assert_eq!(response.clone(), response);
    }
    let call = calls::with_metadata(calls::accounts().unwrap());
    assert!(matches!(
        finish_with(call, StatusCode::FORBIDDEN, "{}"),
        Err(Error::Api(_))
    ));
    let call = calls::with_metadata(calls::accounts().unwrap());
    assert!(matches!(finish(call, "{"), Err(Error::Decode(_))));
}

/// No body is documented, so a 204 is a success as a 200 is.
#[cfg(feature = "std")] // `save_webhook`
#[test]
fn the_calls_without_an_answer_take_200_and_204() {
    let contact = NewSalaryContact::new(Inn::new("3096889974").into())
        .last_name("Петренко")
        .first_name("Петро");
    let id = SalaryContactId::new("fa4a8249-336e-4e6d-9b85-79bc8be62377");
    let period = Period::new(2026, 1).unwrap();
    let webhook = WebhookSettings::new("login")
        .token_secret(monobank_business::Secret::new("token-secret"))
        .signing_secret(monobank_business::Secret::new("signing-secret"))
        .token_url("https://example.com/token")
        .hook_url("https://example.com/hook");
    for status in [StatusCode::OK, StatusCode::NO_CONTENT] {
        for call in [
            calls::create_salary_contact(&contact),
            calls::delete_salary_contact(&id),
            calls::delete_salary_contacts(std::slice::from_ref(&id)),
            calls::finalize_salary_registry(&RegistryReference::new("r")),
            calls::delete_payslips(period, &[Identification::new("e")]),
            calls::delete_payslip_import(period),
            calls::save_webhook(&webhook),
        ] {
            finish_with(call.unwrap(), status, "").unwrap();
        }
    }
}
