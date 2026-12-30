//! Payslips and the webhook settings against a mock server. The answers are built
//! from the examples of corp-api's spec (1.0.2) unless a test says otherwise.

#![cfg(feature = "tokio")]
#![allow(
    clippy::unwrap_used,
    reason = "helpers outside #[test] functions: clippy.toml allows unwrap only inside them"
)]

mod support;

use std::time::Duration;

use monobank_business::payslips::{
    FailureReason, Identification, ImportStatus, PayslipAttribute, PayslipBatch, PayslipEmployee,
    Period,
};
use monobank_business::webhooks::WebhookSettings;
use monobank_business::{Error, RetryPolicy, Secret, error_code};
use serde_json::json;
use support::{
    TOKEN, assert_call, body, mount, mount_empty, nothing_sent, only_request, pairs, query,
    requests, setup, setup_with,
};
use wiremock::matchers::{method, path};
use wiremock::{Mock, ResponseTemplate};

fn january() -> Period {
    Period::new(2026, 1).unwrap()
}

fn quick_retries() -> RetryPolicy {
    RetryPolicy::default().base_delay(Duration::from_millis(1))
}

#[tokio::test]
async fn upload_sends_the_batch_and_unwraps_the_result() {
    let (server, client) = setup().await;
    mount(
        &server,
        "POST",
        "/ext/v1/payslips/batch",
        200,
        r#"{"result": {
 "period": "2026-01",
 "status": "LOADED",
 "batchStats": {"employeesInBatch": 50, "successInBatch": 49, "failedInBatch": 1},
 "overallStats": {"totalEmployees": 100, "totalSuccessEmployees": 99, "totalFailedEmployees": 1},
 "failedEmployees": [{"identification": "1234567890", "reason": "CONTACT_NOT_FOUND"}],
 "createdAt": "2026-01-15T10:30:00Z",
 "updatedAt": "2026-01-15T10:35:00Z"
}}"#,
    )
    .await;

    let batch = PayslipBatch::new(
        january(),
        vec![PayslipEmployee::new(
            Identification::new("3262002039"),
            vec![
                PayslipAttribute::new("Базова зарплата", "50000", 1).suffix("грн"),
                PayslipAttribute::new("Премія", "10000", 2),
            ],
        )],
    );
    let upload = client.upload_payslips(&batch).await.unwrap();

    assert_eq!(upload.period, Some(january()));
    assert_eq!(upload.status, ImportStatus::Loaded);
    assert_eq!(upload.batch_stats.failed_in_batch, 1);
    assert_eq!(upload.overall_stats.total_employees, 100);
    assert_eq!(
        upload.failed_employees[0].reason,
        FailureReason::ContactNotFound
    );
    assert_eq!(
        upload.failed_employees[0].identification.as_str(),
        "1234567890"
    );
    assert!(upload.created_at.is_some());
    assert!(!format!("{upload:?}").contains("1234567890"));

    let request = only_request(&server).await;
    assert_call(&request, "POST", "/ext/v1/payslips/batch");
    assert_eq!(
        body(&request),
        json!({
            "period": "2026-01",
            "employees": [{
                "identification": "3262002039",
                "attributes": [
                    {"attributeName": "Базова зарплата", "value": "50000", "sortOrder": 1, "attributeSuffix": "грн"},
                    {"attributeName": "Премія", "value": "10000", "sortOrder": 2},
                ],
            }],
        })
    );
}

/// Payslip changes have no idempotency key in the spec: never repeated, even where
/// the spec says a repeat is harmless.
#[tokio::test]
async fn payslip_and_webhook_changes_are_sent_once() {
    let (server, client) = setup_with(|b| b.retry(quick_retries())).await;
    mount(&server, "POST", "/ext/v1/payslips/batch", 502, "").await;
    mount(&server, "DELETE", "/ext/v1/payslips/batch", 502, "").await;
    mount(&server, "POST", "/ext/v1/payslip-imports/send", 502, "").await;
    mount(&server, "DELETE", "/ext/v1/payslip-imports", 502, "").await;
    mount(&server, "POST", "/ext/v1/webhooks", 502, "").await;

    let batch = PayslipBatch::new(
        january(),
        vec![PayslipEmployee::new(
            Identification::new("1"),
            vec![PayslipAttribute::new("Премія", "1", 0)],
        )],
    );
    assert!(client.upload_payslips(&batch).await.is_err());
    assert!(
        client
            .delete_payslips(january(), &[Identification::new("1")])
            .await
            .is_err()
    );
    assert!(client.send_payslips(january()).await.is_err());
    assert!(client.delete_payslip_import(january()).await.is_err());
    assert!(client.save_webhook(&settings()).await.is_err());
    assert_eq!(requests(&server).await.len(), 5);
}

