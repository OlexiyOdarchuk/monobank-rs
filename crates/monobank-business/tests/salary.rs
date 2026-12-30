//! Salary contacts and registries against a mock server. The answers are built from
//! the examples of corp-api's spec (1.0.2) unless a test says otherwise.

#![cfg(feature = "tokio")]
#![allow(
    clippy::unwrap_used,
    reason = "helpers outside #[test] functions: clippy.toml allows unwrap only inside them"
)]

mod support;

use std::time::Duration;

use futures_util::TryStreamExt;
use jiff::civil::date;
use monobank_business::salary::{
    BatchRegistryState, NewSalaryContact, RecipientPaymentStatus, RecipientSearch,
    RegistryProcessingState, RegistryReference, RegistryStatus, RegistryTypeAlias, SalaryContactId,
    SalaryRecipient, SalaryRegistryBatch, SalaryRegistryId, SalaryRegistryRequest,
};
use monobank_business::{
    CardNumber, Currency, Document, DocumentType, Error, Iban, IdempotencyKey, Inn, Money, Page,
    RetryPolicy, error_code,
};
use serde_json::json;
use support::{
    assert_call, assert_keyed_call, body, idempotency_key, mount, nothing_sent, only_request,
    pairs, query, requests, setup, setup_with,
};
use wiremock::matchers::{method, path};
use wiremock::{Mock, ResponseTemplate};

const CONTACT_ID: &str = "123e4567-e89b-12d3-a456-426614174000";

const CONTACT: &str = r#"{
 "id": "123e4567-e89b-12d3-a456-426614174000",
 "leClientID": 12345678,
 "fullName": "Петренко Петро Петрович",
 "inn": "3096889974",
 "documentType": "OLD_PASSPORT",
 "documentNumber": "123456",
 "documentSeries": "АБ",
 "iban": "UA213223130000026007233566001",
 "pan": "4444****18"
}"#;

