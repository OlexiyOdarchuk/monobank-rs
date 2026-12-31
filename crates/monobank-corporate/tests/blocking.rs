//! The blocking client against the same mock server as the async one: for every
//! endpoint, the same request (method, path, query, the headers the SDK sets, body) and
//! the same result. The answers are the examples the async tests decode. The
//! signature is checked on both requests against the key's public half; `X-Time` and
//! `X-Sign` differ between them only by the second they were made in.

#![cfg(all(feature = "blocking", feature = "tokio"))]
#![allow(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    reason = "helpers outside #[test] functions: clippy.toml allows these only inside them"
)]

mod support;

use futures_util::{StreamExt as _, TryStreamExt as _};
use monobank_corporate::signature::{Document, DocumentType, SignatureRequest, SignatureRequestId};
use monobank_corporate::{
    AccessDenied, AccessRequest, AccountId, AuthStatus, ClientInfo, CompanyUpdate, Error,
    KeyRefused, Permission, Registration, RequestId, RetryPolicy, blocking,
};
use support::{
    CLIENT_INFO_EXAMPLE, PNG, SETTINGS_EXAMPLE, STATEMENT_EXAMPLE, Signed, assert_call, at, key,
    mount, setup,
};
use wiremock::{MockServer, Request};

const REQUEST_ID: &str = "uLkwh3NzFAfEkj7urj5C7AU_";
const SIGNING_ID: &str = "sGtN4FnxYORZQU5Me1HbYhQ";
const HASH: &str = "DE50349D679C55142B182DF0145D0B6EF6EF9879FB79B23D5D598CEB2E50643A";
const COMPANY: &str = r#"{"canRename":false,"contactPerson":"","description":"","email":"","permissionsPending":"","permissionsWhitelist":"","phone":"","status":"Approved"}"#;
const RENAMED: &str =
    r#"{"status":"Approved","renameRequest":{"id":"r","status":"waitSign","name":"Нова назва"}}"#;
const RENAME_CANCELLED: &str =
    r#"{"status":"Approved","renameRequest":{"id":"r","status":"canceled","name":"Нова назва"}}"#;

fn blocking_on(server: &MockServer) -> blocking::Client {
    blocking::Client::builder(key())
        .base_url(server.uri())
        .retry(RetryPolicy::none())
        .build()
        .unwrap()
}

/// What the SDK decides about a request, but the time and the signature: method,
/// path with query, its own headers, body.
fn sent(request: &Request) -> (String, String, Vec<(String, String)>, Vec<u8>) {
    let mut headers: Vec<(String, String)> = request
        .headers
        .iter()
        .filter(|(name, _)| {
            let name = name.as_str();
            (name.starts_with("x-") && !matches!(name, "x-time" | "x-sign"))
                || matches!(name, "accept" | "content-type" | "user-agent")
        })
        .map(|(name, value)| (name.to_string(), value.to_str().unwrap().to_owned()))
        .collect();
    headers.sort();
    let path = match request.url.query() {
        Some(query) => format!("{}?{query}", request.url.path()),
        None => request.url.path().to_owned(),
    };
    (
        request.method.to_string(),
        path,
        headers,
        request.body.clone(),
    )
}

/// One test per endpoint: `$call` (a method call on `$c`) through the async client,
/// then through the blocking one, against `$verb $route` answering `$answer`; both
/// requests signed as `$signed` says.
macro_rules! same_on_both {
    ($name:ident: $verb:literal $route:literal => $answer:expr, $signed:expr, |$c:ident| $call:expr) => {
        same_on_both!($name: $verb $route => $answer, $signed, |$c| $call,
            |answer| format!("{answer:?}"));
    };
    // The last part is what of the two answers to compare, for one whose `Debug` hides it.
    ($name:ident: $verb:literal $route:literal => $answer:expr, $signed:expr, |$c:ident| $call:expr,
        |$got:ident| $view:expr) => {
        #[tokio::test(flavor = "multi_thread")]
        async fn $name() {
            let (server, client) = setup().await;
            mount(&server, $verb, $route, 200, $answer).await;
            let asynchronous = {
                let $c = &client;
                $call.await
            };
            let blocking_client = blocking_on(&server);
            let blocking = tokio::task::spawn_blocking(move || {
                let $c = &blocking_client;
                $call
            })
            .await
            .unwrap();
            assert!(asynchronous.is_ok(), "{asynchronous:?}");
            let expected = {
                let $got = asynchronous.as_ref().unwrap();
                $view
            };
            let $got = blocking.as_ref().unwrap();
            assert_eq!(expected, $view);
            let requests = server.received_requests().await.unwrap();
            assert_eq!(requests.len(), 2);
            for request in &requests {
                let query = request.url.query();
                assert_call(request, $verb, $route, query, &$signed);
            }
            assert_eq!(sent(&requests[0]), sent(&requests[1]));
        }
    };
}