#[tokio::test]
async fn reads_are_repeated() {
    let (server, client) = setup_with(|b| b.retry(quick_retries())).await;
    Mock::given(method("GET"))
        .and(path("/ext/v1/payslip-imports/status"))
        .respond_with(ResponseTemplate::new(503))
        .up_to_n_times(1)
        .mount(&server)
        .await;
    mount(
        &server,
        "GET",
        "/ext/v1/payslip-imports/status",
        200,
        r#"{"result": {"period": "2026-01", "status": "SENT", "totalEmployees": 1,
            "totalSuccessEmployees": 1, "totalFailedEmployees": 0}}"#,
    )
    .await;
    client.payslip_import_status(january()).await.unwrap();
    assert_eq!(requests(&server).await.len(), 2);
}

#[tokio::test]
async fn delete_payslips_takes_204_and_200() {
    for status in [204, 200] {
        let (server, client) = setup().await;
        mount_empty(&server, "DELETE", "/ext/v1/payslips/batch", status).await;

        client
            .delete_payslips(
                january(),
                &[
                    Identification::new("3262002039"),
                    Identification::new("АБ123456"),
                ],
            )
            .await
            .unwrap();

        let request = only_request(&server).await;
        assert_call(&request, "DELETE", "/ext/v1/payslips/batch");
        assert_eq!(
            body(&request),
            json!({"period": "2026-01", "identifications": ["3262002039", "АБ123456"]})
        );
    }
    let (server, client) = setup().await;
    assert!(matches!(
        client.delete_payslips(january(), &[]).await,
        Err(Error::InvalidRequest(_))
    ));
    assert!(nothing_sent(&server).await);
}

#[tokio::test]
async fn import_status_send_and_delete() {
    let (server, client) = setup().await;
    mount(
        &server,
        "GET",
        "/ext/v1/payslip-imports/status",
        200,
        r#"{"result": {"period": "2026-01", "status": "LOADED", "totalEmployees": 100,
            "totalSuccessEmployees": 99, "totalFailedEmployees": 1,
            "failedEmployees": [{"identification": "1234567890", "reason": "CONTACT_NOT_FOUND"}],
            "createdAt": "2026-01-15T10:30:00Z", "updatedAt": "2026-01-15T10:35:00Z"}}"#,
    )
    .await;
    mount(
        &server,
        "POST",
        "/ext/v1/payslip-imports/send",
        200,
        r#"{"result": {"period": "2026-01", "status": "SENT", "employeesSent": 1}}"#,
    )
    .await;
    mount_empty(&server, "DELETE", "/ext/v1/payslip-imports", 204).await;

    let import = client.payslip_import_status(january()).await.unwrap();
    assert_eq!(import.status, ImportStatus::Loaded);
    assert_eq!(import.total_success_employees, 99);
    let sent = client.send_payslips(january()).await.unwrap();
    assert_eq!(sent.status, ImportStatus::Sent);
    assert_eq!(sent.employees_sent, 1);
    client.delete_payslip_import(january()).await.unwrap();

    let calls = requests(&server).await;
    let expected = [
        ("GET", "/ext/v1/payslip-imports/status"),
        ("POST", "/ext/v1/payslip-imports/send"),
        ("DELETE", "/ext/v1/payslip-imports"),
    ];
    assert_eq!(calls.len(), expected.len());
    for (call, (verb, route)) in calls.iter().zip(expected) {
        assert_call(call, verb, route);
        assert_eq!(query(call), pairs(&[("period", "2026-01")]));
    }
}

#[tokio::test]
async fn deleting_an_import_is_sent_once() {
    let (server, client) = setup_with(|b| b.retry(quick_retries())).await;
    mount_empty(&server, "DELETE", "/ext/v1/payslip-imports", 502).await;
    assert!(client.delete_payslip_import(january()).await.is_err());
    assert_eq!(requests(&server).await.len(), 1);
}

