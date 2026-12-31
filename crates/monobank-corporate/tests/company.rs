//! Registration and the company's own calls against a mock server.

#![cfg(feature = "tokio")]

mod support;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use monobank_corporate::{
    CompanyUpdate, Error, KeyId, KeyRefused, Permissions, Registration, RegistrationStatus,
    RenameStatus, RequestId, RetryPolicy,
};
use serde_json::json;
use support::{
    PNG, PROVIDER_INFO_EXAMPLE, SETTINGS_EXAMPLE, Signed, assert_call, assert_pubkey, mount,
    mount_error, only_request, request_count, setup, setup_with,
};

fn registration() -> Registration {
    Registration::new(PNG)
        .name("Компанія")
        .description("Сервіс обліку персональних фінансів")
        .contact_person("Роман Шевченко")
        .phone("380671234567")
        .email("etc@example.com")
}

#[tokio::test]
async fn register_sends_the_application_without_a_key_id() {
    let (server, client) = setup().await;
    mount(
        &server,
        "POST",
        "/personal/auth/registration",
        200,
        r#"{"status":"Draft"}"#,
    )
    .await;

    let status = client.register(&registration()).await.unwrap();
    assert_eq!(status, RegistrationStatus::Draft);

    let request = only_request(&server).await;
    let body = assert_call(
        &request,
        "POST",
        "/personal/auth/registration",
        None,
        &Signed::Registration,
    );
    assert_pubkey(&body);
    let mut rest = body.as_object().unwrap().clone();
    rest.remove("pubkey");
    assert_eq!(
        serde_json::Value::Object(rest),
        json!({
            "name": "Компанія",
            "description": "Сервіс обліку персональних фінансів",
            "contactPerson": "Роман Шевченко",
            "phone": "380671234567",
            "email": "etc@example.com",
            "logo": STANDARD.encode(PNG),
        })
    );
}

#[tokio::test]
async fn register_failed_is_an_error() {
    let (server, client) = setup().await;
    mount(
        &server,
        "POST",
        "/personal/auth/registration",
        200,
        r#"{"status":"FAILED"}"#,
    )
    .await;
    let error = client.register(&registration()).await.unwrap_err();
    assert_eq!(error.api_error().unwrap().status().as_u16(), 200);
}

#[tokio::test]
async fn register_checks_before_sending_and_is_not_retried() {
    let (server, client) = setup_with(|b| b.retry(RetryPolicy::default())).await;
    mount_error(&server, 503, "unavailable").await;
    let bad = Registration::new(PNG)
        .name("Компанія")
        .description("")
        .contact_person("Роман")
        .phone("+380671234567")
        .email("e@x.ua");
    assert!(matches!(
        client.register(&bad).await,
        Err(Error::InvalidRequest(_))
    ));
    assert_eq!(request_count(&server).await, 0);

    client.register(&registration()).await.unwrap_err();
    assert_eq!(request_count(&server).await, 1);
}

#[tokio::test]
async fn registration_status_decodes_the_spec_example_and_is_retried() {
    let (server, client) = setup_with(|b| {
        b.retry(
            RetryPolicy::default()
                .base_delay(std::time::Duration::from_millis(1))
                .max_attempts(2),
        )
    })
    .await;
    wiremock::Mock::given(wiremock::matchers::method("POST"))
        .respond_with(wiremock::ResponseTemplate::new(503))
        .up_to_n_times(1)
        .mount(&server)
        .await;
    mount(
        &server,
        "POST",
        "/personal/auth/registration/status",
        200,
        r#"{"keyId":"28a75537175a018645e6f8b14be7681791e701e0","status":"Approved"}"#,
    )
    .await;

    let state = client.registration_status().await.unwrap();
    assert_eq!(state.status, RegistrationStatus::Approved);
    assert_eq!(
        state.key_id,
        Some(KeyId::new("28a75537175a018645e6f8b14be7681791e701e0"))
    );

    let requests = server.received_requests().await.unwrap();
    assert_eq!(requests.len(), 2);
    for request in &requests {
        let body = assert_call(
            request,
            "POST",
            "/personal/auth/registration/status",
            None,
            &Signed::Registration,
        );
        assert_pubkey(&body);
        assert_eq!(body.as_object().unwrap().len(), 1);
    }
}

