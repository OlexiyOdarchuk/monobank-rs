//! How answers are read where the bank may send something other than the spec's form.

#![cfg(feature = "tokio")]
#![allow(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    clippy::panic,
    reason = "helpers outside #[test] functions: clippy.toml allows these only inside them"
)]

mod support;

use futures_util::StreamExt as _;
use monobank_core::{Answer, Headers, StatusCode};
use monobank_corporate::signature::{
    Document, DocumentStatus, DocumentType, HashType, SignatureRequest, SignatureRequestId,
    SignatureStatus,
};
use monobank_corporate::{
    AccessDenied, AccessEnd, AccessRequest, AuthStatus, ClientInfo, Error, GrantsPage, Permission,
    Permissions, Registration, RequestId, SendId, Settings, calls,
};
use serde_json::{Value, json};
use support::{mount, mount_error, setup};

fn read<T: serde::de::DeserializeOwned>(body: &Value) -> T {
    serde_json::from_value(body.clone()).unwrap_or_else(|e| panic!("{e}: {body}"))
}

fn fails<T: serde::de::DeserializeOwned>(body: &Value) -> bool {
    serde_json::from_value::<T>(body.clone()).is_err()
}

/// The rule: `null` in a list or a text reads as if the field were missing.
fn null_reads_as_missing<T>(base: &Value, path: &str)
where
    T: serde::de::DeserializeOwned + PartialEq + std::fmt::Debug,
{
    let (parent, field) = path.rsplit_once('/').unwrap();
    let mut with_null = base.clone();
    with_null.pointer_mut(parent).unwrap()[field] = Value::Null;
    let mut without = base.clone();
    let object = without.pointer_mut(parent).unwrap();
    object.as_object_mut().unwrap().remove(field);
    assert_eq!(read::<T>(&with_null), read::<T>(&without), "{path}");
}

fn client_info() -> Value {
    let account = json!({"id": "a", "type": "black", "currencyCode": 980, "maskedPan": []});
    json!({
        "clientId": "c", "name": "n", "permissions": "psf", "accounts": [account], "jars": [],
        "managedClients": [{"clientId": "m", "name": "n", "accounts": [account]}],
    })
}

#[test]
fn null_lists_and_texts_of_client_info_read_as_missing() {
    for path in [
        "/name",
        "/permissions",
        "/accounts",
        "/jars",
        "/managedClients",
        "/accounts/0/maskedPan",
        "/accounts/0/currencyCode",
        "/managedClients/0/name",
        "/managedClients/0/accounts",
    ] {
        null_reads_as_missing::<ClientInfo>(&client_info(), path);
    }
    let mut body = client_info();
    body["accounts"][0]["maskedPan"] = json!([null, "537541******1234"]);
    assert_eq!(read::<ClientInfo>(&body).accounts[0].masked_pan.len(), 1);
}

#[test]
fn null_ids_stay_errors() {
    for path in ["/accounts/0/id", "/managedClients/0/clientId"] {
        let mut body = client_info();
        *body.pointer_mut(path).unwrap() = Value::Null;
        assert!(fails::<ClientInfo>(&body), "{path}");
    }
}

#[test]
fn null_lists_and_texts_of_settings_read_as_missing() {
    let settings = json!({
        "id": "k", "name": "n", "permission": "psf", "pubkey": "04", "logo": "x",
        "permissionRequest": {"id": "p", "requested": "p", "granted": "p"},
        "renameRequest": {"id": "r", "name": "n"},
    });
    for path in [
        "/logo",
        "/permissionRequest/requested",
        "/permissionRequest/granted",
        "/renameRequest/name",
    ] {
        null_reads_as_missing::<Settings>(&settings, path);
    }
}

#[test]
fn null_lists_of_a_signing_status_read_as_missing() {
    let status = json!({"requestId": "r", "documents": [
        {"name": "n", "hash": "h", "type": "pdf", "status": "pending", "signers": []},
    ]});
    for path in ["/documents", "/documents/0/signers"] {
        null_reads_as_missing::<SignatureStatus>(&status, path);
    }
    // A missing document is not a signed one.
    let mut body = status;
    body["documents"] = json!([null]);
    assert!(fails::<SignatureStatus>(&body));
}

