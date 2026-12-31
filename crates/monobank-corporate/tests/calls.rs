//! The pure `calls` layer: what each call would send, checked against the spec
//! (`v261113`), answers read by its parse step, and the signature a front-end of its
//! own adds. No server: the async client runs the same calls (`tests/company.rs`,
//! `access.rs`, `signature.rs` check it against a mock server), and so does the
//! blocking one (`tests/blocking.rs`).

#![allow(
    clippy::unwrap_used,
    reason = "helpers outside #[test] functions: clippy.toml allows unwrap only inside them"
)]

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use monobank_core::{Answer, Call, Headers, Method, StatusCode};
use monobank_corporate::calls::{self, StatementPager};
use monobank_corporate::signature::{Document, DocumentType, SignatureRequest, SignatureRequestId};
use monobank_corporate::{
    AccessDenied, AccessEnd, AccessRequest, AccountId, AuthStatus, CompanyUpdate, CorporateKey,
    Error, Permission, Registration, RegistrationStatus, RequestId, SendId, Timestamp,
};
use serde_json::{Value, json};

/// The key of `tests/support` (made for these tests, never registered with the bank).
const TEST_KEY: &str = "-----BEGIN EC PRIVATE KEY-----
MHQCAQEEILRmTjxr+CQlx738nebsA2oF19zDYdah2DUQ/LusIkfvoAcGBSuBBAAK
oUQDQgAESD9xl/SigVh/Lmyca4mubQcHcIses7UW6q+J5kfkfBBtFHJIcCWWZWAe
rpC1/deaqGYMVZ/LnMOaKO12rpD8og==
-----END EC PRIVATE KEY-----
";
const KEY_ID: &str = "27be533dc9936c940c86dd8dcac89aaf67d9b92f";
const PUBLIC_PEM: &str = "-----BEGIN PUBLIC KEY-----\nMFYwEAYHKoZIzj0CAQYFK4EEAAoDQgAESD9xl/SigVh/Lmyca4mubQcHcIses7UW\n6q+J5kfkfBBtFHJIcCWWZWAerpC1/deaqGYMVZ/LnMOaKO12rpD8og==\n-----END PUBLIC KEY-----\n";
const REQUEST_ID: &str = "uLkwh3NzFAfEkj7urj5C7AU_";
const SIGNING_ID: &str = "sGtN4FnxYORZQU5Me1HbYhQ";
const PNG: &[u8] = b"\x89PNG\r\n\x1a\n0000";

fn key() -> CorporateKey {
    CorporateKey::from_pem(TEST_KEY).unwrap()
}

fn at(second: i64) -> Timestamp {
    Timestamp::from_second(second).unwrap()
}

fn finish_with<T>(call: Call<T>, status: u16, body: &str) -> monobank_corporate::Result<T> {
    let headers = Headers::new();
    let status = StatusCode::from_u16(status).unwrap();
    call.finish(&Answer::new(status, &headers, body.as_bytes()), None)
}

fn body_json<T>(call: &Call<T>) -> Value {
    serde_json::from_slice(call.request().body_bytes().unwrap()).unwrap()
}

fn header<T>(call: &Call<T>, name: &str) -> Option<String> {
    call.request().headers().get_str(name).map(str::to_owned)
}

/// Method, path with query, the path template errors carry, and whether a front-end
/// may repeat it.
fn assert_request<T>(
    call: &Call<T>,
    method: Method,
    path_and_query: &str,
    route: &str,
    safe: bool,
) {
    let request = call.request();
    assert_eq!(*request.method(), method);
    assert_eq!(request.path_and_query().unwrap(), path_and_query);
    assert_eq!(request.route(), route);
    assert_eq!(request.is_replay_safe(), safe, "{path_and_query}");
}

fn invalid<T>(result: &monobank_corporate::Result<T>) -> bool {
    matches!(result, Err(Error::InvalidRequest(_)))
}

fn assert_pubkey(body: &Value) {
    let pem = STANDARD.decode(body["pubkey"].as_str().unwrap()).unwrap();
    assert_eq!(String::from_utf8(pem).unwrap(), PUBLIC_PEM);
}

