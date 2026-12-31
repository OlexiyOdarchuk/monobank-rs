//! The blocking clients against the same mock server as the async ones: for every
//! method, the same request (method, path, query, the headers the SDK sets, body) and
//! the same result. The answers are the examples the async tests decode.

#![allow(
    clippy::unwrap_used,
    clippy::panic,
    reason = "helpers outside #[test] functions: clippy.toml allows these only inside them"
)]

use std::time::Duration;

use futures_util::StreamExt as _;
use monobank_personal::jar::{JarClient, LongJarId, ShortJarId};
use monobank_personal::payment::{ExternalId, Payee, PaymentId, PaymentRequest};
use monobank_personal::{
    AccountId, Client, Currency, Error, Money, PublicClient, RetryPolicy, Secret, Timestamp,
    blocking,
};
use wiremock::matchers::{method, path_regex};
use wiremock::{Mock, MockServer, Request, ResponseTemplate};

const TOKEN: &str = "u3AulkpZFI1lIuGsik6vuPsVWqN7GoWs6o_MO2sdf301";

const CLIENT_INFO: &str = r#"{"clientId":"3MSaMMtczs","name":"Мазепа Іван","webHookUrl":"https://example.com/some_random_data_for_security","permissions":"psfj","accounts":[{"id":"kKGVoZuHWzqVoZuH","sendId":"uHWzqVoZuH","balance":10000000,"creditLimit":10000000,"type":"black","currencyCode":980,"cashbackType":"UAH","maskedPan":["537541******1234"],"iban":"UA733220010000026201234567890"}]}"#;

const STATEMENT: &str = r#"[{"id":"ZuHWzqkKGVo=","time":1554466347,"description":"Покупка щастя","mcc":7997,"originalMcc":7997,"hold":false,"amount":-95000,"operationAmount":-95000,"currencyCode":980,"commissionRate":0,"cashbackAmount":19000,"balance":10050000,"comment":"За каву"}]"#;

const CREATED: &str = r#"{"paymentId":"2026121500012345","status":"awaiting_confirmation","expiresAt":"2026-12-15T10:03:00Z","payer":{"maskedPan":"444111******1111","type":"personal"},"receiver":{"maskedName":"Іван П."}}"#;

const PAYMENT: &str = r#"{"paymentId":"2026121500012345","externalId":"order-2026-000123","status":"success","amount":15000,"ccy":980,"purpose":"Оплата за послуги","receiver":{"type":"card","masked":"444111******1111","maskedName":"Іван П."},"legs":[{"maskedPan":"444111******1111","amount":15000,"status":"success"}],"expiresAt":"2026-12-15T10:03:00Z","modified":"2026-12-15T10:00:21.123456Z"}"#;

const RATES: &str = r#"[{"currencyCodeA":840,"currencyCodeB":980,"date":1552392228,"rateSell":27,"rateBuy":27.2,"rateCross":27.1}]"#;

const SYNC: &str = r#"{"serverKeyId":"2626ff34473bb66260b930af946fa9641a06bcd4","serverPubKey":"BNDZP+AGoRC+ER1plDSUCHOw2/aBNIocmD2gS/v34/b0iQ1HBo+oS3/f402e3OXA5uCxakSjuxGMP6X0XP9VIUk=","serverTimeMsec":1755509467397}"#;

const JAR: &str = r#"{"amount":50,"goal":10000000,"ownerIcon":"https://ava-img.monobank.com.ua/test.jpg","title":"Підтримка розробника","ownerName":"Тарас Ш.","currency":980,"description":"На гарний настрій.","jarId":"5BZHrPrJwr","blago":false,"closed":false}"#;

const PAGE: &str = r#"{"clientType":"jar","name":"Тепловізійний приціл","avatar":"https://jar-img.monobank.com.ua/test.jpg","currency":"980","description":"Усім привіт","jarGoal":11000000,"jarAmount":8300328,"extJarId":"2S9ehWkVCcYY4SdcXQw3HDHzpsCUq81d","ownerName":"Леся У.","jarStatus":"CLOSED","jarType":"jar","isTrusted":false,"caption":"","config":{"minAmount":1000,"maxAmount":2999900},"rate":{"usd":{"buy":45.25,"sale":45.6496}}}"#;

