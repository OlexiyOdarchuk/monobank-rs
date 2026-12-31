//! `Client` against a mock server: what is sent, and the spec's examples decoded.

#![allow(
    clippy::unwrap_used,
    reason = "helpers outside #[test] functions: clippy.toml allows unwrap only inside them"
)]

use std::time::Duration;

use futures_util::StreamExt;
use monobank_personal::{
    AccountId, AccountType, CashbackType, Client, ClientInfo, Currency, Error, Iban,
    IntervalLimiter, JarId, Mcc, Money, RateLimitContext, RateLimiter, RetryPolicy, StatementItem,
    Timestamp,
};
use wiremock::matchers::{method, path, path_regex};
use wiremock::{Mock, MockServer, Request, ResponseTemplate};

/// The examples of `UserInfo` in the spec (`v261218`), put together: the spec gives one
/// per field, with `tin` as a number.
const CLIENT_INFO_EXAMPLE: &str = r#"{"clientId":"3MSaMMtczs","name":"Мазепа Іван","webHookUrl":"https://example.com/some_random_data_for_security","permissions":"psfj","accounts":[{"id":"kKGVoZuHWzqVoZuH","sendId":"uHWzqVoZuH","balance":10000000,"creditLimit":10000000,"type":"black","currencyCode":980,"cashbackType":"UAH","maskedPan":["537541******1234"],"iban":"UA733220010000026201234567890"}],"jars":[{"id":"kKGVoZuHWzqVoZuH","sendId":"uHWzqVoZuH","title":"На тепловізор","description":"На тепловізор","currencyCode":980,"balance":1000000,"goal":10000000}],"managedClients":[{"clientId":"kKGVoZuHWzqVoZuH","tin":1234567890,"name":"Шевченко Роман Петрович","accounts":[{"id":"kKGVoZuHWzqVoZuH","balance":10000000,"creditLimit":10000000,"type":"fop","currencyCode":980,"iban":"UA733220010000026201234567890"}]}]}"#;

/// The examples of `StatementItems` in the spec (`v261218`), as one row.
const STATEMENT_EXAMPLE: &str = r#"[{"id":"ZuHWzqkKGVo=","time":1554466347,"description":"Покупка щастя","mcc":7997,"originalMcc":7997,"hold":false,"amount":-95000,"operationAmount":-95000,"currencyCode":980,"commissionRate":0,"cashbackAmount":19000,"balance":10050000,"comment":"За каву","receiptId":"XXXX-XXXX-XXXX-XXXX","invoiceId":"2103.в.27","counterEdrpou":"3096889974","counterIban":"UA898999980000355639201001404","counterName":"ТОВАРИСТВО З ОБМЕЖЕНОЮ ВІДПОВІДАЛЬНІСТЮ «ВОРОНА»"}]"#;

const TOKEN: &str = "u3AulkpZFI1lIuGsik6vuPsVWqN7GoWs6o_MO2sdf301";

fn client(server: &MockServer) -> Client {
    Client::builder(TOKEN)
        .base_url(server.uri())
        .retry(RetryPolicy::none())
        .statement_pacing(Duration::ZERO)
        .build()
        .unwrap()
}

async fn only_request(server: &MockServer) -> Request {
    let mut requests = server.received_requests().await.unwrap();
    assert_eq!(requests.len(), 1);
    requests.pop().unwrap()
}

fn assert_token(request: &Request) {
    assert_eq!(request.headers.get("x-token").unwrap(), TOKEN);
}

fn at(second: i64) -> Timestamp {
    Timestamp::from_second(second).unwrap()
}

