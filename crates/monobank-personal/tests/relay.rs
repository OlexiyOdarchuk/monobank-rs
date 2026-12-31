//! The relay over HTTP: what a target gets (and that it verifies it with the bank's
//! key), redirects and proxies, replays, the source option. The schedule and the bounds
//! run on tokio's paused clock in `src/webhook/relay/tests.rs`.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "helpers outside #[test] functions: clippy.toml allows them only inside"
)]

use std::io::ErrorKind;
use std::net::TcpListener;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use http::{HeaderMap, HeaderValue, StatusCode};
use k256::ecdsa::signature::Signer as _;
use k256::ecdsa::{Signature, SigningKey};
use monobank_personal::webhook::relay::{Direction, Filter, Source, TargetStatus};
use monobank_personal::webhook::{
    Claim, ClaimToken, Deduper, Delivery, MemoryDeduper, Receiver, WebhookError, WebhookEvent,
};
use monobank_personal::{BoxFuture, Error, PublicClient, RetryPolicy, Timestamp};
use wiremock::matchers::{body_json, header, method, path};
use wiremock::{Mock, MockServer, Request, ResponseTemplate};

const ID_ONE: &str = "2626ff34473bb66260b930af946fa9641a06bcd4";

/// The bank's key in these tests: the bytes 1..=32, as in `tests/webhook.rs`.
fn key_one() -> SigningKey {
    SigningKey::from_slice(&(1..=32).collect::<Vec<u8>>()).unwrap()
}

/// The account of the events below: the relayed one.
const ACCOUNT: &str = "kKGVoZuHWzqVoZuH";

/// A transaction of now, as the bank writes it: one line, its own spacing.
fn body(id: &str, amount: i64) -> String {
    body_at(id, amount, Timestamp::now().as_second())
}

fn body_at(id: &str, amount: i64, time: i64) -> String {
    format!(
        r#"{{"type":"StatementItem","data":{{"account":"kKGVoZuHWzqVoZuH","statementItem":{{"id":"{id}","time":{time},"description":"Покупка щастя","mcc":7997,"originalMcc":7997,"hold":false,"amount":{amount},"operationAmount":{amount},"currencyCode":980,"commissionRate":0,"cashbackAmount":19000,"balance":10050000,"comment":"За каву"}}}}}}"#
    )
}

/// The bank's headers for `body`: `X-Sign` (raw `r||s`, base64) and `X-Key-Id`.
fn signed(body: &str) -> HeaderMap {
    let signature: Signature = key_one().sign(body.as_bytes());
    let mut headers = HeaderMap::new();
    headers.insert(
        "x-sign",
        HeaderValue::from_str(&STANDARD.encode(signature.to_bytes())).unwrap(),
    );
    headers.insert("x-key-id", HeaderValue::from_static(ID_ONE));
    headers.insert("content-type", HeaderValue::from_static("application/json"));
    headers
}

/// A fake bank whose `/bank/sync` serves [`key_one`].
async fn bank() -> MockServer {
    let server = MockServer::start().await;
    let point = key_one().verifying_key().to_sec1_point(false);
    Mock::given(method("GET"))
        .and(path("/bank/sync"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "serverKeyId": ID_ONE,
            "serverPubKey": STANDARD.encode(point.as_bytes()),
            "serverTimeMsec": 1_755_509_467_397_i64,
        })))
        .mount(&server)
        .await;
    server
}

fn key_client(bank: &MockServer) -> PublicClient {
    PublicClient::builder()
        .base_url(bank.uri())
        .retry(RetryPolicy::none())
        .build()
        .unwrap()
}

/// A target that answers `status` to every POST.
async fn target(status: u16) -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(status))
        .mount(&server)
        .await;
    server
}

async fn posts(server: &MockServer) -> Vec<Request> {
    server.received_requests().await.unwrap()
}

