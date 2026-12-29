//! The test-certificate desk against a mock server, with the spec's examples
//! (`specs/openbanking.json`, `2026.11.10`).

#![allow(
    clippy::unwrap_used,
    reason = "helpers outside #[test] functions: clippy.toml allows unwrap only inside them"
)]

use monobank_openbanking::certificate::ApplicationStatus;
use monobank_openbanking::{
    CERTIFICATE_DESK_URL, CertificateDesk, CertificateRequest, Csr, Error, RetryPolicy,
};
use serde_json::json;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

async fn setup(retry: RetryPolicy) -> (MockServer, CertificateDesk) {
    let server = MockServer::start().await;
    let desk = CertificateDesk::builder()
        .base_url(server.uri())
        .retry(retry)
        .build()
        .unwrap();
    (server, desk)
}

fn application() -> CertificateRequest {
    CertificateRequest::new(
        "ТОВ \"Фінтех Сервіс\"",
        "Іваненко Іван Іванович",
        "+380501234567",
        "test@example.com",
        "Інтеграція з Open Banking API для надання послуг агрегації рахунків",
        "12345678",
        &Csr::from_base64("LS0tLS1CRUdJTi..."),
    )
}

async fn answer(server: &MockServer, route: &str, status: u16, body: &str) {
    Mock::given(method("POST"))
        .and(path(route))
        .respond_with(
            ResponseTemplate::new(status)
                .set_body_raw(body.as_bytes().to_vec(), "application/json"),
        )
        .mount(server)
        .await;
}

/// What every call of the desk sends: `POST` with a JSON body to `route`, no query, and
/// none of the headers of the Open Banking calls (the customer, the TPP, the consent).
fn assert_desk_call(request: &wiremock::Request, route: &str) {
    assert_eq!(request.method.as_str(), "POST");
    assert_eq!(request.url.path(), route);
    assert_eq!(request.url.query(), None);
    let header = |name: &str| request.headers.get(name).map(|v| v.to_str().unwrap());
    assert_eq!(header("content-type"), Some("application/json"));
    assert_eq!(header("accept"), Some("application/json"));
    for name in [
        "psu-id",
        "psu-id-type",
        "psu-corporate-id",
        "psu-corporate-id-type",
        "psu-ip-address",
        "tpp-redirect-uri",
        "tpp-sca-approach-preference",
        "consent-id",
    ] {
        assert_eq!(header(name), None, "{name}");
    }
}

#[test]
fn the_desk_has_its_own_host() {
    assert_eq!(CERTIFICATE_DESK_URL, "https://ob-ext.mono.st4g3.com/ext");
    let debug = format!("{:?}", CertificateDesk::new());
    assert!(debug.contains("ob-ext.mono.st4g3.com"), "{debug}");
}