#[tokio::test]
async fn client_info_sends_the_token_and_decodes_the_spec_example() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/personal/client-info"))
        .respond_with(ResponseTemplate::new(200).set_body_string(CLIENT_INFO_EXAMPLE))
        .mount(&server)
        .await;

    let info = client(&server).client_info().await.unwrap();

    let request = only_request(&server).await;
    assert_eq!(request.method.as_str(), "GET");
    assert_eq!(request.url.query(), None);
    assert!(request.body.is_empty());
    assert_token(&request);

    assert_eq!(info.client_id.as_str(), "3MSaMMtczs");
    assert_eq!(info.name, "Мазепа Іван");
    assert_eq!(info.permissions, "psfj");
    let card = &info.accounts[0];
    assert_eq!(card.account_type, Some(AccountType::Black));
    assert_eq!(card.cashback_type, Some(CashbackType::Uah));
    assert_eq!(card.balance(), Some(Money::new(10_000_000, Currency::UAH)));
    assert_eq!(
        card.credit_limit(),
        Some(Money::new(10_000_000, Currency::UAH))
    );
    assert_eq!(card.masked_pan[0].as_str(), "537541******1234");
    assert_eq!(card.send_id.as_ref().unwrap().as_str(), "uHWzqVoZuH");
    let jar = &info.jars[0];
    assert_eq!(jar.title, "На тепловізор");
    assert_eq!(jar.goal(), Some(Money::new(10_000_000, Currency::UAH)));
    let managed = &info.managed_clients[0];
    assert_eq!(managed.tin.as_ref().unwrap().as_str(), "1234567890");
    assert_eq!(managed.accounts[0].account_type, Some(AccountType::Fop));
    assert_eq!(managed.accounts[0].send_id, None);

    // Lookups.
    let id = AccountId::new("kKGVoZuHWzqVoZuH");
    assert!(info.account(&id).is_some());
    assert!(info.account(&AccountId::new("other")).is_none());
    assert_eq!(
        info.account_by_iban("UA733220010000026201234567890")
            .map(|a| &a.id),
        Some(&id)
    );
    assert_eq!(
        info.account_by_iban(Iban::new("UA733220010000026201234567890"))
            .map(|a| &a.id),
        Some(&id)
    );
    assert_eq!(info.accounts_by_currency(Currency::UAH).count(), 1);
    assert_eq!(info.accounts_by_currency(Currency::USD).count(), 0);
    assert!(info.jar(&JarId::new("kKGVoZuHWzqVoZuH")).is_some());

    // The SDK's JSON form reads back to the same value.
    let back: ClientInfo = serde_json::from_str(&serde_json::to_string(&info).unwrap()).unwrap();
    assert_eq!(back, info);
}

#[test]
fn client_info_debug_masks_personal_data() {
    let info: ClientInfo = serde_json::from_str(CLIENT_INFO_EXAMPLE).unwrap();
    let debug = format!("{info:?}");
    let pretty = format!("{info:#?}");
    for shown in [
        "accounts: 1",
        "jars: 1",
        "managed_clients: 1",
        "name: М***",
        "https://example.com/***",
        "ClientId(***)",
    ] {
        assert!(debug.contains(shown), "{shown} not in {debug}");
    }
    for text in [
        "psfj",
        "Account {",
        "Jar {",
        "ManagedClient {",
        "Мазепа",
        "Іван",
        "some_random_data_for_security",
        "3MSaMMtczs",
    ] {
        assert!(
            !debug.contains(text) && !pretty.contains(text),
            "{text} in {debug}"
        );
    }
}

#[test]
fn account_debug_masks_personal_data() {
    let mut info: ClientInfo = serde_json::from_str(CLIENT_INFO_EXAMPLE).unwrap();
    // The spec example gives balance and credit limit the same value.
    info.accounts[0].credit_limit = Some(87_654_321);
    info.accounts[0].cashback_type = Some(CashbackType::Miles);
    let values = (&info.accounts[0], &info.jars[0], &info.managed_clients[0]);
    let debug = format!("{values:?} {values:#?}");
    for hidden in [
        "87654321",
        "Miles",
        "kKGVoZuHWzqVoZuH",
        "UA733220010000026201234567890",
        "537541",
        "1234567890",
        "Шевченко",
        "uHWzqVoZuH",
        // A jar's title and description are the owner's own text, like a statement
        // row's description and comment.
        "тепловізор",
    ] {
        assert!(!debug.contains(hidden), "{hidden} in {debug}");
    }
    for shown in [
        "Iban(UA***7890)",
        "MaskedPan(***1234)",
        "AccountId(***)",
        "JarId(***)",
        "Tin(***)",
        "name: Ш***",
        "ClientId(***)",
        "SendId(***)",
        "title: ***",
        "description: ***",
    ] {
        assert!(debug.contains(shown), "{shown} not in {debug}");
    }
}