/// Waits until the relay's first target is done with what it was given (nothing
/// queued or in flight), at most 5 s.
async fn settled(receiver: &Receiver) -> TargetStatus {
    for _ in 0..500 {
        let status = receiver.relay().targets().remove(0);
        if status.queued == 0 && status.in_flight == 0 && status.delivered + status.dropped > 0 {
            return status;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    receiver.relay().targets().remove(0)
}

async fn ok(_: WebhookEvent) -> Result<(), std::convert::Infallible> {
    Ok(())
}

#[tokio::test]
async fn a_target_gets_the_banks_request_byte_for_byte_and_verifies_it() {
    let bank = bank().await;
    let target = target(200).await;
    let relay = Receiver::builder()
        .relay_accounts([ACCOUNT])
        .key_client(key_client(&bank))
        .relay_to(
            format!("{}/hook/s3cret?x=1", target.uri()),
            Filter::default(),
        )
        .build()
        .unwrap();

    let body = body("tx1", -95_000);
    let headers = signed(&body);
    relay.handle(&headers, body.as_bytes(), ok).await.unwrap();
    assert_eq!(settled(&relay).await.delivered, 1);

    let requests = posts(&target).await;
    let [request] = requests.as_slice() else {
        panic!("one delivery: {requests:?}");
    };
    assert_eq!(request.url.path(), "/hook/s3cret");
    assert_eq!(request.url.query(), Some("x=1"));
    assert_eq!(
        request.body,
        body.as_bytes(),
        "the body as the bank sent it"
    );
    let got = |name: &str| {
        request
            .headers
            .get(name)
            .map(|v| v.to_str().unwrap().to_owned())
    };
    assert_eq!(
        got("x-sign"),
        Some(headers["x-sign"].to_str().unwrap().to_owned())
    );
    assert_eq!(got("x-key-id").as_deref(), Some(ID_ONE));
    assert_eq!(got("x-mono-relay-hops").as_deref(), Some("1"));
    assert_eq!(got("content-type").as_deref(), Some("application/json"));
    assert_eq!(
        got("user-agent"),
        Some(format!("monobank-relay/{}", env!("CARGO_PKG_VERSION")))
    );
    // Nothing else of ours; reqwest adds `accept: */*`, and HTTP needs the rest.
    let mut names: Vec<&str> = request
        .headers
        .keys()
        .map(http::HeaderName::as_str)
        .collect();
    names.sort_unstable();
    assert_eq!(
        names,
        [
            "accept",
            "content-length",
            "content-type",
            "host",
            "user-agent",
            "x-key-id",
            "x-mono-relay-hops",
            "x-sign"
        ]
    );

    // The target, a receiver of its own, checks the event with the bank's key, as if
    // the bank had sent it; the relay supplies nothing it has to trust.
    let downstream = Receiver::builder()
        .key_client(key_client(&bank))
        .build()
        .unwrap();
    let seen = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&seen);
    downstream
        .handle(&request.headers, &request.body, |event| async move {
            assert_eq!(
                event.as_statement_item().unwrap().statement_item.amount,
                -95_000
            );
            counter.fetch_add(1, Ordering::SeqCst);
            Ok::<_, std::convert::Infallible>(())
        })
        .await
        .unwrap();
    assert_eq!(seen.load(Ordering::SeqCst), 1);

    // A relay that changed one byte would be caught.
    let mut tampered = request.body.clone();
    tampered[request.body.len() - 3] = b' ';
    let err = downstream
        .handle(&request.headers, &tampered, ok)
        .await
        .unwrap_err();
    assert_eq!(err.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn forged_duplicate_and_unwanted_events_are_not_relayed() {
    let bank = bank().await;
    let target = target(200).await;
    let relay = Receiver::builder()
        .relay_accounts([ACCOUNT])
        .key_client(key_client(&bank))
        .relay_to(target.uri(), Filter::default().direction(Direction::Credit))
        .build()
        .unwrap();

    // Forged: signed for another body.
    let credit = body("in", 500);
    let err = relay
        .handle(&signed(&body("other", 500)), credit.as_bytes(), ok)
        .await
        .unwrap_err();
    assert_eq!(err.status(), StatusCode::UNAUTHORIZED);
    // A debit the filter does not want.
    let debit = body("out", -500);
    relay
        .handle(&signed(&debit), debit.as_bytes(), ok)
        .await
        .unwrap();
    // The credit, twice.
    for _ in 0..2 {
        relay
            .handle(&signed(&credit), credit.as_bytes(), ok)
            .await
            .unwrap();
    }
    assert_eq!(settled(&relay).await.delivered, 1);
    assert_eq!(posts(&target).await.len(), 1);
}

#[tokio::test]
async fn a_redelivery_after_a_failed_handler_is_processed_but_not_relayed_again() {
    let bank = bank().await;
    let target = target(200).await;
    let relay = Receiver::builder()
        .relay_accounts([ACCOUNT])
        .key_client(key_client(&bank))
        .relay_to(target.uri(), Filter::default())
        .build()
        .unwrap();
    let body = body("tx1", -100);
    let headers = signed(&body);

    // `handle`: the handler fails, the bank delivers again, the handler runs again.
    let err = relay
        .handle(&headers, body.as_bytes(), |_| async {
            Err::<(), _>("database down")
        })
        .await
        .unwrap_err();
    assert_eq!(err.status(), StatusCode::INTERNAL_SERVER_ERROR);
    let runs = AtomicUsize::new(0);
    relay
        .handle(&headers, body.as_bytes(), |_| async {
            runs.fetch_add(1, Ordering::SeqCst);
            Ok::<_, std::convert::Infallible>(())
        })
        .await
        .unwrap();
    assert_eq!(runs.load(Ordering::SeqCst), 1);

    // `receive` + `release`: the same.
    let body2 = self::body("tx2", -100);
    let headers2 = signed(&body2);
    let Delivery::New(pending) = relay.receive(&headers2, body2.as_bytes()).await.unwrap() else {
        panic!("new");
    };
    pending.release().await.unwrap();
    let Delivery::New(pending) = relay.receive(&headers2, body2.as_bytes()).await.unwrap() else {
        panic!("released, so new again");
    };
    pending.confirm().await;

    assert_eq!(settled(&relay).await.delivered, 2);
    assert_eq!(posts(&target).await.len(), 2, "one per event");
}

#[tokio::test]
async fn hops_count_up_and_stop_relaying_at_four() {
    let bank = bank().await;
    let target = target(200).await;
    let relay = Receiver::builder()
        .relay_accounts([ACCOUNT])
        .key_client(key_client(&bank))
        .relay_to(target.uri(), Filter::default())
        .build()
        .unwrap();
    let body3 = body("three", -100);
    let mut headers = signed(&body3);
    headers.insert("x-mono-relay-hops", HeaderValue::from_static("3"));
    relay.handle(&headers, body3.as_bytes(), ok).await.unwrap();

    let body4 = body("four", -100);
    let mut headers = signed(&body4);
    headers.insert("x-mono-relay-hops", HeaderValue::from_static("4"));
    let runs = AtomicUsize::new(0);
    relay
        .handle(&headers, body4.as_bytes(), |_| async {
            runs.fetch_add(1, Ordering::SeqCst);
            Ok::<_, std::convert::Infallible>(())
        })
        .await
        .unwrap();
    assert_eq!(runs.load(Ordering::SeqCst), 1, "processed here");

    assert_eq!(settled(&relay).await.delivered, 1);
    let requests = posts(&target).await;
    assert_eq!(requests.len(), 1, "not relayed at the limit");
    assert_eq!(requests[0].headers["x-mono-relay-hops"], "4");
}

#[tokio::test]
async fn an_old_event_is_answered_200_and_neither_processed_nor_relayed() {
    let bank = bank().await;
    let target = target(200).await;
    let relay = Receiver::builder()
        .relay_accounts([ACCOUNT])
        .key_client(key_client(&bank))
        .relay_to(target.uri(), Filter::default())
        .build()
        .unwrap();
    let day_and_a_bit = Timestamp::now().as_second() - 24 * 3600 - 60;
    let old = body_at("old", -100, day_and_a_bit);
    let runs = AtomicUsize::new(0);
    relay
        .handle(&signed(&old), old.as_bytes(), |_| async {
            runs.fetch_add(1, Ordering::SeqCst);
            Ok::<_, std::convert::Infallible>(())
        })
        .await
        .unwrap();
    assert!(
        relay
            .receive(&signed(&old), old.as_bytes())
            .await
            .unwrap()
            .is_stale()
    );
    assert_eq!(runs.load(Ordering::SeqCst), 0);
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(posts(&target).await.is_empty());

    // Without a relay there is no age check unless it is set.
    let plain = Receiver::builder()
        .key_client(key_client(&bank))
        .build()
        .unwrap();
    assert!(
        !plain
            .receive(&signed(&old), old.as_bytes())
            .await
            .unwrap()
            .is_stale()
    );
    let strict = Receiver::builder()
        .key_client(key_client(&bank))
        .max_event_age(Duration::from_secs(3600))
        .build()
        .unwrap();
    let Delivery::Stale(stale) = strict.receive(&signed(&old), old.as_bytes()).await.unwrap()
    else {
        panic!("stale");
    };
    assert_eq!(
        stale.as_statement_item().unwrap().statement_item.amount,
        -100
    );

    // A type the SDK does not know yet is checked by the time it carries, if any.
    let unknown_old =
        format!(r#"{{"type":"AccountUpdate","data":{{"id":"u1","time":{day_and_a_bit}}}}}"#);
    assert!(
        strict
            .receive(&signed(&unknown_old), unknown_old.as_bytes())
            .await
            .unwrap()
            .is_stale()
    );
    let unknown_fresh = r#"{"type":"AccountUpdate","data":{"id":"u2"}}"#;
    assert!(matches!(
        strict
            .receive(&signed(unknown_fresh), unknown_fresh.as_bytes())
            .await
            .unwrap(),
        Delivery::New(_)
    ));
}

#[tokio::test]
async fn an_event_the_sdk_cannot_parse_still_reaches_the_targets_whose_filter_matches_its_body() {
    let bank = bank().await;
    let accounts = target(200).await;
    let min_amount = target(200).await;
    let receiver = Receiver::builder()
        .relay_accounts([ACCOUNT])
        .key_client(key_client(&bank))
        .relay_to(accounts.uri(), Filter::default().accounts([ACCOUNT]))
        .relay_to(min_amount.uri(), Filter::default().min_amount(1))
        .build()
        .unwrap();
    // A fractional amount: the SDK's `StatementItem` cannot hold it.
    let float = body("f1", -100).replace(r#""amount":-100"#, r#""amount":-100.5"#);
    let runs = AtomicUsize::new(0);
    // The handler gets it as `Unparsed`, once; the bank gets 200, and a redelivery is a
    // duplicate, relayed once too.
    for _ in 0..3 {
        receiver
            .handle(&signed(&float), float.as_bytes(), |event| {
                assert!(matches!(event, WebhookEvent::Unparsed(_)), "{event:?}");
                runs.fetch_add(1, Ordering::SeqCst);
                async { Ok::<_, std::convert::Infallible>(()) }
            })
            .await
            .unwrap();
    }
    assert_eq!(runs.load(Ordering::SeqCst), 1);
    assert_eq!(settled(&receiver).await.delivered, 1);
    let relayed = posts(&accounts).await;
    assert_eq!(relayed.len(), 1, "once, whatever the redeliveries");
    assert_eq!(relayed[0].body, float.as_bytes());
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(posts(&min_amount).await.is_empty());

    // Forged, or too old: still never relayed.
    let other = body("f2", -100).replace(r#""amount":-100"#, r#""amount":-100.5"#);
    let err = receiver
        .handle(&signed(&float), other.as_bytes(), ok)
        .await
        .unwrap_err();
    assert_eq!(err.status(), StatusCode::UNAUTHORIZED);
    let old = body_at("f3", -100, Timestamp::now().as_second() - 24 * 3600 - 60)
        .replace(r#""amount":-100"#, r#""amount":-100.5"#);
    receiver
        .handle(&signed(&old), old.as_bytes(), |_| async {
            runs.fetch_add(1, Ordering::SeqCst);
            Ok::<_, std::convert::Infallible>(())
        })
        .await
        .unwrap();
    assert_eq!(
        runs.load(Ordering::SeqCst),
        1,
        "an old event is not handled"
    );
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(posts(&accounts).await.len(), 1);
}

/// The handler gets it as `Unparsed`, the relay passes on the bank's bytes.
#[tokio::test]
async fn a_body_with_a_repeated_key_is_relayed_byte_for_byte() {
    let bank = bank().await;
    let target = target(200).await;
    let receiver = Receiver::builder()
        .relay_accounts([ACCOUNT])
        .key_client(key_client(&bank))
        .relay_to(target.uri(), Filter::default().accounts([ACCOUNT]))
        .build()
        .unwrap();
    let body = body("r1", -100).replacen('{', r#"{ "new" : 1, "new" :2,"#, 1);
    receiver
        .handle(&signed(&body), body.as_bytes(), |event| async move {
            assert!(matches!(event, WebhookEvent::Unparsed(_)), "{event:?}");
            Ok::<_, std::convert::Infallible>(())
        })
        .await
        .unwrap();
    assert_eq!(settled(&receiver).await.delivered, 1);
    let relayed = posts(&target).await;
    assert_eq!(relayed.len(), 1);
    assert_eq!(relayed[0].body, body.as_bytes());
    assert_eq!(relayed[0].headers["x-sign"], signed(&body)["x-sign"]);
}

/// A relay record whose claim takes 200 ms, to put `shutdown` in the middle of a
/// delivery.
struct SlowRecord(MemoryDeduper);

impl Deduper for SlowRecord {
    fn claim<'a>(
        &'a self,
        key: &'a str,
        lease: Duration,
    ) -> BoxFuture<'a, monobank_personal::Result<Claim>> {
        Box::pin(async move {
            tokio::time::sleep(Duration::from_millis(200)).await;
            self.0.claim(key, lease).await
        })
    }

    fn confirm<'a>(&'a self, key: &'a str) -> BoxFuture<'a, monobank_personal::Result<()>> {
        self.0.confirm(key)
    }

    fn release<'a>(
        &'a self,
        key: &'a str,
        token: &'a ClaimToken,
    ) -> BoxFuture<'a, monobank_personal::Result<()>> {
        self.0.release(key, token)
    }
}

#[tokio::test]
async fn shutdown_in_the_middle_of_a_delivery_loses_nothing_silently() {
    let bank = bank().await;
    let target = target(200).await;
    let receiver = Receiver::builder()
        .relay_accounts([ACCOUNT])
        .key_client(key_client(&bank))
        .relay_to(target.uri(), Filter::default())
        .relay_record(SlowRecord(MemoryDeduper::new()))
        .build()
        .unwrap();
    let body = body("tx1", -100);
    let handling = {
        let receiver = receiver.clone();
        let body = body.clone();
        tokio::spawn(async move { receiver.handle(&signed(&body), body.as_bytes(), ok).await })
    };
    // Let the delivery fetch the key and reach the record's claim.
    for _ in 0..200 {
        if !posts(&bank).await.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    tokio::time::sleep(Duration::from_millis(50)).await;
    receiver.relay().shutdown(Duration::from_secs(5)).await;
    let status = receiver.relay().targets().remove(0);
    match handling.await.unwrap() {
        // Queued before shutdown took the queues: delivered by the time it returned.
        Ok(()) => {
            assert_eq!((status.delivered, status.dropped), (1, 0));
            assert_eq!(posts(&target).await.len(), 1);
        }
        // Refused: the bank delivers again later.
        Err(err) => {
            assert_eq!(err.status(), StatusCode::SERVICE_UNAVAILABLE);
            assert_eq!(status.delivered + status.dropped, 0);
        }
    }
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(posts(&target).await.len() <= 1);
    assert_eq!(receiver.relay().targets()[0].in_flight, 0);
}

#[tokio::test]
async fn redirects_are_not_followed_nor_retried() {
    let bank = bank().await;
    let elsewhere = target(200).await;
    let redirecting = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(
            ResponseTemplate::new(307).insert_header("location", format!("{}/x", elsewhere.uri())),
        )
        .mount(&redirecting)
        .await;
    let relay = Receiver::builder()
        .relay_accounts([ACCOUNT])
        .key_client(key_client(&bank))
        .relay_to(redirecting.uri(), Filter::default())
        .build()
        .unwrap();
    let body = body("tx1", -100);
    relay
        .handle(&signed(&body), body.as_bytes(), ok)
        .await
        .unwrap();
    assert_eq!(settled(&relay).await.dropped, 1);
    assert_eq!(posts(&redirecting).await.len(), 1);
    assert!(posts(&elsewhere).await.is_empty());
}

#[tokio::test]
async fn after_shutdown_every_delivery_is_answered_503() {
    let bank = bank().await;
    let target = target(200).await;
    let relay = Receiver::builder()
        .relay_accounts([ACCOUNT])
        .key_client(key_client(&bank))
        .relay_to(target.uri(), Filter::default())
        .build()
        .unwrap();
    let body = body("tx1", -100);
    relay
        .handle(&signed(&body), body.as_bytes(), ok)
        .await
        .unwrap();
    relay.relay().shutdown(Duration::from_secs(5)).await;
    assert_eq!(relay.relay().targets()[0].delivered, 1, "drained");

    let next = self::body("tx2", -100);
    let err = relay
        .handle(&signed(&next), next.as_bytes(), ok)
        .await
        .unwrap_err();
    assert!(matches!(err, WebhookError::ShuttingDown), "{err:?}");
    assert_eq!(err.status(), StatusCode::SERVICE_UNAVAILABLE);
}

#[tokio::test]
async fn the_key_comes_from_the_bank_even_when_registering_with_a_relay() {
    let bank = bank().await;
    let relay_api = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/personal/webhook"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&relay_api)
        .await;
    let receiver = Receiver::builder()
        .key_client(key_client(&bank))
        .source(Source::Relay {
            api_url: relay_api.uri(),
            key: "mrk_abcdefghij_secret".into(),
        })
        .build()
        .unwrap();
    let body = body("tx1", -100);
    receiver
        .handle(&signed(&body), body.as_bytes(), ok)
        .await
        .unwrap();
    assert_eq!(posts(&bank).await.len(), 1, "/bank/sync at the bank");
    assert!(
        posts(&relay_api).await.is_empty(),
        "nothing asked of the relay"
    );

    // Without `key_client`, the key client is the bank's own host.
    let default = Receiver::builder()
        .source(Source::Relay {
            api_url: relay_api.uri(),
            key: "mrk_abcdefghij_secret".into(),
        })
        .build()
        .unwrap();
    let debug = format!("{default:?}");
    assert!(debug.contains("https://api.monobank.ua"), "{debug}");
    assert!(!debug.contains("mrk_"), "{debug}");
}

#[tokio::test]
async fn register_posts_to_the_source_with_its_key() {
    let relay_api = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/personal/webhook"))
        .and(header("x-token", "mrk_abcdefghij_secret"))
        .and(body_json(
            serde_json::json!({"webHookUrl": "https://me.example/hook"}),
        ))
        .respond_with(ResponseTemplate::new(200))
        .expect(1)
        .mount(&relay_api)
        .await;
    Mock::given(method("POST"))
        .and(path("/personal/webhook"))
        .and(body_json(serde_json::json!({
            "webHookUrl": "https://me.example/jar",
            "filter": {"accounts": ["jar"], "direction": "credit"},
        })))
        .respond_with(ResponseTemplate::new(200))
        .expect(1)
        .mount(&relay_api)
        .await;
    let receiver = Receiver::builder()
        .source(Source::Relay {
            api_url: relay_api.uri(),
            key: "mrk_abcdefghij_secret".into(),
        })
        .build()
        .unwrap();
    receiver.register("https://me.example/hook").await.unwrap();
    receiver
        .register_filtered(
            "https://me.example/jar",
            &Filter::default()
                .accounts(["jar"])
                .direction(Direction::Credit),
        )
        .await
        .unwrap();

    // A relay's refusal comes back as the bank's would.
    let refusing = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(403).set_body_json(
            serde_json::json!({"errCode": "OUT_OF_SCOPE", "errText": "outside the key's scope"}),
        ))
        .mount(&refusing)
        .await;
    let receiver = Receiver::builder()
        .source(Source::Relay {
            api_url: refusing.uri(),
            key: "mrk_abcdefghij_secret".into(),
        })
        .build()
        .unwrap();
    let err = receiver
        .register("https://me.example/hook")
        .await
        .unwrap_err();
    assert_eq!(err.api_error().map(|e| e.status().as_u16()), Some(403));

    // With the bank: no filter; with no source: nothing to register with.
    let bank_source = Receiver::builder()
        .source(Source::Bank(monobank_personal::Client::new("token")))
        .build()
        .unwrap();
    let err = bank_source
        .register_filtered("https://me.example/hook", &Filter::default())
        .await
        .unwrap_err();
    assert!(matches!(err, Error::InvalidRequest(_)), "{err:?}");
    let err = Receiver::new()
        .register("https://me.example/hook")
        .await
        .unwrap_err();
    assert!(matches!(err, Error::InvalidRequest(_)), "{err:?}");
}

#[test]
fn build_checks_targets_and_masks_them() {
    let bad = [
        "ftp://t.example/",
        "https://user:pw@t.example/",
        "https://t.example/#x",
        "relative/path",
    ];
    for url in bad {
        let err = Receiver::builder()
            .relay_accounts([ACCOUNT])
            .relay_to(url, Filter::default())
            .build()
            .unwrap_err();
        assert!(matches!(err, Error::InvalidRequest(_)), "{url}: {err:?}");
    }
    let err = Receiver::builder()
        .relay_accounts([ACCOUNT])
        .relay_to("http://budget:8080/hook", Filter::default())
        .build()
        .unwrap_err();
    assert!(matches!(err, Error::InsecureUrl(_)), "{err:?}");
    Receiver::builder()
        .relay_accounts([ACCOUNT])
        .relay_to("http://budget:8080/hook", Filter::default())
        .allow_insecure_relay_targets(true)
        .build()
        .unwrap();
    let err = Receiver::builder()
        .relay_accounts([ACCOUNT])
        .relay_to(
            "https://t.example/",
            Filter::default().mcc_range(5814u16, 5811u16),
        )
        .build()
        .unwrap_err();
    assert!(matches!(err, Error::InvalidRequest(_)), "{err:?}");

    let receiver = Receiver::builder()
        .relay_accounts([ACCOUNT])
        .relay_to("https://t.example/S3CRET?token=ABC", Filter::default())
        .relay_to_with("https://u.example/P4TH", |_| true)
        .build()
        .unwrap();
    let debug = format!("{receiver:?}");
    // In capitals, which the random ids of the targets never have.
    for secret in ["S3CRET", "ABC", "P4TH"] {
        assert!(!debug.contains(secret), "{debug}");
    }
    assert!(debug.contains("https://t.example"), "{debug}");
}

/// The proxies of the environment are never used: run in a child process with
/// `HTTP_PROXY` and `HTTPS_PROXY` pointing at a listener of this test, which must see
/// exactly one connection, the one of a plain reqwest client in the child.
#[test]
fn environment_proxies_are_not_used() {
    let proxy = TcpListener::bind("127.0.0.1:0").unwrap();
    proxy.set_nonblocking(true).unwrap();
    let address = format!("http://{}", proxy.local_addr().unwrap());
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "proxy_child", "--ignored", "--test-threads=1"])
        .env("MONO_RELAY_PROXY_CHILD", "1")
        .env("HTTP_PROXY", &address)
        .env("HTTPS_PROXY", &address)
        .env("http_proxy", &address)
        .env("https_proxy", &address)
        .env("ALL_PROXY", &address)
        // The fake bank on this machine is reached directly; the target is not.
        .env("NO_PROXY", "127.0.0.1,localhost")
        .env("no_proxy", "127.0.0.1,localhost")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stdout)
    );
    let mut connections = 0;
    loop {
        match proxy.accept() {
            Ok(_) => connections += 1,
            Err(e) if e.kind() == ErrorKind::WouldBlock => break,
            Err(e) => panic!("{e}"),
        }
    }
    assert_eq!(
        connections, 1,
        "only the plain client went through the proxy"
    );
}