fn registration() -> Registration {
    Registration::new(PNG)
        .name("Компанія")
        .description("Сервіс обліку персональних фінансів")
        .contact_person("Роман Шевченко")
        .phone("380671234567")
        .email("etc@example.com")
}

same_on_both!(register: "POST" "/personal/auth/registration" => r#"{"status":"Draft"}"#,
    Signed::Registration, |c| c.register(&registration()));
same_on_both!(registration_status: "POST" "/personal/auth/registration/status" =>
    r#"{"keyId":"28a75537175a018645e6f8b14be7681791e701e0","status":"Approved"}"#,
    Signed::Registration, |c| c.registration_status());
same_on_both!(cancel_registration: "POST" "/personal/auth/registration/cancel" =>
    r#"{"status":"Canceled"}"#, Signed::Registration, |c| c.cancel_registration());

same_on_both!(settings: "GET" "/personal/corp/settings" => SETTINGS_EXAMPLE,
    Signed::Plain, |c| c.settings());
same_on_both!(set_webhook: "POST" "/personal/corp/webhook" => "{}",
    Signed::Plain, |c| c.set_webhook("https://example.com/mono/corp?k=1"));
same_on_both!(delete_webhook: "POST" "/personal/corp/webhook" => "",
    Signed::Plain, |c| c.delete_webhook());
same_on_both!(update: "POST" "/personal/corp/update" => COMPANY,
    Signed::Plain, |c| c.update(&CompanyUpdate::new().email("etc@example.com").phone("380671234567")));
same_on_both!(rename: "POST" "/personal/corp/rename" => RENAMED,
    Signed::Plain, |c| c.rename("Нова назва"));
same_on_both!(cancel_rename: "POST" "/personal/corp/rename/cancel" => RENAME_CANCELLED,
    Signed::Plain, |c| c.cancel_rename());
same_on_both!(revoke_grant: "POST" "/personal/corp/grants/revoke" => r#"{"expiresAt":"","requestId":"uLkwh3NzFAfEkj7urj5C7AU_"}"#,
    Signed::Plain, |c| c.revoke_grant(&RequestId::new(REQUEST_ID)));

same_on_both!(request_access: "POST" "/personal/auth/request" =>
r#"{"acceptUrl":"https://mbnk.app/auth/uLkwh3NzFAfEkj7urj5C7AU_","tokenRequestId":"uLkwh3NzFAfEkj7urj5C7AU_"}"#,
Signed::Permissions("ps"),
|c| c.request_access(
    &AccessRequest::new()
        .permissions([Permission::Name, Permission::PersonalAccounts])
        .callback("https://example.com/monobank/access")
        .use_deeplink(true),
));
same_on_both!(access_status: "GET" "/personal/auth/request" =>
    r#"{"prolongStatus":"waitDecision","validUntil":"2027-01-31T10:00:00Z"}"#,
    Signed::RequestId(REQUEST_ID), |c| c.access_status(&RequestId::new(REQUEST_ID)));
same_on_both!(client_info: "GET" "/personal/client-info" => CLIENT_INFO_EXAMPLE,
    Signed::RequestId(REQUEST_ID), |c| c.client_info(&RequestId::new(REQUEST_ID)));
same_on_both!(statement: "GET" "/personal/statement/kKGVoZuHWzqVoZuH/1554466347/1554476347" =>
STATEMENT_EXAMPLE, Signed::RequestId(REQUEST_ID),
|c| c.statement(
    &RequestId::new(REQUEST_ID),
    &AccountId::new("kKGVoZuHWzqVoZuH"),
    at(1_554_466_347),
    Some(at(1_554_476_347)),
));

same_on_both!(create_signature: "POST" "/personal/signature/create" =>
r#"{"deeplink":"https://mbnk.app/sign/sGtN4FnxYORZQU5Me1HbYhQ","requestId":"sGtN4FnxYORZQU5Me1HbYhQ"}"#,
Signed::Plain,
|c| c.create_signature(
    &SignatureRequest::new([Document::new("Акт", HASH, DocumentType::Pdf)])
        .callback_url("https://example.com/kep"),
));
same_on_both!(signature_status: "GET" "/personal/signature/status" =>
    r#"{"requestId":"sGtN4FnxYORZQU5Me1HbYhQ","documents":[{"hash":"de50349d679c55142b182df0145d0b6ef6ef9879fb79b23d5d598ceb2e50643a","hashType":"Dstu256","name":"Акт","status":"new","type":"pdf"}]}"#,
    Signed::Plain, |c| c.signature_status(&SignatureRequestId::new(SIGNING_ID)));
same_on_both!(cancel_signature: "DELETE" "/personal/signature/cancel" => "{}",
    Signed::Plain, |c| c.cancel_signature(&SignatureRequestId::new(SIGNING_ID)));

/// The stream: the same windows, the same rows, `X-Request-Id` on every call.
#[tokio::test(flavor = "multi_thread")]
async fn statement_stream_walks_the_same_windows() {
    let (server, client) = setup().await;
    wiremock::Mock::given(wiremock::matchers::method("GET"))
        .respond_with(
            wiremock::ResponseTemplate::new(200)
                .set_body_raw(STATEMENT_EXAMPLE.as_bytes().to_vec(), "application/json"),
        )
        .mount(&server)
        .await;
    let id = RequestId::new(REQUEST_ID);
    let account = AccountId::new("kKGVoZuHWzqVoZuH");
    // 40 days back from the example's row: two windows.
    let from = at(1_554_466_347 - 40 * 24 * 60 * 60);
    let to = Some(at(1_554_476_347));
    let asynchronous: Vec<_> = client
        .statement_stream(&id, &account, from, to)
        .try_collect()
        .await
        .unwrap();
    let blocking_client = blocking_on(&server);
    let (id2, account2) = (id.clone(), account.clone());
    let blocking: Vec<_> = tokio::task::spawn_blocking(move || {
        blocking_client
            .statement_iter(&id2, &account2, from, to)
            .collect::<Result<Vec<_>, _>>()
    })
    .await
    .unwrap()
    .unwrap();
    assert_eq!(asynchronous, blocking);
    assert_eq!(asynchronous.len(), 1);
    let requests = server.received_requests().await.unwrap();
    assert_eq!(requests.len(), 4);
    let (first, second) = requests.split_at(2);
    for (a, b) in first.iter().zip(second) {
        assert_eq!(sent(a), sent(b));
        let route = a.url.path().to_owned();
        assert_call(a, "GET", &route, None, &Signed::RequestId(REQUEST_ID));
        assert_call(b, "GET", &route, None, &Signed::RequestId(REQUEST_ID));
    }
}

/// An answer the call reads as an error or a state: `$call` through both clients
/// against `$status` with `$body`, the same result from both, which `$check` accepts.
macro_rules! same_answer_on_both {
    ($name:ident: $verb:literal $route:literal => $status:literal $body:expr, |$c:ident| $call:expr, $check:expr) => {
        #[tokio::test(flavor = "multi_thread")]
        async fn $name() {
            let (server, client) = setup().await;
            mount(&server, $verb, $route, $status, $body).await;
            let asynchronous = {
                let $c = &client;
                $call.await
            };
            let blocking_client = blocking_on(&server);
            let blocking = tokio::task::spawn_blocking(move || {
                let $c = &blocking_client;
                $call
            })
            .await
            .unwrap();
            assert_eq!(format!("{asynchronous:?}"), format!("{blocking:?}"));
            let check = $check;
            assert!(check(&asynchronous), "{asynchronous:?}");
            let requests = server.received_requests().await.unwrap();
            assert_eq!(requests.len(), 2);
            assert_eq!(sent(&requests[0]), sent(&requests[1]));
        }
    };
}

fn api_status<T>(result: &Result<T, Error>, status: u16) -> bool {
    matches!(result, Err(Error::Api(e)) if e.status() == status)
}

same_answer_on_both!(access_status_pending: "GET" "/personal/auth/request" =>
    401 r#"{"errorDescription":"X-Request-Id unauthorized"}"#,
    |c| c.access_status(&RequestId::new(REQUEST_ID)),
    |r: &Result<AuthStatus, Error>| matches!(r, Ok(AuthStatus::Pending)));
same_answer_on_both!(access_status_rejected: "GET" "/personal/auth/request" =>
    401 r#"{"errorDescription":"X-Request-Id rejected"}"#,
    |c| c.access_status(&RequestId::new(REQUEST_ID)),
    |r: &Result<AuthStatus, Error>| api_status(r, 401)
        && matches!(r, Err(e) if AccessDenied::of(e).is_some()));
same_answer_on_both!(client_info_key_refused: "GET" "/personal/client-info" =>
    403 r#"{"errorDescription":"Key is not active: agreement is not signed"}"#,
    |c| c.client_info(&RequestId::new(REQUEST_ID)),
    |r: &Result<ClientInfo, Error>| api_status(r, 403)
        && matches!(r, Err(e) if KeyRefused::of(e).is_some()));
same_answer_on_both!(register_failed: "POST" "/personal/auth/registration" =>
    200 r#"{"status":"FAILED"}"#,
    |c| c.register(&registration()),
    |r: &Result<_, Error>| api_status(r, 200));

fn row(id: &str, time: i64) -> String {
    format!(
        r#"{{"id":"{id}","time":{time},"description":"","mcc":0,"originalMcc":0,"hold":false,"amount":-1,"operationAmount":-1,"currencyCode":980,"commissionRate":0,"cashbackAmount":0,"balance":0}}"#
    )
}

/// A window answered in full (500 rows) is asked again below its oldest second, by
/// both clients alike.
#[tokio::test(flavor = "multi_thread")]
async fn statement_stream_asks_a_full_window_again() {
    use wiremock::matchers::method;
    use wiremock::{Mock, ResponseTemplate};

    let full: Vec<String> = (0..500)
        .map(|i| row(&format!("r{i}"), 1_554_476_000 - i))
        .collect();
    let full = format!("[{}]", full.join(","));
    let (server, client) = setup().await;
    // Everything but the first statement call of each client: empty.
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(b"[]".to_vec(), "application/json"))
        .with_priority(2)
        .mount(&server)
        .await;
    let first_full = || {
        Mock::given(method("GET"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_raw(full.clone().into_bytes(), "application/json"),
            )
            .with_priority(1)
            .up_to_n_times(1)
    };
    first_full().mount(&server).await;
    let id = RequestId::new(REQUEST_ID);
    let account = AccountId::new("kKGVoZuHWzqVoZuH");
    let from = at(1_554_476_347 - 10 * 24 * 60 * 60);
    let to = Some(at(1_554_476_347));
    let asynchronous: Vec<_> = client
        .statement_stream(&id, &account, from, to)
        .try_collect()
        .await
        .unwrap();
    let asked_async = server.received_requests().await.unwrap().len();
    first_full().mount(&server).await;
    let blocking_client = blocking_on(&server);
    let (id2, account2) = (id.clone(), account.clone());
    let blocking: Vec<_> = tokio::task::spawn_blocking(move || {
        blocking_client
            .statement_iter(&id2, &account2, from, to)
            .collect::<Result<Vec<_>, _>>()
    })
    .await
    .unwrap()
    .unwrap();
    assert_eq!(asynchronous, blocking);
    assert_eq!(asynchronous.len(), 500);
    // The full window and the same window again, below its oldest row.
    assert_eq!(asked_async, 2);
    let requests = server.received_requests().await.unwrap();
    assert_eq!(requests.len(), 4);
    assert_ne!(requests[0].url.path(), requests[1].url.path());
    for (a, b) in requests[..2].iter().zip(&requests[2..]) {
        assert_eq!(sent(a), sent(b));
    }
}

/// The page is cut inside a second that holds a payment and its reversal under one id,
/// rows without an id and two rows alike, which come in another order when the second is
/// asked again; and the id comes once more at an older second. Each row comes as often as
/// the bank has it, from both clients.
#[tokio::test(flavor = "multi_thread")]
async fn rows_that_share_an_id_are_all_given() {
    use wiremock::matchers::method;
    use wiremock::{Mock, ResponseTemplate};

    let (cut, newest) = (1_554_476_000, 1_554_476_496);
    let with = |id: &str, time: i64, amount: i64| {
        let mut value: serde_json::Value = serde_json::from_str(&row(id, time)).unwrap();
        value["amount"] = amount.into();
        value
    };
    // 496 newer rows, so that four of the seven at `cut` fit in the first page.
    let mut bank: Vec<serde_json::Value> = (0..496)
        .map(|i| with(&format!("r{i}"), newest - i, -1))
        .collect();
    bank.extend(
        [
            ("X", -5),
            ("X", 5),
            ("", -5),
            ("", -6),
            ("", -7),
            ("Y", 1),
            ("Y", 1),
        ]
        .map(|(id, amount)| with(id, cut, amount)),
    );
    bank.push(with("X", cut - 10, -5));
    let expected = bank.len();

    let (server, client) = setup().await;
    let rows = bank.clone();
    Mock::given(method("GET"))
        .respond_with(move |request: &Request| {
            let mut ends = request
                .url
                .path()
                .rsplit('/')
                .map(|s| s.parse::<i64>().unwrap());
            let (to, from) = (ends.next().unwrap(), ends.next().unwrap());
            let time = |row: &serde_json::Value| row["time"].as_i64().unwrap();
            let mut answer: Vec<_> = rows
                .iter()
                .filter(|row| (from..=to).contains(&time(row)))
                .cloned()
                .collect();
            if to == cut {
                answer.reverse();
            }
            answer.sort_by_key(|row| std::cmp::Reverse(time(row)));
            answer.truncate(500);
            ResponseTemplate::new(200).set_body_json(answer)
        })
        .mount(&server)
        .await;
    let id = RequestId::new(REQUEST_ID);
    let account = AccountId::new("kKGVoZuHWzqVoZuH");
    let (from, to) = (at(cut - 1000), Some(at(newest)));
    let asynchronous: Vec<_> = client
        .statement_stream(&id, &account, from, to)
        .try_collect()
        .await
        .unwrap();
    let blocking_client = blocking_on(&server);
    let blocking: Vec<_> = tokio::task::spawn_blocking(move || {
        blocking_client
            .statement_iter(&id, &account, from, to)
            .collect::<Result<Vec<_>, _>>()
    })
    .await
    .unwrap()
    .unwrap();
    assert_eq!(asynchronous, blocking);
    assert_eq!(asynchronous.len(), expected);
    let mut got: Vec<_> = asynchronous
        .iter()
        .map(|row| (row.time.as_second(), row.id.to_string(), row.amount))
        .collect();
    let mut want: Vec<_> = bank
        .iter()
        .map(|row| {
            (
                row["time"].as_i64().unwrap(),
                row["id"].as_str().unwrap().to_owned(),
                row["amount"].as_i64().unwrap(),
            )
        })
        .collect();
    got.sort();
    want.sort();
    assert_eq!(got, want);
}

/// The first statement call of a client answered with the example, every other with
/// `status` and an empty list or an error text.
fn mount_first_then(status: u16) -> (wiremock::Mock, wiremock::Mock) {
    use wiremock::matchers::method;
    use wiremock::{Mock, ResponseTemplate};

    let first = Mock::given(method("GET"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_raw(STATEMENT_EXAMPLE.as_bytes().to_vec(), "application/json"),
        )
        .with_priority(1)
        .up_to_n_times(1);
    let body: &[u8] = if status == 200 {
        b"[]"
    } else {
        br#"{"errorDescription":"later"}"#
    };
    let rest = Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(status).set_body_raw(body.to_vec(), "application/json"))
        .with_priority(2);
    (first, rest)
}

/// A failed window in the middle: the rows before it, then its error, from both.
#[tokio::test(flavor = "multi_thread")]
async fn statement_stream_ends_with_the_error_of_a_window() {
    let (server, client) = setup().await;
    let (first, rest) = mount_first_then(500);
    rest.mount(&server).await;
    first.mount(&server).await;
    let id = RequestId::new(REQUEST_ID);
    let account = AccountId::new("kKGVoZuHWzqVoZuH");
    let from = at(1_554_466_347 - 40 * 24 * 60 * 60);
    let to = Some(at(1_554_476_347));
    let asynchronous: Vec<_> = client
        .statement_stream(&id, &account, from, to)
        .collect::<Vec<_>>()
        .await;
    mount_first_then(500).0.mount(&server).await;
    let blocking_client = blocking_on(&server);
    let (id2, account2) = (id.clone(), account.clone());
    let blocking: Vec<_> = tokio::task::spawn_blocking(move || {
        blocking_client
            .statement_iter(&id2, &account2, from, to)
            .collect::<Vec<_>>()
    })
    .await
    .unwrap();
    assert_eq!(format!("{asynchronous:?}"), format!("{blocking:?}"));
    assert_eq!(asynchronous.len(), 2);
    assert!(asynchronous[0].is_ok());
    assert!(api_status(&asynchronous[1], 500), "{:?}", asynchronous[1]);
}

/// The blocking client waits `statement_pacing` between its own statement calls.
#[tokio::test(flavor = "multi_thread")]
async fn statement_pacing_spaces_the_blocking_calls() {
    let server = MockServer::start().await;
    let (first, rest) = mount_first_then(200);
    rest.mount(&server).await;
    first.mount(&server).await;
    let pacing = std::time::Duration::from_millis(400);
    let client = blocking::Client::builder(key())
        .base_url(server.uri())
        .retry(RetryPolicy::none())
        .statement_pacing(pacing)
        .build()
        .unwrap();
    let from = at(1_554_466_347 - 40 * 24 * 60 * 60);
    let to = Some(at(1_554_476_347));
    let (rows, took) = tokio::task::spawn_blocking(move || {
        let started = std::time::Instant::now();
        let rows = client
            .statement_iter(
                &RequestId::new(REQUEST_ID),
                &AccountId::new("kKGVoZuHWzqVoZuH"),
                from,
                to,
            )
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        (rows, started.elapsed())
    })
    .await
    .unwrap();
    assert_eq!(rows.len(), 1);
    // Two windows, so one wait between them.
    assert_eq!(server.received_requests().await.unwrap().len(), 2);
    assert!(took >= pacing, "{took:?}");
}

/// A call repeated after a temporary failure is signed again, at its own time.
#[tokio::test(flavor = "multi_thread")]
async fn a_repeated_call_is_signed_again() {
    use wiremock::matchers::method;
    use wiremock::{Mock, ResponseTemplate};

    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_raw(SETTINGS_EXAMPLE.as_bytes().to_vec(), "application/json"),
        )
        .with_priority(2)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        // The bank asks for two seconds: the repeat has an `X-Time` of its own.
        .respond_with(ResponseTemplate::new(503).insert_header("Retry-After", "2"))
        .with_priority(1)
        .up_to_n_times(1)
        .mount(&server)
        .await;
    let client = blocking::Client::builder(key())
        .base_url(server.uri())
        .retry(
            RetryPolicy::default()
                .max_attempts(2)
                .max_delay(std::time::Duration::from_secs(3)),
        )
        .build()
        .unwrap();
    let settings = tokio::task::spawn_blocking(move || client.settings())
        .await
        .unwrap();
    assert!(settings.is_ok(), "{settings:?}");
    let requests = server.received_requests().await.unwrap();
    assert_eq!(requests.len(), 2);
    for request in &requests {
        assert_call(
            request,
            "GET",
            "/personal/corp/settings",
            None,
            &Signed::Plain,
        );
    }
    // Signed again at the time of the repeat, not sent with the first signature.
    let header = |i: usize, name: &str| requests[i].headers.get(name).cloned();
    assert_ne!(header(0, "x-time"), header(1, "x-time"));
    assert_ne!(header(0, "x-sign"), header(1, "x-sign"));
}