fn order() -> PaymentRequest {
    PaymentRequest::new(
        ExternalId::new("order-2026-000123"),
        Payee::Card {
            card: Secret::new("4441111111111112"),
        },
        Money::new(15000, Currency::UAH),
        "Оплата за послуги",
    )
    .callback_url("https://example.com/payment-callback")
}

fn at(second: i64) -> Timestamp {
    Timestamp::from_second(second).unwrap()
}

/// The four clients of each kind, on `api` (and `send` for jars by short id).
struct Clients {
    client: Client,
    public: PublicClient,
    jar: JarClient,
    blocking: blocking::Client,
    blocking_public: blocking::PublicClient,
    blocking_jar: blocking::JarClient,
}

fn clients(api: &MockServer, send: &MockServer) -> Clients {
    Clients {
        client: Client::builder(TOKEN)
            .base_url(api.uri())
            .retry(RetryPolicy::none())
            .statement_pacing(Duration::ZERO)
            .build()
            .unwrap(),
        public: PublicClient::builder()
            .base_url(api.uri())
            .retry(RetryPolicy::none())
            .build()
            .unwrap(),
        jar: JarClient::builder()
            .base_url(api.uri())
            .send_base_url(send.uri())
            .retry(RetryPolicy::none())
            .build()
            .unwrap(),
        blocking: blocking::Client::builder(TOKEN)
            .base_url(api.uri())
            .retry(RetryPolicy::none())
            .statement_pacing(Duration::ZERO)
            .build()
            .unwrap(),
        blocking_public: blocking::PublicClient::builder()
            .base_url(api.uri())
            .retry(RetryPolicy::none())
            .build()
            .unwrap(),
        blocking_jar: blocking::JarClient::builder()
            .base_url(api.uri())
            .send_base_url(send.uri())
            .retry(RetryPolicy::none())
            .build()
            .unwrap(),
    }
}

/// What the SDK decides about a request: everything but the headers of the HTTP
/// library (connection, length, host, accept-encoding).
fn sent(request: &Request) -> (String, String, Vec<(String, String)>, Vec<u8>) {
    let mut headers: Vec<(String, String)> = request
        .headers
        .iter()
        .filter(|(name, _)| {
            let name = name.as_str();
            name.starts_with("x-")
                || matches!(
                    name,
                    "accept" | "accept-language" | "content-type" | "user-agent"
                )
        })
        .map(|(name, value)| (name.to_string(), value.to_str().unwrap().to_owned()))
        .collect();
    headers.sort();
    let path_and_query = match request.url.query() {
        Some(query) => format!("{}?{query}", request.url.path()),
        None => request.url.path().to_owned(),
    };
    (
        request.method.to_string(),
        path_and_query,
        headers,
        request.body.clone(),
    )
}

/// One test per method: `$async` (on the async clients `$a`) and `$blocking` (on the
/// blocking ones `$b`), against `$verb $route` on the server `$on` (`api` or `send`),
/// answering `$answer`: the same requests, the same result (an error after `fails`).
macro_rules! same_on_both {
    (fails $name:ident: $($rest:tt)*) => { same_on_both!(@ is_err, $name: $($rest)*); };
    ($name:ident: $($rest:tt)*) => { same_on_both!(@ is_ok, $name: $($rest)*); };
    (@ $is:ident, $name:ident: $on:ident $verb:literal $route:literal => $answer:expr,
     |$a:ident| $async:expr, |$b:ident| $blocking:expr) => {
        #[tokio::test(flavor = "multi_thread")]
        async fn $name() {
            let api = MockServer::start().await;
            let send = MockServer::start().await;
            // Which server the method goes to: macro hygiene keeps `$on` from naming
            // the locals above.
            let target = if stringify!($on) == "send" {
                &send
            } else {
                &api
            };
            Mock::given(method($verb))
                .and(path_regex($route))
                .respond_with(ResponseTemplate::new(200).set_body_string($answer))
                .mount(target)
                .await;
            let clients = clients(&api, &send);
            let asynchronous = {
                let $a = &clients;
                $async.await
            };
            let blocking = tokio::task::spawn_blocking(move || {
                let $b = &clients;
                $blocking
            })
            .await
            .unwrap();
            assert!(asynchronous.$is(), "{asynchronous:?}");
            assert_eq!(format!("{asynchronous:?}"), format!("{blocking:?}"));
            let requests = target.received_requests().await.unwrap();
            assert_eq!(requests.len(), 2, "{requests:?}");
            assert_eq!(sent(&requests[0]), sent(&requests[1]));
        }
    };
}