#[tokio::test]
async fn set_webhook_posts_the_url() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/personal/webhook"))
        .respond_with(ResponseTemplate::new(200).set_body_string(r#"{"status":"ok"}"#))
        .mount(&server)
        .await;

    client(&server)
        .set_webhook("https://example.com/some_random_data_for_security")
        .await
        .unwrap();

    let request = only_request(&server).await;
    assert_eq!(request.url.query(), None);
    assert_token(&request);
    assert_eq!(
        request.headers.get("content-type").unwrap(),
        "application/json"
    );
    let body: serde_json::Value = serde_json::from_slice(&request.body).unwrap();
    assert_eq!(
        body,
        serde_json::json!({"webHookUrl": "https://example.com/some_random_data_for_security"})
    );
}

#[tokio::test]
async fn set_webhook_refuses_urls_that_are_not_https_without_a_call() {
    let server = MockServer::start().await;
    let client = client(&server);
    for url in [
        "",
        "example.com/hook",
        "/hook",
        "ftp://example.com/hook",
        "https://user:pw@example.com/hook",
        "https://example.com/hook#part",
    ] {
        let err = client.set_webhook(url).await.unwrap_err();
        assert!(matches!(err, Error::InvalidRequest(_)), "{url}: {err:?}");
    }
    let err = client
        .set_webhook("http://example.com/s3cret")
        .await
        .unwrap_err();
    let Error::InsecureUrl(origin) = &err else {
        panic!("{err:?}")
    };
    assert_eq!(origin, "http://example.com");
    assert!(!format!("{err} {err:?}").contains("s3cret"));
    assert!(server.received_requests().await.unwrap().is_empty());

    // A query is allowed, and the URL goes out as written.
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&server)
        .await;
    client
        .set_webhook("https://example.com/hook?key=s3cret")
        .await
        .unwrap();
    let body: serde_json::Value =
        serde_json::from_slice(&only_request(&server).await.body).unwrap();
    assert_eq!(body["webHookUrl"], "https://example.com/hook?key=s3cret");
}

#[tokio::test]
async fn set_webhook_is_not_retried() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(503))
        .mount(&server)
        .await;
    let client = Client::builder(TOKEN)
        .base_url(server.uri())
        .retry(RetryPolicy::default())
        .build()
        .unwrap();
    let err = client
        .set_webhook("https://example.com/h")
        .await
        .unwrap_err();
    assert_eq!(err.api_error().unwrap().status().as_u16(), 503);
    assert_eq!(server.received_requests().await.unwrap().len(), 1);
}

/// The spec (`SetWebHook`, `v261218`): "порожній рядок вимикає вебхук".
#[tokio::test]
async fn delete_webhook_posts_an_empty_url() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/personal/webhook"))
        .respond_with(ResponseTemplate::new(200).set_body_string(r#"{"status":"ok"}"#))
        .mount(&server)
        .await;

    client(&server).delete_webhook().await.unwrap();

    let request = only_request(&server).await;
    assert_eq!(request.method.as_str(), "POST");
    assert_eq!(request.url.path(), "/personal/webhook");
    assert_eq!(request.url.query(), None);
    assert_token(&request);
    assert_eq!(
        request.headers.get("content-type").unwrap(),
        "application/json"
    );
    // The exact bytes: an empty string, not `null` and not a missing field.
    assert_eq!(request.body, br#"{"webHookUrl":""}"#);
}

#[tokio::test]
async fn delete_webhook_is_not_retried() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(503))
        .mount(&server)
        .await;
    let client = Client::builder(TOKEN)
        .base_url(server.uri())
        .retry(RetryPolicy::default())
        .build()
        .unwrap();
    let err = client.delete_webhook().await.unwrap_err();
    assert_eq!(err.api_error().unwrap().status().as_u16(), 503);
    assert_eq!(server.received_requests().await.unwrap().len(), 1);
}

