//! What the answers of the company's calls must show, and which odd fields they may have.
//! The expected values come from the corporate spec (`v261113`): the answer of `rename` is
//! "Дані компанії із відкритим запитом renameRequest", of `rename/cancel` "Дані компанії;
//! renameRequest.status = canceled", of `update` "Оновлені дані компанії".

#![allow(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    clippy::panic,
    reason = "helpers outside #[test] functions: clippy.toml allows these only inside them"
)]

use std::fmt::Debug;

use monobank_core::{Answer, Call, Headers, StatusCode};
use monobank_corporate::calls::{self, StatementPager};
use monobank_corporate::signature::{
    Document, DocumentStatus, DocumentType, SignatureRequest, SignatureRequestId, SignatureStatus,
};
use monobank_corporate::{
    AccessEnd, AccountId, AuthStatus, ClientInfo, CompanyInfo, CompanyUpdate, Error, MonoIdInfo,
    ProlongStatus, RenameStatus, RequestId, Result, Settings, Timestamp,
};
use serde_json::{Value, json};

const ID: &str = "uLkwh3NzFAfEkj7urj5C7AU_";
const MAY_BE_DONE: &str = "may have been done";

fn finish<T>(call: Call<T>, body: &str) -> Result<T> {
    let headers = Headers::new();
    call.finish(
        &Answer::new(StatusCode::OK, &headers, body.as_bytes()),
        None,
    )
}

/// The text of a decode error, which names no id.
fn decode_error<T: Debug>(result: Result<T>, body: &str) -> String {
    let error = match result {
        Err(Error::Decode(error)) => error,
        other => panic!("{body}: {other:?}"),
    };
    assert_eq!(error.id(), None, "{body}");
    let text = format!("{error} {error:?}");
    assert!(!text.contains(ID), "{text}");
    text
}

fn read<T: serde::de::DeserializeOwned>(body: &Value) -> T {
    serde_json::from_value(body.clone()).unwrap_or_else(|e| panic!("{e}: {body}"))
}

#[test]
fn a_revoked_grant_is_the_one_asked_for() {
    let revoke = |body: &str| finish(calls::revoke_grant(&RequestId::new(ID)).unwrap(), body);
    let revoked = revoke(&json!({ "requestId": ID, "expiresAt": 5 }).to_string()).unwrap();
    assert_eq!(revoked.request_id, RequestId::new(ID));
    assert_eq!(revoked.expires_at, None);
    for body in [
        "{}",
        "[]",
        "",
        "null",
        r#"{"expiresAt":"2027-01-31T10:00:00Z"}"#,
        r#"{"requestId":null}"#,
        r#"{"requestId":""}"#,
        r#"{"requestId":5}"#,
        r#"{"requestId":"another"}"#,
        &json!([ID]).to_string(),
    ] {
        let text = decode_error(revoke(body), body);
        assert!(text.contains(MAY_BE_DONE), "{text}");
    }
}

fn with_rename(status: &str) -> String {
    json!({"status": "Approved", "renameRequest": {"id": "r", "status": status, "name": "n"}})
        .to_string()
}

#[test]
fn an_accepted_rename_shows_its_request() {
    let rename = |body: &str| finish(calls::rename("n").unwrap(), body);
    for (status, expected) in [
        ("waitSign", RenameStatus::WaitSign),
        ("review", RenameStatus::Review),
        ("approved", RenameStatus::Approved),
        ("later", RenameStatus::Unknown("later".to_owned())),
    ] {
        let info = rename(&with_rename(status)).unwrap();
        assert_eq!(info.rename_request.unwrap().status, Some(expected));
    }
    for body in [
        "{}",
        "[]",
        "",
        r#"{"status":"Approved"}"#,
        r#"{"renameRequest":null}"#,
        r#"{"renameRequest":"review"}"#,
        r#"{"renameRequest":[]}"#,
        r#"{"renameRequest":["r","review"]}"#,
        r#"{"renameRequest":{}}"#,
        r#"{"renameRequest":{"id":"r","status":null}}"#,
        r#"{"renameRequest":{"id":"r","status":" "}}"#,
        r#"{"renameRequest":{"id":"r","status":5}}"#,
    ] {
        let text = decode_error(rename(body), body);
        assert!(text.contains(MAY_BE_DONE), "{text}");
    }
}

