//! The blocking client against the same mock server as the async one: for every
//! endpoint, the same request (method, path, query, the headers the SDK sets, body) and
//! the same result. The answers are the examples the async tests decode.

#![cfg(all(feature = "blocking", feature = "tokio"))]
#![allow(
    clippy::unwrap_used,
    reason = "helpers outside #[test] functions: clippy.toml allows unwrap only inside them"
)]

mod support;

use futures_util::TryStreamExt;
use jiff::civil::date;
use monobank_business::payments::{PaymentReceiver, PaymentRequest};
use monobank_business::payslips::{
    Identification, PayslipAttribute, PayslipBatch, PayslipEmployee, Period,
};
use monobank_business::salary::{
    NewSalaryContact, RecipientSearch, RegistryReference, RegistryTypeAlias, SalaryContactId,
    SalaryRecipient, SalaryRegistryBatch, SalaryRegistryId, SalaryRegistryRequest,
};
use monobank_business::statement::{PaymentLookup, StatementQuery};
use monobank_business::webhooks::WebhookSettings;
use monobank_business::{
    Currency, Error, ExternalReference, Iban, IdempotencyKey, Inn, Money, Page, PaymentId,
    RetryPolicy, Secret, Timestamp, blocking,
};
use support::{TOKEN, mount, setup};
use wiremock::{MockServer, Request};

const IBAN: &str = "UA293220010000026002700000002";
const ID: &str = "123e4567-e89b-12d3-a456-426614174000";
const ACCOUNT: &str =
    r#"{"iban": "UA293220010000026002700000002", "currency": 980, "balance": 42.0}"#;
const ROW: &str = r#"{"id": "ea4f9218-d134-431a-9169-88acab4454c9", "time": 1719472805,
    "amount": 12345, "currencyCode": "980", "status": "DONE"}"#;
const CONTACT: &str = r#"{"id": "123e4567-e89b-12d3-a456-426614174000", "leClientID": 12345678,
    "fullName": "Петренко Петро Петрович", "inn": "3096889974",
    "iban": "UA213223130000026007233566001", "pan": "4444****18"}"#;

fn uah(minor: i64) -> Money {
    Money::new(minor, Currency::UAH)
}

fn key() -> IdempotencyKey {
    ID.parse().unwrap()
}

fn january() -> Period {
    Period::new(2026, 1).unwrap()
}

fn recipient() -> SalaryRecipient {
    SalaryRecipient::new(
        Inn::new("3096889974").into(),
        Iban::new("UA213223130000026007233566001"),
        uah(1_100_000),
    )
    .full_name("Петренко Петро Петрович")
}

fn payment() -> PaymentRequest {
    PaymentRequest::new(
        Iban::new("UA293220010000026000000000001"),
        PaymentReceiver::new(
            Iban::new("UA213223130000026007233566001"),
            "21133352",
            "ТОВ Приклад",
        ),
        "Оплата за рахунком 42, без ПДВ",
        uah(150_000),
    )
}

fn blocking_on(server: &MockServer) -> blocking::Client {
    blocking::Client::builder(TOKEN)
        .base_url(server.uri())
        .retry(RetryPolicy::none())
        .build()
        .unwrap()
}

/// What the SDK decides about a request: everything but the headers of the HTTP
/// library (connection, length, host).
fn sent(request: &Request) -> (String, String, Vec<(String, String)>, Vec<u8>) {
    let mut headers: Vec<(String, String)> = request
        .headers
        .iter()
        .filter(|(name, _)| {
            let name = name.as_str();
            name.starts_with("x-")
                || matches!(
                    name,
                    "accept" | "content-type" | "idempotency-key" | "user-agent"
                )
        })
        .map(|(name, value)| (name.to_string(), value.to_str().unwrap().to_owned()))
        .collect();
    headers.sort();
    let url = request.url.as_str();
    let path = url
        .find(request.url.path())
        .map_or(url, |start| &url[start..]);
    (
        request.method.to_string(),
        path.to_owned(),
        headers,
        request.body.clone(),
    )
}