same_on_both!(client_info: api "GET" "^/personal/client-info$" => CLIENT_INFO,
    |c| c.client.client_info(), |c| c.blocking.client_info());
same_on_both!(statement: api "GET" "^/personal/statement/0/1554400000/1554500000$" => STATEMENT,
    |c| c.client.statement(&AccountId::default_account(), at(1_554_400_000), Some(at(1_554_500_000))),
    |c| c.blocking.statement(&AccountId::default_account(), at(1_554_400_000), Some(at(1_554_500_000))));
same_on_both!(create_payment: api "POST" "^/personal/payment/create$" => CREATED,
    |c| c.client.create_payment(&order()), |c| c.blocking.create_payment(&order()));
same_on_both!(payment_status: api "POST" "^/personal/payment/status$" => PAYMENT,
    |c| c.client.payment_status(&PaymentId::new("2026121500012345")),
    |c| c.blocking.payment_status(&PaymentId::new("2026121500012345")));
same_on_both!(cancel_payment: api "POST" "^/personal/payment/cancel$" => PAYMENT,
    |c| c.client.cancel_payment(&PaymentId::new("2026121500012345")),
    |c| c.blocking.cancel_payment(&PaymentId::new("2026121500012345")));
same_on_both!(set_webhook: api "POST" "^/personal/webhook$" => r#"{"status":"ok"}"#,
    |c| c.client.set_webhook("https://example.com/webhooks/monobank/personal/s3cret"),
    |c| c.blocking.set_webhook("https://example.com/webhooks/monobank/personal/s3cret"));
same_on_both!(delete_webhook: api "POST" "^/personal/webhook$" => "",
    |c| c.client.delete_webhook(), |c| c.blocking.delete_webhook());
same_on_both!(rates: api "GET" "^/bank/currency$" => RATES,
    |c| c.public.rates(), |c| c.blocking_public.rates());
same_on_both!(server_key: api "GET" "^/bank/sync$" => SYNC,
    |c| c.public.server_key(), |c| c.blocking_public.server_key());
same_on_both!(by_long_id: api "GET" "^/bank/jar/2zQL6sqnKgTYi7e69271YYWKTXTfMK8g$" => JAR,
    |c| c.jar.by_long_id(&LongJarId::new("2zQL6sqnKgTYi7e69271YYWKTXTfMK8g")),
    |c| c.blocking_jar.by_long_id(&LongJarId::new("2zQL6sqnKgTYi7e69271YYWKTXTfMK8g")));
same_on_both!(by_short_id: send "POST" "^/api/handler$" => PAGE,
    |c| c.jar.by_short_id(&ShortJarId::new("3KnuZcZuKz")),
    |c| c.blocking_jar.by_short_id(&ShortJarId::new("3KnuZcZuKz")));

// The odd answers of `tests/odd_answers.rs`, one of each kind.
same_on_both!(create_payment_with_odd_fields: api "POST" "^/personal/payment/create$" =>
    r#"{"paymentId":"2026121500012345","expiresAt":"","payer":5}"#,
    |c| c.client.create_payment(&order()), |c| c.blocking.create_payment(&order()));
same_on_both!(fails create_payment_without_an_id: api "POST" "^/personal/payment/create$" =>
    r#"{"paymentId":" ","status":"awaiting_confirmation"}"#,
    |c| c.client.create_payment(&order()), |c| c.blocking.create_payment(&order()));
same_on_both!(rates_without_a_date: api "GET" "^/bank/currency$" =>
    r#"[{"currencyCodeA":840,"currencyCodeB":980,"rateBuy":41.5}]"#,
    |c| c.public.rates(), |c| c.blocking_public.rates());
same_on_both!(fails a_jar_error_with_200: api "GET" "^/bank/jar/a$" =>
    r#"{"errCode":"TMR","errText":"Too many requests"}"#,
    |c| c.jar.by_long_id(&LongJarId::new("a")),
    |c| c.blocking_jar.by_long_id(&LongJarId::new("a")));
same_on_both!(fails a_page_without_a_jar: send "POST" "^/api/handler$" => "{}",
    |c| c.jar.by_short_id(&ShortJarId::new("a")),
    |c| c.blocking_jar.by_short_id(&ShortJarId::new("a")));

