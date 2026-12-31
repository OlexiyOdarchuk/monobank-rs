//! The webhook receiver against a fake `/bank/sync`: what it accepts, what it answers,
//! when it fetches the key.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "helpers and the shared tests run on each framework are outside #[test] \
              functions: clippy.toml allows these only inside them"
)]

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use http::{HeaderMap, HeaderValue, StatusCode};
use k256::ecdsa::signature::Signer as _;
use k256::ecdsa::{Signature, SigningKey};
use monobank_personal::webhook::{
    Claim, ClaimToken, Deduper, Delivery, MemoryDeduper, Receiver, SignatureError, WebhookError,
    WebhookEvent,
};
use monobank_personal::{BoxFuture, Error, IntervalLimiter, PublicClient, RetryPolicy};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

/// The spec's example of `StatementItem` in the envelope the spec describes. The
/// first two signatures below were made over it by go-monobank-sdk (see
/// `src/webhook/verify.rs`).
const BODY: &str = r#"{"type":"StatementItem","data":{"account":"kKGVoZuHWzqVoZuH","statementItem":{"id":"ZuHWzqkKGVo=","time":1554466347,"description":"Покупка щастя","mcc":7997,"originalMcc":7997,"hold":false,"amount":-95000,"operationAmount":-95000,"currencyCode":980,"commissionRate":0,"cashbackAmount":19000,"balance":10050000,"comment":"За каву","receiptId":"XXXX-XXXX-XXXX-XXXX"}}}"#;
/// go-monobank-sdk's raw `r||s` signature of [`BODY`] with [`key_one`], high `s`.
const GO_SIGN_HIGH_S: &str =
    "xvBVyi14cpa6nmf6iL9hMAh6NA7BscWZZDfXiJSIRoKWVQkhxrBgYM01aZvxyQh1htCH74gtzCYyJ0IrmA6n9g==";
/// go-monobank-sdk's DER signature of [`BODY`] with [`key_one`].
const GO_SIGN_DER: &str = "MEQCICbnclv50+h/CMOtLSgXhYsCbX0VcY/o+CaM4lKMgFQjAiAA9cAh/Ia3tq+BtPu7zBNspV5YLt5l1eYkzNzEAPrArw==";

const ID_ONE: &str = "2626ff34473bb66260b930af946fa9641a06bcd4";
const ID_TWO: &str = "aaaaff34473bb66260b930af946fa9641a06bcd4";

/// The key go-monobank-sdk's vectors were made with: the bytes 1..=32.
fn key_one() -> SigningKey {
    SigningKey::from_slice(&(1..=32).collect::<Vec<u8>>()).unwrap()
}

/// The bank's next key, after a rotation.
fn key_two() -> SigningKey {
    SigningKey::from_slice(&(101..=132).collect::<Vec<u8>>()).unwrap()
}

/// `X-Sign` as the bank sends it: base64 of raw `r||s`.
fn sign(key: &SigningKey, body: &str) -> String {
    let signature: Signature = key.sign(body.as_bytes());
    STANDARD.encode(signature.to_bytes())
}

fn sync_answer(key: &SigningKey, id: &str) -> ResponseTemplate {
    let point = key.verifying_key().to_sec1_point(false);
    ResponseTemplate::new(200).set_body_json(serde_json::json!({
        "serverKeyId": id,
        "serverPubKey": STANDARD.encode(point.as_bytes()),
        "serverTimeMsec": 1_755_509_467_397_i64,
    }))
}

/// A fake bank whose `/bank/sync` serves `key` as `id`.
async fn bank(key: &SigningKey, id: &str) -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/bank/sync"))
        .respond_with(sync_answer(key, id))
        .mount(&server)
        .await;
    server
}

fn key_client(server: &MockServer) -> PublicClient {
    PublicClient::builder()
        .base_url(server.uri())
        .retry(RetryPolicy::none())
        .build()
        .unwrap()
}

fn receiver(server: &MockServer) -> Receiver {
    Receiver::builder()
        .key_client(key_client(server))
        .build()
        .unwrap()
}

fn headers(x_sign: &str, key_id: &str) -> HeaderMap {
    let mut headers = HeaderMap::new();
    headers.insert("x-sign", HeaderValue::from_str(x_sign).unwrap());
    headers.insert("x-key-id", HeaderValue::from_str(key_id).unwrap());
    headers.insert("content-type", HeaderValue::from_static("application/json"));
    headers
}

fn signed(key: &SigningKey, id: &str, body: &str) -> HeaderMap {
    headers(&sign(key, body), id)
}

async fn sync_calls(server: &MockServer) -> usize {
    server.received_requests().await.unwrap().len()
}

/// A body of [`BODY`]'s shape with another transaction id and amount.
fn body_with(id: &str, amount: i64) -> String {
    BODY.replace("ZuHWzqkKGVo=", id)
        .replace("-95000", &amount.to_string())
}

fn status(error: &WebhookError) -> StatusCode {
    error.status()
}

#[tokio::test]
async fn a_signed_event_is_new_once_and_the_key_is_fetched_as_the_spec_says() {
    let server = bank(&key_one(), ID_ONE).await;
    let receiver = receiver(&server);
    assert!(
        receiver.cached_key().is_none(),
        "no I/O before the first event"
    );

    let delivery = receiver
        .receive(&signed(&key_one(), ID_ONE, BODY), BODY.as_bytes())
        .await
        .unwrap();
    let Delivery::New(pending) = delivery else {
        panic!("{delivery:?}");
    };
    let WebhookEvent::StatementItem(event) = pending.event() else {
        panic!("{pending:?}");
    };
    assert_eq!(event.account.as_str(), "kKGVoZuHWzqVoZuH");
    assert_eq!(event.statement_item.id.as_str(), "ZuHWzqkKGVo=");
    assert_eq!(event.statement_item.amount, -95_000);
    assert_eq!(receiver.cached_key().unwrap().key_id.as_str(), ID_ONE);

    // `GET /bank/sync`: no token, no query, no body.
    let requests = server.received_requests().await.unwrap();
    assert_eq!(requests.len(), 1);
    let request = &requests[0];
    assert_eq!(request.method.as_str(), "GET");
    assert_eq!(request.url.path(), "/bank/sync");
    assert_eq!(request.url.query(), None);
    assert!(request.headers.get("x-token").is_none());
    assert!(request.body.is_empty());

    // A second delivery while the first is still being processed waits for it.
    let headers = signed(&key_one(), ID_ONE, BODY);
    let second = receiver.receive(&headers, BODY.as_bytes());
    assert!(
        tokio::time::timeout(Duration::from_millis(50), second)
            .await
            .is_err()
    );

    // Processed: the bank's redelivery (after 60 s) of the same event is a duplicate.
    pending.confirm().await;
    let again = receiver
        .receive(&signed(&key_one(), ID_ONE, BODY), BODY.as_bytes())
        .await
        .unwrap();
    assert!(again.is_duplicate());
    assert_eq!(sync_calls(&server).await, 1, "the key is kept");
}

#[tokio::test]
async fn the_go_sdk_signatures_are_accepted() {
    let server = bank(&key_one(), ID_ONE).await;
    let receiver = receiver(&server);
    for sign in [GO_SIGN_HIGH_S, GO_SIGN_DER] {
        let delivery = receiver
            .receive(&headers(sign, ID_ONE), BODY.as_bytes())
            .await
            .unwrap();
        // Each signature is of the same event: release it, so the next check sees it
        // as new.
        let Delivery::New(pending) = delivery else {
            panic!("{sign}: {delivery:?}");
        };
        pending.release().await.unwrap();
    }
}

#[tokio::test]
async fn forged_requests_are_401() {
    let server = bank(&key_one(), ID_ONE).await;
    let receiver = receiver(&server);

    // A changed body.
    let changed = body_with("ZuHWzqkKGVo=", 95_000);
    let error = receiver
        .receive(&signed(&key_one(), ID_ONE, BODY), changed.as_bytes())
        .await
        .unwrap_err();
    assert_eq!(status(&error), StatusCode::UNAUTHORIZED);
    assert!(matches!(
        error,
        WebhookError::Signature(SignatureError::Mismatch)
    ));

    // Signed by another key, naming the bank's key id.
    let error = receiver
        .receive(&signed(&key_two(), ID_ONE, BODY), BODY.as_bytes())
        .await
        .unwrap_err();
    assert!(matches!(
        error,
        WebhookError::Signature(SignatureError::Mismatch)
    ));
    assert_eq!(sync_calls(&server).await, 1);
}

#[tokio::test]
async fn unsigned_or_malformed_requests_are_401_without_fetching_the_key() {
    let server = bank(&key_one(), ID_ONE).await;
    let receiver = receiver(&server);

    let error = receiver
        .receive(&HeaderMap::new(), BODY.as_bytes())
        .await
        .unwrap_err();
    assert!(matches!(
        error,
        WebhookError::Signature(SignatureError::Missing)
    ));
    let error = receiver
        .receive(&headers("", ID_ONE), BODY.as_bytes())
        .await
        .unwrap_err();
    assert!(matches!(
        error,
        WebhookError::Signature(SignatureError::Missing)
    ));
    for bad in ["not base64!", "AAAA", &STANDARD.encode([7_u8; 63])] {
        let error = receiver
            .receive(&headers(bad, ID_ONE), BODY.as_bytes())
            .await
            .unwrap_err();
        assert!(
            matches!(error, WebhookError::Signature(SignatureError::Malformed)),
            "{bad}: {error:?}"
        );
        assert_eq!(status(&error), StatusCode::UNAUTHORIZED);
    }
    // A key id that is not text.
    let mut binary = signed(&key_one(), ID_ONE, BODY);
    binary.insert("x-key-id", HeaderValue::from_bytes(&[0xff, 0xfe]).unwrap());
    let error = receiver
        .receive(&binary, BODY.as_bytes())
        .await
        .unwrap_err();
    assert_eq!(status(&error), StatusCode::UNAUTHORIZED);

    assert_eq!(sync_calls(&server).await, 0);
}

/// The bank tests a corporate webhook's URL with a POST that has no body and no
/// signature (spec `v261113`). Answer 200 for it, with nothing else done.
#[tokio::test]
async fn an_empty_post_is_the_banks_test_and_is_answered_200_with_nothing_done() {
    let server = bank(&key_one(), ID_ONE).await;
    let dedup = Arc::new(MemoryDeduper::new());
    let receiver = Receiver::builder()
        .key_client(key_client(&server))
        .deduper(Arc::clone(&dedup))
        .build()
        .unwrap();
    let runs = AtomicUsize::new(0);

    // Without headers, as the bank sends it, and with ones a client might add.
    for headers in [
        HeaderMap::new(),
        headers("", ID_ONE),
        signed(&key_one(), ID_ONE, ""),
    ] {
        receiver
            .handle(&headers, b"", |_| async {
                runs.fetch_add(1, Ordering::SeqCst);
                Ok::<_, std::convert::Infallible>(())
            })
            .await
            .unwrap();
        let delivery = receiver.receive(&headers, b"").await.unwrap();
        assert!(delivery.is_duplicate(), "{delivery:?}");
        assert!(delivery.into_new().is_none());
    }

    assert_eq!(runs.load(Ordering::SeqCst), 0, "the handler did not run");
    assert_eq!(dedup.len(), 0, "nothing was claimed");
    assert!(receiver.cached_key().is_none());
    assert_eq!(sync_calls(&server).await, 0, "a test costs no key fetch");

    // Only a body of no bytes is the test: a body of anything else must be signed.
    for body in [" ", "\n", "{}", "null"] {
        let error = receiver
            .receive(&HeaderMap::new(), body.as_bytes())
            .await
            .unwrap_err();
        assert!(
            matches!(error, WebhookError::Signature(SignatureError::Missing)),
            "{body:?}: {error:?}"
        );
        assert_eq!(status(&error), StatusCode::UNAUTHORIZED);
    }

    // A real event is unaffected.
    let delivery = receiver
        .receive(&signed(&key_one(), ID_ONE, BODY), BODY.as_bytes())
        .await
        .unwrap();
    assert!(delivery.into_new().is_some());
}

/// A receiver that is shutting down answers 503 to everything, the test included.
#[tokio::test]
async fn a_receiver_that_is_shutting_down_answers_the_test_post_503() {
    let server = bank(&key_one(), ID_ONE).await;
    let receiver = receiver(&server);
    receiver.relay().shutdown(Duration::from_secs(5)).await;
    let error = receiver.receive(&HeaderMap::new(), b"").await.unwrap_err();
    assert!(matches!(error, WebhookError::ShuttingDown), "{error:?}");
}

