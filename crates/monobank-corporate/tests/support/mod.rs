//! Helpers shared by the mock-server tests.

#![allow(
    dead_code,
    reason = "each test file uses a different part of the helpers"
)]
#![allow(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    reason = "helpers outside #[test] functions: clippy.toml allows these only inside them"
)]

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use k256::ecdsa::signature::Verifier as _;
use k256::ecdsa::{Signature, VerifyingKey};
use monobank_corporate::{Client, ClientBuilder, CorporateKey, RetryPolicy};
use serde_json::Value;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, Request, ResponseTemplate};

/// A secp256k1 key made for these tests with
/// `openssl ecparam -name secp256k1 -genkey -noout`; never registered with the bank.
pub(crate) const TEST_KEY: &str = "-----BEGIN EC PRIVATE KEY-----
MHQCAQEEILRmTjxr+CQlx738nebsA2oF19zDYdah2DUQ/LusIkfvoAcGBSuBBAAK
oUQDQgAESD9xl/SigVh/Lmyca4mubQcHcIses7UW6q+J5kfkfBBtFHJIcCWWZWAe
rpC1/deaqGYMVZ/LnMOaKO12rpD8og==
-----END EC PRIVATE KEY-----
";

/// The key's id as go-monobank-sdk computes it.
pub(crate) const KEY_ID: &str = "27be533dc9936c940c86dd8dcac89aaf67d9b92f";

/// The key's public half as go-monobank-sdk writes it.
pub(crate) const PUBLIC_PEM: &str = "-----BEGIN PUBLIC KEY-----\nMFYwEAYHKoZIzj0CAQYFK4EEAAoDQgAESD9xl/SigVh/Lmyca4mubQcHcIses7UW\n6q+J5kfkfBBtFHJIcCWWZWAerpC1/deaqGYMVZ/LnMOaKO12rpD8og==\n-----END PUBLIC KEY-----\n";

pub(crate) fn key() -> CorporateKey {
    CorporateKey::from_pem(TEST_KEY).unwrap()
}

/// A mock server and a client of it that does not repeat requests.
pub(crate) async fn setup() -> (MockServer, Client) {
    setup_with(|builder| builder).await
}

/// As [`setup`], with more settings on the builder.
pub(crate) async fn setup_with(
    configure: impl FnOnce(ClientBuilder) -> ClientBuilder,
) -> (MockServer, Client) {
    let server = MockServer::start().await;
    let builder = Client::builder(key())
        .base_url(server.uri())
        .retry(RetryPolicy::none());
    let client = configure(builder).build().unwrap();
    (server, client)
}

/// Answers `verb route` with `status` and a JSON `body`.
pub(crate) async fn mount(server: &MockServer, verb: &str, route: &str, status: u16, body: &str) {
    Mock::given(method(verb))
        .and(path(route))
        .respond_with(
            ResponseTemplate::new(status)
                .set_body_raw(body.as_bytes().to_vec(), "application/json"),
        )
        .mount(server)
        .await;
}

/// `{"errorDescription": text}` with `status`, for any request.
pub(crate) async fn mount_error(server: &MockServer, status: u16, text: &str) {
    let body = serde_json::json!({ "errorDescription": text }).to_string();
    Mock::given(wiremock::matchers::any())
        .respond_with(
            ResponseTemplate::new(status).set_body_raw(body.into_bytes(), "application/json"),
        )
        .mount(server)
        .await;
}

/// The one request the server got; fails if it got another number.
pub(crate) async fn only_request(server: &MockServer) -> Request {
    let mut requests = server.received_requests().await.unwrap();
    assert_eq!(requests.len(), 1, "requests: {}", requests.len());
    requests.pop().unwrap()
}

pub(crate) async fn request_count(server: &MockServer) -> usize {
    server.received_requests().await.unwrap().len()
}