#[tokio::test]
async fn statement_sends_the_window_and_decodes_the_spec_example() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path(
            "/personal/statement/kKGVoZuHWzqVoZuH/1546304461/1546306461",
        ))
        .respond_with(ResponseTemplate::new(200).set_body_string(STATEMENT_EXAMPLE))
        .mount(&server)
        .await;

    let account = AccountId::new("kKGVoZuHWzqVoZuH");
    // Fractions of a second are dropped.
    let from = at(1_546_304_461) + Duration::from_millis(900);
    let rows = client(&server)
        .statement(&account, from, Some(at(1_546_306_461)))
        .await
        .unwrap();

    let request = only_request(&server).await;
    assert_eq!(request.method.as_str(), "GET");
    assert_eq!(request.url.query(), None);
    assert!(request.body.is_empty());
    assert_token(&request);

    let [row] = rows.as_slice() else {
        panic!("{rows:?}")
    };
    assert_eq!(row.id.as_str(), "ZuHWzqkKGVo=");
    assert_eq!(row.time, at(1_554_466_347));
    assert_eq!(row.mcc, Some(Mcc::new(7997)));
    assert_eq!(row.original_mcc, Some(Mcc::new(7997)));
    assert_eq!(row.hold, Some(false));
    assert_eq!(
        row.operation_amount(),
        Some(Money::new(-95_000, Currency::UAH))
    );
    assert_eq!(
        row.amount_in(Currency::UAH),
        Money::new(-95_000, Currency::UAH)
    );
    assert_eq!(
        row.balance_in(Currency::UAH),
        Some(Money::new(10_050_000, Currency::UAH))
    );
    assert_eq!(row.cashback_amount, Some(19_000));
    assert_eq!(row.commission_rate, Some(0));
    assert_eq!(row.comment.as_deref(), Some("За каву"));
    assert_eq!(row.receipt_id.as_deref(), Some("XXXX-XXXX-XXXX-XXXX"));
    assert_eq!(row.invoice_id.as_deref(), Some("2103.в.27"));
    assert_eq!(row.counter_edrpou.as_deref(), Some("3096889974"));
    assert_eq!(
        row.counter_iban.as_ref().unwrap().as_str(),
        "UA898999980000355639201001404"
    );
    assert!(row.counter_name.as_deref().unwrap().contains("ВОРОНА"));

    let back: StatementItem = serde_json::from_str(&serde_json::to_string(row).unwrap()).unwrap();
    assert_eq!(&back, row);

    let debug = format!("{row:?} {row:#?}");
    for hidden in [
        "2103.в.27",
        "10050000",
        "Покупка",
        "За каву",
        "3096889974",
        "UA898999980000355639201001404",
        "ВОРОНА",
        "XXXX-XXXX-XXXX-XXXX",
    ] {
        assert!(!debug.contains(hidden), "{hidden} in {debug}");
    }
    assert!(debug.contains("ZuHWzqkKGVo="));
}