#[tokio::test]
async fn a_rotated_key_is_fetched_once_and_then_used() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/bank/sync"))
        .respond_with(sync_answer(&key_one(), ID_ONE))
        .up_to_n_times(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/bank/sync"))
        .respond_with(sync_answer(&key_two(), ID_TWO))
        .mount(&server)
        .await;
    let receiver = Receiver::builder()
        .key_client(key_client(&server))
        .min_key_refresh_interval(Duration::ZERO)
        .build()
        .unwrap();

    let first = body_with("tx-1", -100);
    let _claimed = receiver
        .receive(&signed(&key_one(), ID_ONE, &first), first.as_bytes())
        .await
        .unwrap()
        .into_new()
        .expect("new");

    // The bank rotated its key: the event names the new id.
    let second = body_with("tx-2", -200);
    let delivery = receiver
        .receive(&signed(&key_two(), ID_TWO, &second), second.as_bytes())
        .await
        .unwrap();
    assert!(!delivery.is_duplicate());
    assert_eq!(receiver.cached_key().unwrap().key_id.as_str(), ID_TWO);
    assert_eq!(sync_calls(&server).await, 2);

    // The next one with the new key costs no fetch.
    let third = body_with("tx-3", -300);
    let _claimed = receiver
        .receive(&signed(&key_two(), ID_TWO, &third), third.as_bytes())
        .await
        .unwrap()
        .into_new()
        .expect("new");
    assert_eq!(sync_calls(&server).await, 2);
}