#[test]
fn a_null_send_id_of_a_grant_is_left_out() {
    let page: GrantsPage = read(&json!({"grants": [
        {"requestIdMask": "m", "sendIds": ["jar/a", null]},
    ]}));
    assert_eq!(page.grants[0].send_ids.len(), 1);
    let page: GrantsPage = read(&json!({"grants": [{"requestIdMask": "m", "sendIds": null}]}));
    assert!(page.grants[0].send_ids.is_empty());
}

fn signing(statuses: &[&str]) -> SignatureStatus {
    let documents: Vec<Value> = statuses
        .iter()
        .map(|status| json!({"name": "n", "hash": "h", "type": "pdf", "status": status}))
        .collect();
    read(&json!({"requestId": "r", "documents": documents}))
}

/// Only signed, canceled and expired end a document: with any other status, polling
/// goes on.
#[test]
fn a_status_the_sdk_does_not_know_does_not_finish_the_signing() {
    for ended in ["signed", "canceled", "expired"] {
        assert!(signing(&["signed", ended]).is_finished(), "{ended}");
    }
    for going in ["pending", "signing", "", "Signed"] {
        assert!(!signing(&["signed", going]).is_finished(), "{going}");
    }
}

#[test]
fn a_numeric_tin_of_a_signer_is_read_as_text() {
    let status = |tin: Value| {
        json!({"requestId": "r", "documents": [{"name": "n", "hash": "h", "type": "pdf",
            "status": "signed", "signers": [{"name": "n", "certSerial": "c",
            "signature": "s", "tin": tin}]}]})
    };
    for tin in [json!("1234567890"), json!(1_234_567_890)] {
        let read: SignatureStatus = read(&status(tin));
        assert_eq!(
            read.documents[0].signers[0].tin.as_ref().unwrap().as_str(),
            "1234567890"
        );
    }
    // One signer without a number does not lose the whole status (it failed before), but
    // the document is not a signed one then.
    for bad in [Value::Null, json!(-1), json!(1.5), json!([])] {
        let read: SignatureStatus = read(&status(bad.clone()));
        assert_eq!(read.documents[0].signers[0].tin, None, "{bad}");
        assert!(!read.is_signed(), "{bad}");
    }
}

async fn access_status(status: u16, text: &str) -> Result<AuthStatus, Error> {
    let (server, client) = setup().await;
    mount_error(&server, status, text).await;
    client.access_status(&RequestId::new("request")).await
}

/// The two pending texts, whole, whatever the case and the outer or repeated spaces.
#[tokio::test]
async fn the_pending_answer_is_read_whatever_its_case_and_spaces() {
    for text in [
        "X-Request-Id unauthorized",
        "x-request-id unauthorized",
        "  X-Request-Id   Unauthorized \n",
        "request is UNAUTHORIZED yet",
        " Request  is unauthorized\tyet ",
    ] {
        let result = access_status(401, text).await;
        assert!(
            matches!(result, Ok(AuthStatus::Pending)),
            "{text:?}: {result:?}"
        );
        let (server, client) = setup().await;
        mount_error(&server, 401, text).await;
        let error = client
            .client_info(&RequestId::new("request"))
            .await
            .unwrap_err();
        assert_eq!(
            AccessDenied::of(&error),
            Some(AccessDenied::NotYetGranted),
            "{text:?}"
        );
    }
}

#[tokio::test]
async fn any_other_401_stays_an_error() {
    for text in [
        "X-Request-Id unauthorized.",
        "X-Request-Idunauthorized",
        "X-Request-Id un authorized",
        "unauthorized",
        "X-Request-Id rejected",
        "x-request-id rejected",
        "",
    ] {
        let error = access_status(401, text).await.unwrap_err();
        assert!(matches!(error, Error::Api(_)), "{text:?}: {error:?}");
        assert_ne!(AccessDenied::of(&error), Some(AccessDenied::NotYetGranted));
    }
    let error = access_status(403, "X-Request-Id unauthorized")
        .await
        .unwrap_err();
    assert!(matches!(error, Error::Api(_)));
    // Only the pending text is matched loosely.
    let error = access_status(401, "x-request-id rejected")
        .await
        .unwrap_err();
    assert_eq!(AccessDenied::of(&error), Some(AccessDenied::Other));
}