/// `access_status` reads at most 64 KiB, a 401 too: both clients stop there.
#[tokio::test(flavor = "multi_thread")]
async fn access_status_reads_at_most_64_kib() {
    let (server, client) = setup().await;
    let big = format!(
        r#"{{"errorDescription":"X-Request-Id unauthorized","x":"{}"}}"#,
        "a".repeat(64 * 1024)
    );
    mount(&server, "GET", "/personal/auth/request", 401, &big).await;
    let asynchronous = client.access_status(&RequestId::new(REQUEST_ID)).await;
    let blocking_client = blocking_on(&server);
    let blocking = tokio::task::spawn_blocking(move || {
        blocking_client.access_status(&RequestId::new(REQUEST_ID))
    })
    .await
    .unwrap();
    assert!(
        matches!(asynchronous, Err(Error::ResponseTooLarge(_))),
        "{asynchronous:?}"
    );
    assert_eq!(format!("{asynchronous:?}"), format!("{blocking:?}"));
}

#[test]
fn a_base_url_with_a_path_is_refused() {
    let result = blocking::Client::builder(key())
        .base_url("https://proxy.example/mono")
        .build();
    assert!(result.is_err());
}

#[test]
fn debug_shows_only_the_key_id() {
    let client = blocking::Client::new(key());
    let debug = format!("{client:?}");
    assert!(debug.contains(support::KEY_ID), "{debug}");
    assert!(!debug.contains("BEGIN"), "{debug}");
}