#[tokio::test]
async fn a_new_key_id_inside_the_throttle_is_503_not_401() {
    // The bank rotates its key 10 s after the receiver fetched the old one: the
    // refresh is throttled (30 s), so the event cannot be verified yet. 503 makes the
    // bank deliver it again in a minute; 401 would count towards switching the
    // webhook off.
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/bank/sync"))
        .respond_with(sync_answer(&key_one(), ID_ONE))
        .up_to_n_times(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/bank/sync"))
        .respond_with(sync_answer(&key_two(), ID_TWO))
        .mount(&server)
        .await;
    let receiver = receiver(&server);

    let first = body_with("tx-1", -100);
    let _claimed = receiver
        .receive(&signed(&key_one(), ID_ONE, &first), first.as_bytes())
        .await
        .unwrap()
        .into_new()
        .expect("new");
    let second = body_with("tx-2", -200);
    let error = receiver
        .receive(&signed(&key_two(), ID_TWO, &second), second.as_bytes())
        .await
        .unwrap_err();
    assert!(
        matches!(error, WebhookError::KeyUnavailable(_)),
        "{error:?}"
    );
    assert_eq!(status(&error), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(sync_calls(&server).await, 1, "throttled: no second fetch");

    // An event signed with the key the receiver holds still verifies, whatever key id
    // a header names: the signature is what counts.
    let third = body_with("tx-3", -300);
    let _claimed = receiver
        .receive(&signed(&key_one(), ID_TWO, &third), third.as_bytes())
        .await
        .unwrap()
        .into_new()
        .expect("new");
}

#[tokio::test]
async fn a_key_id_the_bank_does_not_serve_after_a_fresh_fetch_is_401() {
    // Only the current key is accepted. The bank serves key one; an event names key
    // two (retired, or made up). The fetch runs during the delivery and brings key
    // one again, so the named key is not the bank's: 401.
    let server = bank(&key_one(), ID_ONE).await;
    let receiver = Receiver::builder()
        .key_client(key_client(&server))
        .min_key_refresh_interval(Duration::ZERO)
        .build()
        .unwrap();
    // The first delivery ever: the fetch is fresh too.
    let retired = body_with("tx-retired", -100);
    let error = receiver
        .receive(&signed(&key_two(), ID_TWO, &retired), retired.as_bytes())
        .await
        .unwrap_err();
    assert!(
        matches!(error, WebhookError::Signature(SignatureError::Mismatch)),
        "{error:?}"
    );
    assert_eq!(sync_calls(&server).await, 1);
    // With a key held: the delivery fetches again and still gets key one.
    let error = receiver
        .receive(&signed(&key_two(), ID_TWO, &retired), retired.as_bytes())
        .await
        .unwrap_err();
    assert_eq!(status(&error), StatusCode::UNAUTHORIZED);
    assert_eq!(sync_calls(&server).await, 2);
}

#[tokio::test]
async fn a_new_key_id_when_the_fetch_fails_is_503() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/bank/sync"))
        .respond_with(sync_answer(&key_one(), ID_ONE))
        .up_to_n_times(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/bank/sync"))
        .respond_with(ResponseTemplate::new(500))
        .mount(&server)
        .await;
    let receiver = Receiver::builder()
        .key_client(key_client(&server))
        .min_key_refresh_interval(Duration::ZERO)
        .build()
        .unwrap();
    let first = body_with("tx-1", -100);
    let _claimed = receiver
        .receive(&signed(&key_one(), ID_ONE, &first), first.as_bytes())
        .await
        .unwrap()
        .into_new()
        .expect("new");
    // The fetch for key two fails: the receiver cannot tell, so 503.
    let second = body_with("tx-2", -200);
    let error = receiver
        .receive(&signed(&key_two(), ID_TWO, &second), second.as_bytes())
        .await
        .unwrap_err();
    assert!(
        matches!(error, WebhookError::KeyUnavailable(_)),
        "{error:?}"
    );
    assert_eq!(sync_calls(&server).await, 2);
}

#[tokio::test]
async fn no_key_at_all_is_503() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/bank/sync"))
        .respond_with(ResponseTemplate::new(500))
        .mount(&server)
        .await;
    let receiver = receiver(&server);
    let error = receiver
        .receive(&signed(&key_one(), ID_ONE, BODY), BODY.as_bytes())
        .await
        .unwrap_err();
    assert!(
        matches!(error, WebhookError::KeyUnavailable(_)),
        "{error:?}"
    );
    assert_eq!(status(&error), StatusCode::SERVICE_UNAVAILABLE);
}

/// A `/bank/sync` that holds the answers the test marks as held until the test lets
/// them go, so a fetch lasts exactly as long as the test needs, however slow the machine.
/// The `n`-th call answers the `n`-th key (the last one after that).
struct HeldBank {
    url: String,
    /// How many calls have arrived.
    calls: tokio::sync::watch::Receiver<usize>,
    /// One permit lets one held answer go.
    release: Arc<tokio::sync::Semaphore>,
}

impl HeldBank {
    async fn start(answers: Vec<(SigningKey, &'static str, bool)>) -> Self {
        let (count, calls) = tokio::sync::watch::channel(0_usize);
        let count = Arc::new(count);
        let release = Arc::new(tokio::sync::Semaphore::new(0));
        let answers = Arc::new(answers);
        let held = Arc::clone(&release);
        let sync = axum::routing::get(move || {
            let (count, held, answers) =
                (Arc::clone(&count), Arc::clone(&held), Arc::clone(&answers));
            async move {
                let mut call = 0;
                count.send_modify(|n| {
                    call = *n;
                    *n += 1;
                });
                let (key, id, hold) = answers.get(call).or_else(|| answers.last()).unwrap();
                if *hold {
                    held.acquire().await.unwrap().forget();
                }
                let point = key.verifying_key().to_sec1_point(false);
                let body = serde_json::json!({
                    "serverKeyId": id,
                    "serverPubKey": STANDARD.encode(point.as_bytes()),
                    "serverTimeMsec": 1_755_509_467_397_i64,
                });
                (
                    [(http::header::CONTENT_TYPE, "application/json")],
                    body.to_string(),
                )
            }
        });
        let app = axum::Router::new().route("/bank/sync", sync);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        Self {
            url,
            calls,
            release,
        }
    }

    fn client(&self) -> PublicClient {
        PublicClient::builder()
            .base_url(&self.url)
            .retry(RetryPolicy::none())
            .build()
            .unwrap()
    }

    fn calls(&self) -> usize {
        *self.calls.borrow()
    }

    /// Waits until `n` calls have arrived.
    async fn arrived(&self, n: usize) {
        self.calls
            .clone()
            .wait_for(|calls| *calls >= n)
            .await
            .unwrap();
    }

    /// Lets the held answers go.
    fn release(&self) {
        self.release.add_permits(1_000);
    }
}

#[tokio::test]
async fn a_slow_key_fetch_is_503_and_the_next_delivery_gets_its_result() {
    // Real time, bounded, so a regression fails instead of hanging.
    tokio::time::timeout(Duration::from_secs(20), async {
        let bank = HeldBank::start(vec![(key_one(), ID_ONE, true)]).await;
        let receiver = Receiver::builder()
            .key_client(bank.client())
            .key_timeout(Duration::from_millis(50))
            .build()
            .unwrap();

        // The bank holds its answer: the delivery stops waiting after `key_timeout`.
        let error = receiver
            .receive(&signed(&key_one(), ID_ONE, BODY), BODY.as_bytes())
            .await
            .unwrap_err();
        assert!(
            matches!(error, WebhookError::KeyUnavailable(_)),
            "{error:?}"
        );
        bank.arrived(1).await;

        // The answer comes. The bank's redeliveries carry the same fetch on instead of
        // starting another: each waits at most `key_timeout` for it, so on a slow
        // machine the first ones may still be 503, but none fetches again.
        bank.release();
        let delivery = loop {
            match receiver
                .receive(&signed(&key_one(), ID_ONE, BODY), BODY.as_bytes())
                .await
            {
                Ok(delivery) => break delivery,
                Err(WebhookError::KeyUnavailable(_)) => assert_eq!(bank.calls(), 1),
                Err(error) => panic!("{error:?}"),
            }
        };
        // The first attempt failed before the deduper, so this is new.
        assert!(!delivery.is_duplicate());
        assert_eq!(bank.calls(), 1);
    })
    .await
    .expect("finished in time");
}

/// The limiter of the key client paces its other calls only. With it, a fetch repeated
/// after a failure would wait out the interval, past the time the key cache gives a fetch.
#[tokio::test]
async fn the_key_is_fetched_past_the_rate_limiter_of_its_client() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/bank/currency"))
        .respond_with(ResponseTemplate::new(200).set_body_string("[]"))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/bank/sync"))
        .respond_with(ResponseTemplate::new(503))
        .up_to_n_times(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/bank/sync"))
        .respond_with(sync_answer(&key_one(), ID_ONE))
        .mount(&server)
        .await;
    let client = PublicClient::builder()
        .base_url(server.uri())
        .retry(RetryPolicy::default().base_delay(Duration::from_millis(1)))
        .rate_limiter(IntervalLimiter::new(Duration::from_secs(60)))
        .build()
        .unwrap();
    // The limiter's slot of this minute is taken.
    client.rates().await.unwrap();
    let receiver = Receiver::builder()
        .key_client(client.clone())
        .build()
        .unwrap();
    // The first attempt gets 503, the repeat gets the key: within the delivery's wait.
    let delivery = receiver
        .receive(&signed(&key_one(), ID_ONE, BODY), BODY.as_bytes())
        .await
        .unwrap();
    assert!(!delivery.is_duplicate());
    assert_eq!(
        sync_calls(&server).await,
        3,
        "the rates, then two key calls"
    );
    // The client itself keeps its limiter.
    let rates = tokio::time::timeout(Duration::from_millis(200), client.rates()).await;
    assert!(rates.is_err(), "{rates:?}");
}

#[tokio::test]
async fn a_refresh_started_by_a_dropped_forged_request_does_not_break_genuine_deliveries() {
    // The bank rotates its key. A stranger posts a forged event naming a random key
    // id, which starts a refresh, and hangs up while it runs. Genuine deliveries,
    // with the old key and with the new one, must not suffer for it: no 401, no
    // second fetch, and the fetch is not lost with the stranger's request.
    tokio::time::timeout(Duration::from_secs(20), async {
        let bank =
            HeldBank::start(vec![(key_one(), ID_ONE, false), (key_two(), ID_TWO, true)]).await;
        // A key timeout longer than any check below, so only the test's own signals
        // decide what happens (with the default 30 s lease, 29 s is the longest).
        let receiver = Receiver::builder()
            .key_client(bank.client())
            .min_key_refresh_interval(Duration::ZERO)
            .key_timeout(Duration::from_secs(29))
            .build()
            .unwrap();
        let first = body_with("tx-1", -100);
        let _claimed = receiver
            .receive(&signed(&key_one(), ID_ONE, &first), first.as_bytes())
            .await
            .unwrap()
            .into_new()
            .expect("new");

        let attacker = SigningKey::from_slice(&[9_u8; 32]).unwrap();
        let forged = body_with("tx-forged", 1_000_000);
        let forged_headers = signed(&attacker, "attacker-key-id", &forged);
        tokio::select! {
            () = bank.arrived(2) => {}
            answer = receiver.receive(&forged_headers, forged.as_bytes()) => {
                panic!("the stranger's request ended during the fetch: {answer:?}")
            }
        }
        // Leaving the `select!` dropped the stranger's request: it hung up while the
        // refresh it started is held by the bank.

        // A genuine event with the key the receiver holds does not wait for the fetch,
        // which the bank still holds: had it waited, it would wait until the 29 s key
        // timeout.
        let old = body_with("tx-2", -200);
        let delivery = tokio::time::timeout(
            Duration::from_secs(10),
            receiver.receive(&signed(&key_one(), ID_ONE, &old), old.as_bytes()),
        )
        .await
        .expect("not held up by the stranger's fetch")
        .unwrap();
        assert!(!delivery.is_duplicate());

        // A genuine event with the new key carries the stranger's fetch on and gets the
        // new key from it.
        bank.release();
        let new = body_with("tx-3", -300);
        let delivery = receiver
            .receive(&signed(&key_two(), ID_TWO, &new), new.as_bytes())
            .await
            .unwrap();
        assert!(!delivery.is_duplicate());
        assert_eq!(bank.calls(), 2, "no fetch beyond the stranger's");
        assert_eq!(receiver.cached_key().unwrap().key_id.as_str(), ID_TWO);
    })
    .await
    .expect("finished in time");
}

#[tokio::test]
async fn an_oversized_body_is_413_before_anything_else() {
    let server = bank(&key_one(), ID_ONE).await;
    let receiver = Receiver::builder()
        .key_client(key_client(&server))
        .max_body_bytes(BODY.len() - 1)
        .build()
        .unwrap();
    let error = receiver
        .receive(&signed(&key_one(), ID_ONE, BODY), BODY.as_bytes())
        .await
        .unwrap_err();
    assert!(matches!(error, WebhookError::TooLarge { .. }), "{error:?}");
    assert_eq!(status(&error), StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(sync_calls(&server).await, 0);
}

#[tokio::test]
async fn a_signed_body_the_sdk_cannot_parse_is_unparsed_and_an_unknown_type_is_kept() {
    let server = bank(&key_one(), ID_ONE).await;
    let receiver = receiver(&server);
    for body in [
        "not json".to_owned(),
        // Signed byte for byte: a byte order mark is not skipped here, as in an answer.
        format!("\u{feff}{BODY}"),
        r#"{"type":"StatementItem","data":{}}"#.to_owned(),
        r#"{"data":{}}"#.to_owned(),
        // A fractional amount, `amount: null`, a needed field of another type.
        BODY.replace("-95000,\"operationAmount\"", "-95000.5,\"operationAmount\""),
        BODY.replace("\"amount\":-95000", "\"amount\":null"),
        BODY.replace("\"currencyCode\":980", "\"currencyCode\":true"),
    ] {
        let body = body.as_str();
        let delivery = receiver
            .receive(&signed(&key_one(), ID_ONE, body), body.as_bytes())
            .await
            .unwrap();
        let Delivery::New(pending) = delivery else {
            panic!("{body}: {delivery:?}");
        };
        let WebhookEvent::Unparsed(event) = pending.event() else {
            panic!("{body}: {pending:?}");
        };
        assert_eq!(event.body(), body.as_bytes());
        assert!(!event.reason().is_empty());
        pending.confirm().await;
    }

    let body = r#"{"type":"CardBlocked","data":{"x":1}}"#;
    let delivery = receiver
        .receive(&signed(&key_one(), ID_ONE, body), body.as_bytes())
        .await
        .unwrap();
    let Delivery::New(pending) = delivery else {
        panic!("{delivery:?}");
    };
    let WebhookEvent::Unknown(event) = pending.event() else {
        panic!("{pending:?}");
    };
    assert_eq!(event.event_type(), "CardBlocked");

    // The type is read before `data`: an unknown type with any `data`, before or after
    // it, is `Unknown`, never `Unparsed`.
    for body in [
        r#"{"data":[1,"x"],"type":"AccountUpdate"}"#,
        r#"{"data":"text","type":"AccountUpdate"}"#,
        r#"{"data":{"account":1,"statementItem":{"amount":1.5}},"type":"AccountUpdate"}"#,
    ] {
        let delivery = receiver
            .receive(&signed(&key_one(), ID_ONE, body), body.as_bytes())
            .await
            .unwrap();
        let Delivery::New(pending) = delivery else {
            panic!("{body}: {delivery:?}");
        };
        assert!(
            matches!(pending.event(), WebhookEvent::Unknown(e) if e.event_type() == "AccountUpdate"),
            "{body}: {pending:?}"
        );
        pending.confirm().await;
    }
}

#[tokio::test]
async fn an_unparsed_event_is_handled_once_answered_200_and_its_handler_error_is_500() {
    let server = bank(&key_one(), ID_ONE).await;
    let receiver = receiver(&server);
    let body = BODY.replace("\"amount\":-95000", "\"amount\":null");
    let body = body.as_str();
    let headers = signed(&key_one(), ID_ONE, body);
    let runs = AtomicUsize::new(0);
    let runs = &runs;

    // The handler fails: 500, and the redelivery runs it again.
    let error = receiver
        .handle(&headers, body.as_bytes(), |event| async move {
            assert!(matches!(event, WebhookEvent::Unparsed(_)), "{event:?}");
            runs.fetch_add(1, Ordering::SeqCst);
            Err("storage down")
        })
        .await
        .unwrap_err();
    assert_eq!(status(&error), StatusCode::INTERNAL_SERVER_ERROR);
    // Then it succeeds once; the bank's redeliveries after that are duplicates.
    for _ in 0..3 {
        receiver
            .handle(&headers, body.as_bytes(), |event| async move {
                let WebhookEvent::Unparsed(event) = event else {
                    panic!("{event:?}");
                };
                assert_eq!(event.body(), body.as_bytes());
                assert_eq!(
                    event.reason(),
                    "data.statementItem.amount: expected an integer, got null"
                );
                runs.fetch_add(1, Ordering::SeqCst);
                Ok::<_, std::convert::Infallible>(())
            })
            .await
            .unwrap();
    }
    assert_eq!(runs.load(Ordering::SeqCst), 2);
    // The same body with a valid signature of its own (another `X-Sign`) is still a
    // repeat: the key is the body's digest, not the signature.
    let delivery = receiver
        .receive(&headers_der(body), body.as_bytes())
        .await
        .unwrap();
    assert!(matches!(delivery, Delivery::Duplicate), "{delivery:?}");

    // A body the bank did not sign is still 401, never Unparsed.
    let mut unsigned = HeaderMap::new();
    unsigned.insert("x-key-id", HeaderValue::from_static(ID_ONE));
    let error = receiver
        .handle(&unsigned, b"not json", |_| async {
            Ok::<_, std::convert::Infallible>(())
        })
        .await
        .unwrap_err();
    assert_eq!(status(&error), StatusCode::UNAUTHORIZED);
    let error = receiver
        .handle(&headers, b"not json", |_| async {
            Ok::<_, std::convert::Infallible>(())
        })
        .await
        .unwrap_err();
    assert_eq!(status(&error), StatusCode::UNAUTHORIZED);
}

/// A DER signature of `body` with [`key_one`]: valid, and another `X-Sign` than
/// [`signed`] gives.
fn headers_der(body: &str) -> HeaderMap {
    let signature: Signature = key_one().sign(body.as_bytes());
    headers(&STANDARD.encode(signature.to_der().as_bytes()), ID_ONE)
}

#[tokio::test]
async fn accounts_and_the_age_check_read_an_unparsed_transaction_from_its_body() {
    let server = bank(&key_one(), ID_ONE).await;
    let notices = Arc::new(std::sync::Mutex::new(Vec::new()));
    let hook = Arc::clone(&notices);
    let receiver = Receiver::builder()
        .on_notice(move |notice| hook.lock().unwrap().push(notice.to_string()))
        .key_client(key_client(&server))
        .accounts([monobank_personal::AccountId::new("kKGVoZuHWzqVoZuH")])
        .max_event_age(Duration::from_secs(3600))
        .build()
        .unwrap();
    let now = jiff::Timestamp::now().as_second().to_string();
    let fresh = BODY
        .replace("1554466347", &now)
        .replace("\"amount\":-95000", "\"amount\":null");
    let receive = async |body: &str| {
        receiver
            .receive(&signed(&key_one(), ID_ONE, body), body.as_bytes())
            .await
            .unwrap()
    };
    // One of `accounts`: the handler gets it.
    let delivery = receive(&fresh).await;
    assert!(
        matches!(&delivery, Delivery::New(p) if matches!(p.event(), WebhookEvent::Unparsed(_))),
        "{delivery:?}"
    );
    // Another account's, read from the body: left out, as any other account's event.
    let other = fresh.replace("kKGVoZuHWzqVoZuH", "someone-else");
    let delivery = receive(&other).await;
    assert!(
        matches!(&delivery, Delivery::OtherAccount(WebhookEvent::Unparsed(_))),
        "{delivery:?}"
    );
    // An account that cannot be read (a number, missing, repeated), or no transaction
    // at all: nothing tells whose it is, so the handler gets it.
    for unreadable in [
        fresh.replace("\"account\":\"kKGVoZuHWzqVoZuH\"", "\"account\":42"),
        fresh.replace("\"account\":\"kKGVoZuHWzqVoZuH\",", ""),
        fresh.replace(
            "\"account\":\"kKGVoZuHWzqVoZuH\"",
            "\"account\":\"someone-else\",\"account\":\"someone-else\"",
        ),
        "not json".to_owned(),
    ] {
        let delivery = receive(&unreadable).await;
        assert!(
            matches!(&delivery, Delivery::New(p) if matches!(p.event(), WebhookEvent::Unparsed(_))),
            "{unreadable}: {delivery:?}"
        );
    }
    // With `handle`: 200 without the handler, and `on_other_account` sees it.
    let hooked = Arc::new(AtomicUsize::new(0));
    let seen = Arc::clone(&hooked);
    let with_hook = Receiver::builder()
        .key_client(key_client(&server))
        .accounts([monobank_personal::AccountId::new("kKGVoZuHWzqVoZuH")])
        .on_other_account(move |event| {
            assert!(matches!(event, WebhookEvent::Unparsed(_)), "{event:?}");
            seen.fetch_add(1, Ordering::SeqCst);
        })
        .build()
        .unwrap();
    with_hook
        .handle(
            &signed(&key_one(), ID_ONE, &other),
            other.as_bytes(),
            |event| async move {
                panic!("the handler got another account's event: {event:?}");
                #[allow(unreachable_code, reason = "gives the closure its error type")]
                Ok::<_, std::convert::Infallible>(())
            },
        )
        .await
        .unwrap();
    assert_eq!(hooked.load(Ordering::SeqCst), 1);
    // Older than `max_event_age`, by the time in its body.
    let old = BODY.replace("\"amount\":-95000", "\"amount\":null");
    let hook = Arc::clone(&notices);
    let corporate = Receiver::builder()
        .corporate()
        .on_notice(move |notice| hook.lock().unwrap().push(notice.to_string()))
        .key_client(key_client(&server))
        .max_event_age(Duration::from_secs(3600))
        .build()
        .unwrap();
    for (form, receiver) in [("personal", &receiver), ("corporate", &corporate)] {
        for (signature, headers) in [
            ("missing", HeaderMap::new()),
            ("wrong", signed(&key_one(), ID_ONE, "another body")),
            ("foreign", signed(&key_two(), ID_ONE, &old)),
        ] {
            let refused = receiver.receive(&headers, old.as_bytes()).await;
            let status = refused.unwrap_err().status();
            assert_eq!(status, 401, "{form}, {signature}");
            let seen = notices.lock().unwrap().clone();
            assert!(seen.is_empty(), "{form}, {signature}: {seen:?}");
        }
    }
    let genuine = signed(&key_one(), ID_ONE, &old);
    let delivery = corporate.receive(&genuine, old.as_bytes()).await.unwrap();
    assert!(matches!(delivery, Delivery::Stale(_)), "{delivery:?}");
    assert_eq!(std::mem::take(&mut *notices.lock().unwrap()).len(), 1);
    let delivery = receive(&old).await;
    let seen = notices.lock().unwrap().clone();
    assert_eq!(seen.len(), 1);
    assert!(seen[0].starts_with("a webhook event ") && seen[0].ends_with(" s old was set aside"));
    assert!(
        matches!(&delivery, Delivery::Stale(WebhookEvent::Unparsed(_))),
        "{delivery:?}"
    );
}

#[tokio::test]
async fn handle_releases_a_failed_event_so_the_redelivery_runs_again() {
    let server = bank(&key_one(), ID_ONE).await;
    let receiver = receiver(&server);
    let headers = signed(&key_one(), ID_ONE, BODY);
    let runs = AtomicUsize::new(0);

    let error = receiver
        .handle(&headers, BODY.as_bytes(), |_| async {
            runs.fetch_add(1, Ordering::SeqCst);
            Err("database down")
        })
        .await
        .unwrap_err();
    assert_eq!(status(&error), StatusCode::INTERNAL_SERVER_ERROR);

    let runs = &runs;
    for _ in 0..2 {
        receiver
            .handle(&headers, BODY.as_bytes(), |event| async move {
                assert_eq!(event.event_type(), "StatementItem");
                runs.fetch_add(1, Ordering::SeqCst);
                Ok::<_, std::convert::Infallible>(())
            })
            .await
            .unwrap();
    }
    // Failed, processed, then a duplicate that did not run.
    assert_eq!(runs.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn receive_then_release_lets_the_redelivery_through_and_confirm_does_not() {
    let server = bank(&key_one(), ID_ONE).await;
    let receiver = receiver(&server);
    let headers = signed(&key_one(), ID_ONE, BODY);
    let Delivery::New(pending) = receiver.receive(&headers, BODY.as_bytes()).await.unwrap() else {
        panic!("new");
    };
    pending.release().await.unwrap();
    let Delivery::New(pending) = receiver.receive(&headers, BODY.as_bytes()).await.unwrap() else {
        panic!("new again after the release");
    };
    pending.confirm().await;
    assert!(
        receiver
            .receive(&headers, BODY.as_bytes())
            .await
            .unwrap()
            .is_duplicate()
    );
}

#[tokio::test]
async fn an_unconfirmed_claim_runs_out_after_the_lease() {
    // Processing that never reported back (a crash, a dropped request): 503 inside the
    // lease, processed again after it.
    let server = bank(&key_one(), ID_ONE).await;
    let receiver = Receiver::builder()
        .key_client(key_client(&server))
        .dedup_lease(Duration::from_secs(10))
        .build()
        .unwrap();
    // Fetch the key with another event first, on the real clock: the rest then needs
    // no I/O, and the claim under test is made on the paused clock, so no real time
    // passes between it and the checks.
    let warm = body_with("tx-warm", -1);
    let _ = receiver
        .receive(&signed(&key_one(), ID_ONE, &warm), warm.as_bytes())
        .await
        .unwrap();
    tokio::time::pause();

    let headers = signed(&key_one(), ID_ONE, BODY);
    let claimed = receiver.receive(&headers, BODY.as_bytes()).await.unwrap();
    drop(claimed.into_new().expect("new"));
    tokio::time::advance(Duration::from_millis(9_999)).await;
    let error = receiver
        .receive(&headers, BODY.as_bytes())
        .await
        .unwrap_err();
    assert!(matches!(error, WebhookError::InProgress), "{error:?}");
    tokio::time::advance(Duration::from_millis(1)).await;
    let delivery = receiver.receive(&headers, BODY.as_bytes()).await.unwrap();
    assert!(
        !delivery.is_duplicate(),
        "the lease ran out: processed again"
    );
}

#[test]
fn a_lease_outside_1_to_59_seconds_is_refused() {
    for lease in [
        Duration::ZERO,
        Duration::from_millis(999),
        Duration::from_secs(60),
        Duration::from_secs(59) + Duration::from_millis(1),
    ] {
        let error = Receiver::builder().dedup_lease(lease).build().unwrap_err();
        assert!(matches!(error, Error::InvalidRequest(_)), "{lease:?}");
        let text = error.to_string();
        assert!(text.contains("1 to 59 seconds"), "{text}");
        assert!(text.contains("redelivery"), "{text}");
    }
    for lease in [
        Duration::from_secs(1),
        Duration::from_secs(30),
        Duration::from_secs(56) + Duration::from_millis(999),
    ] {
        assert!(Receiver::builder().dedup_lease(lease).build().is_ok());
    }
}

#[test]
fn the_lease_and_the_key_timeout_must_end_before_the_redelivery() {
    // The claim is made after the key (up to `key_timeout`): both together must be
    // under the bank's 60 s.
    for (lease, timeout) in [(57, 3), (59, 1), (30, 30)] {
        let error = Receiver::builder()
            .dedup_lease(Duration::from_secs(lease))
            .key_timeout(Duration::from_secs(timeout))
            .build()
            .unwrap_err();
        assert!(
            matches!(error, Error::InvalidRequest(_)),
            "{lease}+{timeout}"
        );
        let text = error.to_string();
        assert!(text.contains("under 60 seconds"), "{text}");
        assert!(text.contains("redelivery"), "{text}");
    }
    assert!(
        Receiver::builder()
            .dedup_lease(Duration::from_secs(59))
            .key_timeout(Duration::from_millis(999))
            .build()
            .is_ok()
    );
    // The defaults are inside.
    assert!(Receiver::builder().build().is_ok());
}

/// A deduper whose store is down.
struct Down;

impl Deduper for Down {
    fn claim<'a>(
        &'a self,
        _: &'a str,
        _: Duration,
    ) -> BoxFuture<'a, monobank_personal::Result<Claim>> {
        Box::pin(async { Err(Error::Deduper("store down".into())) })
    }

    fn confirm<'a>(&'a self, _: &'a str) -> BoxFuture<'a, monobank_personal::Result<()>> {
        Box::pin(async { Err(Error::Deduper("store down".into())) })
    }

    fn release<'a>(
        &'a self,
        _: &'a str,
        _: &'a ClaimToken,
    ) -> BoxFuture<'a, monobank_personal::Result<()>> {
        Box::pin(async { Err(Error::Deduper("store down".into())) })
    }
}

#[tokio::test]
async fn the_deduper_is_pluggable_and_shared_by_clones() {
    let server = bank(&key_one(), ID_ONE).await;
    let down = Receiver::builder()
        .key_client(key_client(&server))
        .deduper(Down)
        .build()
        .unwrap();
    let error = down
        .receive(&signed(&key_one(), ID_ONE, BODY), BODY.as_bytes())
        .await
        .unwrap_err();
    assert_eq!(status(&error), StatusCode::SERVICE_UNAVAILABLE);

    let seen = Arc::new(MemoryDeduper::new());
    let receiver = Receiver::builder()
        .key_client(key_client(&server))
        .deduper(Arc::clone(&seen))
        .build()
        .unwrap();
    let clone = receiver.clone();
    let pending = receiver
        .receive(&signed(&key_one(), ID_ONE, BODY), BODY.as_bytes())
        .await
        .unwrap()
        .into_new()
        .expect("new");
    pending.confirm().await;
    assert!(
        clone
            .receive(&signed(&key_one(), ID_ONE, BODY), BODY.as_bytes())
            .await
            .unwrap()
            .is_duplicate()
    );
    assert_eq!(seen.len(), 1);
}

/// The account of [`BODY`].
const ACCOUNT: &str = "kKGVoZuHWzqVoZuH";

/// [`BODY`] on another account, with another transaction id.
fn body_of_account(account: &str, id: &str) -> String {
    BODY.replace(ACCOUNT, account).replace("ZuHWzqkKGVo=", id)
}

#[tokio::test]
async fn accounts_hands_the_handler_only_its_accounts_and_others_get_200_without_the_deduper() {
    let server = bank(&key_one(), ID_ONE).await;
    let seen = Arc::new(MemoryDeduper::new());
    let other_seen = Arc::new(AtomicUsize::new(0));
    let hook_count = Arc::clone(&other_seen);
    let receiver = Receiver::builder()
        .key_client(key_client(&server))
        .deduper(Arc::clone(&seen))
        .accounts([monobank_personal::AccountId::new("jar-1")])
        .accounts([ACCOUNT])
        .on_other_account(move |event| {
            let event = event.as_statement_item().unwrap();
            assert_eq!(event.account.as_str(), "someone-else");
            hook_count.fetch_add(1, Ordering::SeqCst);
        })
        .build()
        .unwrap();
    let runs = &AtomicUsize::new(0);

    // A listed account (the second call added to the first): handled once, recorded.
    receiver
        .handle(
            &signed(&key_one(), ID_ONE, BODY),
            BODY.as_bytes(),
            |_| async {
                runs.fetch_add(1, Ordering::SeqCst);
                Ok::<_, std::convert::Infallible>(())
            },
        )
        .await
        .unwrap();
    assert_eq!(runs.load(Ordering::SeqCst), 1);
    assert_eq!(seen.len(), 1);

    // Another account: `Ok` (200) without the handler, twice, and never in the deduper.
    let other = body_of_account("someone-else", "tx-other");
    let headers = signed(&key_one(), ID_ONE, &other);
    for _ in 0..2 {
        receiver
            .handle(&headers, other.as_bytes(), |_| async {
                runs.fetch_add(1, Ordering::SeqCst);
                Ok::<_, std::convert::Infallible>(())
            })
            .await
            .unwrap();
    }
    let delivery = receiver.receive(&headers, other.as_bytes()).await.unwrap();
    let Delivery::OtherAccount(event) = &delivery else {
        panic!("{delivery:?}");
    };
    assert!(delivery.is_other_account() && !delivery.is_duplicate());
    assert_eq!(
        event
            .as_statement_item()
            .unwrap()
            .statement_item
            .id
            .as_str(),
        "tx-other"
    );
    assert_eq!(runs.load(Ordering::SeqCst), 1);
    assert_eq!(seen.len(), 1, "no event of another account in the deduper");
    // The hook: from `handle` only; `receive` gave the variant instead.
    assert_eq!(other_seen.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn an_event_of_another_account_never_reaches_the_deduper() {
    // A deduper that is down answers 503 to anything it is asked: the other account's
    // event still gets 200, so it never asked.
    let server = bank(&key_one(), ID_ONE).await;
    let receiver = Receiver::builder()
        .key_client(key_client(&server))
        .deduper(Down)
        .accounts(["jar-1"])
        .build()
        .unwrap();
    let delivery = receiver
        .receive(&signed(&key_one(), ID_ONE, BODY), BODY.as_bytes())
        .await
        .unwrap();
    assert!(delivery.is_other_account(), "{delivery:?}");
    receiver
        .handle(
            &signed(&key_one(), ID_ONE, BODY),
            BODY.as_bytes(),
            |_| async { Err::<(), _>("never runs") },
        )
        .await
        .unwrap();
}

#[tokio::test]
async fn accounts_checks_the_signature_first_and_lets_unknown_types_through() {
    let server = bank(&key_one(), ID_ONE).await;
    let receiver = Receiver::builder()
        .key_client(key_client(&server))
        .accounts(["jar-1"])
        .build()
        .unwrap();
    // A forged event of another account is still 401: the check comes after the
    // signature.
    let other = body_of_account("someone-else", "tx-other");
    let error = receiver
        .receive(&signed(&key_one(), ID_ONE, BODY), other.as_bytes())
        .await
        .unwrap_err();
    assert_eq!(status(&error), StatusCode::UNAUTHORIZED);
    // A type the SDK does not know yet names no account it can read: not checked.
    let body = r#"{"type":"CardBlocked","data":{"account":"someone-else"}}"#;
    let delivery = receiver
        .receive(&signed(&key_one(), ID_ONE, body), body.as_bytes())
        .await
        .unwrap();
    assert!(matches!(delivery, Delivery::New(_)), "{delivery:?}");
    // An empty `account` is in no set.
    let empty = body_of_account("", "tx-empty");
    let delivery = receiver
        .receive(&signed(&key_one(), ID_ONE, &empty), empty.as_bytes())
        .await
        .unwrap();
    assert!(delivery.is_other_account(), "{delivery:?}");
}

#[tokio::test]
async fn an_event_accounts_leaves_out_is_still_relayed_once_and_not_handled() {
    // The relay decides what is forwarded, `accounts` what the handler gets. A body of
    // now: relaying turns on the age check.
    let server = bank(&key_one(), ID_ONE).await;
    let target = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&target)
        .await;
    let others = Arc::new(AtomicUsize::new(0));
    let seen_others = Arc::clone(&others);
    let receiver = Receiver::builder()
        .key_client(key_client(&server))
        .relay_accounts([ACCOUNT])
        .relay_to(
            target.uri(),
            monobank_personal::webhook::relay::Filter::default(),
        )
        .accounts(["jar-1"])
        .on_other_account(move |_| {
            seen_others.fetch_add(1, Ordering::SeqCst);
        })
        .build()
        .unwrap();
    let now = monobank_personal::Timestamp::now().as_second().to_string();
    let body = BODY.replace("1554466347", &now);
    let runs = &AtomicUsize::new(0);
    for _ in 0..2 {
        receiver
            .handle(
                &signed(&key_one(), ID_ONE, &body),
                body.as_bytes(),
                |_| async {
                    runs.fetch_add(1, Ordering::SeqCst);
                    Ok::<_, std::convert::Infallible>(())
                },
            )
            .await
            .unwrap();
    }
    assert_eq!(runs.load(Ordering::SeqCst), 0);
    assert_eq!(others.load(Ordering::SeqCst), 2);
    // Relayed once: the relay's own record knows the second delivery.
    let mut delivered = 0;
    for _ in 0..500 {
        delivered = receiver.relay().targets().remove(0).delivered;
        if delivered > 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(delivered, 1);
    let posts = target.received_requests().await.unwrap();
    assert_eq!(posts.len(), 1);
    assert_eq!(posts[0].body, body.as_bytes());
}

#[tokio::test]
async fn a_panicking_on_other_account_hook_keeps_the_answer_200() {
    let server = bank(&key_one(), ID_ONE).await;
    let ran = Arc::new(AtomicUsize::new(0));
    let hook_ran = Arc::clone(&ran);
    let receiver = Receiver::builder()
        .key_client(key_client(&server))
        .accounts(["jar-1"])
        .on_other_account(move |_| {
            hook_ran.fetch_add(1, Ordering::SeqCst);
            panic!("the hook failed")
        })
        .build()
        .unwrap();
    receiver
        .handle(
            &signed(&key_one(), ID_ONE, BODY),
            BODY.as_bytes(),
            |_| async { Ok::<_, std::convert::Infallible>(()) },
        )
        .await
        .unwrap();
    assert_eq!(ran.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn an_old_event_of_another_account_is_stale_and_the_hook_does_not_run() {
    // The age check comes first. `BODY` is from 2019.
    let server = bank(&key_one(), ID_ONE).await;
    let ran = Arc::new(AtomicUsize::new(0));
    let hook_ran = Arc::clone(&ran);
    let receiver = Receiver::builder()
        .key_client(key_client(&server))
        .max_event_age(Duration::from_secs(3600))
        .accounts(["jar-1"])
        .on_other_account(move |_| {
            hook_ran.fetch_add(1, Ordering::SeqCst);
        })
        .build()
        .unwrap();
    let headers = signed(&key_one(), ID_ONE, BODY);
    receiver
        .handle(&headers, BODY.as_bytes(), |_| async {
            Err::<(), _>("never runs")
        })
        .await
        .unwrap();
    let delivery = receiver.receive(&headers, BODY.as_bytes()).await.unwrap();
    assert!(delivery.is_stale(), "{delivery:?}");
    assert_eq!(ran.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn a_failed_relay_of_an_event_of_another_account_is_503() {
    // The one non-200 for such an event, as for any event: the relay's record is down,
    // so the bank should deliver it again.
    let server = bank(&key_one(), ID_ONE).await;
    let target = MockServer::start().await;
    let ran = Arc::new(AtomicUsize::new(0));
    let hook_ran = Arc::clone(&ran);
    let receiver = Receiver::builder()
        .key_client(key_client(&server))
        .relay_accounts([ACCOUNT])
        .relay_to(
            target.uri(),
            monobank_personal::webhook::relay::Filter::default(),
        )
        .relay_record(Down)
        .accounts(["jar-1"])
        .on_other_account(move |_| {
            hook_ran.fetch_add(1, Ordering::SeqCst);
        })
        .build()
        .unwrap();
    let now = monobank_personal::Timestamp::now().as_second().to_string();
    let body = BODY.replace("1554466347", &now);
    let error = receiver
        .handle(
            &signed(&key_one(), ID_ONE, &body),
            body.as_bytes(),
            |_| async { Ok::<_, std::convert::Infallible>(()) },
        )
        .await
        .unwrap_err();
    assert_eq!(status(&error), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(ran.load(Ordering::SeqCst), 0, "no 200, so no hook");
    assert!(target.received_requests().await.unwrap().is_empty());
}

#[test]
fn accounts_needs_at_least_one_id_and_no_empty_ones() {
    let message = |builder: monobank_personal::webhook::ReceiverBuilder| {
        let Err(Error::InvalidRequest(error)) = builder.build() else {
            panic!("refused");
        };
        error.to_string()
    };
    let empty = message(Receiver::builder().accounts(Vec::<String>::new()));
    assert!(empty.contains("empty"), "{empty}");
    let blank = message(Receiver::builder().accounts(["jar-1", ""]));
    assert!(blank.contains("empty"), "{blank}");
    // Not set: every account. An empty call followed by ids is fine.
    Receiver::builder().build().unwrap();
    Receiver::builder()
        .accounts(Vec::<String>::new())
        .accounts(["jar-1"])
        .build()
        .unwrap();
    let shown = format!("{:?}", Receiver::builder().accounts(["secret-id"]));
    assert!(!shown.contains("secret-id"), "{shown}");
}

#[test]
fn the_key_comes_from_the_bank_by_default_and_debug_shows_nothing_private() {
    let shown = format!("{:?}", Receiver::new());
    assert!(shown.contains("https://api.monobank.ua"), "{shown}");
    let shown = format!("{:?}", Receiver::builder());
    assert!(shown.contains("max_body_bytes"), "{shown}");
}

#[test]
fn the_receiver_fits_any_framework() {
    fn check<T: Clone + Send + Sync + 'static>() {}
    check::<Receiver>();
    fn error<T: std::error::Error + Send + Sync + 'static>() {}
    error::<WebhookError>();
}

/// A host that reads the body itself (the Laravel routes, a framework of your own)
/// reports what it refused before `handle` through the receiver: logged, given to
/// `on_rejected` and answered with the receiver's statuses (#334).
#[tokio::test]
async fn refusals_made_before_handle_reach_the_hook() {
    let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
    let hook = Arc::clone(&seen);
    let receiver = Receiver::builder()
        .key_client(key_client(&bank(&key_one(), ID_ONE).await))
        .max_body_bytes(4096)
        .on_rejected(move |error: &WebhookError| {
            hook.lock()
                .unwrap()
                .push((error.log_name(), error.status().as_u16()));
        })
        .build()
        .unwrap();
    let too_large = receiver.refuse_too_large();
    assert!(
        matches!(too_large, WebhookError::TooLarge { limit: 4096 }),
        "{too_large:?}"
    );
    let incomplete = receiver.refuse_incomplete_body();
    assert!(
        matches!(incomplete, WebhookError::IncompleteBody),
        "{incomplete:?}"
    );
    assert_eq!(
        *seen.lock().unwrap(),
        [("TooLarge", 413), ("IncompleteBody", 408)]
    );
}

/// A panicking hook changes no refusal made before `handle`.
#[tokio::test]
async fn a_panicking_hook_changes_no_refusal_made_before_handle() {
    let receiver = Receiver::builder()
        .key_client(key_client(&bank(&key_one(), ID_ONE).await))
        .on_rejected(|_: &WebhookError| panic!("the hook fails"))
        .build()
        .unwrap();
    assert_eq!(receiver.refuse_too_large().status().as_u16(), 413);
    assert_eq!(receiver.refuse_incomplete_body().status().as_u16(), 408);
}

#[cfg(any(feature = "axum", feature = "actix-web"))]
mod router {
    use super::*;
    use tokio::sync::Notify;

    /// The framework a test serves the receiver with: every test below runs on each
    /// (the list at the end), so the axum router and the actix-web resource are held
    /// to the same answers.
    #[derive(Clone, Copy, Debug)]
    enum Framework {
        #[cfg(feature = "axum")]
        Axum,
        #[cfg(feature = "actix-web")]
        Actix,
    }

    impl Framework {
        const fn drops_the_request_on_hang_up(self) -> bool {
            match self {
                #[cfg(feature = "axum")]
                Self::Axum => true,
                #[cfg(feature = "actix-web")]
                Self::Actix => false,
            }
        }
    }

    /// A receiver and the handler its ready router or resource runs.
    struct Ready<F> {
        receiver: Receiver,
        handler: F,
        /// Held while each request is in flight, until the framework drops it.
        held: Option<Arc<tokio::sync::Mutex<()>>>,
    }

    trait IntoReady: Sized {
        fn ready<F>(self, handler: F) -> Ready<F>;
    }

    impl IntoReady for Receiver {
        fn ready<F>(self, handler: F) -> Ready<F> {
            Ready {
                receiver: self,
                handler,
                held: None,
            }
        }
    }

    impl<F> Ready<F> {
        fn holding(mut self, lock: Arc<tokio::sync::Mutex<()>>) -> Self {
            self.held = Some(lock);
            self
        }
    }

    const PATH: &str = "/monobank/webhook";

    /// Serves the receiver at [`PATH`] on a local port with `framework`'s ready router
    /// or resource; returns its URL.
    async fn serve<F, Fut, E>(framework: Framework, ready: Ready<F>) -> String
    where
        F: Fn(WebhookEvent) -> Fut + Clone + Send + Sync + 'static,
        Fut: Future<Output = Result<(), E>> + Send + 'static,
        E: Into<Box<dyn std::error::Error + Send + Sync + 'static>> + Send + 'static,
    {
        match framework {
            #[cfg(feature = "axum")]
            Framework::Axum => {
                let mut router = ready.receiver.into_router(ready.handler);
                if let Some(lock) = ready.held {
                    router = router.layer(axum::middleware::from_fn(
                        move |req, next: axum::middleware::Next| {
                            let lock = Arc::clone(&lock);
                            async move {
                                let _guard = lock.lock().await;
                                next.run(req).await
                            }
                        },
                    ));
                }
                let app = axum::Router::new().nest(PATH, router);
                let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
                let address = listener.local_addr().unwrap();
                tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
                format!("http://{address}{PATH}")
            }
            #[cfg(feature = "actix-web")]
            Framework::Actix => {
                let (sent, address) = tokio::sync::oneshot::channel();
                // actix-web runs its own runtime per worker thread: a server of its own,
                // as an app would run it.
                std::thread::spawn(move || {
                    actix_web::rt::System::new().block_on(async move {
                        let Ready {
                            receiver,
                            handler,
                            held,
                        } = ready;
                        let server = actix_web::HttpServer::new(move || {
                            let held = held.clone();
                            actix_web::App::new()
                                .wrap_fn(move |request, service| {
                                    use actix_web::dev::Service as _;
                                    let held = held.clone();
                                    let answer = service.call(request);
                                    async move {
                                        let _guard = match &held {
                                            Some(lock) => Some(lock.lock().await),
                                            None => None,
                                        };
                                        answer.await
                                    }
                                })
                                .service(
                                    receiver.clone().into_actix_resource(PATH, handler.clone()),
                                )
                        })
                        .workers(1)
                        .disable_signals()
                        .bind(("127.0.0.1", 0))
                        .unwrap();
                        sent.send(server.addrs()[0]).unwrap();
                        server.run().await.unwrap();
                    });
                });
                format!("http://{}{PATH}", address.await.unwrap())
            }
        }
    }

    fn http() -> reqwest::Client {
        reqwest::Client::new()
    }

    /// POSTs `body` with `Transfer-Encoding: chunked` and no `Content-Length`, and returns
    /// the answer's status and body. One write, small enough for the socket buffers, so
    /// the server has the whole request when it answers and never resets the connection
    /// over bytes it did not read.
    async fn post_chunked(url: &str, body: &[u8]) -> (u16, String) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let (host, path) = url
            .strip_prefix("http://")
            .unwrap()
            .split_once('/')
            .unwrap();
        let mut request = format!(
            "POST /{path} HTTP/1.1\r\nHost: {host}\r\nContent-Type: application/json\r\n\
             Transfer-Encoding: chunked\r\nConnection: close\r\nX-Sign: {}\r\n\r\n",
            sign(&key_one(), "another body")
        )
        .into_bytes();
        for chunk in body.chunks(1000) {
            request.extend_from_slice(format!("{:x}\r\n", chunk.len()).as_bytes());
            request.extend_from_slice(chunk);
            request.extend_from_slice(b"\r\n");
        }
        request.extend_from_slice(b"0\r\n\r\n");
        let mut stream = tokio::net::TcpStream::connect(host).await.unwrap();
        stream.write_all(&request).await.unwrap();
        let mut answer = Vec::new();
        stream.read_to_end(&mut answer).await.unwrap();
        let answer = String::from_utf8(answer).unwrap();
        let status = answer.split(' ').nth(1).unwrap().parse().unwrap();
        (status, answer)
    }

    /// A store that is down answers 503, which the bank retries, without the handler.
    async fn a_deduper_that_fails_answers_503_and_is_reported(framework: Framework) {
        let server = bank(&key_one(), ID_ONE).await;
        let rejected = Arc::new(std::sync::Mutex::new(Vec::new()));
        let hook = Arc::clone(&rejected);
        let runs = Arc::new(AtomicUsize::new(0));
        let handler_runs = Arc::clone(&runs);
        let router = Receiver::builder()
            .key_client(key_client(&server))
            .deduper(Down)
            .on_rejected(move |error| {
                hook.lock()
                    .unwrap()
                    .push((error.log_name(), error.status()));
            })
            .build()
            .unwrap()
            .ready(move |_: WebhookEvent| {
                handler_runs.fetch_add(1, Ordering::SeqCst);
                async { Ok::<_, std::convert::Infallible>(()) }
            });
        let url = serve(framework, router).await;
        let answer = http()
            .post(&url)
            .headers(signed(&key_one(), ID_ONE, BODY))
            .body(BODY)
            .send()
            .await
            .unwrap();
        assert_eq!(answer.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(runs.load(Ordering::SeqCst), 0);
        assert_eq!(
            *rejected.lock().unwrap(),
            [("Deduper", StatusCode::SERVICE_UNAVAILABLE)]
        );
    }

    /// A chunked body has no `Content-Length` to refuse it by: it is cut off while it is
    /// read, with the same 413, text and report.
    async fn a_chunked_body_over_the_limit_is_413_and_reported(framework: Framework) {
        let server = bank(&key_one(), ID_ONE).await;
        let rejected = Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen = Arc::clone(&rejected);
        let router = Receiver::builder()
            .key_client(key_client(&server))
            .max_body_bytes(4096)
            .on_rejected(move |error| seen.lock().unwrap().push(error.status()))
            .build()
            .unwrap()
            .ready(|_: WebhookEvent| async { Ok::<_, std::convert::Infallible>(()) });
        let url = serve(framework, router).await;
        let (status, answer) = post_chunked(&url, &[b' '; 5000]).await;
        assert_eq!(status, 413);
        assert!(answer.contains("body too large"), "{answer}");
        assert_eq!(*rejected.lock().unwrap(), [StatusCode::PAYLOAD_TOO_LARGE]);
        assert_eq!(sync_calls(&server).await, 0);
    }

    /// Leave the write side open to simulate a stalled sender, or close it early.
    async fn post_partial(url: &str, disconnect: bool) -> u16 {
        use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _, BufReader};
        let (host, path) = url
            .strip_prefix("http://")
            .unwrap()
            .split_once('/')
            .unwrap();
        let mut stream = tokio::net::TcpStream::connect(host).await.unwrap();
        let sign = sign(&key_one(), "another body");
        let request = format!(
            "POST /{path} HTTP/1.1\r\nHost: {host}\r\nContent-Type: application/json\r\n\
             Content-Length: 100\r\nConnection: close\r\nX-Sign: {sign}\r\n\r\n{{\"type\""
        );
        stream.write_all(request.as_bytes()).await.unwrap();
        if disconnect {
            stream.shutdown().await.unwrap();
        }
        let mut answer = String::new();
        BufReader::new(stream).read_line(&mut answer).await.unwrap();
        answer.split(' ').nth(1).unwrap().parse().unwrap()
    }

    /// A closed connection (#334) and a stalled body (#389) get the same refusal.
    async fn body_timeout_and_disconnect_are_408_and_reported(framework: Framework) {
        let server = bank(&key_one(), ID_ONE).await;
        let rejected = Arc::new(std::sync::Mutex::new(Vec::new()));
        let hook = Arc::clone(&rejected);
        let runs = Arc::new(AtomicUsize::new(0));
        let handler_runs = Arc::clone(&runs);
        let router = Receiver::builder()
            .key_client(key_client(&server))
            .body_timeout(Duration::from_millis(100))
            .on_rejected(move |error| {
                hook.lock()
                    .unwrap()
                    .push((error.log_name(), error.status().as_u16()));
            })
            .build()
            .unwrap()
            .ready(move |_: WebhookEvent| {
                handler_runs.fetch_add(1, Ordering::SeqCst);
                async { Ok::<_, std::convert::Infallible>(()) }
            });
        let url = serve(framework, router).await;
        assert_eq!(post_partial(&url, true).await, 408);
        let stalled = post_partial(&url, false);
        // Only against a hang: a loaded machine may take seconds over 100 ms.
        let status = tokio::time::timeout(Duration::from_secs(30), stalled)
            .await
            .expect("the receiver must answer before the client closes");
        assert_eq!(status, 408);
        assert_eq!(runs.load(Ordering::SeqCst), 0);
        assert_eq!(*rejected.lock().unwrap(), [("IncompleteBody", 408); 2]);
    }

    async fn the_router_answers_the_bank(framework: Framework) {
        let server = bank(&key_one(), ID_ONE).await;
        let amounts = Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen = Arc::clone(&amounts);
        let rejected = Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen_rejected = Arc::clone(&rejected);
        let router = Receiver::builder()
            .key_client(key_client(&server))
            .max_body_bytes(4096)
            .on_rejected(move |error| seen_rejected.lock().unwrap().push(error.status()))
            .build()
            .unwrap()
            .ready(move |event: WebhookEvent| {
                let seen = Arc::clone(&seen);
                async move {
                    let event = event.as_statement_item().unwrap();
                    if event.statement_item.amount == -666 {
                        return Err("handler failed");
                    }
                    seen.lock().unwrap().push(event.statement_item.amount);
                    Ok(())
                }
            });
        let url = serve(framework, router).await;
        let client = http();

        // The bank's check of the URL: an unsigned GET, answered 200 without a key.
        let ping = client.get(&url).send().await.unwrap();
        assert_eq!(ping.status(), StatusCode::OK);
        let head = client.head(&url).send().await.unwrap();
        assert_eq!(head.status(), StatusCode::OK);
        assert_eq!(sync_calls(&server).await, 0);

        let post =
            |body: String, headers: HeaderMap| client.post(&url).headers(headers).body(body).send();
        let ok = post(BODY.to_owned(), signed(&key_one(), ID_ONE, BODY))
            .await
            .unwrap();
        assert_eq!(ok.status(), StatusCode::OK);
        let duplicate = post(BODY.to_owned(), signed(&key_one(), ID_ONE, BODY))
            .await
            .unwrap();
        assert_eq!(duplicate.status(), StatusCode::OK);
        assert_eq!(*amounts.lock().unwrap(), vec![-95_000]);

        let forged = post(body_with("x", 1), signed(&key_one(), ID_ONE, BODY))
            .await
            .unwrap();
        assert_eq!(forged.status(), StatusCode::UNAUTHORIZED);

        let failing = body_with("tx-fail", -666);
        let failed = post(failing.clone(), signed(&key_one(), ID_ONE, &failing))
            .await
            .unwrap();
        assert_eq!(failed.status(), StatusCode::INTERNAL_SERVER_ERROR);

        let huge = " ".repeat(5000);
        let too_large = post(huge.clone(), signed(&key_one(), ID_ONE, &huge))
            .await
            .unwrap();
        assert_eq!(too_large.status(), StatusCode::PAYLOAD_TOO_LARGE);
        assert_eq!(too_large.text().await.unwrap(), "body too large");

        let put = client.put(&url).send().await.unwrap();
        assert_eq!(put.status(), StatusCode::METHOD_NOT_ALLOWED);
        assert_eq!(put.headers()["allow"], "GET,HEAD,POST");

        // Each POST answered with an error reached the hook once, the one axum refused
        // while reading too.
        assert_eq!(
            *rejected.lock().unwrap(),
            vec![
                StatusCode::UNAUTHORIZED,
                StatusCode::INTERNAL_SERVER_ERROR,
                StatusCode::PAYLOAD_TOO_LARGE
            ]
        );
    }

    /// A deduper that panics when it is asked to claim: a panic in `handle` outside
    /// the handler's own task.
    struct PanickingDeduper;

    impl Deduper for PanickingDeduper {
        #[allow(clippy::panic, reason = "the panic is what this test deduper is for")]
        fn claim<'a>(
            &'a self,
            _: &'a str,
            _: Duration,
        ) -> BoxFuture<'a, monobank_personal::Result<Claim>> {
            panic!("the store is broken")
        }

        fn confirm<'a>(&'a self, _: &'a str) -> BoxFuture<'a, monobank_personal::Result<()>> {
            Box::pin(async { Ok(()) })
        }

        fn release<'a>(
            &'a self,
            _: &'a str,
            _: &'a ClaimToken,
        ) -> BoxFuture<'a, monobank_personal::Result<()>> {
            Box::pin(async { Ok(()) })
        }
    }

    async fn a_panic_outside_the_handler_answers_500_and_is_reported_once(framework: Framework) {
        let server = bank(&key_one(), ID_ONE).await;
        let rejected = Arc::new(std::sync::Mutex::new(Vec::new()));
        let hook = Arc::clone(&rejected);
        let runs = Arc::new(AtomicUsize::new(0));
        let handler_runs = Arc::clone(&runs);
        let router = Receiver::builder()
            .key_client(key_client(&server))
            .deduper(PanickingDeduper)
            .on_rejected(move |error| {
                hook.lock()
                    .unwrap()
                    .push((error.log_name(), error.status()));
            })
            .build()
            .unwrap()
            .ready(move |_: WebhookEvent| {
                handler_runs.fetch_add(1, Ordering::SeqCst);
                async { Ok::<_, std::convert::Infallible>(()) }
            });
        let url = serve(framework, router).await;
        let answer = http()
            .post(&url)
            .headers(signed(&key_one(), ID_ONE, BODY))
            .body(BODY)
            .send()
            .await
            .unwrap();
        assert_eq!(answer.status(), StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(runs.load(Ordering::SeqCst), 0);
        assert_eq!(
            *rejected.lock().unwrap(),
            vec![("Handler", StatusCode::INTERNAL_SERVER_ERROR)]
        );
    }

    async fn the_router_answers_the_banks_empty_test_post_200_without_the_handler(
        framework: Framework,
    ) {
        let server = bank(&key_one(), ID_ONE).await;
        let handled = Arc::new(AtomicUsize::new(0));
        let runs = Arc::clone(&handled);
        let rejected = Arc::new(AtomicUsize::new(0));
        let seen_rejected = Arc::clone(&rejected);
        let router = Receiver::builder()
            .key_client(key_client(&server))
            .on_rejected(move |_| {
                seen_rejected.fetch_add(1, Ordering::SeqCst);
            })
            .build()
            .unwrap()
            .ready(move |_: WebhookEvent| {
                let runs = Arc::clone(&runs);
                async move {
                    runs.fetch_add(1, Ordering::SeqCst);
                    Ok::<_, std::convert::Infallible>(())
                }
            });
        let url = serve(framework, router).await;
        let answer = http().post(&url).send().await.unwrap();
        assert_eq!(answer.status(), StatusCode::OK);
        assert_eq!(handled.load(Ordering::SeqCst), 0);
        assert_eq!(
            rejected.load(Ordering::SeqCst),
            0,
            "not a rejected delivery"
        );
        assert_eq!(sync_calls(&server).await, 0);

        // A body that is not empty and not signed is still refused.
        let unsigned = http().post(&url).body("{}").send().await.unwrap();
        assert_eq!(unsigned.status(), StatusCode::UNAUTHORIZED);
        assert_eq!(rejected.load(Ordering::SeqCst), 1);
    }

    async fn the_router_answers_200_to_another_account_without_the_handler(framework: Framework) {
        let server = bank(&key_one(), ID_ONE).await;
        let handled = Arc::new(AtomicUsize::new(0));
        let runs = Arc::clone(&handled);
        let rejected = Arc::new(AtomicUsize::new(0));
        let seen_rejected = Arc::clone(&rejected);
        let router = Receiver::builder()
            .key_client(key_client(&server))
            .accounts(["jar-1"])
            .on_rejected(move |_| {
                seen_rejected.fetch_add(1, Ordering::SeqCst);
            })
            .build()
            .unwrap()
            .ready(move |_: WebhookEvent| {
                let runs = Arc::clone(&runs);
                async move {
                    runs.fetch_add(1, Ordering::SeqCst);
                    Ok::<_, std::convert::Infallible>(())
                }
            });
        let url = serve(framework, router).await;
        let answer = http()
            .post(&url)
            .headers(signed(&key_one(), ID_ONE, BODY))
            .body(BODY)
            .send()
            .await
            .unwrap();
        assert_eq!(answer.status(), StatusCode::OK);
        assert_eq!(handled.load(Ordering::SeqCst), 0);
        assert_eq!(rejected.load(Ordering::SeqCst), 0);
    }

    async fn a_panicking_on_rejected_hook_runs_once_and_keeps_the_answer(framework: Framework) {
        let server = bank(&key_one(), ID_ONE).await;
        let calls = Arc::new(AtomicUsize::new(0));
        let counted = Arc::clone(&calls);
        let router = Receiver::builder()
            .key_client(key_client(&server))
            .on_rejected(move |_| {
                counted.fetch_add(1, Ordering::SeqCst);
                panic!("hook");
            })
            .build()
            .unwrap()
            .ready(|_: WebhookEvent| async { Ok::<_, std::convert::Infallible>(()) });
        let url = serve(framework, router).await;
        let unsigned = http().post(&url).body(BODY).send().await.unwrap();
        assert_eq!(unsigned.status(), StatusCode::UNAUTHORIZED);
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    /// The 413 is reported in the request's own future, not in the spawned task: a
    /// panicking hook there must not change the answer or drop the connection.
    async fn a_panicking_hook_on_a_body_over_the_limit_keeps_the_413(framework: Framework) {
        let server = bank(&key_one(), ID_ONE).await;
        let calls = Arc::new(AtomicUsize::new(0));
        let counted = Arc::clone(&calls);
        let router = Receiver::builder()
            .key_client(key_client(&server))
            .max_body_bytes(4096)
            .on_rejected(move |_| {
                counted.fetch_add(1, Ordering::SeqCst);
                panic!("hook");
            })
            .build()
            .unwrap()
            .ready(|_: WebhookEvent| async { Ok::<_, std::convert::Infallible>(()) });
        let url = serve(framework, router).await;
        let huge = " ".repeat(5000);
        let answer = http()
            .post(&url)
            .headers(signed(&key_one(), ID_ONE, &huge))
            .body(huge)
            .send()
            .await
            .unwrap();
        assert_eq!(answer.status(), StatusCode::PAYLOAD_TOO_LARGE);
        assert_eq!(answer.text().await.unwrap(), "body too large");
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert_eq!(sync_calls(&server).await, 0);
    }

    // The handler returns before the receiver confirms its claim. Signal after
    // confirmation so a redelivery cannot race that last step.
    #[derive(Default)]
    struct Gate {
        dedup: MemoryDeduper,
        started: AtomicUsize,
        finished: AtomicUsize,
        entered: Notify,
        resume: Notify,
        confirmed: Notify,
    }

    impl Deduper for Gate {
        fn claim<'a>(
            &'a self,
            key: &'a str,
            lease: Duration,
        ) -> BoxFuture<'a, monobank_personal::Result<Claim>> {
            self.dedup.claim(key, lease)
        }

        fn confirm<'a>(&'a self, key: &'a str) -> BoxFuture<'a, monobank_personal::Result<()>> {
            Box::pin(async move {
                self.dedup.confirm(key).await?;
                self.confirmed.notify_one();
                Ok(())
            })
        }

        fn release<'a>(
            &'a self,
            key: &'a str,
            token: &'a ClaimToken,
        ) -> BoxFuture<'a, monobank_personal::Result<()>> {
            self.dedup.release(key, token)
        }
    }

    /// A run of the gated handler.
    type GatedRun = BoxFuture<'static, Result<(), std::convert::Infallible>>;

    fn gated_router(
        server: &MockServer,
        gate: &Arc<Gate>,
    ) -> Ready<impl Fn(WebhookEvent) -> GatedRun + Clone + Send + Sync + 'static> {
        let gate = Arc::clone(gate);
        Receiver::builder()
            .key_client(key_client(server))
            .deduper(Arc::clone(&gate))
            .build()
            .unwrap()
            .ready(move |event: WebhookEvent| -> GatedRun {
                let gate = Arc::clone(&gate);
                Box::pin(async move {
                    let first = gate.started.fetch_add(1, Ordering::SeqCst) == 0;
                    if first {
                        gate.entered.notify_one();
                        gate.resume.notified().await;
                    }
                    let amount = event.as_statement_item().unwrap().statement_item.amount;
                    assert!(
                        !(first && amount == -666),
                        "handler panics on its first run"
                    );
                    gate.finished.fetch_add(1, Ordering::SeqCst);
                    Ok(())
                })
            })
    }

    async fn a_bank_that_hangs_up_does_not_lose_the_event(framework: Framework) {
        let server = bank(&key_one(), ID_ONE).await;
        let gate = Arc::new(Gate::default());
        let router = gated_router(&server, &gate);
        // The request owns this lock until the framework drops its future. Wait for
        // that drop before letting the handler return.
        let request = Arc::new(tokio::sync::Mutex::new(()));
        let router = router.holding(Arc::clone(&request));
        let url = serve(framework, router).await;
        let sent = reqwest::Client::new()
            .post(&url)
            .headers(signed(&key_one(), ID_ONE, BODY))
            .body(BODY)
            .send();
        tokio::time::timeout(Duration::from_secs(20), async {
            // Drop the pending HTTP request as soon as the handler has the claim.
            tokio::select! {
                () = gate.entered.notified() => {}
                response = sent => panic!("client finished before the handler: {response:?}"),
            }
            // axum drops the request future when the client goes; actix-web does not
            // notice a hang-up while the handler runs and keeps the future to the end,
            // so there is no drop to wait for (core's `run_detached` tests cover a drop).
            if framework.drops_the_request_on_hang_up() {
                drop(request.lock().await);
            }
            gate.resume.notify_one();
            gate.confirmed.notified().await;
            assert_eq!(gate.started.load(Ordering::SeqCst), 1);
            assert_eq!(
                gate.finished.load(Ordering::SeqCst),
                1,
                "the handler ran to the end"
            );

            let again = http()
                .post(&url)
                .headers(signed(&key_one(), ID_ONE, BODY))
                .body(BODY)
                .send()
                .await
                .unwrap();
            assert_eq!(again.status(), StatusCode::OK);
            assert_eq!(
                gate.started.load(Ordering::SeqCst),
                1,
                "a duplicate does not run"
            );
        })
        .await
        .expect("disconnect, confirmation and redelivery");
    }

    async fn a_delivery_during_processing_gets_its_result_and_the_next_one_is_a_duplicate(
        framework: Framework,
    ) {
        let server = bank(&key_one(), ID_ONE).await;
        let gate = Arc::new(Gate::default());
        let router = gated_router(&server, &gate);
        let url = serve(framework, router).await;
        let deliver = || {
            http()
                .post(&url)
                .headers(signed(&key_one(), ID_ONE, BODY))
                .body(BODY)
                .send()
        };
        tokio::time::timeout(Duration::from_secs(20), async {
            let first = tokio::spawn(deliver());
            gate.entered.notified().await;
            let second = tokio::spawn(deliver());
            gate.resume.notify_one();
            assert_eq!(first.await.unwrap().unwrap().status(), StatusCode::OK);
            assert_eq!(second.await.unwrap().unwrap().status(), StatusCode::OK);
            let third = deliver().await.unwrap();
            assert_eq!(third.status(), StatusCode::OK);
            assert_eq!(
                gate.started.load(Ordering::SeqCst),
                1,
                "only the first one ran"
            );
            assert_eq!(gate.finished.load(Ordering::SeqCst), 1);
        })
        .await
        .expect("concurrent delivery, completion and duplicate");
    }

    /// What the handlers of the lease test wait for and signal.
    #[cfg(feature = "axum")]
    #[derive(Default)]
    struct Steps {
        a_started: Notify,
        a_go: Notify,
        b_started: Notify,
        b_go: Notify,
    }

    // In process on tokio's paused clock, through the axum router only: the claim logic
    // it checks is the framework-free `deliver` both frameworks share.
    #[cfg(feature = "axum")]
    #[tokio::test]
    async fn a_handler_that_panics_after_its_lease_does_not_free_the_next_claim() {
        use tower::ServiceExt as _;

        // Two instances of a service over one store. A's handler, in the first, panics
        // after its 1 s lease ran out; meanwhile B claimed the event in the second. A's
        // release (by its token) must leave B's claim: C, in the first and inside B's
        // lease, gets 503 and does not run the handler a third time. The lease runs out when
        // the test moves tokio's paused clock, and the handlers move on the test's
        // signals, so nothing depends on the speed of the machine.
        let server = bank(&key_one(), ID_ONE).await;
        let started = Arc::new(AtomicUsize::new(0));
        let steps = Arc::new(Steps::default());
        let store = Arc::new(MemoryDeduper::new());
        let mut receivers = Vec::new();
        for warm in ["tx-warm-1", "tx-warm-2"] {
            let receiver = Receiver::builder()
                .key_client(key_client(&server))
                .deduper(Arc::clone(&store))
                .dedup_lease(Duration::from_secs(1))
                .build()
                .unwrap();
            // Fetch the key with another event first, on the real clock: the rest then
            // needs no I/O, and the requests go to the router in process.
            let warm = body_with(warm, -1);
            let _ = receiver
                .receive(&signed(&key_one(), ID_ONE, &warm), warm.as_bytes())
                .await
                .unwrap();
            receivers.push(receiver);
        }
        tokio::time::pause();

        let (runs, signals) = (Arc::clone(&started), Arc::clone(&steps));
        let handler = move |_event: WebhookEvent| {
            let run = runs.fetch_add(1, Ordering::SeqCst);
            let steps = Arc::clone(&signals);
            async move {
                // A third run would wait for a signal that never comes; fail it at once
                // with a message instead of at the timeout.
                assert!(run < 2, "the handler ran a third time: C was not refused");
                if run == 0 {
                    steps.a_started.notify_one();
                    steps.a_go.notified().await;
                    panic!("A fails after its lease");
                }
                steps.b_started.notify_one();
                steps.b_go.notified().await;
                Ok::<_, std::convert::Infallible>(())
            }
        };
        let routers: Vec<_> = receivers
            .into_iter()
            .map(|receiver| receiver.into_router(handler.clone()))
            .collect();
        let deliver = |instance: usize| {
            let mut request = http::Request::post("/")
                .body(axum::body::Body::from(BODY))
                .unwrap();
            *request.headers_mut() = signed(&key_one(), ID_ONE, BODY);
            let router = routers[instance].clone();
            async move { router.oneshot(request).await.unwrap().status() }
        };

        // The paused clock moves on its own only when every task waits, that is when
        // the test is stuck, so this ends a regression instead of hanging.
        tokio::time::timeout(Duration::from_secs(60), async {
            let a = tokio::spawn(deliver(0));
            steps.a_started.notified().await;
            tokio::time::advance(Duration::from_secs(1)).await;
            let b = tokio::spawn(deliver(1));
            steps.b_started.notified().await;
            steps.a_go.notify_one();
            assert_eq!(a.await.unwrap(), StatusCode::INTERNAL_SERVER_ERROR);
            assert_eq!(
                deliver(0).await,
                StatusCode::SERVICE_UNAVAILABLE,
                "B still holds it"
            );
            steps.b_go.notify_one();
            assert_eq!(b.await.unwrap(), StatusCode::OK);
            assert_eq!(deliver(0).await, StatusCode::OK, "a duplicate");
            assert_eq!(started.load(Ordering::SeqCst), 2);
        })
        .await
        .expect("finished");
    }

    async fn a_panicking_handler_answers_500_and_the_redelivery_runs_it_again(
        framework: Framework,
    ) {
        let server = bank(&key_one(), ID_ONE).await;
        let gate = Arc::new(Gate::default());
        gate.resume.notify_one();
        let router = gated_router(&server, &gate);
        let url = serve(framework, router).await;
        let body = body_with("tx-panic", -666);
        let deliver = || {
            http()
                .post(&url)
                .headers(signed(&key_one(), ID_ONE, &body))
                .body(body.clone())
                .send()
        };
        let first = deliver().await.unwrap();
        assert_eq!(first.status(), StatusCode::INTERNAL_SERVER_ERROR);
        let second = deliver().await.unwrap();
        assert_eq!(second.status(), StatusCode::OK);
        assert_eq!(gate.started.load(Ordering::SeqCst), 2);
        assert_eq!(gate.finished.load(Ordering::SeqCst), 1);
    }

    async fn a_handler_that_panics_before_returning_its_future_is_released(framework: Framework) {
        // The panic is in the call that makes the future, not while it runs.
        let server = bank(&key_one(), ID_ONE).await;
        let calls = Arc::new(AtomicUsize::new(0));
        let counted = Arc::clone(&calls);
        let router = Receiver::builder()
            .key_client(key_client(&server))
            .build()
            .unwrap()
            .ready(move |_event: WebhookEvent| {
                assert!(
                    counted.fetch_add(1, Ordering::SeqCst) > 0,
                    "panics on its first call"
                );
                async { Ok::<_, std::convert::Infallible>(()) }
            });
        let url = serve(framework, router).await;
        let deliver = || {
            http()
                .post(&url)
                .headers(signed(&key_one(), ID_ONE, BODY))
                .body(BODY)
                .send()
        };
        let first = deliver().await.unwrap();
        assert_eq!(first.status(), StatusCode::INTERNAL_SERVER_ERROR);
        // Released, not left to its lease: the redelivery runs at once.
        let second = deliver().await.unwrap();
        assert_eq!(second.status(), StatusCode::OK);
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }
    /// Sends `lines` as the headers of a POST, then `part` of its body, keeps the
    /// connection open, and returns the answer's status.
    async fn post_part(url: &str, lines: &str, part: &[u8]) -> u16 {
        use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _, BufReader};
        let (host, path) = url
            .strip_prefix("http://")
            .unwrap()
            .split_once('/')
            .unwrap();
        let mut stream = tokio::net::TcpStream::connect(host).await.unwrap();
        let head = format!("POST /{path} HTTP/1.1\r\nHost: {host}\r\n{lines}\r\n");
        stream.write_all(head.as_bytes()).await.unwrap();
        stream.write_all(part).await.unwrap();
        let mut answer = String::new();
        let read = async { BufReader::new(stream).read_line(&mut answer).await };
        // The receivers of these tests wait an hour for a body: an answer in time did not.
        tokio::time::timeout(Duration::from_secs(30), read)
            .await
            .expect("the answer must not wait for the body")
            .unwrap();
        answer.split(' ').nth(1).unwrap().parse().unwrap()
    }

    /// The signature header is checked before the body: a request without one, or with one
    /// that cannot be a signature, is 401 though its body never comes.
    async fn a_request_without_a_signature_is_401_before_its_body(framework: Framework) {
        let server = bank(&key_one(), ID_ONE).await;
        let rejected = Arc::new(std::sync::Mutex::new(Vec::new()));
        let hook = Arc::clone(&rejected);
        let runs = Arc::new(AtomicUsize::new(0));
        let handler_runs = Arc::clone(&runs);
        let deduper = Arc::new(MemoryDeduper::new());
        let router = Receiver::builder()
            .key_client(key_client(&server))
            .deduper(Arc::clone(&deduper))
            .body_timeout(Duration::from_secs(3600))
            .on_rejected(move |error: &WebhookError| {
                hook.lock()
                    .unwrap()
                    .push((error.log_name(), error.status().as_u16()));
            })
            .build()
            .unwrap()
            .ready(move |_: WebhookEvent| {
                handler_runs.fetch_add(1, Ordering::SeqCst);
                async { Ok::<_, std::convert::Infallible>(()) }
            });
        let url = serve(framework, router).await;
        let signs = [
            "",
            "X-Sign: \r\n",
            "X-Sign: not base64!\r\n",
            "X-Sign: AAAA\r\n",
        ];
        let bodies: [(&str, &[u8]); 4] = [
            ("Content-Length: 100", b""),
            ("Content-Length: 100", b"{"),
            ("Transfer-Encoding: chunked", b"1\r\n{\r\n"),
            ("Transfer-Encoding: chunked", b""),
        ];
        for sign in signs {
            for (length, part) in bodies {
                let lines = format!("{length}\r\n{sign}");
                assert_eq!(post_part(&url, &lines, part).await, 401, "{lines}");
            }
        }
        assert_eq!(runs.load(Ordering::SeqCst), 0);
        assert!(deduper.is_empty());
        let seen = std::mem::take(&mut *rejected.lock().unwrap());
        assert_eq!(seen, vec![("Signature", 401); signs.len() * bodies.len()]);
        assert_eq!(sync_calls(&server).await, 0);

        // The bank's test of an address has no body, however it says so, and none of these
        // is a rejected delivery. The end of a chunked one may come a little later.
        let nothing: [(&str, &[u8]); 3] = [
            ("Content-Length: 0", b""),
            ("Transfer-Encoding: chunked", b"0\r\n\r\n"),
            ("User-Agent: bank", b""),
        ];
        for sign in signs {
            for (length, part) in nothing {
                let lines = format!("{length}\r\n{sign}");
                assert_eq!(post_part(&url, &lines, part).await, 200, "{lines}");
            }
        }
        assert_eq!(runs.load(Ordering::SeqCst), 0);
        assert_eq!(sync_calls(&server).await, 0);
        assert!(deduper.is_empty() && rejected.lock().unwrap().is_empty());
    }

    /// With no signature and no length the body is waited for no longer than
    /// `body_timeout`, when that is shorter than the second it has otherwise.
    async fn an_empty_post_is_waited_for_no_longer_than_the_body_timeout(framework: Framework) {
        let server = bank(&key_one(), ID_ONE).await;
        let mut took = Vec::new();
        for limit in [50, 3_600_000] {
            let router = Receiver::builder()
                .key_client(key_client(&server))
                .body_timeout(Duration::from_millis(limit))
                .build()
                .unwrap()
                .ready(|_: WebhookEvent| async { Ok::<_, std::convert::Infallible>(()) });
            let url = serve(framework, router).await;
            let start = std::time::Instant::now();
            assert_eq!(
                post_part(&url, "Transfer-Encoding: chunked\r\n", b"").await,
                401
            );
            took.push(start.elapsed());
        }
        assert!(took[0] < Duration::from_millis(900), "{took:?}");
        assert!(took[1] >= Duration::from_millis(900), "{took:?}");
    }

    /// Runs each test above once with every framework that is on.
    macro_rules! on_each_framework {
        ($($name:ident),* $(,)?) => {
            #[cfg(feature = "axum")]
            mod on_axum {
                $(
                    #[tokio::test]
                    async fn $name() {
                        super::$name(super::Framework::Axum).await;
                    }
                )*
            }
            #[cfg(feature = "actix-web")]
            mod on_actix {
                $(
                    #[tokio::test]
                    async fn $name() {
                        super::$name(super::Framework::Actix).await;
                    }
                )*
            }
        };
    }

    on_each_framework!(
        a_request_without_a_signature_is_401_before_its_body,
        an_empty_post_is_waited_for_no_longer_than_the_body_timeout,
        the_router_answers_the_bank,
        a_panic_outside_the_handler_answers_500_and_is_reported_once,
        the_router_answers_the_banks_empty_test_post_200_without_the_handler,
        the_router_answers_200_to_another_account_without_the_handler,
        a_panicking_on_rejected_hook_runs_once_and_keeps_the_answer,
        a_panicking_hook_on_a_body_over_the_limit_keeps_the_413,
        a_chunked_body_over_the_limit_is_413_and_reported,
        body_timeout_and_disconnect_are_408_and_reported,
        a_deduper_that_fails_answers_503_and_is_reported,
        a_bank_that_hangs_up_does_not_lose_the_event,
        a_delivery_during_processing_gets_its_result_and_the_next_one_is_a_duplicate,
        a_panicking_handler_answers_500_and_the_redelivery_runs_it_again,
        a_handler_that_panics_before_returning_its_future_is_released,
    );
}