#[tokio::test]
async fn request_certificate_sends_the_spec_body_once() {
    let (server, desk) = setup(RetryPolicy::default()).await;
    answer(
        &server,
        "/test-integration/cert-request",
        201,
        r#"{"status":"pending"}"#,
    )
    .await;
    let status = desk.request_certificate(&application()).await.unwrap();
    assert_eq!(status, Some(ApplicationStatus::Pending));
    let sent = server.received_requests().await.unwrap();
    assert_eq!(sent.len(), 1);
    assert_desk_call(&sent[0], "/test-integration/cert-request");
    // The spec gives the desk no X-Request-ID.
    assert!(sent[0].headers.get("x-request-id").is_none());
    let body: serde_json::Value = serde_json::from_slice(&sent[0].body).unwrap();
    assert_eq!(
        body,
        json!({
            "organization": "ТОВ \"Фінтех Сервіс\"",
            "contactPerson": "Іваненко Іван Іванович",
            "phone": "+380501234567",
            "email": "test@example.com",
            "description": "Інтеграція з Open Banking API для надання послуг агрегації рахунків",
            "edrpou": "12345678",
            "csrPem": "LS0tLS1CRUdJTi..."
        })
    );

    let (server, desk) = setup(RetryPolicy::default()).await;
    answer(&server, "/test-integration/cert-request", 201, "").await;
    assert_eq!(
        desk.request_certificate(&application()).await.unwrap(),
        None
    );

    let (server, desk) = setup(RetryPolicy::default()).await;
    answer(&server, "/test-integration/cert-request", 429, "").await;
    let err = desk.request_certificate(&application()).await.unwrap_err();
    assert!(err.api_error().unwrap().is_rate_limited());
    assert_eq!(server.received_requests().await.unwrap().len(), 1);

    let (server, desk) = setup(RetryPolicy::default()).await;
    let empty = CertificateRequest::new("", "c", "p", "e", "d", "1", &Csr::from_base64("x"));
    assert!(matches!(
        desk.request_certificate(&empty).await,
        Err(Error::InvalidRequest(_))
    ));
    assert!(server.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn certificate_status_reads_the_spec_example_and_is_repeated() {
    let (server, desk) = setup(RetryPolicy::default()).await;
    Mock::given(path("/test-integration/cert-request/status"))
        .respond_with(ResponseTemplate::new(503))
        .up_to_n_times(1)
        .mount(&server)
        .await;
    answer(
        &server,
        "/test-integration/cert-request/status",
        200,
        r#"{"status":"approved","certificate":"LS0tLS1CRUd...","rejectReason":"Невалідний CSR"}"#,
    )
    .await;
    let status = desk
        .certificate_status(&Csr::from_base64("LS0tLS1CRUdJTi..."))
        .await
        .unwrap();
    assert_eq!(status.status, ApplicationStatus::Approved);
    assert_eq!(status.certificate.as_deref(), Some("LS0tLS1CRUd..."));
    // The example is cut short, so it is not a certificate.
    assert_eq!(status.certificate_pem(), None);
    assert_eq!(status.reject_reason.as_deref(), Some("Невалідний CSR"));
    let sent = server.received_requests().await.unwrap();
    assert_eq!(sent.len(), 2);
    for request in &sent {
        assert_desk_call(request, "/test-integration/cert-request/status");
    }
    let body: serde_json::Value = serde_json::from_slice(&sent[1].body).unwrap();
    assert_eq!(body, json!({"csrPem": "LS0tLS1CRUdJTi..."}));

    let (server, desk) = setup(RetryPolicy::none()).await;
    answer(&server, "/test-integration/cert-request/status", 404, "").await;
    let err = desk
        .certificate_status(&Csr::from_base64("x"))
        .await
        .unwrap_err();
    assert!(err.api_error().unwrap().is_not_found());
    assert!(matches!(
        desk.certificate_status(&Csr::from_base64("")).await,
        Err(Error::InvalidRequest(_))
    ));
}

#[tokio::test]
async fn blocking_desk_matches_the_pure_calls() {
    use monobank_openbanking::{blocking, calls};
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(400))
        .mount(&server)
        .await;
    let desk = blocking::CertificateDesk::builder()
        .base_url(server.uri())
        .build()
        .unwrap();
    let csr = Csr::from_base64("LS0tLS1CRUdJTi...");
    let expected = [
        calls::request_certificate(&application())
            .unwrap()
            .request()
            .clone(),
        calls::certificate_status(&csr).unwrap().request().clone(),
    ];
    tokio::task::spawn_blocking(move || {
        assert!(matches!(
            desk.request_certificate(&application()),
            Err(Error::Api(_))
        ));
        assert!(matches!(desk.certificate_status(&csr), Err(Error::Api(_))));
    })
    .await
    .unwrap();
    let sent = server.received_requests().await.unwrap();
    assert_eq!(sent.len(), expected.len());
    for (sent, req) in sent.iter().zip(expected) {
        assert_desk_call(sent, &req.path().unwrap());
        assert_eq!(sent.body, req.body_bytes().unwrap());
    }
}