/// The same checks before sending: a refused argument is the same error, and nothing is
/// sent.
#[tokio::test(flavor = "multi_thread")]
async fn refusals_before_sending_are_the_same() {
    let api = MockServer::start().await;
    let send = MockServer::start().await;
    let clients = clients(&api, &send);
    let asynchronous = (
        clients.client.set_webhook("http://example.com/hook").await,
        clients
            .client
            .statement(&AccountId::default_account(), at(10), Some(at(5)))
            .await,
        clients.client.payment_status(&PaymentId::new("")).await,
    );
    let blocking = tokio::task::spawn_blocking(move || {
        (
            clients.blocking.set_webhook("http://example.com/hook"),
            clients
                .blocking
                .statement(&AccountId::default_account(), at(10), Some(at(5))),
            clients.blocking.payment_status(&PaymentId::new("")),
        )
    })
    .await
    .unwrap();
    assert!(asynchronous.0.is_err() && asynchronous.1.is_err() && asynchronous.2.is_err());
    assert_eq!(format!("{asynchronous:?}"), format!("{blocking:?}"));
    assert!(api.received_requests().await.unwrap().is_empty());
}

/// 1200 rows over three seconds each, served as the bank does: newest first, at most
/// 500 per answer.
async fn statement_bank() -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path_regex(r"^/personal/statement/0/\d+/\d+$"))
        .respond_with(|request: &Request| {
            let parts: Vec<i64> = request
                .url
                .path()
                .rsplit('/')
                .take(2)
                .map(|part| part.parse().unwrap())
                .collect();
            let to = parts.first().copied().unwrap();
            let from = parts.get(1).copied().unwrap();
            let mut rows: Vec<serde_json::Value> = (0..1200)
                .map(|i| (format!("r{i}"), 1_000_000 + i / 3))
                .filter(|(_, time)| (from..=to).contains(time))
                .map(|(id, time)| {
                    serde_json::json!({"id":id,"time":time,"description":"","mcc":0,
                        "originalMcc":0,"hold":false,"amount":-1,"operationAmount":-1,
                        "currencyCode":980,"commissionRate":0,"cashbackAmount":0,"balance":0})
                })
                .collect();
            rows.sort_by_key(|row| std::cmp::Reverse(row["time"].as_i64().unwrap()));
            rows.truncate(500);
            ResponseTemplate::new(200).set_body_json(rows)
        })
        .mount(&server)
        .await;
    server
}

/// `statement_iter` walks a range as `statement_stream` does: the same rows in the same
/// order, through the same calls.
#[tokio::test(flavor = "multi_thread")]
async fn statement_iter_gives_what_statement_stream_gives() {
    let api = statement_bank().await;
    let send = MockServer::start().await;
    let clients = clients(&api, &send);
    let account = AccountId::default_account();
    let streamed: Vec<String> = clients
        .client
        .statement_stream(&account, at(1_000_000), Some(at(1_000_399)))
        .map(|row| row.unwrap().id.to_string())
        .collect()
        .await;
    let iterated: Vec<String> = tokio::task::spawn_blocking(move || {
        clients
            .blocking
            .statement_iter(&account, at(1_000_000), Some(at(1_000_399)))
            .map(|row| row.unwrap().id.to_string())
            .collect()
    })
    .await
    .unwrap();
    assert_eq!(streamed.len(), 1200);
    assert_eq!(streamed, iterated);
    let requests = api.received_requests().await.unwrap();
    let (first, second) = requests.split_at(requests.len() / 2);
    assert_eq!(
        first.iter().map(sent).collect::<Vec<_>>(),
        second.iter().map(sent).collect::<Vec<_>>()
    );
}

/// The iterator sleeps the pacing between its own calls.
#[tokio::test(flavor = "multi_thread")]
async fn statement_iter_is_paced() {
    let api = statement_bank().await;
    let pacing = Duration::from_millis(300);
    let client = blocking::Client::builder(TOKEN)
        .base_url(api.uri())
        .retry(RetryPolicy::none())
        .statement_pacing(pacing)
        .build()
        .unwrap();
    let elapsed = tokio::task::spawn_blocking(move || {
        let started = std::time::Instant::now();
        let rows = client.statement_iter(
            &AccountId::default_account(),
            at(1_000_000),
            Some(at(1_000_399)),
        );
        assert_eq!(rows.count(), 1200);
        started.elapsed()
    })
    .await
    .unwrap();
    let calls = api.received_requests().await.unwrap().len();
    assert!(calls >= 3, "{calls}");
    assert!(
        elapsed >= pacing * u32::try_from(calls - 1).unwrap(),
        "{elapsed:?} for {calls} calls"
    );
}