#[tokio::test]
#[ignore = "run by environment_proxies_are_not_used, with the proxy variables set"]
async fn proxy_child() {
    if std::env::var_os("MONO_RELAY_PROXY_CHILD").is_none() {
        return;
    }
    // A target that is not this machine (TEST-NET-1): with a proxy the client would
    // connect to the proxy at once.
    let target = "http://192.0.2.1:9/hook";
    // The control: a plain client does use the proxy.
    let plain = reqwest_client();
    let _ = tokio::time::timeout(Duration::from_millis(500), plain.get(target).send()).await;

    let bank = bank().await;
    let relay = Receiver::builder()
        .relay_accounts([ACCOUNT])
        .key_client(key_client(&bank))
        .relay_to(target, Filter::default())
        .allow_insecure_relay_targets(true)
        .build()
        .unwrap();
    let body = body("tx1", -100);
    relay
        .handle(&signed(&body), body.as_bytes(), ok)
        .await
        .unwrap();
    // Long enough for the relay to have connected to a proxy, had it used one.
    tokio::time::sleep(Duration::from_millis(500)).await;
}

fn reqwest_client() -> reqwest::Client {
    reqwest::Client::new()
}

/// A bank that also answers client-info with one account and one jar.
async fn bank_with_client_info() -> MockServer {
    let server = bank().await;
    Mock::given(method("GET"))
        .and(path("/personal/client-info"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "clientId": "c1",
            "name": "N",
            "permissions": "psfj",
            "accounts": [{
                "id": ACCOUNT, "sendId": "s", "balance": 0, "creditLimit": 0,
                "type": "black", "currencyCode": 980, "cashbackType": "UAH",
                "maskedPan": [], "iban": "UA733220010000026201234567890"
            }],
            "jars": [{
                "id": "jar-1", "sendId": "s", "title": "t", "description": "d",
                "currencyCode": 980, "balance": 0, "goal": 0
            }],
            "managedClients": [{
                "clientId": "m1", "name": "M",
                "accounts": [{
                    "id": "managed-1", "balance": 0, "creditLimit": 0, "type": "fop",
                    "currencyCode": 980, "iban": "UA733220010000026201234567891"
                }]
            }]
        })))
        .mount(&server)
        .await;
    server
}