#[tokio::test]
async fn statement_without_to_rejects_a_bad_period_before_sending() {
    let server = MockServer::start().await;
    let client = client(&server);
    let now = Timestamp::now().as_second();
    for from in [now - 32 * 86_400, now + 86_400] {
        let result = client
            .statement(&AccountId::default_account(), at(from), None)
            .await;
        assert!(
            matches!(result, Err(Error::InvalidRequest(_))),
            "{result:?}"
        );
    }
    assert!(server.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn statement_without_to_leaves_the_segment_out() {
    let from = Timestamp::now().as_second() - 30 * 86_400;
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path(format!("/personal/statement/0/{from}")))
        .respond_with(ResponseTemplate::new(200).set_body_string("[]"))
        .mount(&server)
        .await;
    let rows = client(&server)
        .statement(&AccountId::default_account(), at(from), None)
        .await
        .unwrap();
    assert!(rows.is_empty());
    only_request(&server).await;
}

#[tokio::test]
async fn statement_refuses_a_bad_period_without_a_call() {
    let server = MockServer::start().await;
    let client = client(&server);
    let account = AccountId::new("a");
    for (from, to) in [(100, 100), (101, 100), (0, 2_682_001)] {
        let err = client
            .statement(&account, at(from), Some(at(to)))
            .await
            .unwrap_err();
        assert!(
            matches!(err, Error::InvalidRequest(_)),
            "{from}..{to}: {err}"
        );
    }
    // The longest window the spec allows goes out.
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(200).set_body_string("[]"))
        .mount(&server)
        .await;
    client
        .statement(&account, at(0), Some(at(2_682_000)))
        .await
        .unwrap();
    assert_eq!(
        only_request(&server).await.url.path(),
        "/personal/statement/a/0/2682000"
    );
}

#[tokio::test]
async fn statement_errors_name_the_route_not_the_account() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(
            ResponseTemplate::new(429)
                .set_body_string(r#"{"errorDescription":"Too many requests"}"#),
        )
        .mount(&server)
        .await;
    let err = client(&server)
        .statement(&AccountId::new("SECRETACCOUNT"), at(0), Some(at(10)))
        .await
        .unwrap_err();
    assert!(err.api_error().unwrap().is_rate_limited());
    let shown = format!("{err} {err:?}");
    assert!(!shown.contains("SECRETACCOUNT"), "{shown}");
    assert!(
        shown.contains("/personal/statement/{account}/{from}/{to}"),
        "{shown}"
    );
}

/// One row per second from `first` to `last`, as the bank writes them.
fn rows_json(first: i64, last: i64) -> Vec<serde_json::Value> {
    (first..=last)
        .rev()
        .map(|time| {
            serde_json::json!({
                "id": format!("r{time}"), "time": time, "description": "", "mcc": 5411,
                "originalMcc": 5411, "hold": false, "amount": -100, "operationAmount": -100,
                "currencyCode": 980, "commissionRate": 0, "cashbackAmount": 0,
                "balance": 0,
            })
        })
        .collect()
}

/// A mock of the bank's statement: rows `r10000`..`r10699`, one per second, at most
/// 500 in an answer, newest first.
async fn statement_bank() -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path_regex(r"^/personal/statement/acc/\d+/\d+$"))
        .respond_with(|request: &Request| {
            let mut parts = request.url.path().rsplit('/').map(|p| p.parse().unwrap());
            let (to, from): (i64, i64) = (parts.next().unwrap(), parts.next().unwrap());
            let rows: Vec<_> = rows_json(from.max(10_000), to.min(10_699))
                .into_iter()
                .take(500)
                .collect();
            ResponseTemplate::new(200).set_body_json(rows)
        })
        .mount(&server)
        .await;
    server
}

#[tokio::test]
async fn statement_stream_re_anchors_full_answers_without_duplicates() {
    let server = statement_bank().await;
    let account = AccountId::new("acc");
    let rows: Vec<_> = client(&server)
        .statement_stream(&account, at(9_000), Some(at(20_000)))
        .collect()
        .await;

    let ids: Vec<String> = rows
        .iter()
        .map(|r| r.as_ref().unwrap().id.to_string())
        .collect();
    let want: Vec<String> = (10_000..10_700).rev().map(|t| format!("r{t}")).collect();
    assert_eq!(ids, want, "every row once, newest first");

    let paths: Vec<String> = server
        .received_requests()
        .await
        .unwrap()
        .iter()
        .map(|r| {
            assert_eq!(r.headers.get("x-token").unwrap(), TOKEN);
            r.url.path().to_owned()
        })
        .collect();
    assert_eq!(
        paths,
        [
            "/personal/statement/acc/9000/20000",
            // The oldest row of the full answer was r10200.
            "/personal/statement/acc/9000/10200",
        ]
    );
}