fn contact_page(has_more: bool, count: usize) -> String {
    // Each contact its own id: the stream yields an id once.
    let contacts: Vec<String> = (0..count)
        .map(|i| CONTACT.replace("426614174000", &format!("42661417400{i}")))
        .collect();
    let contacts = contacts.join(",");
    format!(r#"{{"hasMore": {has_more}, "contacts": [{contacts}]}}"#)
}

fn uah(minor: i64) -> Money {
    Money::new(minor, Currency::UAH)
}

#[tokio::test]
async fn contacts_page_sends_limit_and_offset_and_decodes_the_example() {
    let (server, client) = setup().await;
    mount(
        &server,
        "GET",
        "/ext/v1/salary-contacts",
        200,
        &contact_page(true, 1),
    )
    .await;

    let page = client.salary_contacts(Page::new(50, 100)).await.unwrap();

    let request = only_request(&server).await;
    assert_call(&request, "GET", "/ext/v1/salary-contacts");
    assert_eq!(
        query(&request),
        pairs(&[("limit", "50"), ("offset", "100")])
    );
    assert_eq!(page.has_more, Some(true));
    let contact = &page.contacts[0];
    assert_eq!(contact.id.as_str(), CONTACT_ID);
    assert_eq!(contact.le_client_id, Some(12_345_678));
    assert_eq!(
        contact.full_name.as_deref(),
        Some("Петренко Петро Петрович")
    );
    assert_eq!(contact.inn.as_ref().unwrap().as_str(), "3096889974");
    assert_eq!(contact.document_type, Some(DocumentType::OldPassport));
    assert_eq!(contact.document_series.as_deref(), Some("АБ"));
    assert_eq!(contact.pan.as_ref().unwrap().as_str(), "4444****18");

    let debug = format!("{contact:?}");
    for private in [
        "етренко",
        "3096889974",
        "123456",
        "2132231300000260072335",
        "4444",
    ] {
        assert!(!debug.contains(private), "{private} in {debug}");
    }
}

#[tokio::test]
async fn contacts_stream_reads_every_page() {
    let (server, client) = setup().await;
    // The mock answers the same page every time, so the stream stops on `hasMore`.
    mount(
        &server,
        "GET",
        "/ext/v1/salary-contacts",
        200,
        &contact_page(false, 2),
    )
    .await;

    let contacts: Vec<_> = client.salary_contacts_stream().try_collect().await.unwrap();

    assert_eq!(contacts.len(), 2);
    let request = only_request(&server).await;
    assert_eq!(query(&request), pairs(&[("limit", "500"), ("offset", "0")]));
}

#[tokio::test]
async fn contacts_search_sends_the_query_but_errors_hide_it() {
    let (server, client) = setup().await;
    mount(
        &server,
        "GET",
        "/ext/v1/salary-contacts/search",
        200,
        &contact_page(false, 1),
    )
    .await;

    let page = client
        .search_salary_contacts("3096889974", Page::default())
        .await
        .unwrap();
    assert_eq!(page.contacts.len(), 1);
    let request = only_request(&server).await;
    assert_call(&request, "GET", "/ext/v1/salary-contacts/search");
    assert_eq!(
        query(&request),
        pairs(&[("query", "3096889974"), ("limit", "100"), ("offset", "0")])
    );

    let (server, client) = setup().await;
    mount(
        &server,
        "GET",
        "/ext/v1/salary-contacts/search",
        400,
        r#"{"errorCode": "VALIDATION_ERROR", "errorDescription": "bad"}"#,
    )
    .await;
    let error = client
        .search_salary_contacts("3096889974", Page::default())
        .await
        .unwrap_err();
    for text in [error.to_string(), format!("{error:?}")] {
        assert!(!text.contains("3096889974"), "{text}");
    }
}

/// The spec: `query` is optional, with `minLength: 3`. JSON Schema counts characters
/// as they are, spaces included, so only a query of 1 or 2 characters is refused.
#[tokio::test]
async fn contacts_search_refuses_queries_of_one_or_two_characters() {
    let (server, client) = setup().await;
    for short in ["a", "ab", "аб", " a"] {
        let refused = client.search_salary_contacts(short, Page::default()).await;
        assert!(
            matches!(refused, Err(Error::InvalidRequest(_))),
            "{short:?}"
        );
    }
    let refused = client.salary_contacts(Page::new(501, 0)).await;
    assert!(matches!(refused, Err(Error::InvalidRequest(_))));
    assert!(nothing_sent(&server).await);
}

#[tokio::test]
async fn contacts_search_counts_characters_as_they_are() {
    for sent in ["abc", "або", "  ab  ", "   "] {
        let (server, client) = setup().await;
        mount(
            &server,
            "GET",
            "/ext/v1/salary-contacts/search",
            200,
            &contact_page(false, 0),
        )
        .await;
        client
            .search_salary_contacts(sent, Page::default())
            .await
            .unwrap_or_else(|e| panic!("{sent:?}: {e:?}"));
        let request = only_request(&server).await;
        assert_eq!(
            query(&request),
            pairs(&[("query", sent), ("limit", "100"), ("offset", "0")]),
            "{sent:?}"
        );
    }
}

/// The spec makes `query` optional: an empty one is left out of the URL.
#[tokio::test]
async fn contacts_search_without_a_query_leaves_it_out() {
    let (server, client) = setup().await;
    mount(
        &server,
        "GET",
        "/ext/v1/salary-contacts/search",
        200,
        &contact_page(false, 1),
    )
    .await;

    let page = client
        .search_salary_contacts("", Page::new(50, 100))
        .await
        .unwrap();
    assert_eq!(page.contacts.len(), 1);
    let request = only_request(&server).await;
    assert_call(&request, "GET", "/ext/v1/salary-contacts/search");
    assert_eq!(
        query(&request),
        pairs(&[("limit", "50"), ("offset", "100")])
    );
}

#[tokio::test]
async fn one_contact_by_id() {
    let (server, client) = setup().await;
    let route = format!("/ext/v1/salary-contacts/{CONTACT_ID}");
    mount(&server, "GET", &route, 200, CONTACT).await;

    let contact = client
        .salary_contact(&SalaryContactId::new(CONTACT_ID))
        .await
        .unwrap();
    assert_eq!(contact.id.as_str(), CONTACT_ID);
    assert_call(&only_request(&server).await, "GET", &route);
}

#[tokio::test]
async fn ids_that_are_not_uuids_never_reach_another_endpoint() {
    let (server, client) = setup().await;
    for id in ["search", "batch", "../accounts", ""] {
        let id = SalaryContactId::new(id);
        assert!(matches!(
            client.salary_contact(&id).await,
            Err(Error::InvalidRequest(_))
        ));
        assert!(matches!(
            client.delete_salary_contact(&id).await,
            Err(Error::InvalidRequest(_))
        ));
    }
    let refused = client
        .salary_registry_status(&SalaryRegistryId::new("types"))
        .await;
    assert!(matches!(refused, Err(Error::InvalidRequest(_))));
    assert!(nothing_sent(&server).await);
}

#[tokio::test]
async fn create_contact_sends_the_spec_fields() {
    let (server, client) = setup().await;
    mount(&server, "POST", "/ext/v1/salary-contacts", 200, "{}").await;

    let contact = NewSalaryContact::new("Петренко", "Петро", Inn::new("3096889974").into())
        .middle_name("Петрович")
        .iban(Iban::new("UA213223130000026007233566001"))
        .pan(CardNumber::new("4444555566667777"));
    client.create_salary_contact(&contact).await.unwrap();

    let request = only_request(&server).await;
    assert_call(&request, "POST", "/ext/v1/salary-contacts");
    assert_eq!(
        body(&request),
        json!({
            "firstName": "Петро",
            "lastName": "Петренко",
            "middleName": "Петрович",
            "inn": "3096889974",
            "iban": "UA213223130000026007233566001",
            "pan": "4444555566667777",
        })
    );
}

#[tokio::test]
async fn a_contact_by_document() {
    let (server, client) = setup().await;
    mount(&server, "POST", "/ext/v1/salary-contacts", 200, "{}").await;

    let document = Document::new(DocumentType::OldPassport, "123456").series("АБ");
    let contact = NewSalaryContact::new("Петренко", "Петро", document.into());
    client.create_salary_contact(&contact).await.unwrap();

    assert_eq!(
        body(&only_request(&server).await),
        json!({
            "firstName": "Петро",
            "lastName": "Петренко",
            "documentType": "OLD_PASSPORT",
            "documentNumber": "123456",
            "documentSeries": "АБ",
        })
    );
}

#[tokio::test]
async fn changes_without_a_key_are_sent_once() {
    // A 502 after a delete that worked would make a repeat answer 404; a repeated
    // create could add a contact twice.
    let (server, client) = setup_with(|b| b.retry(quick_retries())).await;
    let route = format!("/ext/v1/salary-contacts/{CONTACT_ID}");
    mount(&server, "DELETE", &route, 502, "").await;
    mount(&server, "DELETE", "/ext/v1/salary-contacts/batch", 502, "").await;
    mount(&server, "POST", "/ext/v1/salary-contacts", 502, "").await;
    mount(
        &server,
        "POST",
        "/ext/v2/payments/salary/registries/finalize",
        502,
        "",
    )
    .await;

    let id = SalaryContactId::new(CONTACT_ID);
    assert!(client.delete_salary_contact(&id).await.is_err());
    assert!(client.delete_salary_contacts(&[id]).await.is_err());
    let contact = NewSalaryContact::new("Петренко", "Петро", Inn::new("3096889974").into());
    assert!(client.create_salary_contact(&contact).await.is_err());
    assert!(
        client
            .finalize_salary_registry(&RegistryReference::new("salary-2026-09-acme-001"))
            .await
            .is_err()
    );
    assert_eq!(requests(&server).await.len(), 4);
}

/// The two registry uploads are repeated after a 5xx, with the same key.
#[tokio::test]
async fn registry_uploads_are_repeated_with_the_same_key() {
    let (server, client) = setup_with(|b| b.retry(quick_retries())).await;
    for route in [
        "/ext/v1/payments/salary/registries",
        "/ext/v2/payments/salary/registries",
    ] {
        Mock::given(method("POST"))
            .and(path(route))
            .respond_with(ResponseTemplate::new(503))
            .up_to_n_times(1)
            .mount(&server)
            .await;
        mount(
            &server,
            "POST",
            route,
            200,
            &format!(r#"{{"id": "{CONTACT_ID}"}}"#),
        )
        .await;
    }

    let key = IdempotencyKey::new().unwrap();
    client
        .create_salary_registry(
            &registry(vec![recipient().full_name("Петренко Петро")]),
            &key,
        )
        .await
        .unwrap();
    let batch_key = IdempotencyKey::new().unwrap();
    client
        .submit_salary_registry_batch(&batch(vec![recipient()]), &batch_key)
        .await
        .unwrap();

    let sent = requests(&server).await;
    assert_eq!(sent.len(), 4);
    for (request, key) in sent.iter().zip([&key, &key, &batch_key, &batch_key]) {
        assert_eq!(idempotency_key(request).as_deref(), Some(key.as_str()));
    }
}

fn quick_retries() -> RetryPolicy {
    RetryPolicy::default().base_delay(Duration::from_millis(1))
}

#[tokio::test]
async fn delete_contacts_one_and_many() {
    let (server, client) = setup().await;
    let route = format!("/ext/v1/salary-contacts/{CONTACT_ID}");
    mount(&server, "DELETE", &route, 200, "{}").await;
    mount(
        &server,
        "DELETE",
        "/ext/v1/salary-contacts/batch",
        200,
        "{}",
    )
    .await;

    let id = SalaryContactId::new(CONTACT_ID);
    client.delete_salary_contact(&id).await.unwrap();
    client
        .delete_salary_contacts(&[
            id,
            SalaryContactId::new("9b2f1c3e-4d5a-4f6b-8c7d-1e2f3a4b5c6d"),
        ])
        .await
        .unwrap();

    let sent = requests(&server).await;
    assert_call(&sent[0], "DELETE", &route);
    assert_call(&sent[1], "DELETE", "/ext/v1/salary-contacts/batch");
    assert_eq!(
        body(&sent[1]),
        json!({"ids": [CONTACT_ID, "9b2f1c3e-4d5a-4f6b-8c7d-1e2f3a4b5c6d"]})
    );

    let refused = client.delete_salary_contacts(&[]).await;
    assert!(matches!(refused, Err(Error::InvalidRequest(_))));
}

fn recipient() -> SalaryRecipient {
    SalaryRecipient::new(
        Inn::new("3096889974").into(),
        Iban::new("UA213223130000026007233566001"),
        uah(1_100_000),
    )
}

fn registry(recipients: Vec<SalaryRecipient>) -> SalaryRegistryRequest {
    SalaryRegistryRequest::new(
        "Заробітна плата за серпень 2025",
        Iban::new("UA293220010000026000000000001"),
        RegistryTypeAlias::new("SALARY_ADVANCE"),
        date(2025, 8, 1),
        date(2025, 8, 31),
        recipients,
    )
}

#[tokio::test]
async fn create_registry_sends_the_body_and_a_uuid_key() {
    let (server, client) = setup().await;
    mount(
        &server,
        "POST",
        "/ext/v1/payments/salary/registries",
        200,
        r#"{"id": "123e4567-e89b-12d3-a456-426614174000", "state": "SAVED", "createTimestamp": "2025-08-15T10:30:00Z"}"#,
    )
    .await;

    let key = IdempotencyKey::new().unwrap();
    let created = client
        .create_salary_registry(
            &registry(vec![
                recipient()
                    .full_name("Петренко Петро Петрович")
                    .additional_purpose(" за серпень"),
            ]),
            &key,
        )
        .await
        .unwrap();
    assert_eq!(created.id.as_str(), CONTACT_ID);
    assert_eq!(created.state, Some(RegistryStatus::Saved));
    assert_eq!(
        created.created_at.unwrap().to_string(),
        "2025-08-15T10:30:00Z"
    );

    let request = only_request(&server).await;
    assert_keyed_call(
        &request,
        "POST",
        "/ext/v1/payments/salary/registries",
        key.as_str(),
    );
    assert_eq!(
        body(&request),
        json!({
            "registryName": "Заробітна плата за серпень 2025",
            "senderIban": "UA293220010000026000000000001",
            "salaryRegistryType": "SALARY_ADVANCE",
            "from": "2025-08-01",
            "to": "2025-08-31",
            "recipients": [{
                "fullName": "Петренко Петро Петрович",
                "inn": "3096889974",
                "iban": "UA213223130000026007233566001",
                "amount": 1_100_000,
                "additionalPurpose": " за серпень",
            }],
        })
    );
}

#[tokio::test]
async fn create_registry_checks_before_sending() {
    let (server, client) = setup().await;
    let key = IdempotencyKey::new().unwrap();
    let named = || recipient().full_name("Петренко Петро");

    // No full name: the one-call registry requires it.
    let refused = client
        .create_salary_registry(&registry(vec![recipient()]), &key)
        .await;
    assert!(matches!(refused, Err(Error::InvalidRequest(_))));
    // Not a UUID key.
    let refused = client
        .create_salary_registry(&registry(vec![named()]), &"key-1".parse().unwrap())
        .await;
    assert!(matches!(refused, Err(Error::InvalidRequest(_))));
    // No recipients.
    let refused = client.create_salary_registry(&registry(vec![]), &key).await;
    assert!(matches!(refused, Err(Error::InvalidRequest(_))));
    // Not hryvnias.
    let usd = SalaryRecipient::new(
        Inn::new("3096889974").into(),
        Iban::new("UA21"),
        Money::new(100, Currency::USD),
    )
    .full_name("Петренко Петро");
    let refused = client
        .create_salary_registry(&registry(vec![usd]), &key)
        .await;
    assert!(matches!(refused, Err(Error::InvalidRequest(_))));

    assert!(nothing_sent(&server).await);
}

/// `CreateSalaryRegistryRequest` requires `registryName` and `salaryRegistryType`, and
/// `SubmitSalaryRegistryBatchRequest` requires `salaryRegistryType`: a blank one is
/// refused, naming the field.
#[tokio::test]
async fn registries_refuse_blank_required_texts_before_sending() {
    let (server, client) = setup().await;
    let key = IdempotencyKey::new().unwrap();
    let named = || vec![recipient().full_name("Петренко Петро")];
    for blank in ["", " ", "\t\n"] {
        let nameless = SalaryRegistryRequest::new(
            blank,
            Iban::new("UA293220010000026000000000001"),
            RegistryTypeAlias::new("SALARY_ADVANCE"),
            date(2025, 8, 1),
            date(2025, 8, 31),
            named(),
        );
        let untyped = SalaryRegistryRequest::new(
            "Заробітна плата за серпень 2025",
            Iban::new("UA293220010000026000000000001"),
            RegistryTypeAlias::new(blank),
            date(2025, 8, 1),
            date(2025, 8, 31),
            named(),
        );
        for (field, registry) in [("registryName", nameless), ("salaryRegistryType", untyped)] {
            let error = client
                .create_salary_registry(&registry, &key)
                .await
                .unwrap_err();
            assert!(
                matches!(error, Error::InvalidRequest(_)) && error.to_string().contains(field),
                "{field} {blank:?}: {error:?}"
            );
        }
        let untyped_batch = SalaryRegistryBatch::new(
            RegistryReference::new("salary-2026-09-acme-001"),
            Iban::new("UA293220010000026000000000001"),
            RegistryTypeAlias::new(blank),
            date(2026, 9, 1),
            date(2026, 9, 30),
            vec![recipient()],
        );
        let error = client
            .submit_salary_registry_batch(&untyped_batch, &key)
            .await
            .unwrap_err();
        assert!(
            matches!(error, Error::InvalidRequest(_))
                && error.to_string().contains("salaryRegistryType"),
            "batch {blank:?}: {error:?}"
        );
    }
    assert!(nothing_sent(&server).await);
}

/// An answer without the registry's `id` is not a registry: an error, never an
/// empty id.
#[tokio::test]
async fn an_empty_answer_to_a_registry_is_not_a_success() {
    for answer in ["", "{}", "null", r#"{"state": "SAVED"}"#] {
        let (server, client) = setup().await;
        mount(
            &server,
            "POST",
            "/ext/v1/payments/salary/registries",
            200,
            answer,
        )
        .await;
        let error = client
            .create_salary_registry(
                &registry(vec![recipient().full_name("Петренко Петро")]),
                &IdempotencyKey::new().unwrap(),
            )
            .await
            .unwrap_err();
        assert!(matches!(error, Error::Decode(_)), "{answer:?}: {error:?}");

        let (server, client) = setup().await;
        mount(
            &server,
            "POST",
            "/ext/v2/payments/salary/registries",
            200,
            answer,
        )
        .await;
        let error = client
            .submit_salary_registry_batch(
                &batch(vec![recipient()]),
                &IdempotencyKey::new().unwrap(),
            )
            .await
            .unwrap_err();
        assert!(matches!(error, Error::Decode(_)), "{answer:?}: {error:?}");
    }
}

/// The spec types the batch upload's `idempotency-key` and the search's `registryId`
/// as `format: uuid`.
#[tokio::test]
async fn batch_keys_and_searched_registry_ids_are_uuids() {
    let (server, client) = setup().await;
    let refused = client
        .submit_salary_registry_batch(&batch(vec![recipient()]), &"key-1".parse().unwrap())
        .await;
    assert!(matches!(refused, Err(Error::InvalidRequest(_))));
    for id in [
        "",
        "types",
        "123e4567-e89b-12d3-a456-42661417400",
        "../finalize",
    ] {
        let search = RecipientSearch::new(
            SalaryRegistryId::new(id).into(),
            Inn::new("3096889974").into(),
        );
        let refused = client.search_salary_registry_recipients(&search).await;
        assert!(matches!(refused, Err(Error::InvalidRequest(_))), "{id:?}");
    }
    assert!(nothing_sent(&server).await);
}

#[tokio::test]
async fn registry_types_and_status() {
    let (server, client) = setup().await;
    mount(
        &server,
        "GET",
        "/ext/v1/payments/salary/registries/types",
        200,
        r#"[{"alias": "SALARY_ADVANCE", "description": "Аванс по зарплаті", "additionalPurposeAllowed": false},
            {"alias": "salary", "description": "Зарплата"}]"#,
    )
    .await;
    let route = format!("/ext/v1/payments/salary/registries/{CONTACT_ID}/status");
    mount(
        &server,
        "GET",
        &route,
        200,
        r#"{"status": "FAILED", "updatedAt": "2025-08-15T11:45:00Z", "declineReason": "Rejected by bank"}"#,
    )
    .await;

    let types = client.salary_registry_types().await.unwrap();
    assert_eq!(types[0].alias.as_str(), "SALARY_ADVANCE");
    assert_eq!(types[0].description, "Аванс по зарплаті");
    assert!(!types[1].additional_purpose_allowed);

    let status = client
        .salary_registry_status(&SalaryRegistryId::new(CONTACT_ID))
        .await
        .unwrap();
    assert_eq!(status.status, RegistryStatus::Failed);
    assert!(status.status.is_final());
    assert_eq!(status.decline_reason.as_deref(), Some("Rejected by bank"));
    assert!(!format!("{status:?}").contains("Rejected"));

    let sent = requests(&server).await;
    assert_call(&sent[0], "GET", "/ext/v1/payments/salary/registries/types");
    assert_call(&sent[1], "GET", &route);
}

fn batch(recipients: Vec<SalaryRecipient>) -> SalaryRegistryBatch {
    SalaryRegistryBatch::new(
        RegistryReference::new("salary-2026-09-acme-001"),
        Iban::new("UA293220010000026000000000001"),
        RegistryTypeAlias::new("SALARY_ADVANCE"),
        date(2026, 9, 1),
        date(2026, 9, 30),
        recipients,
    )
}

#[tokio::test]
async fn batch_upload_and_finalize() {
    let (server, client) = setup().await;
    mount(
        &server,
        "POST",
        "/ext/v2/payments/salary/registries",
        200,
        r#"{"id": "123e4567-e89b-12d3-a456-426614174000", "registryReference": "salary-2026-09-acme-001", "state": "API_LOADING", "createTimestamp": "2026-09-15T10:30:00Z"}"#,
    )
    .await;
    mount(
        &server,
        "POST",
        "/ext/v2/payments/salary/registries/finalize",
        200,
        "",
    )
    .await;

    let key = IdempotencyKey::new().unwrap();
    let document = Document::new(DocumentType::IdCard, "000123456");
    let accepted = client
        .submit_salary_registry_batch(
            &batch(vec![
                recipient(),
                SalaryRecipient::new(document.into(), Iban::new("UA21"), uah(50_000)),
            ])
            .name("Аванс за вересень"),
            &key,
        )
        .await
        .unwrap();
    assert_eq!(accepted.state, Some(BatchRegistryState::ApiLoading));
    assert_eq!(
        accepted.registry_reference.unwrap().as_str(),
        "salary-2026-09-acme-001"
    );
    client
        .finalize_salary_registry(&RegistryReference::new("salary-2026-09-acme-001"))
        .await
        .unwrap();

    let sent = requests(&server).await;
    assert_keyed_call(
        &sent[0],
        "POST",
        "/ext/v2/payments/salary/registries",
        key.as_str(),
    );
    assert_eq!(
        body(&sent[0]),
        json!({
            "registryReference": "salary-2026-09-acme-001",
            "registryName": "Аванс за вересень",
            "senderIban": "UA293220010000026000000000001",
            "salaryRegistryType": "SALARY_ADVANCE",
            "from": "2026-09-01",
            "to": "2026-09-30",
            "recipients": [
                {"inn": "3096889974", "iban": "UA213223130000026007233566001", "amount": 1_100_000},
                {"documentType": "ID_CARD", "documentNumber": "000123456", "iban": "UA21", "amount": 50000},
            ],
        })
    );
    assert_call(
        &sent[1],
        "POST",
        "/ext/v2/payments/salary/registries/finalize",
    );
    assert_eq!(
        body(&sent[1]),
        json!({"registryReference": "salary-2026-09-acme-001"})
    );
}

#[tokio::test]
async fn batch_size_is_checked() {
    let (server, client) = setup().await;
    let key = IdempotencyKey::new().unwrap();
    for size in [0, 1001] {
        let refused = client
            .submit_salary_registry_batch(&batch(vec![recipient(); size]), &key)
            .await;
        assert!(matches!(refused, Err(Error::InvalidRequest(_))), "{size}");
    }
    assert!(nothing_sent(&server).await);
}

#[tokio::test]
async fn recipient_search_by_reference_and_inn() {
    let (server, client) = setup().await;
    mount(
        &server,
        "POST",
        "/ext/v2/payments/salary/registries/recipients/search",
        200,
        r#"{
 "registryId": "123e4567-e89b-12d3-a456-426614174000",
 "registryReference": "abcd1456",
 "registryState": "DONE",
 "recipients": [{
  "id": "9b2f1c3e-4d5a-4f6b-8c7d-1e2f3a4b5c6d",
  "fullName": "Шевченко Тарас Григорович",
  "inn": "3096889974",
  "documentType": "OLD_PASSPORT",
  "documentNumber": "123456",
  "documentSeries": "АБ",
  "iban": "UA213223130000026007233566001",
  "amount": 1100000,
  "status": "DONE",
  "receiptId": "XXXX-XXXX-XXXX-XXXX",
  "errors": [{"description": "Перевірте IBAN, в ньому щось не так"}]
 }]
}"#,
    )
    .await;

    let search = RecipientSearch::new(
        RegistryReference::new("abcd1456").into(),
        Inn::new("3096889974").into(),
    );
    let found = client
        .search_salary_registry_recipients(&search)
        .await
        .unwrap();
    assert_eq!(found.registry_state, RegistryProcessingState::Done);
    let row = &found.recipients[0];
    assert_eq!(row.status, RecipientPaymentStatus::Done);
    assert_eq!(row.amount(), Some(uah(1_100_000)));
    assert_eq!(row.receipt_id.as_deref(), Some("XXXX-XXXX-XXXX-XXXX"));
    assert_eq!(row.errors.len(), 1);
    assert_eq!(
        format!("{row:?}"),
        "RegistryRecipient { status: Done, errors: 1 }"
    );
    let debug = format!("{row:#?}");
    for private in [
        "Шевченко",
        "3096889974",
        "123456",
        "1100000",
        "Перевірте",
        "9b2f1c3e",
        "XXXX",
        "6001",
    ] {
        assert!(!debug.contains(private), "{private} in {debug}");
    }

    let request = only_request(&server).await;
    assert_call(
        &request,
        "POST",
        "/ext/v2/payments/salary/registries/recipients/search",
    );
    assert_eq!(
        body(&request),
        json!({"registryReference": "abcd1456", "inn": "3096889974"})
    );
}