/// Creating the iterator sends nothing.
#[tokio::test(flavor = "multi_thread")]
async fn statement_iter_sends_nothing_until_next() {
    let api = statement_bank().await;
    let send = MockServer::start().await;
    let clients = clients(&api, &send);
    tokio::task::spawn_blocking(move || {
        let rows =
            clients
                .blocking
                .statement_iter(&AccountId::default_account(), at(1_000_000), None);
        drop(rows);
    })
    .await
    .unwrap();
    assert!(api.received_requests().await.unwrap().is_empty());
}

#[test]
fn the_blocking_clients_are_send_sync_and_clone() {
    fn check<T: Send + Sync + Clone + 'static>() {}
    check::<blocking::Client>();
    check::<blocking::PublicClient>();
    check::<blocking::JarClient>();
}

#[test]
fn a_bad_base_url_is_refused_by_build() {
    assert!(
        blocking::Client::builder(TOKEN)
            .base_url("http://example.com")
            .build()
            .is_err()
    );
    assert!(
        blocking::JarClient::builder()
            .send_base_url("not a url")
            .build()
            .is_err()
    );
}

/// All accounts under one personal token spend the same statement budget.
#[tokio::test(flavor = "multi_thread")]
async fn statement_and_iterator_share_a_key_across_accounts() {
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    struct CheckKey(Arc<AtomicUsize>);
    impl monobank_personal::BlockingRateLimiter for CheckKey {
        fn acquire_blocking(
            &self,
            call: monobank_personal::RateLimitContext<'_>,
        ) -> monobank_personal::Result<()> {
            assert_eq!(call.key(), Some("/personal/statement"));
            self.0.fetch_add(1, Ordering::Relaxed);
            Ok(())
        }
    }

    let api = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path_regex(
            r"^/personal/statement/(first|second)/[0-9]+/[0-9]+$",
        ))
        .respond_with(ResponseTemplate::new(200).set_body_raw("[]", "application/json"))
        .expect(2)
        .mount(&api)
        .await;
    let checks = Arc::new(AtomicUsize::new(0));
    let client = blocking::Client::builder(TOKEN)
        .base_url(api.uri())
        .rate_limiter(CheckKey(Arc::clone(&checks)))
        .build()
        .unwrap();
    tokio::task::spawn_blocking(move || {
        let from = at(1_554_400_000);
        let to = Some(at(1_554_500_000));
        assert!(
            client
                .statement(&AccountId::new("first"), from, to)
                .unwrap()
                .is_empty()
        );
        assert!(
            client
                .statement_iter(&AccountId::new("second"), from, to)
                .next()
                .is_none()
        );
    })
    .await
    .unwrap();
    assert_eq!(checks.load(Ordering::Relaxed), 2);
}

/// `user_agent` reaches the requests of every blocking client, the jar client's on both
/// of its hosts.
#[tokio::test(flavor = "multi_thread")]
async fn the_application_name_goes_out_from_every_blocking_client() {
    let (api, send) = (MockServer::start().await, MockServer::start().await);
    for (server, route, body) in [
        (&api, "^/personal/client-info$", CLIENT_INFO),
        (&api, "^/bank/currency$", RATES),
        (&api, "^/bank/jar/", JAR),
        (&send, "^/api/handler$", PAGE),
    ] {
        Mock::given(path_regex(route))
            .respond_with(ResponseTemplate::new(200).set_body_string(body))
            .mount(server)
            .await;
    }
    let (api_url, send_url) = (api.uri(), send.uri());
    tokio::task::spawn_blocking(move || {
        blocking::Client::builder(TOKEN)
            .base_url(api_url.clone())
            .user_agent("myshop/2.1")
            .build()
            .unwrap()
            .client_info()
            .unwrap();
        blocking::PublicClient::builder()
            .base_url(api_url.clone())
            .user_agent("myshop/2.1")
            .build()
            .unwrap()
            .rates()
            .unwrap();
        let jar = blocking::JarClient::builder()
            .base_url(api_url)
            .send_base_url(send_url)
            .user_agent("myshop/2.1")
            .build()
            .unwrap();
        jar.by_long_id(&LongJarId::new("long")).unwrap();
        jar.by_short_id(&ShortJarId::new("short")).unwrap();
    })
    .await
    .unwrap();

    let expected = format!("myshop/2.1 {}", monobank_core::USER_AGENT);
    for (server, calls) in [(&api, 3), (&send, 1)] {
        let requests = server.received_requests().await.unwrap();
        assert_eq!(requests.len(), calls);
        for request in &requests {
            assert_eq!(request.headers["user-agent"], expected.as_str());
        }
    }
}