#[tokio::test]
async fn cancel_registration_sends_the_pubkey() {
    let (server, client) = setup().await;
    mount(
        &server,
        "POST",
        "/personal/auth/registration/cancel",
        200,
        r#"{"status":"Canceled"}"#,
    )
    .await;
    assert_eq!(
        client.cancel_registration().await.unwrap(),
        RegistrationStatus::Canceled
    );
    let body = assert_call(
        &only_request(&server).await,
        "POST",
        "/personal/auth/registration/cancel",
        None,
        &Signed::Registration,
    );
    assert_pubkey(&body);
}

#[tokio::test]
async fn settings_decodes_the_spec_example() {
    let (server, client) = setup().await;
    mount(
        &server,
        "GET",
        "/personal/corp/settings",
        200,
        SETTINGS_EXAMPLE,
    )
    .await;

    let settings = client.settings().await.unwrap();
    assert_eq!(settings.name, "Компанія");
    assert_eq!(settings.permission, Some(Permissions::from_letters("psf")));
    assert_eq!(
        settings.permissions_pending,
        Some(Permissions::from_letters("psfj"))
    );
    assert_eq!(settings.status, Some(RegistrationStatus::Approved));
    assert!(
        settings
            .webhook
            .unwrap()
            .starts_with("https://example.com/")
    );

    let debug = format!("{:?}", client.settings().await.unwrap());
    for hidden in ["etc@example.com", "380671234567", "Шевченко", "gibberish"] {
        assert!(!debug.contains(hidden), "{hidden}: {debug}");
    }

    let requests = server.received_requests().await.unwrap();
    let body = assert_call(
        &requests[0],
        "GET",
        "/personal/corp/settings",
        None,
        &Signed::Plain,
    );
    assert!(body.is_null());
}

#[tokio::test]
async fn a_key_without_the_agreement_is_recognised() {
    let (server, client) = setup().await;
    mount_error(&server, 403, "Key is not active: agreement is not signed").await;
    let error = client.settings().await.unwrap_err();
    assert_eq!(KeyRefused::of(&error), Some(KeyRefused::AgreementNotSigned));
}

#[tokio::test]
async fn set_webhook_sends_the_url_once() {
    let (server, client) = setup_with(|b| b.retry(RetryPolicy::default())).await;
    mount(&server, "POST", "/personal/corp/webhook", 200, "{}").await;

    let url = "https://example.com/mono/corp/webhook?k=v";
    client.set_webhook(url).await.unwrap();
    let body = assert_call(
        &only_request(&server).await,
        "POST",
        "/personal/corp/webhook",
        None,
        &Signed::Plain,
    );
    assert_eq!(body, json!({ "webHookUrl": url }));
}

#[tokio::test]
async fn delete_webhook_sends_an_empty_url() {
    let (server, client) = setup().await;
    mount(&server, "POST", "/personal/corp/webhook", 200, "{}").await;
    client.delete_webhook().await.unwrap();
    let body = assert_call(
        &only_request(&server).await,
        "POST",
        "/personal/corp/webhook",
        None,
        &Signed::Plain,
    );
    assert_eq!(body, json!({ "webHookUrl": "" }));
}

#[tokio::test]
async fn set_webhook_refuses_bad_urls_and_is_not_retried() {
    let (server, client) = setup_with(|b| b.retry(RetryPolicy::default())).await;
    mount_error(&server, 503, "unavailable").await;
    for url in [
        "http://example.com/hook",
        "https://user:pass@example.com/hook",
        "https://example.com/hook#x",
        "/hook",
    ] {
        assert!(client.set_webhook(url).await.is_err(), "{url}");
    }
    assert_eq!(request_count(&server).await, 0);
    client
        .set_webhook("https://example.com/h")
        .await
        .unwrap_err();
    assert_eq!(request_count(&server).await, 1);
}

#[tokio::test]
async fn update_sends_only_what_changes() {
    let (server, client) = setup().await;
    mount(
        &server,
        "POST",
        "/personal/corp/update",
        200,
        PROVIDER_INFO_EXAMPLE,
    )
    .await;

    let update = CompanyUpdate::new()
        .email("support@example.com")
        .logo(PNG)
        .permissions(Permissions::from_letters("psfj"));
    let info = client.update(&update).await.unwrap();
    assert_eq!(info.status, Some(RegistrationStatus::Approved));

    let body = assert_call(
        &only_request(&server).await,
        "POST",
        "/personal/corp/update",
        None,
        &Signed::Plain,
    );
    assert_eq!(
        body,
        json!({
            "email": "support@example.com",
            "logo": STANDARD.encode(PNG),
            "permissions": "psfj",
        })
    );
}

