//! What every call that changes something tells its caller for each kind of answer, through
//! both clients (`monobank_core::write_answers` has the kinds and the rules).

#![cfg(all(feature = "tokio", feature = "blocking"))]

#[allow(dead_code, reason = "only the key is used here")]
mod support;

use std::path::Path;

use monobank_core::write_answers::{Bank, Repeat::Never, Reply, Table};
use monobank_corporate::signature::{Document, DocumentType, SignatureRequest, SignatureRequestId};
use monobank_corporate::{
    AccessRequest, Client, CompanyUpdate, Error, Registration, RequestId, SendId, blocking,
};

#[tokio::test]
async fn every_write_says_whether_it_may_have_been_done() {
    let bank = Bank::default();
    let client = monobank_core::__client_of!(bank, Client::builder(support::key()));
    let blocking = monobank_core::__client_of!(bank, blocking::Client::builder(support::key()));
    let id = RequestId::new("request");
    let signing = SignatureRequestId::new("signing");
    let registration = Registration::new(
        "name",
        "description",
        "person",
        "380671234567",
        "a@example.com",
        support::PNG,
    );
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
        update(&update) => Never, 200, r#"{"name":"name"}"#;
        rename("name") => Never, 200, r#"{"name":"name"}"#;
        cancel_rename() => Never, 200, r#"{"name":"name"}"#;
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
            "registration_status",
            "settings",
            "grants",
            "access_status",
            "client_info",
            "mono_id",
            "signature_status",
            "statement",
        ],
    );

    // The bank refuses, but sends the id of what it made. It opens a person's data or names
    // their signature, so it is in the body alone, whatever else is wrong with the answer.
    let answers = |field: &str| {
        let refusal = format!(r#"{{"errCode":"X","errText":"no","{field}":"made-1"}}"#);
        let broken = format!(r#"{{"{field}":"made-1","acceptUrl":7,"deeplink":7}}"#);
        [
            Reply::new(200, refusal.as_str()),
            Reply::new(200, refusal.as_str()).cut(),
            Reply::new(202, broken.as_str()),
            Reply::new(400, broken.as_str()),
            Reply::new(500, refusal),
            Reply::new(200, broken),
        ]
    };
    macro_rules! hidden {
        ($($call:ident($arg:expr), $field:literal;)*) => {$(
            for reply in answers($field) {
                for (_, result, _) in monobank_core::__with_both!(bank,
                    std::slice::from_ref(&reply), client, blocking; $call($arg))
                {
                    let error = result.unwrap_err();
                    let shown = format!("{error} {error:?} {error:#?}");
                    assert!(!shown.contains("made-1"), "{shown}");
                    let body = match &error {
                        Error::Api(e) => {
                            assert_eq!(e.id(), None);
                            e.body()
                        }
                        Error::Decode(e) => {
                            assert_eq!(e.id(), None);
                            e.body()
                        }
                        _ => panic!("{error:?}"),
                    };
                    assert!(body.contains("made-1"), "{body}");
                }
            }
        )*};
    }
    hidden!(
        request_access(&access), "tokenRequestId";
        request_access(&jars), "tokenRequestId";
        create_signature(&signature), "requestId";
    );
}
