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

use monobank_core::webhook::InvalidBody;
use monobank_core::{Answer, Call, Headers, StatusCode};
use monobank_corporate::calls::{self, StatementPager};
use monobank_corporate::signature::{
    Document, DocumentStatus, DocumentType, SignatureRequest, SignatureRequestId, SignatureStatus,
    parse_callback,
};
use monobank_corporate::{
    AccessEnd, AccountId, AuthStatus, ClientInfo, CompanyInfo, CompanyUpdate, Currency, Error,
    Money, MonoIdInfo, Permissions, ProlongStatus, RenameStatus, RequestId, Result, Settings,
    Timestamp,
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
        ("rejected", RenameStatus::Unknown("rejected".to_owned())),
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
        // The last request, but not this one: another name, or none to tell by.
        r#"{"renameRequest":{"id":"r","status":"approved","name":"old"}}"#,
        r#"{"renameRequest":{"id":"r","status":"review","name":"N"}}"#,
        r#"{"renameRequest":{"id":"r","status":"declined","name":"old"}}"#,
        r#"{"renameRequest":{"id":"r","status":"review"}}"#,
        r#"{"renameRequest":{"id":"r","status":"review","name":null}}"#,
    ] {
        let text = decode_error(rename(body), body);
        assert!(text.contains(MAY_BE_DONE), "{text}");
        assert!(!text.contains("declined"), "{text}");
    }
    let spaced = finish(calls::rename(" n  n ").unwrap(), &{
        json!({"renameRequest": {"status": "review", "name": "n n"}}).to_string()
    });
    assert!(spaced.is_ok(), "{spaced:?}");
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
        // Whatever the letter case.
        ("Declined", "declined"),
        ("SIGNREJECTED", "sign"),
        ("Failed", "failed"),
    ] {
        let result = finish(calls::rename("n").unwrap(), &with_rename(status));
        // The bank says that the name stays: nothing is left open.
        assert!(
            !result.as_ref().unwrap_err().may_have_been_done(),
            "{status}"
        );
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
    assert!(cancel(&with_rename("Canceled")).is_ok());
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
        // A documented field that shows nothing.
        r#"{"status":5}"#,
        r#"{"canRename":"yes"}"#,
        r#"{"renameRequest":[]}"#,
    ] {
        let text = decode_error(update(body), body);
        assert!(text.contains(MAY_BE_DONE), "{text}");
    }
}

/// The spec's `RequestStatus`: `validUntil` is a date-time and `prolongStatus` is
/// `waitDecision`; an access without an end is an empty object. Every shape of the two
/// fields: a readable end is the end, whatever stands beside it; without one only the
/// documented object with nothing in it is an access without an end.
#[test]
fn an_access_status_whose_fields_cannot_be_read_is_an_error() {
    let status = |body: &str| finish(calls::access_status(&RequestId::new(ID)).unwrap(), body);
    let end: Timestamp = "2027-01-31T10:00:00Z".parse().unwrap();
    let readable = Some(json!("2027-01-31T10:00:00Z"));
    let past = Some(json!("2020-01-31T10:00:00Z"));
    let nothing = [None, Some(Value::Null)];
    let odd_ends = ["soon", "", " "].map(|text| Some(json!(text)));
    let odd_types = [json!(1_801_389_600), json!([]), json!({}), json!(false)].map(Some);
    let unknown = |text: &str| Some(ProlongStatus::Unknown(text.to_owned()));
    let prolongs = [
        (None, None),
        (Some(Value::Null), None),
        (Some(json!(5)), None),
        (
            Some(json!("waitDecision")),
            Some(ProlongStatus::WaitDecision),
        ),
        (Some(json!("later")), unknown("later")),
        (Some(json!("")), unknown("")),
    ];
    let ends = [
        &nothing[..],
        &[readable.clone(), past.clone()],
        &odd_ends,
        &odd_types,
    ]
    .concat();
    for valid_until in &ends {
        for (prolong, read_as) in &prolongs {
            for extra in [None, Some(Value::Null), Some(json!(1))] {
                let mut fields = serde_json::Map::new();
                for (name, value) in [
                    ("validUntil", valid_until),
                    ("prolongStatus", prolong),
                    ("new", &extra),
                ] {
                    if let Some(value) = value {
                        fields.insert(name.to_owned(), value.clone());
                    }
                }
                let body = Value::Object(fields).to_string();
                let expected = if *valid_until == readable {
                    Some(AccessEnd::At(end))
                } else if *valid_until == past {
                    // The crate has no clock here: the caller compares.
                    Some(AccessEnd::At("2020-01-31T10:00:00Z".parse().unwrap()))
                } else if nothing.contains(valid_until)
                    && nothing.contains(prolong)
                    && extra.is_none()
                {
                    Some(AccessEnd::Never)
                } else {
                    None
                };
                match (status(&body), expected) {
                    (Ok(AuthStatus::Granted(grant)), Some(expected)) => {
                        assert_eq!(grant.valid_until, expected, "{body}");
                        assert_eq!(grant.prolong_status, *read_as, "{body}");
                    }
                    (result, None) => {
                        decode_error(result, &body);
                    }
                    (result, expected) => panic!("{body}: {result:?}, not {expected:?}"),
                }
            }
        }
    }
    for body in [
        r#"{"status":"ok"}"#,
        r#"{"valid_until":"2027-01-31T10:00:00Z"}"#,
        "[]",
        "null",
        "",
    ] {
        decode_error(status(body), body);
    }
}