same_on_both!(grants: "GET" "/personal/corp/grants" =>
r#"{"grants":[{"expiresAt":"2026-11-01T09:00:00Z","grantedAt":"2026-05-01T09:00:00Z",
        "name":"Шевченко Тарас","permissions":"psf","requestIdMask":"uLkw…5C7A",
        "sendIds":["jar/9FbwRMoYJt"]}],"nextCursor":"next"}"#,
Signed::Plain,
|c| c.grants(Some(10), Some(&monobank_corporate::GrantCursor::new("page+/="))),
|page| {
    assert_eq!(page.grants.len(), 1);
    let grant = page.grants[0].clone();
    (
        grant.expires_at,
        grant.granted_at,
        grant.name,
        grant.permissions,
        grant.request_id_mask,
        grant.send_ids,
        page.next_cursor.clone(),
    )
});

same_on_both!(mono_id: "GET" "/personal/client-info" => r#"{"fName":"Іван","gender":"man"}"#,
    Signed::RequestId(REQUEST_ID),
    |c| c.mono_id(&RequestId::new(REQUEST_ID)),
    |identity| identity.clone());

/// `user_agent` reaches the requests of both clients: the application's name, then the
/// SDK's.
#[tokio::test(flavor = "multi_thread")]
async fn the_application_name_goes_out_from_both_clients() {
    let (server, _) = setup().await;
    mount(
        &server,
        "GET",
        "/personal/corp/settings",
        200,
        SETTINGS_EXAMPLE,
    )
    .await;
    let client = monobank_corporate::Client::builder(key())
        .base_url(server.uri())
        .user_agent("myshop/2.1")
        .build()
        .unwrap();
    client.settings().await.unwrap();
    let url = server.uri();
    tokio::task::spawn_blocking(move || {
        blocking::Client::builder(key())
            .base_url(url)
            .user_agent("myshop/2.1")
            .build()
            .unwrap()
            .settings()
            .unwrap();
    })
    .await
    .unwrap();

    let expected = format!("myshop/2.1 {}", monobank_core::USER_AGENT);
    let requests = server.received_requests().await.unwrap();
    assert_eq!(requests.len(), 2);
    for request in &requests {
        assert_eq!(request.headers["user-agent"], expected.as_str());
    }
}

