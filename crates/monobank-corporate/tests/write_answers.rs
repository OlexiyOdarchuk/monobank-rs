//! What every call that changes something tells its caller for each kind of answer, through
//! both clients (`monobank_core::write_answers` has the kinds and the rules).

#![cfg(all(feature = "tokio", feature = "blocking"))]

mod support;

use std::path::Path;

use monobank_core::write_answers::{Bank, Repeat::Never, Table};
use monobank_corporate::signature::{Document, DocumentType, SignatureRequest, SignatureRequestId};
use monobank_corporate::{
    AccessRequest, Client, CompanyUpdate, Registration, RequestId, SendId, blocking,
};

#[tokio::test]
async fn every_write_says_whether_it_may_have_been_done() {
    let bank = Bank::default();
    let client = monobank_core::__client_of!(bank, Client::builder(support::key()));
    let blocking = monobank_core::__client_of!(bank, blocking::Client::builder(support::key()));
    let id = RequestId::new("request");
    let signing = SignatureRequestId::new("signing");
    let registration = Registration::new(support::PNG)
        .name("name")
        .description("description")
        .contact_person("person")
        .phone("380671234567")
        .email("a@example.com");
    let document = Document::new("n", "a".repeat(64), DocumentType::Pdf);
    let signature = SignatureRequest::new([document]);
    let access = AccessRequest::new();
    let jars = AccessRequest::new().send_ids([SendId::new("jar/XXXXXXXXXX")]);
    let update = CompanyUpdate::new().email("a@example.com");
    let mut table = Table::default();
    monobank_core::__every_write_answers!(table, bank, client, blocking;
        register(&registration) => Never, 200, r#"{"status":"New"}"#;
        cancel_registration() => Never, 200, r#"{"status":"New"}"#;
        set_webhook("https://example.com/hook") => Never, 200;
        delete_webhook() => Never, 200;
        update(&update) => Never, 200, r#"{"email":"a@example.com"}"#;
        rename("name") =>
            Never, 200, r#"{"renameRequest":{"status":"review","name":"name"}}"#;
        cancel_rename() =>
            Never, 200, r#"{"renameRequest":{"status":"canceled","name":"name"}}"#;
        revoke_grant(&id) => Never, 200, r#"{"requestId":"request"}"#;
        request_access(&access) =>
            Never, 200, r#"{"tokenRequestId":"r","acceptUrl":"https://mbnk.app/auth/r"}"#;
        request_access(&jars) =>
            Never, 200, r#"{"tokenRequestId":"r","acceptUrl":"https://mbnk.app/auth/r"}"#;
        create_signature(&signature) =>
            Never, 200, r#"{"requestId":"s","deeplink":"https://mbnk.app/kep/s"}"#;
        // A repeat's answer cannot be told from the one to a wrong id.
        cancel_signature(&signing) => Never, 200;
    );
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    table.finish(
        &src,
        &[
            "settings",
            "grants",
            "access_status",
            "client_info",
            "mono_id",
            "signature_status",
            "statement",
        ],
        &["registration_status"],
    );

    // It opens a person's data or names their signature.
    monobank_core::__hides_what_was_made!(bank, client, blocking, 200;
        request_access(&access) => "tokenRequestId";
        request_access(&jars) => "tokenRequestId";
        create_signature(&signature) => "requestId";
    );
}