/// A request that is over without a new name is not an open one: an error that says so.
#[test]
fn a_refused_rename_is_an_error_that_says_so() {
    for (status, word) in [
        ("declined", "declined"),
        ("signRejected", "sign"),
        ("canceled", "cancelled"),
        ("expired", "expired"),
        ("failed", "failed"),
    ] {
        let result = finish(calls::rename("n").unwrap(), &with_rename(status));
        let text = decode_error(result, status);
        assert!(
            text.contains("rename request") && text.contains(word),
            "{text}"
        );
        assert!(!text.contains(MAY_BE_DONE), "{text}");
    }
}

#[test]
fn a_cancelled_rename_is_canceled_in_the_answer() {
    let cancel = |body: &str| finish(calls::cancel_rename().unwrap(), body);
    let info = cancel(&with_rename("canceled")).unwrap();
    let request = info.rename_request.unwrap();
    assert_eq!(request.status, Some(RenameStatus::Canceled));
    for body in [
        "{}",
        "[]",
        "",
        r#"{"status":"Approved"}"#,
        r#"{"renameRequest":{}}"#,
        &with_rename("review"),
        &with_rename("approved"),
        &with_rename("later"),
    ] {
        let text = decode_error(cancel(body), body);
        assert!(text.contains(MAY_BE_DONE), "{text}");
    }
}

#[test]
fn an_update_shows_the_company() {
    let update = |body: &str| {
        let update = CompanyUpdate::new().email("a@example.com");
        finish(calls::update(&update).unwrap(), body)
    };
    for body in [
        r#"{"status":"Approved"}"#,
        r#"{"email":""}"#,
        r#"{"canRename":"yes","email":"a@example.com"}"#,
    ] {
        update(body).unwrap_or_else(|e| panic!("{body}: {e}"));
    }
    for body in [
        "{}",
        "[]",
        "",
        "null",
        r#"["Approved"]"#,
        r#"{"message":"ok"}"#,
        r#"{"email":null}"#,
    ] {
        let text = decode_error(update(body), body);
        assert!(text.contains(MAY_BE_DONE), "{text}");
    }
}