/// One test per endpoint: `$call` (a method call on `$c`) through the async client,
/// then through the blocking one, against `$verb $route` answering `$answer`.
macro_rules! same_on_both {
    ($name:ident: $verb:literal $route:expr => $answer:expr, |$c:ident| $call:expr) => {
        #[tokio::test(flavor = "multi_thread")]
        async fn $name() {
            let (server, client) = setup().await;
            let route: &str = &$route;
            mount(&server, $verb, route, 200, $answer).await;
            let asynchronous = {
                let $c = &client;
                $call.await
            };
            let blocking_client = blocking_on(&server);
            let blocking = tokio::task::spawn_blocking(move || {
                let $c = &blocking_client;
                $call
            })
            .await
            .unwrap();
            assert!(asynchronous.is_ok(), "{asynchronous:?}");
            assert_eq!(format!("{asynchronous:?}"), format!("{blocking:?}"));
            let requests = server.received_requests().await.unwrap();
            assert_eq!(requests.len(), 2);
            // The async tests check each request in full; here both must be the same.
            assert_eq!(requests[0].method.as_str(), $verb);
            assert_eq!(requests[0].url.path(), route);
            assert_eq!(requests[0].headers.get("x-token").unwrap(), TOKEN);
            assert_eq!(sent(&requests[0]), sent(&requests[1]));
        }
    };
}

same_on_both!(accounts: "GET" "/ext/v1/accounts" => &format!("[{ACCOUNT}]"),
    |c| c.accounts());
same_on_both!(account: "GET" format!("/ext/v1/accounts/{IBAN}") => ACCOUNT,
    |c| c.account(&Iban::new(IBAN)));
same_on_both!(account_balances: "GET" format!("/ext/v1/accounts/{IBAN}/balances") =>
    r#"[{"date": "2025-01-01", "balance": 1234.56, "isFinal": true}]"#,
    |c| c.account_balances(&Iban::new(IBAN), date(2025, 1, 1), date(2025, 1, 31)));

same_on_both!(statement: "GET" format!("/ext/v1/statement/{IBAN}/1719000000/1719500000") =>
&format!("[{ROW}]"),
|c| c.statement(
    &Iban::new(IBAN),
    &StatementQuery::since(Timestamp::from_second(1_719_000_000).unwrap())
        .to(Timestamp::from_second(1_719_500_000).unwrap())
        .limit(500),
));
same_on_both!(statement_payment: "GET" "/ext/v1/statement" => ROW,
    |c| c.statement_payment(&PaymentLookup::ExternalReference(ExternalReference::new("invoice-42"))));

same_on_both!(prepare_payment: "POST" "/ext/v1/payment/prepare" => r#"{"id": "pay-1"}"#,
    |c| c.prepare_payment(&payment(), &key()));
same_on_both!(payment_state: "GET" "/ext/v1/payment/pay-1/state" =>
    r#"{"id": "pay-1", "state": "DRAFT"}"#,
    |c| c.payment_state(&PaymentId::new("pay-1")));
same_on_both!(payment_state_by_reference: "GET" "/ext/v1/payment/state" =>
    r#"{"id": "pay-1", "state": "IN_STATEMENT"}"#,
    |c| c.payment_state_by_reference(&ExternalReference::new("invoice-42")));