#[tokio::test]
async fn recipient_search_by_id_and_document_and_its_error_codes() {
    let (server, client) = setup().await;
    mount(
        &server,
        "POST",
        "/ext/v2/payments/salary/registries/recipients/search",
        409,
        r#"{"errorCode": "REGISTRY_NOT_PROCESSED", "errorDescription": "Відомість ще не передана в опрацювання банку"}"#,
    )
    .await;

    let search = RecipientSearch::new(
        SalaryRegistryId::new(CONTACT_ID).into(),
        Document::new(DocumentType::OldPassport, "123456")
            .series("АБ")
            .into(),
    );
    for debug in [format!("{search:?}"), format!("{search:#?}")] {
        assert!(!debug.contains(CONTACT_ID), "{debug}");
    }
    let error = client
        .search_salary_registry_recipients(&search)
        .await
        .unwrap_err();
    let Error::Api(api) = &error else {
        panic!("{error:?}")
    };
    assert_eq!(api.status().as_u16(), 409);
    assert_eq!(api.code(), Some(error_code::REGISTRY_NOT_PROCESSED));

    assert_eq!(
        body(&only_request(&server).await),
        json!({
            "registryId": CONTACT_ID,
            "documentType": "OLD_PASSPORT",
            "documentNumber": "123456",
            "documentSeries": "АБ",
        })
    );
}