/// Who signs a request, as the spec says.
pub(crate) enum Signed<'a> {
    /// With `X-Key-Id` and no actor.
    Plain,
    /// With `X-Key-Id` and `X-Request-Id`.
    RequestId(&'a str),
    /// With `X-Key-Id` and `X-Permissions`.
    Permissions(&'a str),
    /// Registration: no `X-Key-Id`, no actor.
    Registration,
}

/// Checks the method, the path, the query, the signature headers and the body's
/// content type, and verifies `X-Sign` over `X-Time` + actor + the path received,
/// with the key's public half (not with the SDK's code). Returns the JSON body, or
/// `Value::Null` when there is none.
pub(crate) fn assert_call(
    request: &Request,
    verb: &str,
    route: &str,
    query: Option<&str>,
    signed: &Signed<'_>,
) -> Value {
    assert_eq!(request.method.as_str(), verb);
    assert_eq!(request.url.path(), route);
    assert_eq!(request.url.query(), query);
    let header = |name: &str| {
        request
            .headers
            .get(name)
            .map(|value| value.to_str().unwrap().to_owned())
    };
    let actor = match signed {
        Signed::Plain | Signed::Registration => String::new(),
        Signed::RequestId(id) => (*id).to_owned(),
        Signed::Permissions(letters) => (*letters).to_owned(),
    };
    match signed {
        Signed::Registration => assert_eq!(header("x-key-id"), None),
        _ => assert_eq!(header("x-key-id").as_deref(), Some(KEY_ID)),
    }
    match signed {
        Signed::RequestId(id) => assert_eq!(header("x-request-id").as_deref(), Some(*id)),
        _ => assert_eq!(header("x-request-id"), None),
    }
    if let Signed::Permissions(letters) = signed {
        assert_eq!(header("x-permissions").as_deref(), Some(*letters));
    }
    let time = header("x-time").unwrap();
    let now = jiff::Timestamp::now().as_second();
    let sent: i64 = time.parse().unwrap();
    assert!((now - sent).abs() <= 5, "X-Time {sent}, now {now}");
    let message = format!("{time}{actor}{}", request.url.path());
    assert!(
        verifies(&message, &header("x-sign").unwrap()),
        "X-Sign does not verify over {message:?}"
    );
    if request.body.is_empty() {
        return Value::Null;
    }
    assert_eq!(header("content-type").as_deref(), Some("application/json"));
    serde_json::from_slice(&request.body).unwrap()
}

/// `pubkey` is base64 of the public key's PEM text (the spec's example decodes to one).
pub(crate) fn assert_pubkey(body: &Value) {
    let pem = STANDARD.decode(body["pubkey"].as_str().unwrap()).unwrap();
    assert_eq!(String::from_utf8(pem).unwrap(), PUBLIC_PEM);
}

pub(crate) fn at(second: i64) -> jiff::Timestamp {
    jiff::Timestamp::from_second(second).unwrap()
}

/// Whether `sign` (base64 DER) is the test key's signature of `message`.
pub(crate) fn verifies(message: &str, sign: &str) -> bool {
    let der = STANDARD.decode(sign).unwrap();
    let signature = Signature::from_der(&der).unwrap();
    VerifyingKey::from_sec1_bytes(&key().public_key().to_sec1_bytes())
        .unwrap()
        .verify(message.as_bytes(), &signature)
        .is_ok()
}

/// The spec's `UserInfo` example.
pub(crate) const CLIENT_INFO_EXAMPLE: &str = r#"{"accounts":[{"balance":10000000,"cashbackType":"UAH","creditLimit":10000000,"currencyCode":980,"iban":"UA733220010000026201234567890","id":"kKGVoZuHWzqVoZuH","maskedPan":["537541******1234"],"sendId":"uHWzqVoZuH","type":"black"}],"clientId":"3MSaMMtczs","isAdult":true,"jars":[{"balance":1000000,"currencyCode":980,"description":"Щоб скоріше перемогти","goal":10000000,"id":"kKGVoZuHWzqVoZuH","sendId":"jar/9FbwRMoYJt","title":"На тепловізор"}],"managedClients":[{"accounts":[{"balance":10000000,"creditLimit":0,"currencyCode":980,"iban":"UA733220010000026201234567890","id":"kKGVoZuHWzqVoZuH","maskedPan":["537541******1234"],"type":"fop"}],"clientId":"3MSaMMtczs","name":"Мазепа Іван","tin":"1234567890"}],"name":"Мазепа Іван","permissions":"psf","webHookUrl":""}"#;

/// The spec's `StatementItem` example, as a list.
pub(crate) const STATEMENT_EXAMPLE: &str = r#"[{"amount":-95000,"balance":10050000,"cashbackAmount":19000,"comment":"За каву","commissionRate":0,"counterEdrpou":"3096889974","counterIban":"UA898999980000355639201001404","counterName":"ТОВАРИСТВО З ОБМЕЖЕНОЮ ВІДПОВІДАЛЬНІСТЮ «ВОРОНА»","currencyCode":980,"description":"Покупка щастя","hold":false,"id":"ZuHWzqkKGVo=","invoiceId":"2103101S7AHW7c5f2GK6","mcc":7997,"operationAmount":-95000,"originalMcc":7997,"receiptId":"XXXX-XXXX-XXXX-XXXX","time":1554466347}]"#;

/// The spec's `SettingsResponse` example.
pub(crate) const SETTINGS_EXAMPLE: &str = r#"{"canRename":false,"contactPerson":"Роман Шевченко","description":"Сервіс обліку персональних фінансів","email":"etc@example.com","id":"28a75537175a018645e6f8b14be7681791e701e0","logo":"iVBORw0KGgoAAAANSUhEUgAAAUAAAACECAYAAADhnvK8AAAapElEQVR42...","name":"Компанія","permission":"psf","permissionRequest":{"cause":"","created":"","granted":"","id":"","requested":"","resolvedAt":"","status":""},"permissionsPending":"psfj","permissionsWhitelist":"psf","phone":"380671234567","pubkey":"04a5c3f1...e9","renameRequest":{"cause":"","created":"","id":"","modified":"","name":"","oldName":"","resolvedAt":"","status":""},"status":"Approved","webhook":"https://example.com/mono/corp/webhook/maybesomegibberishuniquestringbutnotnecessarily"}"#;

/// The spec's `ProviderInfo` example (every field empty), with a rename under review.
pub(crate) const PROVIDER_INFO_EXAMPLE: &str = r#"{"canRename":false,"contactPerson":"","description":"","email":"","permissionRequest":{"cause":"","created":"","granted":"","id":"","requested":"","resolvedAt":"","status":""},"permissionsPending":"","permissionsWhitelist":"","phone":"","renameRequest":{"cause":"","created":"","id":"r1","modified":"","name":"Нова назва","oldName":"Компанія","resolvedAt":"","status":"review"},"status":"Approved"}"#;

/// A PNG's signature followed by filler: enough for the SDK's check.
pub(crate) const PNG: &[u8] = b"\x89PNG\r\n\x1a\n0000";