/// The check of the headers, on a body in pieces that come after some milliseconds.
#[cfg(any(feature = "axum", feature = "actix-web"))]
#[tokio::test(start_paused = true)]
async fn the_look_for_an_empty_body_is_short_and_bounded() {
    use futures_util::{StreamExt as _, stream};

    let server = bank(&key_one(), ID_ONE).await;
    let receiver = |body_timeout| {
        Receiver::builder()
            .key_client(key_client(&server))
            .body_timeout(body_timeout)
            .build()
            .unwrap()
    };
    let limited = receiver(Duration::from_secs(10));
    let unlimited = receiver(Duration::ZERO);
    let look = async |receiver: &Receiver, pieces: Vec<(u64, &'static [u8])>, end: u64| {
        let body = stream::iter(pieces)
            .then(|(after, piece)| async move {
                tokio::time::sleep(Duration::from_millis(after)).await;
                Ok::<_, std::convert::Infallible>(bytes::Bytes::from_static(piece))
            })
            .chain(
                stream::once(tokio::time::sleep(Duration::from_millis(end)))
                    .filter_map(|()| async { None }),
            );
        receiver.__check_head(&HeaderMap::new(), || body).await
    };
    let empty = |n: usize| vec![(0, &b""[..]); n];
    // Empty pieces are not the end, and only a few are waited for.
    for receiver in [&limited, &unlimited] {
        assert!(!look(receiver, empty(0), 0).await.unwrap());
        assert!(!look(receiver, empty(7), 0).await.unwrap());
        assert!(look(receiver, empty(8), 0).await.is_err());
        let mut late = empty(1);
        late.push((0, b"{"));
        assert!(look(receiver, late, 0).await.is_err());
        // The end may come later than the headers, but within a second.
        assert!(!look(receiver, empty(0), 900).await.unwrap());
        let start = tokio::time::Instant::now();
        assert!(look(receiver, empty(0), 60_000).await.is_err());
        assert_eq!(start.elapsed().as_secs(), 1);
    }

    // A receiver that is shutting down says so before anything else, whatever comes.
    limited.relay().shutdown(Duration::ZERO).await;
    let mut signed = HeaderMap::new();
    signed.insert("x-sign", HeaderValue::from_static("AAAA"));
    for headers in [HeaderMap::new(), signed] {
        let error = limited
            .__check_head(&headers, || {
                stream::pending::<Result<bytes::Bytes, std::convert::Infallible>>()
            })
            .await
            .unwrap_err();
        assert!(matches!(error, WebhookError::ShuttingDown), "{error:?}");
    }
}