#[tokio::test]
async fn statement_stream_stops_when_dropped() {
    let server = statement_bank().await;
    let account = AccountId::new("acc");
    let client = client(&server);
    let mut stream = Box::pin(client.statement_stream(&account, at(9_000), Some(at(20_000))));
    for _ in 0..500 {
        stream.next().await.unwrap().unwrap();
    }
    drop(stream);
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(server.received_requests().await.unwrap().len(), 1);
}

#[tokio::test]
async fn statement_stream_ends_with_the_error() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(
            ResponseTemplate::new(400).set_body_string(
                r#"{"errorDescription":"Value 'to' must be greater than 'from'"}"#,
            ),
        )
        .mount(&server)
        .await;
    let rows: Vec<_> = client(&server)
        .statement_stream(&AccountId::new("acc"), at(1), Some(at(10)))
        .collect()
        .await;
    let [Err(Error::Api(err))] = rows.as_slice() else {
        panic!("{rows:?}")
    };
    assert_eq!(err.status().as_u16(), 400);
}

#[derive(Default)]
struct RecordingLimiter(std::sync::Mutex<Vec<(String, Option<String>)>>);

impl RateLimiter for RecordingLimiter {
    fn acquire<'a>(
        &'a self,
        call: RateLimitContext<'a>,
    ) -> monobank_personal::BoxFuture<'a, monobank_personal::Result<()>> {
        self.0
            .lock()
            .unwrap()
            .push((call.route().to_owned(), call.key().map(str::to_owned)));
        Box::pin(async { Ok(()) })
    }
}

#[tokio::test]
async fn every_statement_has_one_limiter_key_and_client_info_has_none() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/personal/client-info"))
        .respond_with(ResponseTemplate::new(200).set_body_string(CLIENT_INFO_EXAMPLE))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path_regex("^/personal/statement/"))
        .respond_with(ResponseTemplate::new(200).set_body_string("[]"))
        .mount(&server)
        .await;
    let limiter = std::sync::Arc::new(RecordingLimiter::default());
    let client = Client::builder(TOKEN)
        .base_url(server.uri())
        .rate_limiter(std::sync::Arc::clone(&limiter))
        .build()
        .unwrap();
    client.client_info().await.unwrap();
    client
        .statement(&AccountId::new("acc1"), at(0), Some(at(10)))
        .await
        .unwrap();
    let yesterday = at(Timestamp::now().as_second() - 86_400);
    client
        .statement(&AccountId::new("acc2"), yesterday, None)
        .await
        .unwrap();
    let calls = limiter.0.lock().unwrap().clone();
    assert_eq!(
        calls,
        [
            ("/personal/client-info".to_owned(), None),
            (
                "/personal/statement/{account}/{from}/{to}".to_owned(),
                Some("/personal/statement".to_owned())
            ),
            (
                "/personal/statement/{account}/{from}".to_owned(),
                Some("/personal/statement".to_owned())
            ),
        ]
    );
}

/// `IntervalLimiter::per_key` of 60 s that notes when it let each call go, then refuses
/// it: nothing is sent, so on the paused clock only the limiter moves the time.
struct MinutePerKey {
    inner: IntervalLimiter,
    start: tokio::time::Instant,
    passed: std::sync::Mutex<Vec<(String, u64)>>,
}

impl MinutePerKey {
    fn client() -> (Client, std::sync::Arc<Self>) {
        let limiter = std::sync::Arc::new(Self {
            inner: IntervalLimiter::per_key(Duration::from_secs(60)),
            start: tokio::time::Instant::now(),
            passed: std::sync::Mutex::default(),
        });
        let client = Client::builder(TOKEN)
            .rate_limiter(std::sync::Arc::clone(&limiter))
            .build()
            .unwrap();
        (client, limiter)
    }