same_on_both!(salary_contacts: "GET" "/ext/v1/salary-contacts" =>
    &format!(r#"{{"hasMore": false, "contacts": [{CONTACT}]}}"#),
    |c| c.salary_contacts(Page::new(50, 100)));
same_on_both!(search_salary_contacts: "GET" "/ext/v1/salary-contacts/search" =>
    &format!(r#"{{"hasMore": false, "contacts": [{CONTACT}]}}"#),
    |c| c.search_salary_contacts("Петренко", Page::new(10, 0)));
same_on_both!(salary_contact: "GET" format!("/ext/v1/salary-contacts/{ID}") => CONTACT,
    |c| c.salary_contact(&SalaryContactId::new(ID)));
same_on_both!(create_salary_contact: "POST" "/ext/v1/salary-contacts" => "{}",
|c| c.create_salary_contact(
    &NewSalaryContact::new(Inn::new("3096889974").into()).last_name("Петренко").first_name("Петро")
        .iban(Iban::new("UA213223130000026007233566001")),
));
same_on_both!(delete_salary_contact: "DELETE" format!("/ext/v1/salary-contacts/{ID}") => "",
    |c| c.delete_salary_contact(&SalaryContactId::new(ID)));
same_on_both!(delete_salary_contacts: "DELETE" "/ext/v1/salary-contacts/batch" => "{}",
    |c| c.delete_salary_contacts(&[SalaryContactId::new(ID)]));

same_on_both!(create_salary_registry: "POST" "/ext/v1/payments/salary/registries" =>
r#"{"id": "123e4567-e89b-12d3-a456-426614174000", "state": "SAVED", "createTimestamp": "2025-08-15T10:30:00Z"}"#,
|c| c.create_salary_registry(
    &SalaryRegistryRequest::new(
        "Заробітна плата за серпень 2025",
        Iban::new("UA293220010000026000000000001"),
        RegistryTypeAlias::new("SALARY_ADVANCE"),
        date(2025, 8, 1),
        date(2025, 8, 31),
        vec![recipient()],
    ),
    &key(),
));
same_on_both!(salary_registry_types: "GET" "/ext/v1/payments/salary/registries/types" =>
    r#"[{"alias": "SALARY_ADVANCE", "description": "Аванс по зарплаті", "additionalPurposeAllowed": false}]"#,
    |c| c.salary_registry_types());
same_on_both!(salary_registry_status: "GET" format!("/ext/v1/payments/salary/registries/{ID}/status") =>
    r#"{"status": "FAILED", "updatedAt": "2025-08-15T11:45:00Z", "declineReason": "Rejected by bank"}"#,
    |c| c.salary_registry_status(&SalaryRegistryId::new(ID)));
same_on_both!(submit_salary_registry_batch: "POST" "/ext/v2/payments/salary/registries" =>
r#"{"id": "123e4567-e89b-12d3-a456-426614174000", "registryReference": "salary-2026-09-acme-001", "state": "API_LOADING", "createTimestamp": "2026-09-15T10:30:00Z"}"#,
|c| c.submit_salary_registry_batch(
    &SalaryRegistryBatch::new(
        RegistryReference::new("salary-2026-09-acme-001"),
        Iban::new("UA293220010000026000000000001"),
        RegistryTypeAlias::new("SALARY_ADVANCE"),
        date(2026, 9, 1),
        date(2026, 9, 30),
        vec![recipient()],
    ),
    &key(),
));
same_on_both!(finalize_salary_registry: "POST" "/ext/v2/payments/salary/registries/finalize" => "",
    |c| c.finalize_salary_registry(&RegistryReference::new("salary-2026-09-acme-001")));
same_on_both!(search_salary_registry_recipients: "POST" "/ext/v2/payments/salary/registries/recipients/search" =>
r#"{"registryId": "123e4567-e89b-12d3-a456-426614174000", "registryReference": "abcd1456",
        "registryState": "DONE", "recipients": [{"id": "9b2f1c3e-4d5a-4f6b-8c7d-1e2f3a4b5c6d",
        "fullName": "Шевченко Тарас Григорович", "inn": "3096889974",
        "iban": "UA213223130000026007233566001", "amount": 1100000, "status": "DONE",
        "receiptId": "XXXX-XXXX-XXXX-XXXX"}]}"#,
|c| c.search_salary_registry_recipients(&RecipientSearch::new(
    SalaryRegistryId::new(ID).into(),
    Inn::new("3096889974").into(),
)));

same_on_both!(upload_payslips: "POST" "/ext/v1/payslips/batch" =>
r#"{"result": {"period": "2026-01", "status": "LOADED",
        "batchStats": {"employeesInBatch": 1, "successInBatch": 1, "failedInBatch": 0},
        "overallStats": {"totalEmployees": 1, "totalSuccessEmployees": 1, "totalFailedEmployees": 0},
        "failedEmployees": [], "createdAt": "2026-01-15T10:30:00Z", "updatedAt": "2026-01-15T10:35:00Z"}}"#,
|c| c.upload_payslips(&PayslipBatch::new(
    january(),
    vec![PayslipEmployee::new(
        Identification::new("3262002039"),
        vec![PayslipAttribute::new("Премія", 1).value("10000")],
    )],
)));
same_on_both!(delete_payslips: "DELETE" "/ext/v1/payslips/batch" => "",
    |c| c.delete_payslips(january(), &[Identification::new("3262002039")]));