#[tokio::test]
async fn a_key_whose_fetch_started_before_the_delivery_arrived_proves_nothing() {
    // The bank changes its key while a refresh is running: the refresh brings the old
    // key. An event signed with the new key that arrived during that fetch must get
    // 503 (checked again on redelivery), not 401.
    // Real time, bounded, so a regression fails instead of hanging.
    tokio::time::timeout(Duration::from_secs(20), async {
        // The first fetch answers at once; the second is held until the test lets it go.
        let bank =
            HeldBank::start(vec![(key_one(), ID_ONE, false), (key_one(), ID_ONE, true)]).await;
        // Long, so the late delivery below cannot start another fetch.
        let receiver = Receiver::builder()
            .key_client(bank.client())
            .min_key_refresh_interval(Duration::from_millis(1500))
            .build()
            .unwrap();
        let first = body_with("tx-1", -100);
        let _claimed = receiver
            .receive(&signed(&key_one(), ID_ONE, &first), first.as_bytes())
            .await
            .unwrap()
            .into_new()
            .expect("new");
        // The interval passes on tokio's clock (the key cache reads it), not by sleeping.
        tokio::time::pause();
        tokio::time::advance(Duration::from_millis(1550)).await;
        tokio::time::resume();

        // A webhook naming another key starts a refresh, which brings the old key.
        let starter = {
            let receiver = receiver.clone();
            let body = body_with("tx-2", -200);
            tokio::spawn(async move {
                receiver
                    .receive(&signed(&key_two(), ID_TWO, &body), body.as_bytes())
                    .await
            })
        };
        // Once the bank has the fetch's request; its answer is held back.
        bank.arrived(2).await;
        assert!(
            !starter.is_finished(),
            "the fetch ended before the late delivery"
        );
        // Signed with the bank's new key, arriving while that fetch runs: polled once,
        // so it is waiting for the fetch before the bank answers.
        let late = body_with("tx-3", -300);
        let late_headers = signed(&key_two(), ID_TWO, &late);
        let mut delivery = std::pin::pin!(receiver.receive(&late_headers, late.as_bytes()));
        let polled =
            std::future::poll_fn(|cx| std::task::Poll::Ready(delivery.as_mut().poll(cx))).await;
        assert!(
            polled.is_pending(),
            "the late delivery did not wait for the fetch"
        );
        bank.release();
        let error = delivery.await.unwrap_err();
        assert_eq!(status(&error), StatusCode::SERVICE_UNAVAILABLE, "{error:?}");
        // The request that started the fetch arrived before it: the key it got is the
        // bank's key of that moment, so a signature that fails with it is 401.
        let error = starter.await.unwrap().unwrap_err();
        assert_eq!(status(&error), StatusCode::UNAUTHORIZED, "{error:?}");
        assert_eq!(bank.calls(), 2);
    })
    .await
    .expect("finished in time");
}