/// An empty value, spaces, a no-break space.
const BLANK: [&str; 3] = ["", "   ", "\u{a0}"];

fn assert_refused<T: std::fmt::Debug>(result: monobank_personal::Result<T>, field: &str) {
    match result {
        Err(Error::InvalidRequest(refused)) => {
            let text = refused.to_string();
            assert!(text.contains(field), "{text}");
        }
        other => panic!("{field}: {other:?}"),
    }
}

fn order_with(external_id: &str) -> PaymentRequest {
    PaymentRequest::new(
        ExternalId::new(external_id),
        Payee::Card {
            card: Secret::new("4441111111111112"),
        },
        Money::new(15000, Currency::UAH),
        "Оплата за послуги",
    )
}

#[tokio::test(flavor = "multi_thread")]
async fn a_blank_body_id_is_refused_before_sending() {
    let api = MockServer::start().await;
    let send = MockServer::start().await;
    let c = clients(&api, &send);
    for blank in BLANK {
        let (short, payment) = (ShortJarId::new(blank), PaymentId::new(blank));
        let order = order_with(blank);
        assert_refused(c.jar.by_short_id(&short).await, "short jar id");
        assert_refused(c.client.payment_status(&payment).await, "paymentId");
        assert_refused(c.client.cancel_payment(&payment).await, "paymentId");
        assert_refused(c.client.create_payment(&order).await, "externalId");
        let from_account = order_with("order-1").account(AccountId::new(blank));
        assert_refused(c.client.create_payment(&from_account).await, "account");
        let (jar, client) = (c.blocking_jar.clone(), c.blocking.clone());
        tokio::task::spawn_blocking(move || {
            assert_refused(jar.by_short_id(&short), "short jar id");
            assert_refused(client.payment_status(&payment), "paymentId");
            assert_refused(client.cancel_payment(&payment), "paymentId");
            assert_refused(client.create_payment(&order), "externalId");
            assert_refused(client.create_payment(&from_account), "account");
        })
        .await
        .unwrap();
    }
    assert!(api.received_requests().await.unwrap().is_empty());
    assert!(send.received_requests().await.unwrap().is_empty());
}

/// Spaces around or between other text are part of the id: it is sent.
#[tokio::test(flavor = "multi_thread")]
async fn a_body_id_with_spaces_inside_is_sent() {
    let api = MockServer::start().await;
    let send = MockServer::start().await;
    let c = clients(&api, &send);
    let (short, payment) = (ShortJarId::new(" a b "), PaymentId::new(" a b "));
    let order = order_with(" a b ").account(AccountId::new(" a b "));
    // Nothing is mounted, so the mock server answers 404: the request reached it.
    let is_sent = |error| matches!(error, Error::Api(_));
    assert!(is_sent(c.jar.by_short_id(&short).await.unwrap_err()));
    assert!(is_sent(
        c.client.payment_status(&payment).await.unwrap_err()
    ));
    assert!(is_sent(
        c.client.cancel_payment(&payment).await.unwrap_err()
    ));
    assert!(is_sent(c.client.create_payment(&order).await.unwrap_err()));
    let (jar, client) = (c.blocking_jar.clone(), c.blocking.clone());
    tokio::task::spawn_blocking(move || {
        assert!(is_sent(jar.by_short_id(&short).unwrap_err()));
        assert!(is_sent(client.payment_status(&payment).unwrap_err()));
        assert!(is_sent(client.cancel_payment(&payment).unwrap_err()));
        assert!(is_sent(client.create_payment(&order).unwrap_err()));
    })
    .await
    .unwrap();
    assert_eq!(api.received_requests().await.unwrap().len(), 6);
    assert_eq!(send.received_requests().await.unwrap().len(), 2);
}