/// An `errorDescription` that says something is an error, as an `errCode` is.
#[test]
fn an_access_status_with_an_error_description_is_an_error() {
    let status = |body: &Value| {
        let call = calls::access_status(&RequestId::new(ID)).unwrap();
        finish(call, &body.to_string())
    };
    for mut body in [
        json!({}),
        json!({"validUntil": null}),
        json!({"validUntil": "2027-01-31T10:00:00Z"}),
        json!({"validUntil": "2027-01-31T10:00:00Z", "prolongStatus": "waitDecision"}),
        json!({"prolongStatus": "waitDecision"}),
        json!({"validUntil": "soon"}),
    ] {
        body["errorDescription"] = json!("no such request");
        assert!(matches!(status(&body), Err(Error::Api(_))), "{body}");
    }
    for blank in [json!(""), json!(" "), Value::Null] {
        let body = json!({"validUntil": "2027-01-31T10:00:00Z", "errorDescription": blank});
        assert!(
            matches!(status(&body), Ok(AuthStatus::Granted(_))),
            "{body}"
        );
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
        assert_eq!(settings.permission, Some(Permissions::from_letters("psf")));
        // Unknown permissions are `None`, not an empty set (which `null` was read as): the
        // company would look like one that may ask for nothing.
        body["permission"] = odd.clone();
        assert_eq!(read::<Settings>(&body).permission, None, "{odd}");
        body.as_object_mut().unwrap().remove("permission");
        assert_eq!(read::<Settings>(&body).permission, None, "{odd}");
        body["permission"] = json!("");
        assert_eq!(read::<Settings>(&body).permission, Some(Permissions::new()));
        body["id"] = odd.clone();
        assert!(serde_json::from_value::<Settings>(body).is_err(), "{odd}");
    }
    let info: CompanyInfo = read(&json!({"canRename": "yes", "phone": 380_671_234_567_u64}));
    assert_eq!((info.can_rename, info.phone), (None, None));
}

#[test]
fn odd_optional_fields_of_a_client_read_as_missing() {
    for odd in [json!({}), json!([1]), Value::Null] {
        let account = json!({
            "id": "a", "currencyCode": odd, "type": odd, "sendId": odd, "balance": odd,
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
            assert_eq!(account.currency_code, None, "{odd}");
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
        for path in ["/accounts/0/id", "/managedClients/0/clientId"] {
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
        let tin = read.signers[0].tin.as_ref().unwrap();
        assert_eq!(tin.as_str(), "1234567890");
        // One signer without the number or the signature: the rest of the answer stays, and
        // the document does not pass for a signed one.
        for blank in [odd, json!(""), json!(" ")] {
            for path in ["/signers/0/tin", "/signers/0/signature"] {
                let mut document = document.clone();
                *document.pointer_mut(path).unwrap() = blank.clone();
                let read = status(&document).unwrap();
                assert!(!read.is_signed() && read.is_finished(), "{path} {blank}");
                assert_eq!(read.documents[0].status, DocumentStatus::Signed);
                let signer = &read.documents[0].signers[0];
                let missing = if path.ends_with("tin") {
                    signer.tin.is_none()
                } else {
                    signer.signature.is_none()
                };
                assert!(missing, "{path} {blank}");
            }
        }
    }
    let bare = status(&json!({"status": "pending"})).unwrap();
    assert_eq!(bare.documents[0].status, DocumentStatus::Pending);
    assert_eq!(bare.documents[0].hash, None);
    assert!(status(&json!({"status": 5})).is_err());
}

/// The bank sends each field once: a body with two request ids has none to ask about.
#[test]
fn a_callback_with_two_request_ids_is_refused() {
    let body = br#"{"requestId":"a","requestId":"b"}"#;
    let error: InvalidBody = parse_callback(body).unwrap_err();
    assert!(!error.to_string().contains("\"a\""), "{error}");
    assert!(parse_callback(br#"{"requestId":"a"}"#).is_ok());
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

/// A code is a number from 1 to 999: an account with any other keeps the rest, and so do
/// the other accounts.
#[test]
fn an_account_whose_currency_is_no_code_has_none() {
    let account =
        |code: Value| json!({"id": "a", "balance": 5, "creditLimit": 7, "currencyCode": code});
    for (code, want) in [
        (json!(1), Currency::new(1)),
        (json!(999), Currency::new(999)),
        (json!(0), None),
        (json!(1000), None),
        (json!(65535), None),
        (json!(-980), None),
        (json!("000"), None),
    ] {
        let info: ClientInfo = read(
            &json!({"clientId": "c", "accounts": [account(code.clone()), account(json!(980))]}),
        );
        let odd = &info.accounts[0];
        assert_eq!((odd.balance, odd.currency_code), (Some(5), want), "{code}");
        assert_eq!(odd.balance(), want.map(|c| Money::new(5, c)), "{code}");
        assert_eq!(odd.credit_limit(), want.map(|c| Money::new(7, c)), "{code}");
        assert_eq!(info.accounts[1].currency_code, Some(Currency::UAH));
    }
}

/// One byte order mark before an answer is skipped, also where the call reads the body again:
/// an answer of a monoID access is told from an empty one.
#[test]
fn client_info_after_a_byte_order_mark_still_tells_a_mono_id_access() {
    let read = |body: &str| {
        let headers = Headers::new();
        let answer = Answer::new(StatusCode::OK, &headers, body.as_bytes());
        let id = RequestId::new(ID);
        calls::client_info(&id).unwrap().finish(&answer, None)
    };
    let identity = read("\u{feff}{\"clientId\":\"c\",\"inn\":\"1234567890\"}");
    assert!(
        matches!(identity, Err(Error::MissingData(_))),
        "{identity:?}"
    );
    let info = read("\u{feff}{\"clientId\":\"c\",\"name\":\"n\"}").unwrap();
    assert_eq!(info.name, "n");
}