    /// The route and the second of each call, in the order they were let go.
    fn passed(&self) -> Vec<(String, u64)> {
        self.passed.lock().unwrap().clone()
    }
}

impl RateLimiter for MinutePerKey {
    fn acquire<'a>(
        &'a self,
        call: RateLimitContext<'a>,
    ) -> monobank_personal::BoxFuture<'a, monobank_personal::Result<()>> {
        Box::pin(async move {
            let route = call.route().to_owned();
            self.inner.acquire(call).await?;
            let second = self.start.elapsed().as_secs();
            self.passed.lock().unwrap().push((route, second));
            Err(Error::RateLimiter("not sent: a test".into()))
        })
    }
}

const WITH_TO: &str = "/personal/statement/{account}/{from}/{to}";
const WITHOUT_TO: &str = "/personal/statement/{account}/{from}";

// The bank counts statements per token (monobank's support, 2026-12-23).
#[tokio::test(start_paused = true)]
async fn with_per_key_statements_of_two_accounts_are_a_minute_apart() {
    let (client, limiter) = MinutePerKey::client();
    let (first, second) = (AccountId::new("acc1"), AccountId::new("acc2"));
    let yesterday = at(Timestamp::now().as_second() - 86_400);
    let _ = client.statement(&first, at(0), Some(at(10))).await;
    let _ = client.statement(&second, at(0), Some(at(10))).await;
    let _ = client.statement(&first, yesterday, None).await;
    assert_eq!(
        limiter.passed(),
        [
            (WITH_TO.to_owned(), 0),
            (WITH_TO.to_owned(), 60),
            (WITHOUT_TO.to_owned(), 120),
        ]
    );
}

#[tokio::test(start_paused = true)]
async fn with_per_key_client_info_does_not_wait_for_a_statement() {
    let (client, limiter) = MinutePerKey::client();
    let _ = client
        .statement(&AccountId::new("acc1"), at(0), Some(at(10)))
        .await;
    let _ = client.client_info().await;
    assert_eq!(
        limiter.passed(),
        [
            (WITH_TO.to_owned(), 0),
            ("/personal/client-info".to_owned(), 0),
        ]
    );
}

// The key of every later window of a stream is checked in `pages.rs`.
#[tokio::test(start_paused = true)]
async fn with_per_key_two_streams_of_one_client_share_the_interval() {
    let (client, limiter) = MinutePerKey::client();
    let (first, second) = (AccountId::new("acc1"), AccountId::new("acc2"));
    futures_util::future::join(
        client
            .statement_stream(&first, at(1), Some(at(10)))
            .collect::<Vec<_>>(),
        client
            .statement_stream(&second, at(1), Some(at(10)))
            .collect::<Vec<_>>(),
    )
    .await;
    assert_eq!(
        limiter.passed(),
        [(WITH_TO.to_owned(), 0), (WITH_TO.to_owned(), 60)]
    );
}

#[test]
fn debug_of_the_client_and_builder_hides_the_token() {
    let builder = Client::builder(TOKEN);
    let client = Client::new(TOKEN);
    let shown = format!("{builder:?} {client:?} {builder:#?} {client:#?}");
    assert!(!shown.contains(TOKEN), "{shown}");
    assert!(shown.contains("statement_pacing"), "{shown}");
}

#[test]
fn adulthood_requires_grant_and_is_not_logged() {
    let mut value: serde_json::Value = serde_json::from_str(CLIENT_INFO_EXAMPLE).unwrap();
    let absent: ClientInfo = serde_json::from_value(value.clone()).unwrap();
    assert_eq!(absent.is_adult, None);
    assert!(
        serde_json::to_value(&absent)
            .unwrap()
            .get("isAdult")
            .is_none()
    );
    for flag in [false, true] {
        value["isAdult"] = serde_json::json!(flag);
        let info: ClientInfo = serde_json::from_value(value.clone()).unwrap();
        assert_eq!(info.is_adult, Some(flag));
        assert_eq!(format!("{info:?}"), format!("{absent:?}"));
    }
}
