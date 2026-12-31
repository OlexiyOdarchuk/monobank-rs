//! `Debug` of every type with personal data: fake values in, none of them out.

use std::fmt;

use crate::signature::{
    Document, DocumentType, SignatureCreated, SignatureRequest, SignatureStatus,
};
use crate::{CompanyInfo, Registration, Settings};

/// Fake personal data: a phone, a name, an e-mail, a tax number, an ЄДРПОУ code.
const PHONE: &str = "+380671234567";
const NAME: &str = "Шевченко Тарас";
const EMAIL: &str = "taras@example.com";
const INN: &str = "3456789012";
const EDRPOU: &str = "12345678";

/// Checks that none of `hidden` is in `{:?}` or `{:#?}` of `value`, and all of `shown`
/// are in `{:?}`.
fn check<T: fmt::Debug>(value: &T, hidden: &[&str], shown: &[&str]) {
    let debug = format!("{value:?}");
    let pretty = format!("{value:#?}");
    for text in hidden {
        assert!(!debug.contains(text), "{text} in {debug}");
        assert!(!pretty.contains(text), "{text} in {pretty}");
    }
    for text in shown {
        assert!(debug.contains(text), "{text} not in {debug}");
    }
}

#[test]
fn company_registration_and_settings_hide_contacts_and_descriptions() {
    let registration = Registration::new(vec![0x89, b'P', b'N', b'G'])
        .name("Помічник")
        .description(format!("Бухгалтерія для {NAME}"))
        .contact_person(NAME)
        .phone(PHONE)
        .email(EMAIL);
    check(
        &registration,
        &[NAME, "Тарас", PHONE, EMAIL, "Бухгалтерія", "Помічник"],
        &["name: П***", "Ш***", "<4 bytes>"],
    );
    let settings: Settings = serde_json::from_str(&format!(
        r#"{{"id":"key-1","name":"Помічник","permission":"p","pubkey":"PUBKEY",
        "webhook":"https://hook.example/corp/s3cret","description":"Бухгалтерія для {NAME}",
        "contactPerson":"{NAME}","phone":"{PHONE}","email":"{EMAIL}"}}"#
    ))
    .unwrap();
    check(
        &settings,
        &[
            NAME,
            "Тарас",
            PHONE,
            EMAIL,
            "Бухгалтерія",
            "s3cret",
            "Помічник",
        ],
        &["key-1", "name: ***", "https://hook.example/***"],
    );
    let info: CompanyInfo = serde_json::from_str(&format!(
        r#"{{"description":"Бухгалтерія для {NAME}","contactPerson":"{NAME}",
        "phone":"{PHONE}","email":"{EMAIL}"}}"#
    ))
    .unwrap();
    check(
        &info,
        &[NAME, "Тарас", PHONE, EMAIL, "Бухгалтерія"],
        &["Ш***"],
    );
}

/// The company can be a sole trader, so its old and new names are a person's; the
/// operator's comments are free text about it.
#[test]
fn company_requests_hide_names_and_comments() {
    let info: CompanyInfo = serde_json::from_str(&format!(
        r#"{{"renameRequest":{{"id":"r-1","status":"failed","name":"ФОП {NAME}",
        "oldName":"Крамниця","cause":"Не той паспорт","created":"2026-12-01"}},
        "permissionRequest":{{"id":"p-1","status":"partial","requested":"ps","granted":"p",
        "cause":"Уточніть у Тараса"}}}}"#
    ))
    .unwrap();
    check(
        &info,
        &[NAME, "ФОП", "Крамниця", "паспорт", "Уточніть", "Тарас"],
        &[
            "r-1",
            "Failed",
            "name: ***",
            "old_name: Some(***)",
            "cause: Some(***)",
            "2026-12-01",
            "p-1",
            "Partial",
        ],
    );
}

#[test]
fn signing_requests_hide_document_names_and_link_paths() {
    let request = SignatureRequest::new([Document::new(
        format!("Договір {NAME}.pdf"),
        "ABCDEF0123",
        DocumentType::Pdf,
    )
    .link("https://files.example/docs/contract-1042.pdf?token=t0k")])
    .callback_url("https://shop.example/kep/cb/s3cret")
    .redirect_url("myapp://kep/done?id=1042");
    check(
        &request,
        &[NAME, "Тарас", "contract-1042", "t0k", "s3cret", "/done"],
        &[
            "ABCDEF0123",
            "https://files.example/***",
            "https://shop.example/***",
            "myapp://***",
        ],
    );
}

#[test]
fn signing_answers_hide_signers_and_name_the_request_by_its_tail() {
    let created: SignatureCreated = serde_json::from_str(
        r#"{"requestId":"sig-request-0001-7f3a","deeplink":"monobank://kep/sign?r=sig-request-0001-7f3a"}"#,
    )
    .unwrap();
    check(
        &created,
        &["sig-request-0001", "/sign"],
        &["***7f3a", "monobank://***"],
    );
    let status: SignatureStatus = serde_json::from_str(&format!(
        r#"{{"requestId":"sig-request-0001-7f3a","documents":[{{"name":"Договір {NAME}.pdf",
        "hash":"ABCDEF0123","type":"pdf","status":"signed","signers":[{{"name":"{NAME}",
        "tin":"{INN}","certSerial":"CERT-SERIAL-9","signature":"SIG-BASE64",
        "company":"ФОП {NAME}","edrpou":"{EDRPOU}","post":"Директор"}}]}}]}}"#
    ))
    .unwrap();
    check(
        &status,
        &[
            "sig-request-0001",
            NAME,
            "Тарас",
            INN,
            "CERT-SERIAL-9",
            "SIG-BASE64",
            EDRPOU,
            "Директор",
        ],
        &["***7f3a", "ABCDEF0123", "Signed"],
    );
}