/// The spec's `RequestStatus`: `validUntil` is a date-time and `prolongStatus` is
/// `waitDecision`; an access without an end is an empty object.
#[test]
fn an_access_status_without_a_documented_field_is_an_error() {
    let status = |body: &str| finish(calls::access_status(&RequestId::new(ID)).unwrap(), body);
    let grant = |body: &str| match status(body) {
        Ok(AuthStatus::Granted(grant)) => grant,
        other => panic!("{body}: {other:?}"),
    };
    let end = AccessEnd::At("2027-01-31T10:00:00Z".parse().unwrap());
    for body in ["{}", r#"{"validUntil":null}"#] {
        assert_eq!(grant(body).valid_until, AccessEnd::Never, "{body}");
    }
    for body in [
        r#"{"validUntil":"2027-01-31T10:00:00Z"}"#,
        r#"{"validUntil":"2027-01-31T10:00:00Z","new":1}"#,
        r#"{"validUntil":"2027-01-31T10:00:00Z","prolongStatus":5}"#,
    ] {
        let grant = grant(body);
        assert_eq!(grant.valid_until, end, "{body}");
        assert_eq!(grant.prolong_status, None, "{body}");
    }
    let odd_end = grant(r#"{"validUntil":"soon","prolongStatus":"waitDecision"}"#);
    assert_eq!(odd_end.valid_until, AccessEnd::Unknown("soon".to_owned()));
    assert_eq!(odd_end.prolong_status, Some(ProlongStatus::WaitDecision));
    for body in [
        r#"{"status":"ok"}"#,
        r#"{"new":null}"#,
        r#"{"valid_until":"2027-01-31T10:00:00Z"}"#,
        r#"{"validUntil":"soon"}"#,
        r#"{"validUntil":""}"#,
        r#"{"validUntil":1801389600}"#,
        r#"{"validUntil":null,"new":1}"#,
        r#"{"prolongStatus":5}"#,
        r#"{"prolongStatus":""}"#,
        r#"{"prolongStatus":null,"validUntil":[]}"#,
    ] {
        decode_error(status(body), body);
    }
}

#[test]
fn a_signature_status_is_the_one_asked_for() {
    let status = |body: &str| {
        let id = SignatureRequestId::new(ID);
        finish(calls::signature_status(&id).unwrap(), body)
    };
    let answer = status(&json!({"requestId": ID, "documents": []}).to_string()).unwrap();
    assert_eq!(answer.request_id, SignatureRequestId::new(ID));
    for body in [
        r#"{"requestId":"another","documents":[]}"#,
        r#"{"requestId":"","documents":[]}"#,
        r#"{"requestId":" ","documents":[]}"#,
        r#"{"documents":[]}"#,
        &json!([ID, []]).to_string(),
    ] {
        decode_error(status(body), body);
    }
}

/// An odd value of an optional field: no answer is lost, and nothing is made up for it.
#[test]
fn odd_optional_fields_of_the_company_read_as_missing() {
    for odd in [json!({}), json!([1]), Value::Null] {
        let mut body = json!({
            "status": odd, "description": odd, "contactPerson": odd, "phone": odd, "email": odd,
            "canRename": odd, "permissionsPending": odd, "permissionsWhitelist": odd,
            "permissionRequest": {"id": "p", "status": odd, "requested": odd, "granted": odd,
                "cause": odd, "created": odd, "resolvedAt": odd},
            "renameRequest": {"id": "r", "status": odd, "name": odd, "oldName": odd,
                "cause": odd, "created": odd, "modified": odd, "resolvedAt": odd},
        });
        let info: CompanyInfo = read(&body);
        assert_eq!((info.can_rename, &info.phone), (None, &None), "{odd}");
        assert_eq!((&info.status, &info.email), (&None, &None), "{odd}");
        let request = info.permission_request.unwrap();
        assert_eq!((request.requested, request.granted), (None, None), "{odd}");
        assert_eq!(info.rename_request.unwrap().status, None, "{odd}");

        body["id"] = json!("k");
        body["name"] = json!("n");
        body["permission"] = json!("psf");
        body["pubkey"] = json!("04");
        body["logo"] = odd.clone();
        body["webhook"] = odd.clone();
        let settings: Settings = read(&body);
        assert_eq!(settings.can_rename, None, "{odd}");
        assert_eq!(settings.phone, None, "{odd}");
        assert_eq!(settings.webhook, None, "{odd}");
        for strict in ["id", "permission"] {
            if strict == "permission" && odd.is_null() {
                // `null` is no permissions there, as an empty text is.
                continue;
            }
            let mut body = body.clone();
            body[strict] = odd.clone();
            assert!(serde_json::from_value::<Settings>(body).is_err(), "{odd}");
        }
    }
    let info: CompanyInfo = read(&json!({"canRename": "yes", "phone": 380_671_234_567_u64}));
    assert_eq!((info.can_rename, info.phone), (None, None));
}

#[test]
fn odd_optional_fields_of_a_client_read_as_missing() {
    for odd in [json!({}), json!([1]), Value::Null] {
        let account = json!({
            "id": "a", "currencyCode": 980, "type": odd, "sendId": odd, "balance": odd,
            "creditLimit": odd, "cashbackType": odd, "iban": odd,
            "maskedPan": [odd, "537541******1234"],
        });
        let body = json!({
            "name": odd, "permissions": odd, "isAdult": odd, "accounts": [account],
            "managedClients": [{"clientId": "m", "tin": odd, "name": odd, "accounts": [account]}],
        });
        let info: ClientInfo = read(&body);
        assert_eq!((info.is_adult, &info.permissions), (None, &None), "{odd}");
        for account in [&info.accounts[0], &info.managed_clients[0].accounts[0]] {
            assert_eq!(account.balance(), None, "{odd}");
            assert_eq!(account.credit_limit(), None, "{odd}");
            assert_eq!(
                (&account.account_type, &account.cashback_type),
                (&None, &None)
            );
            assert_eq!((&account.iban, &account.send_id), (&None, &None), "{odd}");
            assert_eq!(account.masked_pan.len(), 1, "{odd}");
        }
        assert_eq!(info.managed_clients[0].tin, None, "{odd}");
        for path in [
            "/accounts/0/id",
            "/accounts/0/currencyCode",
            "/managedClients/0/clientId",
        ] {
            let mut body = body.clone();
            *body.pointer_mut(path).unwrap() = odd.clone();
            let read = serde_json::from_value::<ClientInfo>(body);
            assert!(read.is_err(), "{path} {odd}");
        }
        let identity: MonoIdInfo = read(&json!({
            "fName": "f", "lName": odd, "email": odd, "gender": odd, "documentType": odd,
            "inn": odd, "phoneNumber": odd,
        }));
        assert_eq!(identity.f_name.as_deref(), Some("f"));
        assert_eq!((identity.inn, identity.gender), (None, None), "{odd}");
    }
}

#[test]
fn odd_optional_fields_of_a_signing_read_as_missing() {
    let status = |document: &Value| -> serde_json::Result<SignatureStatus> {
        serde_json::from_value(json!({"requestId": "r", "documents": [document]}))
    };
    for odd in [json!({}), json!([1]), Value::Null] {
        let signer = json!({
            "tin": "1234567890", "signature": "s", "name": odd, "certSerial": odd, "date": odd,
            "company": odd, "edrpou": odd, "post": odd,
        });
        let document = json!({
            "status": "signed", "name": odd, "hash": odd, "hashType": odd, "type": odd,
            "link": odd, "signers": [signer],
        });
        let read = status(&document).unwrap();
        assert!(read.is_signed());
        let read = &read.documents[0];
        assert_eq!((&read.hash, &read.hash_type), (&None, &None), "{odd}");
        assert_eq!((&read.doc_type, &read.link), (&None, &None), "{odd}");
        assert_eq!(read.signers[0].cert_serial, None, "{odd}");
        assert_eq!(read.signers[0].tin.as_str(), "1234567890");
        // Who signed, and what they signed with, is what the answer is for.
        for path in ["/signers/0/tin", "/signers/0/signature"] {
            let mut document = document.clone();
            *document.pointer_mut(path).unwrap() = odd.clone();
            assert!(status(&document).is_err(), "{path} {odd}");
        }
    }
    let bare = status(&json!({"status": "pending"})).unwrap();
    assert_eq!(bare.documents[0].status, DocumentStatus::Pending);
    assert_eq!(bare.documents[0].hash, None);
    assert!(status(&json!({"status": 5})).is_err());
}

#[test]
fn a_blank_document_type_is_refused() {
    for (kind, ok) in [("", false), (" ", false), ("\t", false), ("rtf", true)] {
        let kind = DocumentType::Unknown(kind.to_owned());
        let document = Document::new("n", "a1".repeat(32), kind.clone());
        let call = calls::create_signature(&SignatureRequest::new([document]));
        match call {
            Err(Error::InvalidRequest(_)) => assert!(!ok, "{kind:?}"),
            other => assert!(ok && other.is_ok(), "{kind:?}"),
        }
    }
}

#[test]
fn a_walk_from_the_epoch_or_before_is_refused() {
    let now = Timestamp::from_second(1_767_225_600).unwrap();
    let pager = |from: i64| {
        let from = Timestamp::from_second(from).unwrap();
        StatementPager::new(
            &RequestId::new(ID),
            &AccountId::default_account(),
            from,
            None,
            now,
        )
    };
    for from in [-1_000_000_000, -1, 0] {
        assert!(
            matches!(pager(from), Err(Error::InvalidRequest(_))),
            "{from}"
        );
    }
    assert!(pager(1).is_ok());
}
