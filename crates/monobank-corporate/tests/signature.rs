//! monoКЕП calls against a mock server.

#![cfg(feature = "tokio")]

mod support;

use monobank_corporate::signature::{
    Document, DocumentStatus, DocumentType, HashType, SignatureRequest, SignatureRequestId,
};
use monobank_corporate::{Error, RetryPolicy};
use serde_json::json;
use support::{
    Signed, assert_call, mount, mount_error, only_request, request_count, setup, setup_with,
};

const HASH: &str = "DE50349D679C55142B182DF0145D0B6EF6EF9879FB79B23D5D598CEB2E50643A";
const ID: &str = "sGtN4FnxYORZQU5Me1HbYhQ";

/// The spec's `KepSignStatus` with its document and signer examples.
const STATUS_EXAMPLE: &str = r#"{"requestId":"sGtN4FnxYORZQU5Me1HbYhQ","documents":[{"hash":"de50349d679c55142b182df0145d0b6ef6ef9879fb79b23d5d598ceb2e50643a","hashType":"Dstu256","link":"https://example.com/agreement.pdf","name":"Договір на поставку товарів","status":"signed","type":"pdf","signers":[{"certSerial":"382367105294AF970400000058B38300BAE33C02","company":"ТОВ \"Сорока\"","date":"2025-01-21T18:15:00Z","edrpou":"12345678","name":"Шевченко Роман Петрович","post":"Директор","signature":"MIIJQwIBADANBgkqhkiG9w0BAQEFAASCCS0wggkpAgEAAoICAQD...","tin":"1234567890"}]}]}"#;

#[tokio::test]
async fn create_signature_sends_the_documents() {
    let (server, client) = setup().await;
    mount(
        &server,
        "POST",
        "/personal/signature/create",
        200,
        r#"{"deeplink":"https://mbnk.app/sign/sGtN4FnxYORZQU5Me1HbYhQ","requestId":"sGtN4FnxYORZQU5Me1HbYhQ"}"#,
    )
    .await;

    let request = SignatureRequest::new([
        // Dstu256 unless the app picks another (the maintainer, 2026-12-23): the bank
        // calls ГОСТ 34.311-95 deprecated but still assumes it when `hashType` is missing.
        Document::new("Договір на поставку товарів", HASH, DocumentType::Pdf)
            .link("https://example.com/agreement.pdf"),
        Document::new("Акт", HASH, DocumentType::Json).hash_type(HashType::Gost),
    ])
    .callback_url("https://example.com/kep")
    .redirect_url("https://example.com/done");
    let created = client.create_signature(&request).await.unwrap();
    assert_eq!(created.request_id, SignatureRequestId::new(ID));
    assert_eq!(
        created.deeplink,
        "https://mbnk.app/sign/sGtN4FnxYORZQU5Me1HbYhQ"
    );

    let body = assert_call(
        &only_request(&server).await,
        "POST",
        "/personal/signature/create",
        None,
        &Signed::Plain,
    );
    assert_eq!(
        body,
        json!({
            "documents": [
                {"name": "Договір на поставку товарів", "hash": HASH, "type": "pdf",
                 "hashType": "Dstu256", "link": "https://example.com/agreement.pdf"},
                {"name": "Акт", "hash": HASH, "type": "json", "hashType": "Gost"},
            ],
            "callbackUrl": "https://example.com/kep",
            "redirectUrl": "https://example.com/done",
        })
    );
}

#[tokio::test]
async fn create_signature_is_checked_and_not_retried() {
    let (server, client) = setup_with(|b| b.retry(RetryPolicy::default())).await;
    mount_error(&server, 503, "unavailable").await;
    let empty = SignatureRequest::new([]);
    assert!(matches!(
        client.create_signature(&empty).await,
        Err(Error::InvalidRequest(_))
    ));
    assert_eq!(request_count(&server).await, 0);
    let one = SignatureRequest::new([Document::new("a", HASH, DocumentType::Other)]);
    client.create_signature(&one).await.unwrap_err();
    assert_eq!(request_count(&server).await, 1);
}

#[tokio::test]
async fn signature_status_signs_the_path_without_the_query() {
    let (server, client) = setup().await;
    mount(
        &server,
        "GET",
        "/personal/signature/status",
        200,
        STATUS_EXAMPLE,
    )
    .await;

    let status = client
        .signature_status(&SignatureRequestId::new(ID))
        .await
        .unwrap();
    assert!(status.is_signed());
    let document = &status.documents[0];
    assert_eq!(document.hash_type, Some(HashType::Dstu256));
    assert_eq!(document.status, DocumentStatus::Signed);
    assert_eq!(
        document.signers[0].tin.as_ref().unwrap().as_str(),
        "1234567890"
    );

    let body = assert_call(
        &only_request(&server).await,
        "GET",
        "/personal/signature/status",
        Some("requestId=sGtN4FnxYORZQU5Me1HbYhQ"),
        &Signed::Plain,
    );
    assert!(body.is_null());
}

#[tokio::test]
async fn cancel_signature_is_a_delete_sent_once() {
    let (server, client) = setup_with(|b| b.retry(RetryPolicy::default())).await;
    mount(&server, "DELETE", "/personal/signature/cancel", 200, "{}").await;
    client
        .cancel_signature(&SignatureRequestId::new(ID))
        .await
        .unwrap();
    let body = assert_call(
        &only_request(&server).await,
        "DELETE",
        "/personal/signature/cancel",
        Some("requestId=sGtN4FnxYORZQU5Me1HbYhQ"),
        &Signed::Plain,
    );
    assert!(body.is_null());

    let (server, client) = setup_with(|b| b.retry(RetryPolicy::default())).await;
    mount_error(&server, 503, "unavailable").await;
    client
        .cancel_signature(&SignatureRequestId::new(ID))
        .await
        .unwrap_err();
    assert_eq!(request_count(&server).await, 1);
    assert!(matches!(
        client.cancel_signature(&SignatureRequestId::new("")).await,
        Err(Error::InvalidRequest(_))
    ));
}