#[tokio::test]
async fn update_sends_a_phone_and_an_email_as_given() {
    let (server, client) = setup().await;
    mount(
        &server,
        "POST",
        "/personal/corp/update",
        200,
        PROVIDER_INFO_EXAMPLE,
    )
    .await;

    let update = CompanyUpdate::new().phone("+38 (067) 123-45-67").email("");
    client.update(&update).await.unwrap();

    let body = assert_call(
        &only_request(&server).await,
        "POST",
        "/personal/corp/update",
        None,
        &Signed::Plain,
    );
    assert_eq!(body, json!({ "phone": "+38 (067) 123-45-67", "email": "" }));
}

#[tokio::test]
async fn rename_and_its_cancellation() {
    let (server, client) = setup().await;
    mount(
        &server,
        "POST",
        "/personal/corp/rename",
        200,
        PROVIDER_INFO_EXAMPLE,
    )
    .await;
    mount(
        &server,
        "POST",
        "/personal/corp/rename/cancel",
        200,
        r#"{"renameRequest":{"id":"r","status":"canceled"}}"#,
    )
    .await;

    let info = client.rename("Нова назва").await.unwrap();
    let rename = info.rename_request.unwrap();
    assert_eq!(rename.status, Some(RenameStatus::Review));
    assert_eq!(rename.old_name.as_deref(), Some("Компанія"));
    client.cancel_rename().await.unwrap();
    assert!(matches!(
        client.rename("").await,
        Err(Error::InvalidRequest(_))
    ));

    let requests = server.received_requests().await.unwrap();
    assert_eq!(requests.len(), 2);
    let body = assert_call(
        &requests[0],
        "POST",
        "/personal/corp/rename",
        None,
        &Signed::Plain,
    );
    assert_eq!(body, json!({ "name": "Нова назва" }));
    let body = assert_call(
        &requests[1],
        "POST",
        "/personal/corp/rename/cancel",
        None,
        &Signed::Plain,
    );
    assert!(body.is_null());
}

#[tokio::test]
async fn revoke_grant_sends_the_request_id() {
    let (server, client) = setup().await;
    mount(
        &server,
        "POST",
        "/personal/corp/grants/revoke",
        200,
        r#"{"expiresAt":"","requestId":"uLkwh3NzFAfEkj7urj5C7AU_"}"#,
    )
    .await;
    let id = RequestId::new("uLkwh3NzFAfEkj7urj5C7AU_");
    let revoked = client.revoke_grant(&id).await.unwrap();
    assert_eq!(revoked.request_id, id);

    let body = assert_call(
        &only_request(&server).await,
        "POST",
        "/personal/corp/grants/revoke",
        None,
        &Signed::Plain,
    );
    assert_eq!(body, json!({ "requestId": "uLkwh3NzFAfEkj7urj5C7AU_" }));
}

/// Calls that change something are sent once, even when the answer is a 503: the bank
/// may have done the work.
#[tokio::test]
async fn changes_are_sent_once() {
    let update = CompanyUpdate::new().phone("380671234567");
    let id = RequestId::new("uLkwh3NzFAfEkj7urj5C7AU_");
    for call in 0..6 {
        let (server, client) = setup_with(|b| b.retry(RetryPolicy::default())).await;
        mount_error(&server, 503, "unavailable").await;
        let result = match call {
            0 => client.cancel_registration().await.map(drop),
            1 => client.update(&update).await.map(drop),
            2 => client.rename("Нова назва").await.map(drop),
            3 => client.cancel_rename().await.map(drop),
            4 => client.revoke_grant(&id).await.map(drop),
            _ => client.delete_webhook().await,
        };
        assert_eq!(
            result.unwrap_err().api_error().unwrap().status().as_u16(),
            503
        );
        assert_eq!(request_count(&server).await, 1, "call {call}");
    }
}

#[test]
fn a_base_url_with_a_path_is_refused() {
    let built = monobank_corporate::Client::builder(support::key())
        .base_url("https://proxy.example/mono")
        .build();
    assert!(matches!(built, Err(Error::InvalidRequest(_))));
    for root in ["https://proxy.example", "https://proxy.example/"] {
        monobank_corporate::Client::builder(support::key())
            .base_url(root)
            .build()
            .unwrap();
    }
}
