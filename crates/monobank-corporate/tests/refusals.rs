//! No call takes the bank's refusal sent with a success status for an answer, whatever
//! stands beside its `errCode`: every pure call, which both clients run, is given one.

#![cfg(feature = "tokio")]
#![allow(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    clippy::panic,
    reason = "helpers outside #[test] functions: clippy.toml allows these only inside them"
)]

mod support;

use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::net::TcpListener;

use monobank_corporate::calls::{self, GrantsPager};
use monobank_corporate::signature::{Document, DocumentType, SignatureRequest, SignatureRequestId};
use monobank_corporate::{
    AccessRequest, AccountId, AuthStatus, Client, CompanyUpdate, Error, Registration, RequestId,
    RetryPolicy,
};
use support::at;

#[test]
fn every_call_tells_a_refusal_from_an_answer() {
    let id = RequestId::new("request");
    let signing = SignatureRequestId::new("signing");
    let account = AccountId::new("a");
    let key = support::key();
    let registration = Registration::new(
        "name",
        "description",
        "person",
        "380671234567",
        "a@example.com",
        support::PNG,
    );
    let document = Document::new("n", "a".repeat(64), DocumentType::Pdf);
    monobank_core::__every_call_refuses!(calls;
        register(&registration, &key),
        registration_status(&key),
        cancel_registration(&key),
        settings(),
        grants(None, None),
        set_webhook("https://example.com/hook"),
        delete_webhook(),
        update(&CompanyUpdate::new().email("a@example.com")),
        rename("name") => r#"{"renameRequest":{"name":"name","status":"review"}}"#,
        cancel_rename() => r#"{"renameRequest":{"status":"canceled"}}"#,
        revoke_grant(&id) => r#"{"requestId":"request"}"#,
        request_access(&AccessRequest::new()),
        access_status(&id) => r#"{"validUntil":"2026-01-01T00:00:00Z"}"#,
        client_info(&id),
        mono_id(&id),
        create_signature(&SignatureRequest::new([document.clone()])),
        signature_status(&signing) => r#"{"requestId":"signing"}"#,
        cancel_signature(&signing),
        statement(&id, &account, at(5), None, at(10)),
    );
    let page = GrantsPager::new(None).unwrap().next_call().unwrap();
    assert_eq!(monobank_core::report::__takes_a_refusal_for(page), None);
}

/// Answers every request with `status` and `body`, announced `missing` bytes longer than it
/// is, and closes the connection.
fn serve(status: &'static str, body: &'static str, missing: usize) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for connection in listener.incoming() {
            let mut connection = connection.unwrap();
            let mut request = BufReader::new(connection.try_clone().unwrap());
            let (mut line, mut length) = (String::new(), 0);
            while request.read_line(&mut line).unwrap() > 2 {
                if let Some(value) = line.to_lowercase().strip_prefix("content-length:") {
                    length = value.trim().parse().unwrap();
                }
                line.clear();
            }
            request.read_exact(&mut vec![0; length]).unwrap();
            let announced = body.len() + missing;
            write!(
                connection,
                "HTTP/1.1 {status}\r\ncontent-type: application/json\r\n\
                 content-length: {announced}\r\nconnection: close\r\n\r\n{body}"
            )
            .unwrap();
        }
    });
    url
}

fn client(url: &str) -> Client {
    Client::builder(support::key())
        .base_url(url)
        .retry(RetryPolicy::none())
        .build()
        .unwrap()
}

fn is_refused<T: std::fmt::Debug>(result: &Result<T, Error>) -> bool {
    matches!(result, Err(Error::Api(error)) if error.code() == Some("X") && error.status() == 200)
}

/// Every field of an access may be missing, so a refusal read as one would be an access
/// without an end.
#[tokio::test]
async fn a_refusal_is_not_an_access_without_an_end() {
    for missing in [0, 10] {
        let url = serve("200 OK", r#"{"errCode":"X","message":"no"}"#, missing);
        let client = client(&url);
        let id = RequestId::new("request");
        let access = client.access_status(&id).await;
        assert!(is_refused(&access), "{missing}: {access:?}");
        let revoked = client.revoke_grant(&id).await;
        assert!(is_refused(&revoked), "{missing}: {revoked:?}");
    }
}

/// Only a success is looked at so: the 401 that says "not yet" says it with a code too.
#[tokio::test]
async fn a_pending_access_with_a_code_is_still_pending() {
    const BODY: &str = r#"{"errCode":"X","errorDescription":"X-Request-Id unauthorized"}"#;
    let client = client(&serve("401 Unauthorized", BODY, 0));
    let access = client.access_status(&RequestId::new("request")).await;
    assert!(matches!(access, Ok(AuthStatus::Pending)), "{access:?}");
}

#[cfg(feature = "blocking")]
#[test]
fn a_refusal_is_not_an_access_without_an_end_for_the_blocking_client() {
    let client = |url: &str| {
        monobank_corporate::blocking::Client::builder(support::key())
            .base_url(url)
            .retry(RetryPolicy::none())
            .build()
            .unwrap()
    };
    let id = RequestId::new("request");
    for missing in [0, 10] {
        let url = serve("200 OK", r#"{"errCode":"X","message":"no"}"#, missing);
        let client = client(&url);
        let access = client.access_status(&id);
        assert!(is_refused(&access), "{missing}: {access:?}");
        let revoked = client.revoke_grant(&id);
        assert!(is_refused(&revoked), "{missing}: {revoked:?}");
    }
    const BODY: &str = r#"{"errCode":"X","errorDescription":"X-Request-Id unauthorized"}"#;
    let access = client(&serve("401 Unauthorized", BODY, 0)).access_status(&id);
    assert!(matches!(access, Ok(AuthStatus::Pending)), "{access:?}");
}