same_on_both!(payslip_import_status: "GET" "/ext/v1/payslip-imports/status" =>
    r#"{"result": {"period": "2026-01", "status": "SENT", "totalEmployees": 1,
        "totalSuccessEmployees": 1, "totalFailedEmployees": 0}}"#,
    |c| c.payslip_import_status(january()));
same_on_both!(delete_payslip_import: "DELETE" "/ext/v1/payslip-imports" => "",
    |c| c.delete_payslip_import(january()));
same_on_both!(send_payslips: "POST" "/ext/v1/payslip-imports/send" =>
    r#"{"result": {"period": "2026-01", "status": "SENT", "employeesSent": 1}}"#,
    |c| c.send_payslips(january()));
same_on_both!(payslip_pdf: "GET" "/ext/v1/payslips/pdf" => "%PDF-1.7",
    |c| c.payslip_pdf(&Identification::new("3262002039"), january()));

same_on_both!(save_webhook: "POST" "/ext/v1/webhooks" => "",
|c| c.save_webhook(&WebhookSettings::new("client-id").token_secret(Secret::new("token-secret")).signing_secret(Secret::new("signing-secret")).token_url("https://api.company.example/webhooks/token").hook_url("https://api.company.example/webhooks/payments")));

/// The statement walk: the same calls and rows from the async stream and the blocking
/// iterator.
#[tokio::test(flavor = "multi_thread")]
async fn statement_stream() {
    let (server, client) = setup().await;
    let from = Timestamp::from_second(1_719_000_000).unwrap();
    let to = Timestamp::from_second(1_719_500_000).unwrap();
    // One call covers the period (the stream asks one second more on each side).
    mount(
        &server,
        "GET",
        &format!("/ext/v1/statement/{IBAN}/1718999999/1719500001"),
        200,
        &format!("[{ROW}]"),
    )
    .await;
    let asynchronous: Vec<_> = client
        .statement_stream(&Iban::new(IBAN), from, Some(to))
        .try_collect()
        .await
        .unwrap();
    let blocking_client = blocking_on(&server);
    let blocking: Vec<_> = tokio::task::spawn_blocking(move || {
        blocking_client
            .statement_iter(&Iban::new(IBAN), from, Some(to))
            .collect::<monobank_business::Result<Vec<_>>>()
    })
    .await
    .unwrap()
    .unwrap();
    assert_eq!(asynchronous.len(), 1);
    assert_eq!(format!("{asynchronous:?}"), format!("{blocking:?}"));
    let requests = server.received_requests().await.unwrap();
    assert_eq!(requests.len(), 2);
    assert_eq!(sent(&requests[0]), sent(&requests[1]));
}