/// `{}` is how the spec writes an access without an end; no other body means that.
#[tokio::test]
async fn an_access_status_that_is_not_an_object_is_a_decode_error() {
    for body in ["[]", "[\"2027-01-31T10:00:00Z\"]", "null", "\"\"", "1", ""] {
        let (server, client) = setup().await;
        mount(&server, "GET", "/personal/auth/request", 200, body).await;
        let result = client.access_status(&RequestId::new("request")).await;
        assert!(
            matches!(result, Err(Error::Decode(_))),
            "{body:?}: {result:?}"
        );
    }
    let (server, client) = setup().await;
    mount(&server, "GET", "/personal/auth/request", 200, " {} ").await;
    let result = client.access_status(&RequestId::new("request")).await;
    assert!(matches!(result, Ok(AuthStatus::Granted(_))), "{result:?}");
}

/// Blank ids and links in the answers to creates are a decode error, as missing ones
/// are.
#[tokio::test]
async fn a_blank_id_or_link_of_a_create_is_a_decode_error() {
    for (field, blank) in [
        ("tokenRequestId", ""),
        ("tokenRequestId", " "),
        ("acceptUrl", ""),
        ("acceptUrl", " \n"),
    ] {
        let mut body = json!({"tokenRequestId": "t", "acceptUrl": "https://mbnk.app/a"});
        body[field] = json!(blank);
        let (server, client) = setup().await;
        mount(
            &server,
            "POST",
            "/personal/auth/request",
            200,
            &body.to_string(),
        )
        .await;
        let result = client.request_access(&AccessRequest::new()).await;
        assert!(
            matches!(result, Err(Error::Decode(_))),
            "{body}: {result:?}"
        );
    }
    let document = Document::new("n", "a".repeat(64), DocumentType::Pdf);
    for (field, blank) in [("requestId", ""), ("requestId", " "), ("deeplink", "")] {
        let mut body = json!({"requestId": "r", "deeplink": "https://mbnk.app/s"});
        body[field] = json!(blank);
        let (server, client) = setup().await;
        mount(
            &server,
            "POST",
            "/personal/signature/create",
            200,
            &body.to_string(),
        )
        .await;
        let request = SignatureRequest::new([document.clone()]);
        let result = client.create_signature(&request).await;
        assert!(
            matches!(result, Err(Error::Decode(_))),
            "{body}: {result:?}"
        );
    }
    let registration = Registration::new(
        "name",
        "description",
        "person",
        "380671234567",
        "a@example.com",
        support::PNG,
    );
    for blank in ["", " "] {
        let (server, client) = setup().await;
        let body = json!({"status": blank}).to_string();
        mount(&server, "POST", "/personal/auth/registration", 200, &body).await;
        let result = client.register(&registration).await;
        assert!(
            matches!(result, Err(Error::Decode(_))),
            "{body}: {result:?}"
        );
    }
}

async fn client_info_of(body: &Value) -> Result<ClientInfo, Error> {
    let (server, client) = setup().await;
    mount(
        &server,
        "GET",
        "/personal/client-info",
        200,
        &body.to_string(),
    )
    .await;
    client.client_info(&RequestId::new("request")).await
}

/// A refusal sent with a 200 is no answer whose every field is missing.
#[test]
fn a_refusal_is_not_an_empty_answer() {
    let headers = Headers::new();
    let body = br#"{"errCode":"FORBIDDEN","errText":"no"}"#;
    let answer = Answer::new(StatusCode::OK, &headers, body);
    let grant = calls::revoke_grant(&RequestId::new("request")).unwrap();
    let error = grant.finish(&answer, None).unwrap_err();
    assert_eq!(error.api_error().unwrap().code(), Some("FORBIDDEN"));
}