/// A signing request id that is empty, spaces or a no-break space is refused by both
/// clients with nothing sent; one with spaces inside is sent (spaces at its ends are
/// refused too, as for an access id: see `answers.rs`).
#[tokio::test(flavor = "multi_thread")]
async fn a_blank_signing_request_id_is_refused_before_sending() {
    fn refused<T: std::fmt::Debug>(result: monobank_corporate::Result<T>) {
        match result {
            Err(Error::InvalidRequest(refused)) => {
                let text = refused.to_string();
                assert!(text.contains("signing request id"), "{text}");
            }
            other => panic!("{other:?}"),
        }
    }
    let (server, client) = setup().await;
    let blocking_client = blocking_on(&server);
    for blank in ["", "   ", "\u{a0}"] {
        let id = SignatureRequestId::new(blank);
        refused(client.signature_status(&id).await);
        refused(client.cancel_signature(&id).await);
        let blocking_client = blocking_client.clone();
        tokio::task::spawn_blocking(move || {
            refused(blocking_client.signature_status(&id));
            refused(blocking_client.cancel_signature(&id));
        })
        .await
        .unwrap();
    }
    assert!(server.received_requests().await.unwrap().is_empty());

    // Nothing is mounted, so the mock server answers 404: the request reached it.
    let id = SignatureRequestId::new("a b");
    assert!(matches!(
        client.signature_status(&id).await,
        Err(Error::Api(_))
    ));
    assert!(matches!(
        client.cancel_signature(&id).await,
        Err(Error::Api(_))
    ));
    tokio::task::spawn_blocking(move || {
        assert!(matches!(
            blocking_client.signature_status(&id),
            Err(Error::Api(_))
        ));
        assert!(matches!(
            blocking_client.cancel_signature(&id),
            Err(Error::Api(_))
        ));
    })
    .await
    .unwrap();
    assert_eq!(server.received_requests().await.unwrap().len(), 4);
}