/// A repeated `time`, `data` or `account` leaves the age or the account unknown: an old
/// event or another account's then goes to the handler, never dropped on one of two
/// values. Any other repeated key changes neither check.
#[tokio::test]
async fn a_repeated_key_never_drops_an_event_by_its_age_or_account() {
    #[derive(Debug, PartialEq)]
    enum Goes {
        ToTheHandler,
        Stale,
        OtherAccount,
    }
    let server = bank(&key_one(), ID_ONE).await;
    let receiver = Receiver::builder()
        .key_client(key_client(&server))
        .accounts([monobank_personal::AccountId::new("kKGVoZuHWzqVoZuH")])
        .max_event_age(Duration::from_secs(3600))
        .build()
        .unwrap();
    let now = jiff::Timestamp::now().as_second().to_string();
    let old = BODY.to_owned();
    let other = BODY
        .replace("1554466347", &now)
        .replace("kKGVoZuHWzqVoZuH", "someone-else");
    let time = r#""time":1554466347"#;
    let account = r#""account":"someone-else""#;
    let twice = |body: &str, member: &str| {
        assert!(body.contains(member));
        body.replacen(member, &format!("{member},{member}"), 1)
    };
    let unread = |body: &str| body.replacen('{', r#"{"new":1,"new":1,"#, 1);
    let two_data = |body: &str| body.replacen(r#""data":"#, r#""data":{},"data":"#, 1);
    // `data.time` is where an event of another type has it: no way round the repeat.
    let beside = old.replacen(r#""data":{"#, r#""data":{"time":1554466347,"#, 1);
    let in_the_item = beside.replacen(r#""id":"#, r#""time":1554466347,"id":"#, 1);
    for (body, goes) in [
        (old.clone(), Goes::Stale),
        (twice(&old, time), Goes::ToTheHandler),
        (in_the_item, Goes::ToTheHandler),
        (two_data(&old), Goes::ToTheHandler),
        (unread(&old), Goes::Stale),
        (twice(&old, r#""mcc":7997"#), Goes::Stale),
        (other.clone(), Goes::OtherAccount),
        (twice(&other, account), Goes::ToTheHandler),
        (two_data(&other), Goes::ToTheHandler),
        (unread(&other), Goes::OtherAccount),
        (twice(&other, r#""mcc":7997"#), Goes::OtherAccount),
    ] {
        let delivery = receiver
            .receive(&signed(&key_one(), ID_ONE, &body), body.as_bytes())
            .await
            .unwrap();
        let went = match &delivery {
            Delivery::New(pending) => {
                assert!(
                    matches!(pending.event(), WebhookEvent::Unparsed(_)),
                    "{body}"
                );
                Goes::ToTheHandler
            }
            Delivery::Stale(_) => Goes::Stale,
            Delivery::OtherAccount(_) => Goes::OtherAccount,
            other => panic!("{other:?}: {body}"),
        };
        assert_eq!(went, goes, "{body}");
    }
}