/// One broken character of a text does not lose the answer, nor what it is.
#[tokio::test]
async fn a_broken_character_does_not_lose_client_info() {
    for (body, name) in [
        (r#"{"permissions":"p","name":"I\ud83d"}"#, Some("I\u{fffd}")),
        (r#"{"fName":"I\ud83d"}"#, None),
    ] {
        let (server, client) = setup().await;
        mount(&server, "GET", "/personal/client-info", 200, body).await;
        let result = client.client_info(&RequestId::new("request")).await;
        match name {
            Some(name) => assert_eq!(result.unwrap().name, name),
            None => assert!(matches!(result, Err(Error::MissingData(_))), "{result:?}"),
        }
    }
}

/// A field that tells what kind of answer it is may not come twice, whatever its values.
#[tokio::test]
async fn a_mono_id_field_that_came_twice_is_an_error() {
    for (body, field) in [
        (r#"{"clientId":"c","inn":"1","inn":null}"#, "inn"),
        (r#"{"clientId":"c","inn":null,"inn":"1"}"#, "inn"),
        (
            r#"{"clientId":"c","fName":"n","email":"e","email":"e"}"#,
            "email",
        ),
    ] {
        let (server, client) = setup().await;
        mount(&server, "GET", "/personal/client-info", 200, body).await;
        let result = client.client_info(&RequestId::new("request")).await;
        let Err(Error::Decode(error)) = result else {
            panic!("{body}: {result:?}");
        };
        let expected = format!("a repeated field `{field}`");
        assert!(error.to_string().contains(&expected), "{error}");
    }
}

/// The spec: with permission `d` only the monoID fields come (and `clientId`), and no
/// `name`, `permissions`, `webHookUrl`, accounts or jars.
#[tokio::test]
async fn client_info_of_a_mono_id_access_says_so() {
    for body in [
        json!({"fName": "Іван", "lName": "Мазепа", "inn": "1234567890"}),
        json!({"clientId": "c", "birthDay": "31.12.1990"}),
        // Sent, but with nothing on file.
        json!({"addressOfBirth": "", "documentType": "", "email": ""}),
    ] {
        let result = client_info_of(&body).await;
        assert!(
            matches!(result, Err(Error::MissingData(_))),
            "{body}: {result:?}"
        );
        let message = result.unwrap_err().to_string();
        assert!(message.contains("mono_id"), "{message}");
        assert!(!message.contains("Мазепа"), "{message}");
    }
    for body in [
        // An ordinary access always has `permissions`, however little it shows.
        json!({"permissions": "p", "webHookUrl": ""}),
        json!({"permissions": "", "webHookUrl": "", "name": "n"}),
        json!({"permissions": "p", "webHookUrl": "", "fName": "n"}),
        // Without a monoID field nothing tells what kind of answer it is.
        json!({}),
        json!({"clientId": "c"}),
        // Data to give out.
        json!({"name": "n", "fName": "n"}),
    ] {
        let result = client_info_of(&body).await;
        assert!(result.is_ok(), "{body}: {result:?}");
    }
}

#[tokio::test]
async fn a_send_id_of_only_spaces_is_refused() {
    let (server, client) = setup().await;
    for bad in ["jar/ ", "jar/   ", "jar/\t"] {
        let access = AccessRequest::new()
            .permissions([Permission::Jars])
            .send_ids([SendId::new(bad)]);
        let result = client.request_access(&access).await;
        assert!(
            matches!(result, Err(Error::InvalidRequest(_))),
            "{bad:?}: {result:?}"
        );
    }
    assert_eq!(support::request_count(&server).await, 0);
}

/// The redirect goes out as written; the webhook and callback URLs stay `https`.
#[tokio::test]
async fn only_the_redirect_url_takes_an_applications_scheme() {
    const APP: &str = "myapp://auth/s3cret";
    let document = || Document::new("n", "a".repeat(64), DocumentType::Pdf);
    let (server, client) = setup().await;
    let body = r#"{"requestId":"r","deeplink":"https://mbnk.app/s"}"#;
    mount(&server, "POST", "/personal/signature/create", 200, body).await;
    let request = SignatureRequest::new([document()]).redirect_url(APP);
    assert!(!format!("{request:?}").contains("s3cret"), "{request:?}");
    client.create_signature(&request).await.unwrap();
    let sent: Value = serde_json::from_slice(&support::only_request(&server).await.body).unwrap();
    assert_eq!(sent["redirectUrl"], APP);

    let (server, client) = setup().await;
    let callback = SignatureRequest::new([document()]).callback_url(APP);
    let results = [
        client.create_signature(&callback).await.map(drop),
        client
            .request_access(&AccessRequest::new().callback(APP))
            .await
            .map(drop),
        client.set_webhook(APP).await,
        client
            .create_signature(&SignatureRequest::new([document().link(APP)]))
            .await
            .map(drop),
    ];
    for result in results {
        assert!(
            matches!(result, Err(Error::InvalidRequest(_))),
            "{result:?}"
        );
    }
    assert_eq!(support::request_count(&server).await, 0);
}

/// Rows that do not say which access they are about, or are no rows at all. None of
/// them may read as a grant (and so as one without an end).
fn unreadable_grants() -> [Value; 6] {
    [
        Value::Null,
        json!({}),
        json!({"name": "Шевченко Тарас", "expiresAt": "2026-11-01T09:00:00Z"}),
        json!({"requestIdMask": " ", "name": "Шевченко Тарас"}),
        json!({"requestIdMask": 5}),
        json!("Шевченко Тарас"),
    ]
}

#[tokio::test]
async fn an_unreadable_grant_fails_the_page_and_is_named_by_its_number() {
    for row in unreadable_grants() {
        let (server, client) = setup().await;
        let body = json!({"grants": [{"requestIdMask": "a"}, row]}).to_string();
        mount(&server, "GET", "/personal/corp/grants", 200, &body).await;
        let error = client.grants(None, None).await.unwrap_err();
        let Error::Decode(_) = error else {
            panic!("{body}: {error:?}");
        };
        let text = format!("{error} {error:?}");
        assert!(text.contains("item 2 of the list"), "{text}");
        assert!(!text.contains("Шевченко"), "{text}");
    }
}

/// Only what identifies the access is required: any other odd field reads as missing.
#[test]
fn odd_fields_of_a_grant_do_not_fail_it() {
    let page: GrantsPage = read(&json!({"grants": [{
        "requestIdMask": "m", "name": 5, "permissions": [], "sendIds": "jar/a",
        "grantedAt": {}, "expiresAt": 7,
    }]}));
    let grant = &page.grants[0];
    assert_eq!(grant.name, None);
    assert_eq!(grant.permissions, None);
    assert!(grant.send_ids.is_empty());
    assert_eq!(grant.granted_at, None);
    assert!(matches!(grant.expires_at, AccessEnd::Unknown(_)));
}

#[tokio::test]
async fn an_answer_without_grants_is_a_decode_error() {
    for body in ["{}", "[]", "", r#"{"nextCursor":"c"}"#] {
        let (server, client) = setup().await;
        mount(&server, "GET", "/personal/corp/grants", 200, body).await;
        let result = client.grants(None, None).await;
        assert!(
            matches!(result, Err(Error::Decode(_))),
            "{body:?}: {result:?}"
        );
    }
}

#[test]
fn a_document_without_a_status_does_not_hide_the_others() {
    for status in [None, Some(Value::Null)] {
        let mut odd = json!({"name": "b", "hash": "b1", "type": "pdf"});
        if let Some(status) = status {
            odd["status"] = status;
        }
        let answer: SignatureStatus = read(&json!({"requestId": "r", "documents": [
            {"name": "a", "hash": "a1", "type": "pdf", "status": "signed"},
            odd,
        ]}));
        assert_eq!(answer.documents[0].status, DocumentStatus::Signed);
        assert_eq!(
            answer.documents[1].status,
            DocumentStatus::Unknown(String::new())
        );
        assert!(!answer.is_signed());
        assert!(!answer.is_finished());
    }
}

/// The permissions that are missing are told from the empty ones; what else was read
/// stays either way.
#[tokio::test]
async fn client_info_without_permissions_keeps_what_was_read() {
    for (permissions, expected) in [
        (None, None),
        (Some(Value::Null), None),
        (Some(json!("")), Some(Permissions::new())),
        (Some(json!("p")), Some(Permissions::from_letters("p"))),
    ] {
        let (server, client) = setup().await;
        let mut body = json!({"clientId": "c", "name": "Мазепа Іван"});
        if let Some(permissions) = permissions {
            body["permissions"] = permissions;
        }
        mount(
            &server,
            "GET",
            "/personal/client-info",
            200,
            &body.to_string(),
        )
        .await;
        let info = client
            .client_info(&RequestId::new("request"))
            .await
            .unwrap();
        assert_eq!(info.permissions, expected, "{body}");
        assert_eq!(info.name, "Мазепа Іван");
    }
}

/// 64 hex digits for the two hashes whose length is known; any hex for another.
#[test]
fn a_documents_hash_is_checked_by_its_type() {
    let ok = |hash: &str, hash_type: HashType| {
        let document = Document::new("a", hash, DocumentType::Pdf).hash_type(hash_type);
        calls::create_signature(&SignatureRequest::new([document])).is_ok()
    };
    let digits = "a1".repeat(32);
    let other = HashType::Unknown("Sha384".to_owned());
    for known in [HashType::Dstu256, HashType::Gost] {
        assert!(ok(&digits, known.clone()));
        assert!(!ok(&"a1".repeat(48), known.clone()));
        assert!(!ok("a1", known));
    }
    for hash in ["a1", &"A1".repeat(48), "abc"] {
        assert!(ok(hash, other.clone()), "{hash}");
    }
    for hash in ["", " ", "g1", "a1 ", "0x12"] {
        assert!(!ok(hash, other.clone()), "{hash:?}");
    }
}

/// A struct also reads from a list, field by field.
#[tokio::test]
async fn a_list_is_not_a_client_or_a_page_of_grants() {
    let (server, client) = setup().await;
    mount(&server, "GET", "/personal/client-info", 200, "[]").await;
    let result = client.client_info(&RequestId::new("request")).await;
    assert!(matches!(result, Err(Error::Decode(_))), "{result:?}");
    for body in [r#"[[],"c"]"#, "[[]]"] {
        let (server, client) = setup().await;
        mount(&server, "GET", "/personal/corp/grants", 200, body).await;
        let result = client.grants(None, None).await;
        assert!(
            matches!(result, Err(Error::Decode(_))),
            "{body}: {result:?}"
        );
        let rows: Vec<_> = client.grants_stream(None).collect().await;
        assert!(
            matches!(rows.as_slice(), [Err(Error::Decode(_))]),
            "{body}: {rows:?}"
        );
    }
}

/// The bank takes a request without a type for Gost, so a type that may read as none is
/// refused, and the two known ones keep their length in any letter case.
#[test]
fn a_blank_hash_type_is_refused_and_a_known_one_is_known_in_any_case() {
    let ok = |hash: &str, hash_type: &str| {
        let hash_type = HashType::Unknown(hash_type.to_owned());
        let document = Document::new("a", hash, DocumentType::Pdf).hash_type(hash_type);
        calls::create_signature(&SignatureRequest::new([document])).is_ok()
    };
    let digits = "a1".repeat(32);
    for blank in ["", " ", "\t", " Sha384", "Sha384 ", "Dstu256\n"] {
        assert!(!ok(&digits, blank), "{blank:?}");
    }
    for known in ["gost", "GOST", "dstu256", "DSTU256"] {
        assert!(ok(&digits, known), "{known}");
        assert!(!ok("a1", known), "{known}");
    }
}

#[tokio::test]
async fn a_signing_request_id_is_checked_as_an_access_id() {
    let (server, client) = setup().await;
    for id in [" abc", "abc ", "\tabc", "a\nc", "a\u{0}c"] {
        let id = SignatureRequestId::new(id);
        let status = client.signature_status(&id).await;
        assert!(
            matches!(status, Err(Error::InvalidRequest(_))),
            "{status:?}"
        );
        let cancel = client.cancel_signature(&id).await;
        assert!(
            matches!(cancel, Err(Error::InvalidRequest(_))),
            "{cancel:?}"
        );
    }
    assert_eq!(support::request_count(&server).await, 0);
}