fn body_of(account: &str, id: &str) -> String {
    body(id, -100).replace(ACCOUNT, account)
}

async fn client_info_calls(bank: &MockServer) -> usize {
    posts(bank)
        .await
        .iter()
        .filter(|r| r.url.path() == "/personal/client-info")
        .count()
}

#[tokio::test]
async fn only_the_owners_accounts_and_listed_ones_are_relayed() {
    let bank = bank_with_client_info().await;
    let target = target(200).await;
    let client = monobank_personal::Client::builder("token")
        .base_url(bank.uri())
        .retry(RetryPolicy::none())
        .build()
        .unwrap();
    let receiver = Receiver::builder()
        .key_client(key_client(&bank))
        .source(Source::Bank(client))
        .relay_accounts(["shared-card"])
        .relay_to(target.uri(), Filter::default())
        .build()
        .unwrap();
    let runs = Arc::new(AtomicUsize::new(0));
    let handler = |runs: Arc<AtomicUsize>| {
        move |_: WebhookEvent| async move {
            runs.fetch_add(1, Ordering::SeqCst);
            Ok::<_, std::convert::Infallible>(())
        }
    };
    // The owner's account and jar from client-info, and the listed shared card: relayed.
    // A managed client's account, a stranger's card, and an unknown event type: 200
    // and processed here, but not relayed.
    let cases = [
        (body_of(ACCOUNT, "t1"), true),
        (body_of("jar-1", "t2"), true),
        (body_of("shared-card", "t3"), true),
        (body_of("managed-1", "t4"), false),
        (body_of("someone-else", "t5"), false),
        (
            r#"{"type":"AccountUpdate","data":{"id":"u1"}}"#.to_owned(),
            false,
        ),
    ];
    for (body, _) in &cases {
        receiver
            .handle(&signed(body), body.as_bytes(), handler(Arc::clone(&runs)))
            .await
            .unwrap();
    }
    assert_eq!(runs.load(Ordering::SeqCst), cases.len());
    settled(&receiver).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    let relayed: Vec<Vec<u8>> = posts(&target).await.into_iter().map(|r| r.body).collect();
    for (body, wanted) in &cases {
        assert_eq!(
            relayed.contains(&body.as_bytes().to_vec()),
            *wanted,
            "{body}"
        );
    }
    // One read of client-info: the bank allows one a minute, so the strangers' events
    // after it did not read it again.
    assert_eq!(client_info_calls(&bank).await, 1);
}