#[tokio::test]
async fn payslip_pdf_asks_for_pdf_and_returns_the_bytes() {
    let (server, client) = setup().await;
    let pdf = b"%PDF-1.7\n%\xe2\xe3\xcf\xd3\n".to_vec();
    Mock::given(method("GET"))
        .and(path("/ext/v1/payslips/pdf"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(pdf.clone(), "application/pdf"))
        .mount(&server)
        .await;

    let bytes = client
        .payslip_pdf(&Identification::new("3262002039"), january())
        .await
        .unwrap();
    assert_eq!(bytes, pdf);

    let request = only_request(&server).await;
    assert_eq!(request.method.as_str(), "GET");
    assert_eq!(request.url.path(), "/ext/v1/payslips/pdf");
    assert_eq!(request.headers.get("x-token").unwrap(), TOKEN);
    assert_eq!(request.headers.get("accept").unwrap(), "application/pdf");
    assert_eq!(
        query(&request),
        pairs(&[("identification", "3262002039"), ("period", "2026-01")])
    );
}

#[tokio::test]
async fn payslip_errors_never_carry_the_identification() {
    let (server, client) = setup().await;
    mount(
        &server,
        "GET",
        "/ext/v1/payslips/pdf",
        404,
        r#"{"errorCode": "NOT_FOUND", "errorDescription": "not found"}"#,
    )
    .await;
    let error = client
        .payslip_pdf(&Identification::new("3262002039"), january())
        .await
        .unwrap_err();
    for text in [error.to_string(), format!("{error:?}")] {
        assert!(!text.contains("3262002039"), "{text}");
    }
}

fn settings() -> WebhookSettings {
    WebhookSettings::new(
        "monobusiness-client-id",
        Secret::new("monobusiness-client-secret"),
        Secret::new("signing-secret"),
        "https://api.company.example/webhooks/token",
        "https://api.company.example/webhooks/payments",
    )
}

#[tokio::test]
async fn save_webhook_sends_the_settings() {
    let (server, client) = setup().await;
    mount_empty(&server, "POST", "/ext/v1/webhooks", 200).await;

    client.save_webhook(&settings()).await.unwrap();

    let request = only_request(&server).await;
    assert_call(&request, "POST", "/ext/v1/webhooks");
    assert_eq!(
        body(&request),
        json!({
            "login": "monobusiness-client-id",
            "tokenSecret": "monobusiness-client-secret",
            "signingSecret": "signing-secret",
            "tokenUrl": "https://api.company.example/webhooks/token",
            "hookUrl": "https://api.company.example/webhooks/payments",
        })
    );
}

#[tokio::test]
async fn save_webhook_reports_the_token_check() {
    let (server, client) = setup().await;
    mount(
        &server,
        "POST",
        "/ext/v1/webhooks",
        400,
        r#"{"errorCode": "WEBHOOK_TOKEN_UNAUTHORIZED", "errorDescription": "Ендпоінт отримання токена відхилив облікові дані (login або tokenSecret)"}"#,
    )
    .await;

    let error = client.save_webhook(&settings()).await.unwrap_err();
    let Error::Api(api) = &error else {
        panic!("{error:?}")
    };
    assert_eq!(api.code(), Some(error_code::WEBHOOK_TOKEN_UNAUTHORIZED));
    for text in [error.to_string(), format!("{error:?}")] {
        assert!(!text.contains("signing-secret"), "{text}");
        assert!(!text.contains("monobusiness-client-secret"), "{text}");
    }
}

#[tokio::test]
async fn save_webhook_refuses_bad_settings_before_sending() {
    let (server, client) = setup().await;
    let same = WebhookSettings::new(
        "id",
        Secret::new("one-secret"),
        Secret::new("one-secret"),
        "https://api.company.example/webhooks/token",
        "https://api.company.example/webhooks/payments",
    );
    assert!(matches!(
        client.save_webhook(&same).await,
        Err(Error::InvalidRequest(_))
    ));
    let plain = WebhookSettings::new(
        "id",
        Secret::new("a"),
        Secret::new("b"),
        "https://api.company.example/webhooks/token",
        "http://api.company.example/webhooks/payments",
    );
    assert!(matches!(
        client.save_webhook(&plain).await,
        Err(Error::InsecureUrl(_))
    ));
    assert!(nothing_sent(&server).await);
}