/// The contact walk: the same pages and contacts from the async streams and the
/// blocking iterators.
#[tokio::test(flavor = "multi_thread")]
async fn contact_streams() {
    for search in [false, true] {
        let (server, client) = setup().await;
        let route = if search {
            "/ext/v1/salary-contacts/search"
        } else {
            "/ext/v1/salary-contacts"
        };
        mount(
            &server,
            "GET",
            route,
            200,
            &format!(r#"{{"hasMore": false, "contacts": [{CONTACT}]}}"#),
        )
        .await;
        let asynchronous: Vec<_> = if search {
            client
                .search_salary_contacts_stream("Петренко")
                .try_collect()
                .await
                .unwrap()
        } else {
            client.salary_contacts_stream().try_collect().await.unwrap()
        };
        let blocking_client = blocking_on(&server);
        let blocking: Vec<_> = tokio::task::spawn_blocking(move || {
            let rows: monobank_business::Result<Vec<_>> = if search {
                blocking_client
                    .search_salary_contacts_iter("Петренко")
                    .collect()
            } else {
                blocking_client.salary_contacts_iter().collect()
            };
            rows
        })
        .await
        .unwrap()
        .unwrap();
        assert_eq!(asynchronous.len(), 1);
        assert_eq!(format!("{asynchronous:?}"), format!("{blocking:?}"));
        let requests = server.received_requests().await.unwrap();
        assert_eq!(requests.len(), 2);
        assert_eq!(sent(&requests[0]), sent(&requests[1]));
    }
}

/// An error status: the same `Error::Api` from both clients, with the bank's code and
/// description.
#[tokio::test(flavor = "multi_thread")]
async fn an_error_status_is_the_same_error() {
    let (server, client) = setup().await;
    mount(
        &server,
        "GET",
        "/ext/v1/accounts",
        403,
        r#"{"errorCode": "FORBIDDEN", "errorDescription": "no access"}"#,
    )
    .await;
    let asynchronous = client.accounts().await;
    let blocking_client = blocking_on(&server);
    let blocking = tokio::task::spawn_blocking(move || blocking_client.accounts())
        .await
        .unwrap();
    let Err(Error::Api(api)) = &asynchronous else {
        panic!("{asynchronous:?}");
    };
    assert_eq!(api.status(), 403);
    assert_eq!(format!("{asynchronous:?}"), format!("{blocking:?}"));
    let requests = server.received_requests().await.unwrap();
    let [first, second] = requests.as_slice() else {
        panic!("requests: {}", requests.len());
    };
    assert_eq!(sent(first), sent(second));
}

/// A fake bank for the statement walk: `rows` seconds after `START`, newest first,
/// answering what lies in `[from, to]` up to the page of 500; `fail_after` calls, it
/// answers 500.
struct StatementBank {
    rows: Vec<i64>,
    calls: std::sync::atomic::AtomicUsize,
    fail_after: Option<usize>,
}

const START: i64 = 1_719_000_000;

impl wiremock::Respond for StatementBank {
    fn respond(&self, request: &Request) -> wiremock::ResponseTemplate {
        let call = self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        if self.fail_after.is_some_and(|n| call >= n) {
            return wiremock::ResponseTemplate::new(500).set_body_string(
                r#"{"errorCode": "INTERNAL_ERROR", "errorDescription": "try later"}"#,
            );
        }
        let segments: Vec<&str> = request.url.path().split('/').collect();
        let from: i64 = segments.get(5).unwrap().parse().unwrap();
        let to: i64 = segments.get(6).unwrap().parse().unwrap();
        let rows: Vec<String> = self
            .rows
            .iter()
            .rev()
            .filter(|&&time| from <= time && time <= to)
            .take(500)
            .map(|time| {
                format!(
                    r#"{{"id": "row-{time}", "time": {time}, "amount": -100, "currencyCode": "980", "status": "DONE"}}"#
                )
            })
            .collect();
        wiremock::ResponseTemplate::new(200)
            .set_body_raw(format!("[{}]", rows.join(",")), "application/json")
    }
}

/// Every item of a walk, the error included, from the async stream; and whether it
/// ended (`None`) right after an error.
async fn stream_items<T: std::fmt::Debug>(
    stream: impl futures_util::Stream<Item = monobank_business::Result<T>>,
) -> Vec<String> {
    use futures_util::StreamExt;
    let mut stream = std::pin::pin!(stream);
    let mut items = Vec::new();
    while let Some(item) = stream.next().await {
        let failed = item.is_err();
        items.push(format!("{item:?}"));
        if failed {
            assert!(stream.next().await.is_none(), "an item after the error");
            break;
        }
    }
    items
}

/// The same from a blocking iterator.
fn iterator_items<T: std::fmt::Debug>(
    mut rows: impl Iterator<Item = monobank_business::Result<T>>,
) -> Vec<String> {
    let mut items = Vec::new();
    while let Some(item) = rows.next() {
        let failed = item.is_err();
        items.push(format!("{item:?}"));
        if failed {
            assert!(rows.next().is_none(), "an item after the error");
            break;
        }
    }
    items
}

/// Serves a [`StatementBank`] of 600 rows for every statement call, while the guard
/// lives.
async fn mount_bank(server: &MockServer, fail_after: Option<usize>) -> wiremock::MockGuard {
    wiremock::Mock::given(wiremock::matchers::method("GET"))
        .and(wiremock::matchers::path_regex(r"^/ext/v1/statement/"))
        .respond_with(StatementBank {
            rows: (1..=600).map(|i| START + i).collect(),
            calls: std::sync::atomic::AtomicUsize::new(0),
            fail_after,
        })
        .mount_as_scoped(server)
        .await
}

/// A statement of 600 operations: a full answer of 500, then a second call for the
/// rest; and the same walk with the second call failing, where the error is the last
/// item. Both clients give the same items and send the same calls.
#[tokio::test(flavor = "multi_thread")]
async fn statement_walk_over_two_calls_and_an_error_mid_walk() {
    for fail_after in [None, Some(1)] {
        let from = Timestamp::from_second(START).unwrap();
        let to = Timestamp::from_second(START + 1000).unwrap();
        let (server, client) = setup().await;
        let guard = mount_bank(&server, fail_after).await;
        let asynchronous =
            stream_items(client.statement_stream(&Iban::new(IBAN), from, Some(to))).await;
        let async_requests: Vec<_> = server.received_requests().await.unwrap();
        drop(guard);
        server.reset().await;

        let _guard = mount_bank(&server, fail_after).await;
        let blocking_client = blocking_on(&server);
        let blocking = tokio::task::spawn_blocking(move || {
            iterator_items(blocking_client.statement_iter(&Iban::new(IBAN), from, Some(to)))
        })
        .await
        .unwrap();
        let blocking_requests = server.received_requests().await.unwrap();

        assert!(async_requests.len() >= 2, "{} calls", async_requests.len());
        match fail_after {
            None => {
                assert_eq!(asynchronous.len(), 600);
                assert!(asynchronous.iter().all(|item| item.starts_with("Ok(")));
            }
            Some(_) => assert!(asynchronous.last().unwrap().starts_with("Err(Api(")),
        }
        assert_eq!(asynchronous, blocking);
        assert_eq!(
            async_requests.iter().map(sent).collect::<Vec<_>>(),
            blocking_requests.iter().map(sent).collect::<Vec<_>>()
        );
    }
}

/// Two pages of salary contacts: `hasMore: true` with one contact at offset 0, then
/// `second` at offset 1, or a 500 there when `fail`.
async fn mount_pages(server: &MockServer, fail: bool, second: &str) {
    wiremock::Mock::given(wiremock::matchers::method("GET"))
        .and(wiremock::matchers::path("/ext/v1/salary-contacts"))
        .and(wiremock::matchers::query_param("offset", "0"))
        .respond_with(wiremock::ResponseTemplate::new(200).set_body_raw(
            format!(r#"{{"hasMore": true, "contacts": [{CONTACT}]}}"#),
            "application/json",
        ))
        .mount(server)
        .await;
    let rest = if fail {
        wiremock::ResponseTemplate::new(500)
            .set_body_string(r#"{"errorCode": "INTERNAL_ERROR", "errorDescription": "try later"}"#)
    } else {
        wiremock::ResponseTemplate::new(200).set_body_raw(
            format!(r#"{{"hasMore": false, "contacts": [{second}]}}"#),
            "application/json",
        )
    };
    wiremock::Mock::given(wiremock::matchers::method("GET"))
        .and(wiremock::matchers::path("/ext/v1/salary-contacts"))
        .and(wiremock::matchers::query_param("offset", "1"))
        .respond_with(rest)
        .mount(server)
        .await;
}

/// Salary contacts over two pages (`hasMore: true`, then the rest), and the same with
/// the second page failing: the same items and calls from both clients.
#[tokio::test(flavor = "multi_thread")]
async fn contact_walk_over_two_pages_and_an_error_mid_walk() {
    let second_contact = CONTACT.replace(
        "123e4567-e89b-12d3-a456-426614174000",
        "223e4567-e89b-12d3-a456-426614174001",
    );
    for fail in [false, true] {
        let (server, client) = setup().await;
        mount_pages(&server, fail, &second_contact).await;
        let asynchronous = stream_items(client.salary_contacts_stream()).await;
        let async_requests = server.received_requests().await.unwrap();
        server.reset().await;

        mount_pages(&server, fail, &second_contact).await;
        let blocking_client = blocking_on(&server);
        let blocking = tokio::task::spawn_blocking(move || {
            iterator_items(blocking_client.salary_contacts_iter())
        })
        .await
        .unwrap();
        let blocking_requests = server.received_requests().await.unwrap();

        assert_eq!(async_requests.len(), 2);
        assert_eq!(asynchronous.len(), 2);
        assert!(asynchronous[0].starts_with("Ok("));
        assert_eq!(asynchronous[1].starts_with("Err(Api("), fail);
        assert_eq!(asynchronous, blocking);
        assert_eq!(
            async_requests.iter().map(sent).collect::<Vec<_>>(),
            blocking_requests.iter().map(sent).collect::<Vec<_>>()
        );
    }
}

/// An empty account is refused first, before the period is looked at, by both
/// clients, with nothing sent; the walk then ends.
#[tokio::test(flavor = "multi_thread")]
async fn an_empty_account_is_refused_first() {
    let (server, client) = setup().await;
    let from = Timestamp::from_second(START).unwrap();
    // `to` before `from` would be refused too: the account comes first.
    let to = Timestamp::from_second(START - 10).unwrap();
    let asynchronous = stream_items(client.statement_stream(&Iban::new(""), from, Some(to))).await;
    let blocking_client = blocking_on(&server);
    let blocking = tokio::task::spawn_blocking(move || {
        iterator_items(blocking_client.statement_iter(&Iban::new(""), from, Some(to)))
    })
    .await
    .unwrap();
    assert_eq!(asynchronous.len(), 1);
    assert!(asynchronous[0].contains("IBAN"), "{}", asynchronous[0]);
    assert_eq!(asynchronous, blocking);
    assert!(server.received_requests().await.unwrap().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn both_clients_return_the_limit_of_the_same_response_as_the_value() {
    use monobank_business::calls;
    use wiremock::{Mock, ResponseTemplate, matchers};
    let (server, client) = setup().await;
    Mock::given(matchers::path("/ext/v1/accounts"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("x-rate-limit-remaining", "33")
                .set_body_raw(format!("[{ACCOUNT}]"), "application/json"),
        )
        .mount(&server)
        .await;
    let blocking = blocking_on(&server);
    let first = client
        .execute_with_metadata(calls::accounts().unwrap())
        .await
        .unwrap();
    let second = tokio::task::spawn_blocking(move || {
        blocking.execute_with_metadata(calls::accounts().unwrap())
    })
    .await
    .unwrap()
    .unwrap();
    for response in [first, second] {
        assert_eq!(response.rate_limit_remaining, Some(33));
        assert_eq!(response.value[0].iban.as_str(), IBAN);
    }
}

/// An `externalReference` that is empty, spaces or a no-break space is refused by both
/// clients with nothing sent (three spaces pass the spec's length, but neither lookup
/// could find the payment); one with spaces inside is sent.
#[tokio::test(flavor = "multi_thread")]
async fn a_blank_external_reference_is_refused_before_sending() {
    fn refused<T: std::fmt::Debug>(result: monobank_business::Result<T>) {
        match result {
            Err(Error::InvalidRequest(refused)) => {
                let text = refused.to_string();
                assert!(text.contains("externalReference"), "{text}");
            }
            other => panic!("{other:?}"),
        }
    }
    let with = |reference: &str| payment().external_reference(ExternalReference::new(reference));
    let (server, client) = setup().await;
    let blocking_client = blocking_on(&server);
    for blank in ["", "   ", "\u{a0}", "\u{a0}\u{a0}\u{a0}"] {
        let request = with(blank);
        refused(client.prepare_payment(&request, &key()).await);
        let blocking_client = blocking_client.clone();
        tokio::task::spawn_blocking(move || {
            refused(blocking_client.prepare_payment(&request, &key()));
        })
        .await
        .unwrap();
    }
    assert!(server.received_requests().await.unwrap().is_empty());

    // Nothing is mounted, so the mock server answers 404: the request reached it.
    let request = with(" a b ");
    assert!(matches!(
        client.prepare_payment(&request, &key()).await,
        Err(Error::Api(_))
    ));
    tokio::task::spawn_blocking(move || {
        assert!(matches!(
            blocking_client.prepare_payment(&request, &key()),
            Err(Error::Api(_))
        ));
    })
    .await
    .unwrap();
    assert_eq!(server.received_requests().await.unwrap().len(), 2);
}