#[test]
fn registration_calls() {
    let key = key();
    let registration = Registration::new(
        "Компанія",
        "Сервіс обліку персональних фінансів",
        "Роман Шевченко",
        "380671234567",
        "etc@example.com",
        PNG,
    );
    let call = calls::register(&registration, &key).unwrap();
    assert_request(
        &call,
        Method::POST,
        "/personal/auth/registration",
        "/personal/auth/registration",
        false,
    );
    let mut body = body_json(&call);
    assert_pubkey(&body);
    body.as_object_mut().unwrap().remove("pubkey");
    assert_eq!(
        body,
        json!({
            "name": "Компанія",
            "description": "Сервіс обліку персональних фінансів",
            "contactPerson": "Роман Шевченко",
            "phone": "380671234567",
            "email": "etc@example.com",
            "logo": STANDARD.encode(PNG),
        })
    );
    assert_eq!(
        finish_with(call, 200, r#"{"status":"Draft"}"#).unwrap(),
        RegistrationStatus::Draft
    );
    // HTTP 200 with `FAILED` is an error with that status (go-audit C9).
    let error = finish_with(
        calls::register(&registration, &key).unwrap(),
        200,
        r#"{"status":"FAILED"}"#,
    )
    .unwrap_err();
    assert_eq!(error.api_error().unwrap().status().as_u16(), 200);
    // The bank's code comes with it, and nothing was saved. Another status leaves that open.
    for (body, open) in [
        (r#"{"errCode":"X","status":"FAILED"}"#, false),
        (r#"{"errCode":"X","status":"Draft"}"#, true),
        (
            r#"{"errCode":"X","status":"FAILED","status":"FAILED"}"#,
            true,
        ),
        (
            r#"{"errCode":"X","status":"Draft","status":"FAILED"}"#,
            true,
        ),
        (r#"{"errCode":"X"}"#, true),
    ] {
        let call = calls::register(&registration, &key).unwrap();
        let error = finish_with(call, 200, body).unwrap_err();
        assert_eq!(error.api_error().unwrap().code(), Some("X"), "{body}");
        assert_eq!(error.to_string().contains(" may "), open, "{error}");
    }
    let bad = Registration::new("Компанія", "", "Роман", "+380671234567", "e@x.ua", PNG);
    assert!(invalid(&calls::register(&bad, &key)));

    let call = calls::registration_status(&key).unwrap();
    // A read, although a `POST`: safe to repeat.
    assert_request(
        &call,
        Method::POST,
        "/personal/auth/registration/status",
        "/personal/auth/registration/status",
        true,
    );
    let body = body_json(&call);
    assert_pubkey(&body);
    assert_eq!(body.as_object().unwrap().len(), 1);
    let state = finish_with(
        call,
        200,
        r#"{"keyId":"28a75537175a018645e6f8b14be7681791e701e0","status":"Approved"}"#,
    )
    .unwrap();
    assert_eq!(state.status, RegistrationStatus::Approved);

    let call = calls::cancel_registration(&key).unwrap();
    assert_request(
        &call,
        Method::POST,
        "/personal/auth/registration/cancel",
        "/personal/auth/registration/cancel",
        false,
    );
    assert_pubkey(&body_json(&call));
    assert_eq!(
        finish_with(call, 200, r#"{"status":"Canceled"}"#).unwrap(),
        RegistrationStatus::Canceled
    );
}

#[test]
fn company_calls() {
    let call = calls::settings().unwrap();
    assert_request(
        &call,
        Method::GET,
        "/personal/corp/settings",
        "/personal/corp/settings",
        true,
    );
    assert!(call.request().body_bytes().is_none());
    assert!(call.request().headers().is_empty());

    let call = calls::set_webhook("https://example.com/mono?k=1").unwrap();
    assert_request(
        &call,
        Method::POST,
        "/personal/corp/webhook",
        "/personal/corp/webhook",
        false,
    );
    assert_eq!(
        body_json(&call),
        json!({ "webHookUrl": "https://example.com/mono?k=1" })
    );
    // The answer's body is not read: any body is success.
    finish_with(call, 200, r#"{"anything":1}"#).unwrap();
    for bad in [
        "",
        "http://example.com/x",
        "https://u:p@example.com/",
        "https://e.com/#f",
    ] {
        assert!(calls::set_webhook(bad).is_err(), "{bad}");
    }
    let call = calls::delete_webhook().unwrap();
    assert_eq!(body_json(&call), json!({ "webHookUrl": "" }));

    let call = calls::update(&CompanyUpdate::new().email("etc@example.com")).unwrap();
    assert_request(
        &call,
        Method::POST,
        "/personal/corp/update",
        "/personal/corp/update",
        false,
    );
    assert_eq!(body_json(&call), json!({ "email": "etc@example.com" }));
    assert!(invalid(&calls::update(&CompanyUpdate::new())));

    let call = calls::rename("Нова назва").unwrap();
    assert_request(
        &call,
        Method::POST,
        "/personal/corp/rename",
        "/personal/corp/rename",
        false,
    );
    assert_eq!(body_json(&call), json!({ "name": "Нова назва" }));
    assert!(invalid(&calls::rename(" ")));

    let call = calls::cancel_rename().unwrap();
    assert_request(
        &call,
        Method::POST,
        "/personal/corp/rename/cancel",
        "/personal/corp/rename/cancel",
        false,
    );
    assert!(call.request().body_bytes().is_none());

    let call = calls::revoke_grant(&RequestId::new(REQUEST_ID)).unwrap();
    assert_request(
        &call,
        Method::POST,
        "/personal/corp/grants/revoke",
        "/personal/corp/grants/revoke",
        false,
    );
    assert_eq!(body_json(&call), json!({ "requestId": REQUEST_ID }));
    assert!(invalid(&calls::revoke_grant(&RequestId::new(""))));
}

#[test]
fn access_calls() {
    let access = AccessRequest::new()
        .permissions([
            Permission::Name,
            Permission::PersonalAccounts,
            Permission::Jars,
        ])
        .send_ids([SendId::new("jar/9FbwRMoYJt")])
        .callback("https://example.com/monobank/access")
        .use_deeplink(false);
    let call = calls::request_access(&access).unwrap();
    assert_request(
        &call,
        Method::POST,
        "/personal/auth/request",
        "/personal/auth/request",
        false,
    );
    assert_eq!(header(&call, "x-permissions").as_deref(), Some("psj"));
    assert_eq!(
        header(&call, "x-callback").as_deref(),
        Some("https://example.com/monobank/access")
    );
    assert_eq!(header(&call, "x-use-deeplink").as_deref(), Some("false"));
    assert_eq!(body_json(&call), json!({ "sendIds": ["jar/9FbwRMoYJt"] }));
    let created = finish_with(
        call,
        200,
        r#"{"acceptUrl":"https://mbnk.app/auth/uLkwh3NzFAfEkj7urj5C7AU_","tokenRequestId":"uLkwh3NzFAfEkj7urj5C7AU_"}"#,
    )
    .unwrap();
    assert_eq!(created.request_id, RequestId::new(REQUEST_ID));
    let call = calls::request_access(&AccessRequest::new()).unwrap();
    assert!(call.request().body_bytes().is_none());
    assert!(call.request().headers().is_empty());

    let id = RequestId::new(REQUEST_ID);
    let status = || calls::access_status(&id).unwrap();
    let call = status();
    assert_request(
        &call,
        Method::GET,
        "/personal/auth/request",
        "/personal/auth/request",
        true,
    );
    assert_eq!(header(&call, "x-request-id").as_deref(), Some(REQUEST_ID));
    let granted = finish_with(
        call,
        200,
        r#"{"prolongStatus":"waitDecision","validUntil":"2027-01-31T10:00:00Z"}"#,
    )
    .unwrap();
    let AuthStatus::Granted(grant) = granted else {
        panic!("{granted:?}")
    };
    assert_eq!(grant.valid_until, AccessEnd::At(at(1_801_389_600)));
    assert!(finish_with(status(), 200, "{}").unwrap().is_granted());
    for text in ["X-Request-Id unauthorized", "Request is unauthorized yet"] {
        let body = json!({ "errorDescription": text }).to_string();
        assert_eq!(
            finish_with(status(), 401, &body).unwrap(),
            AuthStatus::Pending,
            "{text}"
        );
    }
    let body = json!({ "errorDescription": "X-Request-Id rejected" }).to_string();
    let error = finish_with(status(), 401, &body).unwrap_err();
    assert_eq!(AccessDenied::of(&error), Some(AccessDenied::Rejected));
    let body = json!({ "errorDescription": "Request not found" }).to_string();
    let error = finish_with(status(), 404, &body).unwrap_err();
    assert_eq!(AccessDenied::of(&error), Some(AccessDenied::NotFound));
    for bad in ["", " rid", "rid ", "\trid", "r\u{7f}id"] {
        assert!(
            invalid(&calls::access_status(&RequestId::new(bad))),
            "{bad:?}"
        );
        assert!(
            invalid(&calls::client_info(&RequestId::new(bad))),
            "{bad:?}"
        );
    }

    let call = calls::client_info(&id).unwrap();
    assert_request(
        &call,
        Method::GET,
        "/personal/client-info",
        "/personal/client-info",
        true,
    );
    assert_eq!(header(&call, "x-request-id").as_deref(), Some(REQUEST_ID));
}

#[test]
fn statement_calls() {
    let id = RequestId::new(REQUEST_ID);
    let account = AccountId::new("kKGVoZuHWzqVoZuH");
    let now = at(1_554_480_000);
    let call = calls::statement(
        &id,
        &account,
        at(1_554_466_347),
        Some(at(1_554_476_347)),
        now,
    )
    .unwrap();
    assert_request(
        &call,
        Method::GET,
        "/personal/statement/kKGVoZuHWzqVoZuH/1554466347/1554476347",
        "/personal/statement/{account}/{from}/{to}",
        true,
    );
    assert_eq!(header(&call, "x-request-id").as_deref(), Some(REQUEST_ID));
    let key = call.request().limiter_key_str().unwrap().to_owned();
    assert!(!key.contains(REQUEST_ID));
    assert!(!key.contains(account.as_str()));
    let mut pager = StatementPager::new(&id, &account, at(1_554_466_347), None, now).unwrap();
    assert_eq!(
        pager
            .next_call()
            .unwrap()
            .unwrap()
            .request()
            .limiter_key_str(),
        Some(key.as_str())
    );
    let call = calls::statement(&id, &account, at(1_554_466_347), None, now).unwrap();
    assert_eq!(call.request().limiter_key_str(), Some(key.as_str()));
    assert_request(
        &call,
        Method::GET,
        "/personal/statement/kKGVoZuHWzqVoZuH/1554466347",
        "/personal/statement/{account}/{from}",
        true,
    );
    // `to = None` is checked against `now`, the bank's clock.
    assert!(invalid(&calls::statement(
        &id,
        &account,
        at(100),
        None,
        at(100)
    )));
    assert!(invalid(&calls::statement(
        &id,
        &account,
        at(0),
        Some(at(2_682_001)),
        now
    )));
    assert!(calls::statement(&id, &account, at(0), Some(at(2_682_000)), now).is_ok());
    assert!(invalid(&calls::statement(
        &RequestId::new(""),
        &account,
        at(0),
        Some(at(1)),
        now
    )));
}

#[test]
fn signature_calls() {
    let hash = "DE50349D679C55142B182DF0145D0B6EF6EF9879FB79B23D5D598CEB2E50643A";
    let request = SignatureRequest::new([Document::new("Акт", hash, DocumentType::Pdf)])
        .callback_url("https://example.com/kep");
    let call = calls::create_signature(&request).unwrap();
    assert_request(
        &call,
        Method::POST,
        "/personal/signature/create",
        "/personal/signature/create",
        false,
    );
    assert_eq!(
        body_json(&call),
        json!({
            "documents": [{"name": "Акт", "hash": hash, "type": "pdf", "hashType": "Dstu256"}],
            "callbackUrl": "https://example.com/kep",
        })
    );
    assert!(calls::create_signature(&SignatureRequest::new([])).is_err());

    let id = SignatureRequestId::new(SIGNING_ID);
    let call = calls::signature_status(&id).unwrap();
    assert_request(
        &call,
        Method::GET,
        "/personal/signature/status?requestId=sGtN4FnxYORZQU5Me1HbYhQ",
        "/personal/signature/status",
        true,
    );
    let call = calls::cancel_signature(&id).unwrap();
    assert_request(
        &call,
        Method::DELETE,
        "/personal/signature/cancel?requestId=sGtN4FnxYORZQU5Me1HbYhQ",
        "/personal/signature/cancel",
        false,
    );
    finish_with(call, 200, "{}").unwrap();
    assert!(invalid(&calls::signature_status(&SignatureRequestId::new(
        ""
    ))));
    assert!(invalid(&calls::cancel_signature(&SignatureRequestId::new(
        ""
    ))));
}

/// Signatures the crate made before the calls layer, at 1797499417 with the test key,
/// printed by the old `CorporateAuth` on 2026-12-24. The first two sign the same
/// messages as two of go-monobank-sdk's vectors (`src/auth.rs`); Go signs with a random
/// nonce, so its signatures are other bytes, which verify with the same key.
/// ECDSA here is deterministic (RFC 6979), so the same request, key and time must give
/// the same bytes through `calls`.
#[test]
fn calls_sign_as_the_crate_signed_before() {
    const TIME: i64 = 1_797_499_417;
    let key = key();
    let id = RequestId::new(REQUEST_ID);
    let account = AccountId::new("kKGVoZuHWzqVoZuH");
    let registration = Registration::new("К", "", "Р", "380671234567", "e@x.ua", PNG);
    let cases: Vec<(Call<()>, bool, &str)> = vec![
        (
            calls::settings().unwrap().map(drop),
            true,
            "MEUCIQCjwbjDVnpQ5QxnQg23JQi+UfdnSdCwu8aEpzm6YXk6JgIgLkXwHrPIILwupSQ4el9Gy/8QzlByvabjNe/kAhuao4c=",
        ),
        (
            calls::client_info(&id).unwrap().map(drop),
            true,
            "MEQCIBF/8khtm9hWtL0K6UbiQwGTBp0jSPmSUIQxa5em1agvAiB0i+iOgzELVPF4xhkWMEHQijhpQPaSdOFdZBs+K92zaw==",
        ),
        (
            calls::request_access(&AccessRequest::new().permissions([
                Permission::Name,
                Permission::PersonalAccounts,
                Permission::SoleProprietorAccounts,
            ]))
            .unwrap()
            .map(drop),
            true,
            "MEQCIDHh4Fv3rDs6haPHHbAjDHk8l62bexYlgt0H7mLKi7mfAiB+FGrUNSofhtWk6SWKu3326/Taz/LO0pJIy6cPaBVSXw==",
        ),
        (
            calls::register(&registration, &key).unwrap().map(drop),
            false,
            "MEQCIAsMLyy5c7dGjmBuquyzZFzdtSYAiiXGDetm3+n1aRKKAiBBOZVgzWoofuLc9IHdpXb5Oum5InYY6i5+m7PysHgXiw==",
        ),
        (
            calls::statement(
                &id,
                &account,
                at(1_554_466_347),
                Some(at(1_554_476_347)),
                at(1_554_480_000),
            )
            .unwrap()
            .map(drop),
            true,
            "MEUCIQCzrtdAvjhPHRJvq52SUMoj4MkBCEQtgllbvzESMQdWuAIgXynLc7TTnaF2mEcBmF5xb5ZbMf+1AnfSe4SKAS1FZ2o=",
        ),
        (
            calls::signature_status(&SignatureRequestId::new(SIGNING_ID))
                .unwrap()
                .map(drop),
            true,
            "MEUCIQDyg4Beb1VX4NUB+B56+AmvIu8pqiOMvt+1yfEJEsEBrAIgIZf48M7JJljewkimxBDRhfSEjrqfb/5f905qJM877PQ=",
        ),
    ];
    for (call, key_id, sign) in cases {
        let route = call.request().route();
        let headers = calls::signature_headers(&key, call.request(), at(TIME)).unwrap();
        assert_eq!(headers.get_str("x-sign"), Some(sign), "{route}");
        assert_eq!(headers.get_str("x-time"), Some("1797499417"), "{route}");
        assert_eq!(
            headers.get_str("x-key-id"),
            key_id.then_some(KEY_ID),
            "{route}"
        );
        assert_eq!(headers.len(), if key_id { 3 } else { 2 }, "{route}");
        assert!(headers.get("x-sign").unwrap().is_sensitive(), "{route}");
    }
}

fn row(id: &str, time: i64) -> String {
    format!(
        r#"{{"id":"{id}","time":{time},"description":"","mcc":0,"originalMcc":0,"hold":false,"amount":-1,"operationAmount":-1,"currencyCode":980,"commissionRate":0,"cashbackAmount":0,"balance":0}}"#
    )
}

/// The pager is personal's walk with `X-Request-Id` on every call: fed the same
/// answers, it asks for the same windows as personal's own pager.
#[test]
fn the_statement_pager_walks_like_personals_with_the_request_id() {
    let id = RequestId::new(REQUEST_ID);
    let account = AccountId::new("kKGVoZuHWzqVoZuH");
    let day = 24 * 60 * 60;
    let now = at(1_767_225_600);
    let from = at(1_767_225_600 - 70 * day);
    let mut ours = StatementPager::new(&id, &account, from, None, now).unwrap();
    let mut theirs =
        monobank_personal::calls::StatementPager::new(&account, from, None, now).unwrap();
    // A full first answer (500 rows), so the window is asked again below its oldest
    // second; then empty answers to the end.
    let mut full: Vec<String> = (0..500)
        .map(|i| row(&format!("r{i}"), 1_767_225_000 - i))
        .collect();
    // The oldest cannot be read, but its time can.
    full[499] = format!(r#"{{"id":"r499","time":{}}}"#, 1_767_225_000 - 499);
    let full = format!("[{}]", full.join(","));
    let mut answers = vec![full.as_str()];
    let mut calls_made = 0;
    let mut given = (0, 0);
    loop {
        let (Some(call), Some(personal)) = (ours.next_call(), theirs.next_call()) else {
            assert!(ours.next_call().is_none() && theirs.next_call().is_none());
            break;
        };
        let (call, personal) = (call.unwrap(), personal.unwrap());
        calls_made += 1;
        assert_eq!(
            call.request().path().unwrap(),
            personal.request().path().unwrap()
        );
        assert_eq!(
            call.request().route(),
            "/personal/statement/{account}/{from}/{to}"
        );
        assert_eq!(header(&call, "x-request-id").as_deref(), Some(REQUEST_ID));
        assert!(call.request().is_replay_safe());
        let answer = answers.pop().unwrap_or("[]");
        let got = ours.take(finish_with(call, 200, answer).unwrap());
        let want = theirs.take(finish_with(personal, 200, answer).unwrap());
        assert_eq!(format!("{got:?}"), format!("{want:?}"));
        for row in got {
            match row {
                Ok(_) => given.0 += 1,
                Err(Error::Row(row)) => {
                    assert_eq!((row.number(), row.field()), (500, Some("amount")));
                    given.1 += 1;
                }
                Err(error) => panic!("{error:?}"),
            }
        }
    }
    assert_eq!(given, (499, 1));
    // Three windows of at most 31 days over 70 days, one asked twice.
    assert_eq!(calls_made, 4);
    assert_eq!((ours.resume_from(), theirs.resume_from()), (now, now));
}

#[test]
fn the_statement_pager_checks_before_the_first_call() {
    let account = AccountId::default_account();
    let now = at(1_767_225_600);
    for bad in ["", " rid", "r\u{7f}id"] {
        assert!(
            invalid(&StatementPager::new(
                &RequestId::new(bad),
                &account,
                at(0),
                None,
                now
            )),
            "{bad:?}"
        );
    }
    let id = RequestId::new(REQUEST_ID);
    assert!(invalid(&StatementPager::new(
        &id,
        &account,
        at(10),
        Some(at(5)),
        now
    )));
    assert!(invalid(&StatementPager::new(
        &id,
        &account,
        at(1_767_225_601),
        None,
        now
    )));
}

#[test]
fn mono_id_roundtrips_without_debug_disclosure() {
    use monobank_corporate::ClientInfo;
    let mut data = serde_json::json!({
        "clientId": "3MSaMMtczs",
        "addressOfBirth": "birthplace", "addressOfRegistration": "residence",
        "birthDay": "31.12.1990", "email": "client@example.com",
        "fName": "Іван", "lName": "Мазепа", "mName": "Степанович",
        "inn": "1234567890", "passportNumber": "123456",
        "passportSeries": "АА", "phoneNumber": "380501234567"
    });
    for (doc, gender) in [
        ("idpassport", "man"),
        ("passport", "woman"),
        ("", ""),
        ("future-document", "future-gender"),
    ] {
        data["documentType"] = doc.into();
        data["gender"] = gender.into();
        let call = calls::mono_id(&RequestId::new(REQUEST_ID)).unwrap();
        let client = finish_with(call, 200, &data.to_string()).unwrap();
        let ordinary: ClientInfo = serde_json::from_value(data.clone()).unwrap();
        let public = serde_json::to_value(ordinary).unwrap();
        let wire = serde_json::to_value(&client).unwrap();
        let anonymous: monobank_corporate::MonoIdInfo = serde_json::from_str("{}").unwrap();
        assert_eq!(format!("{client:?}"), format!("{anonymous:?}"));
        for (key, value) in data.as_object().unwrap() {
            assert_eq!(wire[key], *value, "{key}");
            // `clientId` is the one field both answers have.
            assert_eq!(public.get(key).is_some(), key == "clientId", "{key}");
        }
    }
}

#[test]
fn mono_id_client_id_and_missing_registration() {
    let id = RequestId::new(REQUEST_ID);
    let client = finish_with(
        calls::mono_id(&id).unwrap(),
        200,
        r#"{"clientId":"3MSaMMtczs","fName":"Іван"}"#,
    )
    .unwrap();
    assert_eq!(client.client_id.unwrap().as_str(), "3MSaMMtczs");
    assert!(matches!(
        finish_with(calls::mono_id(&id).unwrap(), 500, "{}"),
        Err(Error::Api(_))
    ));
    assert!(invalid(&calls::mono_id(&RequestId::new(""))));
}

#[test]
fn grants_page_and_cursor() {
    use monobank_corporate::GrantCursor;
    let path = "/personal/corp/grants";
    let first = calls::grants(None, None).unwrap();
    assert_request(&first, Method::GET, path, path, true);
    assert!(first.request().body_bytes().is_none());
    let body = r#"{
        "grants": [{
            "expiresAt":"2026-11-01T09:00:00Z", "grantedAt":"2026-05-01T09:00:00Z",
            "name":"Шевченко Тарас", "permissions":"psf",
            "requestIdMask":"uLkw…5C7A", "sendIds":["masked-account"]
        }, {"requestIdMask":"ab12…z9y8","expiresAt":null}],
        "nextCursor":"private+/="
    }"#;
    let page = finish_with(first, 200, body).unwrap();
    let grant = &page.grants[0];
    assert_eq!(
        grant.granted_at.unwrap().to_string(),
        "2026-05-01T09:00:00Z"
    );
    assert_eq!(grant.expires_at, AccessEnd::At(at(1_793_523_600)));
    assert_eq!(grant.send_ids[0].as_str(), "masked-account");
    assert_eq!(page.grants[1].expires_at, AccessEnd::Never);
    let mask = &grant.request_id_mask;
    assert_eq!(mask.as_str(), "uLkw…5C7A");
    let cursor = page.next_cursor.as_ref().unwrap();
    let debug = format!("{page:?} {grant:?} {mask:?} {cursor:?}");
    for private in ["private", "Шевченко", "uLkw", "5C7A", "masked-account"] {
        assert!(!debug.contains(private));
    }
    for limit in [1, 100] {
        let next = calls::grants(Some(limit), Some(cursor)).unwrap();
        assert_request(
            &next,
            Method::GET,
            &format!("{path}?limit={limit}&cursor=private%2B%2F%3D"),
            path,
            true,
        );
        let last = finish_with(next, 200, r#"{"grants":[],"nextCursor":null}"#).unwrap();
        assert!(last.next_cursor.is_none());
    }
    for n in [0, 101] {
        assert!(invalid(&calls::grants(Some(n), None)));
    }
    assert!(invalid(&calls::grants(None, Some(&GrantCursor::new(" ")))));
}

/// The spec: the last page has a null `nextCursor`. A blank one is sent back as "from
/// the start" by a loop that only looks for `None`, so it is the end too.
#[test]
fn a_blank_next_cursor_ends_the_list() {
    for body in [
        r#"{"grants":[],"nextCursor":""}"#,
        r#"{"grants":[],"nextCursor":" "}"#,
        r#"{"grants":[],"nextCursor":null}"#,
        r#"{"grants":[]}"#,
    ] {
        let page = finish_with(calls::grants(None, None).unwrap(), 200, body).unwrap();
        assert!(page.next_cursor.is_none(), "{body}");
    }
    // The bank wants a cursor exactly as it gave it.
    let page = finish_with(
        calls::grants(None, None).unwrap(),
        200,
        r#"{"grants":[],"nextCursor":" x "}"#,
    )
    .unwrap();
    assert_eq!(page.next_cursor.unwrap().as_str(), " x ");
}

#[test]
fn null_lists_of_a_grants_page_are_empty() {
    let read = |body: &str| finish_with(calls::grants(None, None).unwrap(), 200, body).unwrap();
    assert!(read(r#"{"grants":null}"#).grants.is_empty());
    let page = read(r#"{"grants":[{"requestIdMask":"a","sendIds":null},{"requestIdMask":"b"}]}"#);
    assert_eq!(page.grants.len(), 2);
    assert!(page.grants.iter().all(|grant| grant.send_ids.is_empty()));
}

/// One odd time does not hide the other grants, and an end that cannot be read does not
/// look like an access without an end.
#[test]
fn an_odd_time_does_not_fail_the_grants_page() {
    let rows = [
        r#""expiresAt":"""#,
        r#""expiresAt":"2026-11-01","grantedAt":"01.05.2026""#,
        r#""expiresAt":"2026-11-01T09:00:00""#,
        r#""expiresAt":"2026-11-01T09:00:00Z""#,
        r#""expiresAt":null"#,
        r#""grantedAt":1801389600"#,
        r#""grantedAt":"2026-05-01T09:00:00Z""#,
    ]
    .map(|fields| format!(r#"{{"requestIdMask":"m",{fields}}}"#));
    let body = format!(r#"{{"grants":[{}]}}"#, rows.join(","));
    let page = finish_with(calls::grants(None, None).unwrap(), 200, &body).unwrap();
    let ends: Vec<_> = page.grants.iter().map(|g| g.expires_at.clone()).collect();
    assert_eq!(
        ends,
        [
            AccessEnd::Unknown(String::new()),
            AccessEnd::Unknown("2026-11-01".to_owned()),
            AccessEnd::Unknown("2026-11-01T09:00:00".to_owned()),
            AccessEnd::At(at(1_793_523_600)),
            // Only `null` is "no end" (the spec: "null — безстроковий"); this test
            // first took a missing `expiresAt` for it too.
            AccessEnd::Never,
            AccessEnd::Unknown(String::new()),
            AccessEnd::Unknown(String::new()),
        ]
    );
    assert_eq!(page.grants[1].granted_at, None);
    assert_eq!(page.grants[5].granted_at, None);
    assert_eq!(page.grants[6].granted_at, Some(at(1_777_626_000)));
}

/// A page says which row has the field twice, and which field, but no value of it.
#[test]
fn a_repeated_field_in_a_grant_names_the_row_and_the_field() {
    let good = r#"{"requestIdMask":"m","expiresAt":null}"#;
    for (row, field) in [
        (
            r#"{"requestIdMask":"SECRET","requestIdMask":"SECRET","expiresAt":null}"#,
            "requestIdMask",
        ),
        // Behind a field that does not fit.
        (
            r#"{"requestIdMask":7,"name":"SECRET","name":null,"expiresAt":null}"#,
            "name",
        ),
    ] {
        let body = format!(r#"{{"grants":[{good},{row}]}}"#);
        let error = finish_with(calls::grants(None, None).unwrap(), 200, &body).unwrap_err();
        let text = format!("{error} {error:?}");
        assert!(
            text.contains(&format!("a repeated field `{field}`")),
            "{text}"
        );
        assert!(text.contains("row 2 of `grants`"), "{text}");
        assert!(!text.contains("SECRET"), "{text}");
    }
    let unread = r#"{"requestIdMask":"m","expiresAt":null,"new":1,"new":2}"#;
    let body = format!(r#"{{"grants":[{good},{unread}]}}"#);
    let page = finish_with(calls::grants(None, None).unwrap(), 200, &body).unwrap();
    assert_eq!(page.grants.len(), 2);
}

/// The fields the spec marks "Лише monoID"; it does not return them without `d`.
const IDENTITY_FIELDS: [&str; 13] = [
    "addressOfBirth",
    "addressOfRegistration",
    "birthDay",
    "documentType",
    "email",
    "fName",
    "lName",
    "mName",
    "gender",
    "inn",
    "passportNumber",
    "passportSeries",
    "phoneNumber",
];

#[test]
fn mono_id_without_identity_data_is_an_error() {
    let read = |body: &str| {
        finish_with(
            calls::mono_id(&RequestId::new(REQUEST_ID)).unwrap(),
            200,
            body,
        )
    };
    let blank = |value: Value| {
        let mut data = json!({ "clientId": "private-id" });
        for field in IDENTITY_FIELDS {
            data[field] = value.clone();
        }
        data.to_string()
    };
    for body in [
        "{}".to_owned(),
        r#"{"clientId":"private-id"}"#.to_owned(),
        r#"{"clientId":"private-id","name":"private-name","isAdult":true,"permissions":"psf",
            "webHookUrl":"","accounts":[{"id":"private-account"}],"jars":[]}"#
            .to_owned(),
        blank(json!("")),
        blank(json!(" ")),
        blank(Value::Null),
    ] {
        let error = read(&body).unwrap_err();
        assert!(matches!(error, Error::MissingData(_)), "{error:?}");
        let text = format!("{error} {error:?}");
        assert!(text.contains("monoID permission"), "{text}");
        assert!(!text.contains("private-"), "{text}");
    }
    // Any one of them is enough.
    for field in IDENTITY_FIELDS {
        assert!(read(&json!({ field: "x" }).to_string()).is_ok(), "{field}");
    }
}

#[test]
fn mono_id_reads_a_numeric_inn() {
    let call = calls::mono_id(&RequestId::new(REQUEST_ID)).unwrap();
    let client = finish_with(call, 200, r#"{"inn":1234567890}"#).unwrap();
    assert_eq!(client.inn.unwrap().as_str(), "1234567890");
}