#[tokio::test]
async fn an_event_without_a_readable_account_reads_no_client_info() {
    let bank = bank_with_client_info().await;
    let target = target(200).await;
    let client = monobank_personal::Client::builder("token")
        .base_url(bank.uri())
        .retry(RetryPolicy::none())
        .build()
        .unwrap();
    let receiver = Receiver::builder()
        .key_client(key_client(&bank))
        .source(Source::Bank(client))
        .relay_to(target.uri(), Filter::default())
        .build()
        .unwrap();
    let with_account =
        |account: &str| body("a1", -100).replace(r#""account":"kKGVoZuHWzqVoZuH""#, account);
    // Missing, a number, `null`, a number serde_json cannot hold: the SDK cannot parse
    // these, and the relay has no account to look up.
    for account in [
        r#""x":1"#,
        r#""account":42"#,
        r#""account":null"#,
        r#""account":1e400"#,
    ] {
        let body = with_account(account);
        receiver
            .handle(&signed(&body), body.as_bytes(), ok)
            .await
            .unwrap();
    }
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(client_info_calls(&bank).await, 0);
    assert!(posts(&target).await.is_empty());
}

#[tokio::test]
async fn relay_targets_need_an_account_set_or_any_account() {
    let bank = bank().await;
    let target = target(200).await;
    let err = Receiver::builder()
        .key_client(key_client(&bank))
        .relay_to(target.uri(), Filter::default())
        .build()
        .unwrap_err();
    assert!(err.to_string().contains("relay_any_account"), "{err}");

    let receiver = Receiver::builder()
        .key_client(key_client(&bank))
        .relay_any_account()
        .relay_to(target.uri(), Filter::default())
        .build()
        .unwrap();
    let stranger = body_of("someone-else", "t1");
    receiver
        .handle(&signed(&stranger), stranger.as_bytes(), ok)
        .await
        .unwrap();
    assert_eq!(settled(&receiver).await.delivered, 1);
}
