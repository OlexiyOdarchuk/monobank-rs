//! The relay in process: filters, hops, the record, the schedule on tokio's paused
//! clock, the bounds, shutdown. The HTTP side is in `tests/relay.rs`.

mod owner;

use std::pin::pin;
use std::sync::Mutex as StdMutex;
use std::sync::atomic::AtomicUsize;
use std::task::{Context, Poll, Waker};

use http::StatusCode;
use monobank_core::webhook::{ClaimToken, MemoryDeduper};
use monobank_types::{Category, Currency, Mcc};
use proptest::prelude::*;
use tokio::sync::Semaphore;

use super::deliver::{Failure, Outcome};
use super::*;
use crate::client_info::AccountId;
use crate::webhook::parse;

const LEASE: Duration = monobank_core::webhook::DEFAULT_LEASE;

/// The body of a `StatementItem` event with the fields filters read.
fn body_with(account: &str, id: &str, amount: i64, currency: u16, mcc: u16, hold: bool) -> String {
    format!(
        r#"{{"type":"StatementItem","data":{{"account":"{account}","statementItem":{{"id":"{id}","time":1554466347,"description":"","mcc":{mcc},"originalMcc":{mcc},"hold":{hold},"amount":{amount},"operationAmount":{amount},"currencyCode":{currency},"commissionRate":0,"cashbackAmount":0,"balance":0}}}}}}"#
    )
}

/// The event of [`body_with`].
fn event_with(
    account: &str,
    id: &str,
    amount: i64,
    currency: u16,
    mcc: u16,
    hold: bool,
) -> WebhookEvent {
    parse(body_with(account, id, amount, currency, mcc, hold).as_bytes()).unwrap()
}

fn body(id: &str) -> String {
    body_with("acc", id, -100, 980, 5411, false)
}

fn event(id: &str) -> WebhookEvent {
    parse(body(id).as_bytes()).unwrap()
}

const UNKNOWN_BODY: &str = r#"{"type":"AccountUpdate","data":{"x":1}}"#;

fn unknown_event() -> WebhookEvent {
    parse(UNKNOWN_BODY.as_bytes()).unwrap()
}

fn signed_headers() -> HeaderMap {
    let mut headers = HeaderMap::new();
    headers.insert("x-sign", HeaderValue::from_static("c2lnbmF0dXJl"));
    headers.insert("x-key-id", HeaderValue::from_static("key-1"));
    headers
}

/// A fake that records when each attempt started and answers with `answer`.
struct Script {
    starts: StdMutex<Vec<Instant>>,
    hops: StdMutex<Vec<u32>>,
    running: AtomicUsize,
    most: AtomicUsize,
    /// Each attempt takes a permit before answering; `None`: answer at once.
    gate: Option<Arc<Semaphore>>,
    answer: Outcome,
}

impl Script {
    fn new(answer: Outcome) -> Arc<Self> {
        Arc::new(Self {
            starts: StdMutex::new(Vec::new()),
            hops: StdMutex::new(Vec::new()),
            running: AtomicUsize::new(0),
            most: AtomicUsize::new(0),
            gate: None,
            answer,
        })
    }

    fn gated(answer: Outcome, gate: &Arc<Semaphore>) -> Arc<Self> {
        let mut script = Arc::into_inner(Self::new(answer)).unwrap();
        script.gate = Some(Arc::clone(gate));
        Arc::new(script)
    }

    fn sender(self: &Arc<Self>) -> Sender {
        let script = Arc::clone(self);
        Sender::Fake(Arc::new(move |_url, forward| {
            let script = Arc::clone(&script);
            let hops = forward.hops;
            Box::pin(async move {
                script.starts.lock().unwrap().push(Instant::now());
                script.hops.lock().unwrap().push(hops);
                let now = script.running.fetch_add(1, Ordering::SeqCst) + 1;
                script.most.fetch_max(now, Ordering::SeqCst);
                if let Some(gate) = &script.gate {
                    gate.acquire().await.unwrap().forget();
                }
                script.running.fetch_sub(1, Ordering::SeqCst);
                script.answer
            })
        }))
    }

    fn attempts(&self) -> usize {
        self.starts.lock().unwrap().len()
    }
}

fn target(url: &str, filter: Filter) -> Target {
    Target::new(TargetUrl::parse(url, false).unwrap(), Rule::Filter(filter))
}

fn relay(targets: Vec<Target>, script: &Arc<Script>) -> Relay {
    Relay::new(
        targets,
        Some(script.sender()),
        Arc::new(MemoryDeduper::new()),
    )
}

/// Lets the target tasks run: on the paused clock, time moves on only when every
/// task waits.
async fn settle(time: Duration) {
    tokio::time::sleep(time).await;
}

// ---- delivery -------------------------------------------------------------------

#[tokio::test(start_paused = true)]
async fn a_failing_target_is_tried_at_60_and_600_seconds_then_dropped() {
    let script = Script::new(Outcome::Retry(Failure::Status(
        StatusCode::INTERNAL_SERVER_ERROR,
    )));
    let relay = relay(
        vec![target("https://t.example/a", Filter::default())],
        &script,
    );
    let start = Instant::now();
    relay
        .relay(
            &signed_headers(),
            body("tx1").as_bytes(),
            Some(&event("tx1")),
            LEASE,
            Instant::now(),
        )
        .await
        .unwrap();

    settle(Duration::from_secs(59)).await;
    assert_eq!(script.attempts(), 1);
    settle(Duration::from_secs(2_000)).await;

    let starts: Vec<Duration> = script
        .starts
        .lock()
        .unwrap()
        .iter()
        .map(|t| *t - start)
        .collect();
    assert_eq!(
        starts,
        [
            Duration::ZERO,
            Duration::from_secs(60),
            Duration::from_secs(660)
        ]
    );
    let status = &relay.targets()[0];
    assert_eq!((status.dropped, status.delivered, status.queued), (1, 0, 0));
}

#[tokio::test(start_paused = true)]
async fn answers_that_are_not_retried_are_tried_once() {
    for status in [
        StatusCode::BAD_REQUEST,
        StatusCode::NOT_FOUND,
        StatusCode::FOUND,
    ] {
        let script = Script::new(Outcome::Refused(Failure::Status(status)));
        let relay = relay(
            vec![target("https://t.example/a", Filter::default())],
            &script,
        );
        relay
            .relay(
                &signed_headers(),
                body("tx1").as_bytes(),
                Some(&event("tx1")),
                LEASE,
                Instant::now(),
            )
            .await
            .unwrap();
        settle(Duration::from_secs(2_000)).await;
        assert_eq!(script.attempts(), 1, "{status}");
        assert_eq!(relay.targets()[0].dropped, 1);
    }
}

#[test]
fn which_answers_are_retried() {
    use super::deliver::classify;
    for code in [200, 201, 204, 299] {
        let status = StatusCode::from_u16(code).unwrap();
        assert_eq!(classify(status), Outcome::Delivered, "{code}");
    }
    for code in [408, 429, 500, 502, 503, 504, 599] {
        let status = StatusCode::from_u16(code).unwrap();
        assert!(matches!(classify(status), Outcome::Retry(_)), "{code}");
    }
    for code in [100, 301, 302, 307, 400, 401, 403, 404, 410, 413, 422] {
        let status = StatusCode::from_u16(code).unwrap();
        assert!(matches!(classify(status), Outcome::Refused(_)), "{code}");
    }
}

#[tokio::test(start_paused = true)]
async fn at_most_four_deliveries_are_in_flight_per_target() {
    let gate = Arc::new(Semaphore::new(0));
    let script = Script::gated(Outcome::Delivered, &gate);
    let relay = relay(
        vec![target("https://t.example/a", Filter::default())],
        &script,
    );
    for n in 0..10 {
        relay
            .relay(
                &signed_headers(),
                body(&format!("tx{n}")).as_bytes(),
                Some(&event(&format!("tx{n}"))),
                LEASE,
                Instant::now(),
            )
            .await
            .unwrap();
    }
    settle(Duration::from_secs(1)).await;
    let status = &relay.targets()[0];
    assert_eq!((status.in_flight, status.queued), (4, 6));
    assert_eq!(script.most.load(Ordering::SeqCst), 4);

    gate.add_permits(100);
    settle(Duration::from_secs(1)).await;
    let status = &relay.targets()[0];
    assert_eq!(
        (status.delivered, status.in_flight, status.queued),
        (10, 0, 0)
    );
    assert_eq!(script.most.load(Ordering::SeqCst), 4);
}

#[tokio::test(start_paused = true)]
async fn a_full_queue_drops_its_oldest_delivery() {
    let gate = Arc::new(Semaphore::new(0));
    let script = Script::gated(Outcome::Delivered, &gate);
    let relay = relay(
        vec![target("https://t.example/a", Filter::default())],
        &script,
    );
    let runtime = Handle::current();
    let forward = Arc::new(Forward {
        body: b"{}".to_vec(),
        x_sign: HeaderValue::from_static("s"),
        x_key_id: None,
        hops: 1,
    });
    // Four go in flight first, then the queue fills up and five more push out the
    // oldest five.
    for _ in 0..4 {
        relay.enqueue(
            &relay.statics[0].target,
            &forward,
            &runtime,
            &mut Notices::default(),
        );
    }
    settle(Duration::from_secs(1)).await;
    for _ in 0..MAX_QUEUED + 5 {
        relay.enqueue(
            &relay.statics[0].target,
            &forward,
            &runtime,
            &mut Notices::default(),
        );
    }
    let status = &relay.targets()[0];
    assert_eq!(
        (status.queued, status.dropped, status.in_flight),
        (MAX_QUEUED, 5, 4)
    );
}

#[tokio::test(start_paused = true)]
async fn hops_go_up_by_one_and_stop_at_the_limit() {
    let script = Script::new(Outcome::Delivered);
    let relay = relay(
        vec![target("https://t.example/a", Filter::default())],
        &script,
    );
    let cases = [
        (None, Some(1)),
        (Some("0"), Some(1)),
        (Some("3"), Some(4)),
        (Some("4"), None),
        (Some("17"), None),
        (Some("x"), None),
        (Some(""), None),
        (Some("-1"), None),
        (Some("+1"), None),
        (Some(" 1"), None),
        // At most nine digits, leading zeros included, so that every implementation
        // reads the same number.
        (Some("000000003"), Some(4)),
        (Some("999999999"), None),
        (Some("0000000003"), None),
        (Some("99999999999"), None),
    ];
    for (n, (incoming, sent)) in cases.into_iter().enumerate() {
        let mut headers = signed_headers();
        if let Some(value) = incoming {
            headers.insert(HOPS_HEADER, HeaderValue::from_str(value).unwrap());
        }
        let before = script.hops.lock().unwrap().len();
        relay
            .relay(
                &headers,
                body(&format!("tx{n}")).as_bytes(),
                Some(&event(&format!("tx{n}"))),
                LEASE,
                Instant::now(),
            )
            .await
            .unwrap();
        settle(Duration::from_secs(1)).await;
        let hops = script.hops.lock().unwrap();
        assert_eq!(hops.get(before).copied(), sent, "{incoming:?}");
    }

    // Two values are malformed too.
    let mut headers = signed_headers();
    headers.append(HOPS_HEADER, HeaderValue::from_static("1"));
    headers.append(HOPS_HEADER, HeaderValue::from_static("1"));
    assert_eq!(incoming_hops(&headers), None);
}

/// One warning for each event, without its account or content, and nothing in the log of a
/// relay nobody of which wants the event.
#[tokio::test(start_paused = true)]
async fn an_event_not_relayed_for_its_hops_is_logged_once() {
    let script = Script::new(Outcome::Delivered);
    let credit = Filter::default().direction(Direction::Credit);
    let relay = relay(vec![target("https://t.example/a", credit)], &script);
    let lines = deliver::tests::Lines::default();
    let _logs = tracing::subscriber::set_default(lines.clone());
    for (amount, warnings) in [(500, 1), (-500, 0)] {
        let body = body_with("acc-secret", "tx-secret", amount, 980, 5411, false);
        let event = parse(body.as_bytes()).unwrap();
        for hops in ["4", "x", "7"] {
            let mut headers = signed_headers();
            headers.insert(HOPS_HEADER, HeaderValue::from_str(hops).unwrap());
            let (body, event) = (body.as_bytes(), Some(&event));
            relay
                .relay(&headers, body, event, LEASE, Instant::now())
                .await
                .unwrap();
        }
        let lines = std::mem::take(&mut *lines.0.lock().unwrap());
        let warned = lines.iter().filter(|line| line.starts_with("WARN"));
        assert_eq!(warned.count(), warnings, "{lines:?}");
        assert!(!lines.iter().any(|line| line.contains("secret")));
    }
    assert_eq!(script.attempts(), 0);
}

/// An event that was passed on, whose handler failed, comes again with too many hops:
/// nothing is held back, so nothing is said.
#[tokio::test(start_paused = true)]
async fn an_event_already_passed_on_is_not_logged_for_its_hops() {
    let script = Script::new(Outcome::Delivered);
    let relay = relay(
        vec![target("https://t.example/a", Filter::default())],
        &script,
    );
    let lines = deliver::tests::Lines::default();
    let _logs = tracing::subscriber::set_default(lines.clone());
    for hops in ["0", "4"] {
        let mut headers = signed_headers();
        headers.insert(HOPS_HEADER, HeaderValue::from_str(hops).unwrap());
        relay
            .relay(
                &headers,
                body("tx1").as_bytes(),
                Some(&event("tx1")),
                LEASE,
                Instant::now(),
            )
            .await
            .unwrap();
    }
    let lines = lines.0.lock().unwrap().clone();
    assert!(
        !lines.iter().any(|line| line.starts_with("WARN")),
        "{lines:?}"
    );
}

/// Another delivery's claim on the entry of an event held back is a look: the event is kept
/// all the same, and a look that finds one says that nothing was kept.
#[tokio::test(start_paused = true)]
async fn a_look_of_another_delivery_changes_nothing() {
    let script = Script::new(Outcome::Delivered);
    let record = Arc::new(MemoryDeduper::new());
    let relay = Relay::new(
        vec![target("https://t.example/a", Filter::default())],
        Some(script.sender()),
        Arc::<MemoryDeduper>::clone(&record),
    );
    let event = event("tx1");
    let body = body("tx1");
    let entry = format!("relay-hops|{}", event.dedup_key().unwrap());
    let looking = record.claim(&entry, LEASE).await.unwrap();
    assert!(matches!(looking, Claim::Claimed(_)));

    relay
        .relay_skipped(
            &signed_headers(),
            body.as_bytes(),
            &event,
            LEASE,
            Instant::now(),
            &StoreTime::new(Instant::now()),
        )
        .await
        .unwrap();
    assert_eq!(record.len(), 1, "nothing was relayed");

    let mut far = signed_headers();
    far.insert(HOPS_HEADER, HeaderValue::from_static("4"));
    relay
        .relay(&far, body.as_bytes(), Some(&event), LEASE, Instant::now())
        .await
        .unwrap();
    assert_eq!(record.claim(&entry, LEASE).await.unwrap(), Claim::Done);
    assert_eq!(script.attempts(), 0);
}

#[test]
fn a_hop_count_has_at_most_nine_digits() {
    for (value, want) in [
        ("999999999", Some(999_999_999)),
        ("000000001", Some(1)),
        ("1000000000", None),
        ("0000000001", None),
    ] {
        let mut headers = HeaderMap::new();
        headers.insert(HOPS_HEADER, HeaderValue::from_static(value));
        assert_eq!(incoming_hops(&headers), want, "{value}");
    }
}

#[tokio::test(start_paused = true)]
async fn an_empty_key_id_is_not_sent_on() {
    let sent = Arc::new(StdMutex::new(Vec::new()));
    let seen = Arc::clone(&sent);
    let sender = Sender::Fake(Arc::new(move |_url: &TargetUrl, forward: &Forward| {
        seen.lock().unwrap().push(forward.x_key_id.clone());
        Box::pin(async { Outcome::Delivered })
    }));
    let relay = Relay::new(
        vec![target("https://t.example/a", Filter::default())],
        Some(sender),
        Arc::new(MemoryDeduper::new()),
    );
    for (n, value) in ["", "key-1"].into_iter().enumerate() {
        let mut headers = signed_headers();
        headers.insert("x-key-id", HeaderValue::from_static(value));
        let id = format!("tx{n}");
        relay
            .relay(
                &headers,
                body(&id).as_bytes(),
                Some(&event(&id)),
                LEASE,
                Instant::now(),
            )
            .await
            .unwrap();
        settle(Duration::from_secs(1)).await;
    }
    assert_eq!(
        *sent.lock().unwrap(),
        [None, Some(HeaderValue::from_static("key-1"))]
    );
}

#[tokio::test(start_paused = true)]
async fn each_target_gets_what_its_filter_lets_through() {
    let script = Script::new(Outcome::Delivered);
    let relay = Relay::new(
        vec![
            target("https://all.example/", Filter::default()),
            target(
                "https://credit.example/",
                Filter::default().direction(Direction::Credit),
            ),
            Target::new(
                TargetUrl::parse("https://big.example/", false).unwrap(),
                Rule::Predicate(Arc::new(|e: &StatementEvent| {
                    e.statement_item.amount.abs() >= 1000
                })),
            ),
        ],
        Some(script.sender()),
        Arc::new(MemoryDeduper::new()),
    );
    let bodies = [
        body_with("acc", "in", 500, 980, 5411, false),
        body_with("acc", "out", -5000, 980, 5411, false),
        UNKNOWN_BODY.to_owned(),
    ];
    for body in &bodies {
        let event = parse(body.as_bytes()).unwrap();
        relay
            .relay(
                &signed_headers(),
                body.as_bytes(),
                Some(&event),
                LEASE,
                Instant::now(),
            )
            .await
            .unwrap();
    }
    settle(Duration::from_secs(1)).await;
    let delivered: Vec<u64> = relay.targets().iter().map(|t| t.delivered).collect();
    // All three to the empty filter; the credit to the credit filter; the big debit to
    // the predicate, which never gets other types.
    assert_eq!(delivered, [3, 1, 1]);
}

#[tokio::test(start_paused = true)]
async fn an_event_is_queued_once_whatever_the_redeliveries() {
    let script = Script::new(Outcome::Delivered);
    let relay = relay(
        vec![target("https://t.example/a", Filter::default())],
        &script,
    );
    for _ in 0..3 {
        relay
            .relay(
                &signed_headers(),
                body("tx1").as_bytes(),
                Some(&event("tx1")),
                LEASE,
                Instant::now(),
            )
            .await
            .unwrap();
    }
    settle(Duration::from_secs(1)).await;
    assert_eq!(script.attempts(), 1);
    // The record holds the receiver's key with its own prefix.
    assert_eq!(
        Relayed::Event(&event("tx1")).dedup_key().as_deref(),
        Some("relay|acc|tx1")
    );
}

#[tokio::test(start_paused = true)]
async fn an_event_no_target_wants_is_not_recorded() {
    let script = Script::new(Outcome::Delivered);
    let record = Arc::new(MemoryDeduper::new());
    let relay = Relay::new(
        vec![target(
            "https://t.example/a",
            Filter::default().direction(Direction::Credit),
        )],
        Some(script.sender()),
        Arc::<MemoryDeduper>::clone(&record),
    );
    relay
        .relay(
            &signed_headers(),
            body("tx1").as_bytes(),
            Some(&event("tx1")),
            LEASE,
            Instant::now(),
        )
        .await
        .unwrap();
    assert!(record.is_empty());
}

#[tokio::test(start_paused = true)]
async fn shutdown_waits_for_queued_deliveries_up_to_the_timeout() {
    // Delivered at once: shutdown returns as soon as they are sent.
    let script = Script::new(Outcome::Delivered);
    let relay = relay(
        vec![target("https://t.example/a", Filter::default())],
        &script,
    );
    relay
        .relay(
            &signed_headers(),
            body("tx1").as_bytes(),
            Some(&event("tx1")),
            LEASE,
            Instant::now(),
        )
        .await
        .unwrap();
    let start = Instant::now();
    relay.shutdown(Duration::from_secs(10)).await;
    assert!(Instant::now() - start < Duration::from_secs(1));
    assert_eq!(relay.targets()[0].delivered, 1);
    assert!(relay.is_shutting_down());
    let err = relay
        .relay(
            &signed_headers(),
            body("tx2").as_bytes(),
            Some(&event("tx2")),
            LEASE,
            Instant::now(),
        )
        .await
        .unwrap_err();
    assert!(matches!(err, WebhookError::ShuttingDown), "{err:?}");

    // A retry due after the timeout is dropped, and shutdown does not wait for it.
    let script = Script::new(Outcome::Retry(Failure::Timeout));
    let relay = relay_with(&script);
    relay
        .relay(
            &signed_headers(),
            body("tx1").as_bytes(),
            Some(&event("tx1")),
            LEASE,
            Instant::now(),
        )
        .await
        .unwrap();
    settle(Duration::from_secs(1)).await;
    let start = Instant::now();
    relay.shutdown(Duration::from_secs(10)).await;
    assert!(Instant::now() - start < Duration::from_secs(1));
    let status = &relay.targets()[0];
    assert_eq!((status.dropped, status.queued, status.in_flight), (1, 0, 0));
    assert_eq!(script.attempts(), 1);
}

fn relay_with(script: &Arc<Script>) -> Relay {
    relay(
        vec![target("https://t.example/a", Filter::default())],
        script,
    )
}

#[test]
fn a_task_whose_runtime_went_away_is_started_again() {
    // The first attempt never ends; the runtime it runs on is dropped under it.
    let calls = Arc::new(AtomicUsize::new(0));
    let sender = {
        let calls = Arc::clone(&calls);
        Sender::Fake(Arc::new(move |_url, _forward| {
            let n = calls.fetch_add(1, Ordering::SeqCst);
            Box::pin(async move {
                if n == 0 {
                    std::future::pending::<()>().await;
                }
                Outcome::Delivered
            })
        }))
    };
    let relay = Relay::new(
        vec![target("https://t.example/a", Filter::default())],
        Some(sender),
        Arc::new(MemoryDeduper::new()),
    );
    let runtime = || {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
    };
    let first = runtime();
    first.block_on(async {
        relay
            .relay(
                &signed_headers(),
                body("tx1").as_bytes(),
                Some(&event("tx1")),
                LEASE,
                Instant::now(),
            )
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
    });
    drop(first);

    runtime().block_on(async {
        relay
            .relay(
                &signed_headers(),
                body("tx2").as_bytes(),
                Some(&event("tx2")),
                LEASE,
                Instant::now(),
            )
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
    });
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    assert_eq!(relay.targets()[0].delivered, 1);
}

#[test]
fn without_a_runtime_relaying_is_an_error_not_a_panic() {
    let script = Script::new(Outcome::Delivered);
    let relay = relay_with(&script);
    let headers = signed_headers();
    let event = event("tx1");
    let body = body("tx1");
    let mut call = pin!(relay.relay(
        &headers,
        body.as_bytes(),
        Some(&event),
        LEASE,
        Instant::now()
    ));
    let Poll::Ready(result) = call.as_mut().poll(&mut Context::from_waker(Waker::noop())) else {
        panic!("it fails before waiting for anything");
    };
    let err = result.unwrap_err();
    assert_eq!(err.status(), StatusCode::INTERNAL_SERVER_ERROR);
    assert!(matches!(err, WebhookError::Handler(_)), "{err:?}");
}

#[test]
fn a_relay_source_shows_only_its_origin() {
    let source = Source::Relay {
        api_url: "https://relay.example/s3cret/path?token=abc".to_owned(),
        key: "mrk_abcdefghij_secret".into(),
    };
    let debug = format!("{source:?}");
    assert!(debug.contains("https://relay.example/***"), "{debug}");
    for hidden in ["s3cret", "token", "abc", "mrk_"] {
        assert!(!debug.contains(hidden), "{debug}");
    }
    for (api_url, shown) in ODD_URLS {
        let source = Source::Relay {
            api_url: (*api_url).to_owned(),
            key: "k".into(),
        };
        assert_eq!(
            format!("{source:?}"),
            format!("Relay {{ api_url: {shown}, key: \"***\" }}")
        );
    }
}

/// URLs whose parsed host is a part of their path, or that have none: `Debug` shows
/// nothing of them but an app's scheme.
const ODD_URLS: &[(&str, &str)] = &[
    ("not a url s3cret", "***"),
    ("https:/s3cret/x", "***"),
    ("https:///s3cret/x", "***"),
    ("blob:https://h/s3cret", "***"),
    ("myapp://s3cret/x", "myapp://***"),
];

#[test]
fn the_relay_api_and_its_bodies_mask_odd_urls() {
    for (url, shown) in ODD_URLS {
        let api = format!("{:?}", RelayApi::new(*url));
        assert!(
            api.contains(&format!("ingress_url: {shown},")),
            "{url}: {api}"
        );
        assert_eq!(masked_url(url), *shown, "{url}");
    }
    assert_eq!(
        masked_url("https://h.example:8443/s3cret?k=v"),
        "https://h.example:8443/***"
    );
}

#[test]
fn a_target_url_without_two_slashes_is_refused_unquoted() {
    for url in [
        "http:/s3cret/x",
        "http:///s3cret/x",
        "http:s3cret/x",
        "https:/s3cret/v1",
        "https:///s3cret/v1",
        "https:s3cret/x",
        "https:\\s3cret\\x",
    ] {
        for allow in [false, true] {
            let error = TargetUrl::parse(url, allow).unwrap_err();
            assert!(
                matches!(error, Error::InvalidRequest(_)),
                "{url}: {error:?}"
            );
            assert!(!format!("{error} {error:?}").contains("s3cret"), "{url}");
        }
        assert!(TargetUrl::registered(url).is_none(), "{url}");
    }
    for url in [
        "HTTPS://T.example/hook",
        "https://t.example:8443/hook",
        "https://[2001:db8::1]/hook",
        "http://127.0.0.1/hook",
    ] {
        assert!(TargetUrl::parse(url, false).is_ok(), "{url}");
        assert!(TargetUrl::registered(url).is_some(), "{url}");
    }
}

#[test]
fn target_urls_are_checked_and_masked() {
    for bad in [
        "not a url",
        "ftp://t.example/",
        "https://user:pass@t.example/",
        "https://t.example/#part",
        "http://budget:8080/hook",
        // Read by the parser as another URL than the one written.
        "https://t.example/a/../b",
        "https://t.example/a\\b",
        "https://t.example/a b",
        "https://127.1/hook",
    ] {
        assert!(TargetUrl::parse(bad, false).is_err(), "{bad}");
    }
    for good in [
        "https://t.example/s3cret?token=1",
        "http://127.0.0.1:8080/hook",
        "http://localhost/hook",
    ] {
        assert!(TargetUrl::parse(good, false).is_ok(), "{good}");
    }
    assert!(TargetUrl::parse("http://budget:8080/hook", true).is_ok());

    let url = TargetUrl::parse("https://t.example/S3CRET?token=ABC", false).unwrap();
    let debug = format!("{url:?}");
    assert_eq!(debug, "https://t.example/***");
    let relay = Relay::new(
        vec![Target::new(url, Rule::Filter(Filter::default()))],
        None,
        Arc::new(MemoryDeduper::new()),
    );
    let debug = format!("{relay:?}");
    // In capitals, which the random id of a target never has.
    assert!(
        !debug.contains("S3CRET") && !debug.contains("ABC"),
        "{debug}"
    );
}

// ---- filters --------------------------------------------------------------------

fn statement(event: &WebhookEvent) -> &StatementEvent {
    event.as_statement_item().unwrap()
}

#[test]
fn each_field_matches_as_the_protocol_says() {
    let e = event_with("acc", "t", -95_000, 980, 5411, true);
    let yes = [
        Filter::default(),
        Filter::default().accounts(["other", "acc"]),
        Filter::default().direction(Direction::Debit),
        Filter::default().min_amount(95_000).max_amount(95_000),
        Filter::default().currency_codes([Currency::UAH]),
        Filter::default().mcc_codes([5411u16]),
        Filter::default().mcc_range(5400u16, 5499u16),
        Filter::default().categories([Category::Groceries]),
        Filter::default().hold(true),
    ];
    for filter in &yes {
        assert!(filter.matches(&e), "{filter:?}");
    }
    let no = [
        Filter::default().accounts(["other"]),
        Filter::default().direction(Direction::Credit),
        Filter::default().min_amount(95_001),
        Filter::default().max_amount(94_999),
        Filter::default().currency_codes([Currency::USD]),
        Filter::default().mcc_codes([5412u16]),
        Filter::default().mcc_range(5412u16, 5499u16),
        Filter::default().categories([Category::Retail]),
        Filter::default().hold(false),
        // Different fields must all match.
        Filter::default().direction(Direction::Debit).hold(false),
    ];
    for filter in &no {
        assert!(!filter.matches(&e), "{filter:?}");
    }
}

#[test]
fn the_amount_of_i64_min_is_two_to_the_63() {
    let e = event_with("acc", "t", i64::MIN, 980, 5411, false);
    let max = i64::MAX.unsigned_abs();
    assert!(Filter::default().min_amount(max).matches(&e));
    assert!(!Filter::default().max_amount(max).matches(&e));
}

#[test]
fn an_amount_of_zero_has_no_direction() {
    let zero = event_with("acc", "t", 0, 980, 5411, false);
    assert!(
        !Filter::default()
            .direction(Direction::Credit)
            .matches(&zero)
    );
    assert!(!Filter::default().direction(Direction::Debit).matches(&zero));
    assert!(Filter::default().max_amount(0).matches(&zero));
}

#[test]
fn the_currency_is_the_one_on_the_item_and_the_mcc_not_the_original() {
    let body = br#"{"type":"StatementItem","data":{"account":"a","statementItem":{"id":"t","time":1,"mcc":5411,"originalMcc":5812,"hold":false,"amount":-1,"operationAmount":-3,"currencyCode":840,"commissionRate":0,"cashbackAmount":0,"balance":0}}}"#;
    let e = parse(body).unwrap();
    assert!(
        Filter::default()
            .currency_codes([Currency::USD])
            .matches(&e)
    );
    assert!(Filter::default().mcc_codes([5411u16]).matches(&e));
    assert!(!Filter::default().mcc_codes([5812u16]).matches(&e));
    assert!(
        !Filter::default()
            .categories([Category::Restaurants])
            .matches(&e)
    );
}

#[test]
fn other_event_types_match_only_the_empty_filter() {
    let e = unknown_event();
    assert!(Filter::default().matches(&e));
    assert!(Filter::from_json(b"{}").unwrap().matches(&e));
    assert!(!Filter::default().hold(false).matches(&e));
    assert!(!Filter::default().accounts(["acc"]).matches(&e));
}

/// A body like [`body_with`]`("acc", "t", -95000, 980, 5411, false)` with
/// `statementItem`'s keys `amount`, `currencyCode`, `mcc` and `hold` replaced by
/// `fields`.
fn body_with_fields(fields: &str) -> String {
    format!(
        r#"{{"type":"StatementItem","data":{{"account":"acc","statementItem":{{"id":"t","time":1554466347,"description":"","originalMcc":5411,"operationAmount":-95000,"commissionRate":0,"cashbackAmount":0,"balance":0,{fields}}}}}}}"#
    )
}

/// One filter for each kind of key filters test, and the empty one.
fn filter_per_key() -> [(&'static str, Filter); 10] {
    [
        ("empty", Filter::default()),
        ("accounts", Filter::default().accounts(["acc"])),
        ("direction", Filter::default().direction(Direction::Debit)),
        ("minAmount", Filter::default().min_amount(1)),
        ("maxAmount", Filter::default().max_amount(1_000_000)),
        (
            "currencyCodes",
            Filter::default().currency_codes([Currency::UAH]),
        ),
        ("mcc", Filter::default().mcc_codes([5411u16])),
        ("mcc range", Filter::default().mcc_range(5400u16, 5499u16)),
        (
            "categories",
            Filter::default().categories([Category::Groceries]),
        ),
        ("hold", Filter::default().hold(false)),
    ]
}

/// The names of the filters of [`filter_per_key`] that `body` passes.
fn passed_by(body: &str) -> Vec<&'static str> {
    let raw = RawEvent::from_body(body.as_bytes());
    filter_per_key()
        .into_iter()
        .filter(|(_, filter)| filter.matches_raw(&raw))
        .map(|(name, _)| name)
        .collect()
}

#[test]
fn a_key_that_cannot_be_read_fails_only_the_filters_that_test_it() {
    const ALL: [&str; 10] = [
        "empty",
        "accounts",
        "direction",
        "minAmount",
        "maxAmount",
        "currencyCodes",
        "mcc",
        "mcc range",
        "categories",
        "hold",
    ];
    let good = r#""amount":-95000,"currencyCode":980,"mcc":5411,"hold":false"#;
    assert_eq!(passed_by(&body_with_fields(good)), ALL);
    let amount = ["direction", "minAmount", "maxAmount"];
    let mcc = ["mcc", "mcc range", "categories"];
    for (fields, fails) in [
        // A fractional amount, or `null` for a required field: the SDK cannot parse the
        // event, and still the filters that do not test the key pass it.
        (
            r#""amount":-95000.5,"currencyCode":980,"mcc":5411,"hold":false"#,
            &amount[..],
        ),
        (
            r#""amount":-95000,"currencyCode":980,"mcc":null,"hold":false"#,
            &mcc[..],
        ),
        (
            r#""amount":-95000,"currencyCode":980,"hold":false"#,
            &mcc[..],
        ),
        // A repeated key: only the filters that test it.
        (
            r#""amount":-95000,"currencyCode":980,"mcc":5411,"mcc":5411,"hold":false"#,
            &mcc[..],
        ),
        (
            r#""amount":-95000,"currencyCode":980,"mcc":5411,"hold":false,"hold":false"#,
            &["hold"][..],
        ),
        // `currencyCode` counts only as a JSON number.
        (
            r#""amount":-95000,"currencyCode":"980","mcc":5411,"hold":false"#,
            &["currencyCodes"][..],
        ),
        (
            r#""amount":-95000,"currencyCode":"UAH","mcc":5411,"hold":false"#,
            &["currencyCodes"][..],
        ),
        (
            r#""amount":-95000,"currencyCode":980,"mcc":5411,"hold":"false""#,
            &["hold"][..],
        ),
    ] {
        let body = body_with_fields(fields);
        let expected: Vec<&str> = ALL.into_iter().filter(|n| !fails.contains(n)).collect();
        assert_eq!(passed_by(&body), expected, "{fields}");
    }
    // Most of these the SDK's typed parse refuses: filtering by the typed event would
    // drop them for every target.
    for fields in [
        r#""amount":-95000.5,"currencyCode":980,"mcc":5411,"hold":false"#,
        r#""amount":-95000,"currencyCode":980,"mcc":5411,"mcc":5411,"hold":false"#,
    ] {
        assert!(
            parse(body_with_fields(fields).as_bytes()).is_err(),
            "{fields}"
        );
    }
    // The typed parse reads `"980"` as 980; the relay does not.
    let text = body_with_fields(r#""amount":-95000,"currencyCode":"980","mcc":5411,"hold":false"#);
    assert!(
        Filter::default()
            .currency_codes([Currency::UAH])
            .matches(&parse(text.as_bytes()).unwrap())
    );
}

#[test]
fn a_repeated_account_fails_only_the_accounts_filter() {
    let body = r#"{"type":"StatementItem","data":{"account":"acc","account":"acc","statementItem":{"amount":-95000,"currencyCode":980,"mcc":5411,"hold":false}}}"#;
    let passed = passed_by(body);
    assert!(!passed.contains(&"accounts"), "{passed:?}");
    assert_eq!(passed.len(), 9, "{passed:?}");
}

#[test]
fn a_body_that_is_not_an_event_passes_only_the_empty_filter() {
    for body in [
        "not json",
        r#"{"type":"StatementItem","type":"StatementItem","data":{}}"#,
        r#"{"type":"AccountUpdate","data":{"account":"acc"}}"#,
    ] {
        assert_eq!(passed_by(body), ["empty"], "{body}");
    }
}

#[tokio::test(start_paused = true)]
async fn an_event_the_sdk_cannot_parse_is_relayed_by_its_body() {
    let script = Script::new(Outcome::Delivered);
    let relay = Relay::new(
        vec![
            target("https://all.example/", Filter::default()),
            target("https://acc.example/", Filter::default().accounts(["acc"])),
            target("https://min.example/", Filter::default().min_amount(1)),
            target(
                "https://mcc.example/",
                Filter::default().mcc_codes([5411u16]),
            ),
            Target::new(
                TargetUrl::parse("https://code.example/", false).unwrap(),
                Rule::Predicate(Arc::new(|_: &StatementEvent| true)),
            ),
        ],
        Some(script.sender()),
        Arc::new(MemoryDeduper::new()),
    );
    let float = body_with_fields(r#""amount":-95000.5,"currencyCode":980,"mcc":5411,"hold":false"#);
    let null_mcc =
        body_with_fields(r#""amount":-95000,"currencyCode":980,"mcc":null,"hold":false"#);
    // Each twice, as a redelivery comes: the record keeps the second one from the
    // targets.
    for body in [&float, &float, &null_mcc, &null_mcc] {
        relay
            .relay(
                &signed_headers(),
                body.as_bytes(),
                None,
                LEASE,
                Instant::now(),
            )
            .await
            .unwrap();
    }
    settle(Duration::from_secs(1)).await;
    let delivered: Vec<u64> = relay.targets().iter().map(|t| t.delivered).collect();
    // The float amount reaches `mcc` but not `minAmount`, `mcc: null` the other way
    // round; a code predicate gets only events the SDK parsed.
    assert_eq!(delivered, [2, 2, 1, 1, 0]);
}

#[tokio::test(start_paused = true)]
async fn an_event_without_a_readable_account_is_relayed_only_with_any_account() {
    let bodies = [
        r#"{"type":"StatementItem","data":{"account":"acc","account":"acc","statementItem":{}}}"#,
        r#"{"type":"StatementItem","data":{"account":42,"statementItem":{}}}"#,
        r#"{"type":"StatementItem","data":{"statementItem":{}}}"#,
    ];
    for (accounts, expected) in [
        (Accounts::listed(&[AccountId::from("acc")], None), 0),
        (Accounts::Any, 3),
    ] {
        let script = Script::new(Outcome::Delivered);
        let relay = relay(
            vec![target("https://t.example/", Filter::default())],
            &script,
        )
        .with_accounts(accounts);
        for body in bodies {
            relay
                .relay(
                    &signed_headers(),
                    body.as_bytes(),
                    None,
                    LEASE,
                    Instant::now(),
                )
                .await
                .unwrap();
        }
        settle(Duration::from_secs(1)).await;
        assert_eq!(script.attempts(), expected);
    }
    // The listed account, with keys the SDK cannot parse, is relayed.
    let script = Script::new(Outcome::Delivered);
    let relay = relay(
        vec![target("https://t.example/", Filter::default())],
        &script,
    )
    .with_accounts(Accounts::listed(&[AccountId::from("acc")], None));
    let body = body_with_fields(r#""amount":1.5"#);
    relay
        .relay(
            &signed_headers(),
            body.as_bytes(),
            None,
            LEASE,
            Instant::now(),
        )
        .await
        .unwrap();
    settle(Duration::from_secs(1)).await;
    assert_eq!(script.attempts(), 1);
}

#[test]
fn an_unparsed_event_is_recorded_by_the_digest_of_its_body() {
    let key = Relayed::Unparsed(b"{}").dedup_key().unwrap();
    assert_eq!(
        key,
        "relay-body|44136fa355b3678a1146ad16f7e8649e94fb4fc21fe77e8310c060f61caaff8a"
    );
}

#[test]
fn the_category_names_are_those_of_the_mcc_table() {
    // Every category an MCC can have is a name the filter knows.
    for code in 0..=9999u16 {
        let category = Mcc::new(code).category();
        assert!(
            filter::all_categories().contains(&category),
            "{code}: {category}"
        );
    }
    for category in filter::all_categories() {
        let json = format!(r#"{{"categories":["{category}"]}}"#);
        let filter = Filter::from_json(json.as_bytes()).unwrap();
        assert_eq!(filter, Filter::default().categories([category]));
    }
    assert!(Filter::from_json(br#"{"categories":["groceries"]}"#).is_err());
}

#[test]
fn json_reads_every_field() {
    let filter = Filter::from_json(
        br#"{"accounts":["a","j"],"direction":"credit","minAmount":10000,"maxAmount":5000000,
            "currencyCodes":[980],"mcc":[5411,[5811,5814]],"categories":["Groceries","Restaurants"],
            "hold":false}"#,
    )
    .unwrap();
    let built = Filter::default()
        .accounts(["a", "j"])
        .direction(Direction::Credit)
        .min_amount(10_000)
        .max_amount(5_000_000)
        .currency_codes([Currency::UAH])
        .mcc_codes([5411u16])
        .mcc_range(5811u16, 5814u16)
        .categories([Category::Groceries, Category::Restaurants])
        .hold(false);
    assert_eq!(filter, built);
    assert_eq!(
        serde_json::to_string(&built).unwrap(),
        r#"{"accounts":["a","j"],"direction":"credit","minAmount":10000,"maxAmount":5000000,"currencyCodes":[980],"mcc":[5411,[5811,5814]],"categories":["Groceries","Restaurants"],"hold":false}"#
    );
    assert_eq!(serde_json::to_string(&Filter::default()).unwrap(), "{}");
}

#[test]
fn bad_filters_are_refused_with_bad_filter() {
    let bad: &[&[u8]] = &[
        b"not json",
        b"[]",
        b"null",
        br#""credit""#,
        br#"{"unknown_key":"credit"}"#,
        br#"{"Direction":"credit"}"#,
        br#"{"direction":null}"#,
        br#"{"direction":"in"}"#,
        br#"{"direction":"Credit"}"#,
        br#"{"accounts":"acc"}"#,
        br#"{"accounts":[1]}"#,
        br#"{"minAmount":-1}"#,
        br#"{"minAmount":10.0}"#,
        br#"{"minAmount":1e3}"#,
        br#"{"maxAmount":"100"}"#,
        br#"{"currencyCodes":[1000]}"#,
        br#"{"currencyCodes":980}"#,
        br#"{"currencyCodes":["UAH"]}"#,
        br#"{"mcc":[10000]}"#,
        br#"{"mcc":[[5814,5811]]}"#,
        br#"{"mcc":[[5811]]}"#,
        br#"{"mcc":[[5811,5812,5813]]}"#,
        br#"{"mcc":[[5811,10000]]}"#,
        br#"{"categories":["Food"]}"#,
        br#"{"hold":"false"}"#,
        br#"{"hold":0}"#,
        // Decided by the maintainer, 2026-12-17.
        br#"{"accounts":[]}"#,
        br#"{"currencyCodes":[]}"#,
        br#"{"mcc":[]}"#,
        br#"{"categories":[]}"#,
        br#"{"minAmount":101,"maxAmount":100}"#,
        br#"{"minAmount":9223372036854775808}"#,
        br#"{"maxAmount":18446744073709551615}"#,
        br#"{"maxAmount":18446744073709551616}"#,
        br#"{"hold":true,"hold":true}"#,
        br#"{"hold":true,"hold":false}"#,
        br#"{"mcc":[5411],"mcc":[[5811,5814]]}"#,
        br#"{"mcc":[{"from":1,"from":2}]}"#,
        br#"{"mcc":[[{"a":1,"a":1}, 5814]]}"#,
        // Edge cases written into the plan, so Go matches.
        br#"{"MinAmount":1}"#,
        br#"{"minAmount":100.0}"#,
        br#"{"minAmount":1e2}"#,
        br#"{"minAmount":-0}"#,
        br#"{"hold":true,"hold":true}"#,
    ];
    for json in bad {
        let err = Filter::from_json(json).unwrap_err();
        assert_eq!(
            err.code(),
            "BAD_FILTER",
            "{}",
            String::from_utf8_lossy(json)
        );
    }
    // The message names the field, never a value.
    let err = Filter::from_json(br#"{"accounts":"UA213223130000026007233566001"}"#).unwrap_err();
    assert!(err.to_string().contains("accounts"), "{err}");
    assert!(!err.to_string().contains("UA21"), "{err}");
    // serde reads with the same rules, repeated keys included.
    assert!(serde_json::from_str::<Filter>(r#"{"unknown_key":"credit"}"#).is_err());
    assert!(serde_json::from_str::<Filter>(r#"{"hold":true,"hold":false}"#).is_err());
    assert!(serde_json::from_str::<Filter>(r#"{"mcc":[{"a":1,"a":1}]}"#).is_err());
    assert!(serde_json::from_str::<Filter>(r#"{"accounts":[]}"#).is_err());
    // A repeat is named as such, also nested; broken JSON is not.
    for json in [
        r#"{"hold":true,"hold":true}"#,
        r#"{"mcc":[[5811,5814]],"x":{"y":1,"y":2}}"#,
    ] {
        let err = Filter::from_json(json.as_bytes()).unwrap_err();
        assert!(err.to_string().contains("more than once"), "{json}: {err}");
    }
    let err = Filter::from_json(br#"{"hold":true"#).unwrap_err();
    assert!(err.to_string().contains("not valid JSON"), "{err}");
    // The edges that are allowed.
    for json in [
        r#"{"minAmount":100,"maxAmount":100}"#,
        r#"{"maxAmount":9223372036854775807}"#,
        r#"{"mcc":[[5811,5811]]}"#,
    ] {
        assert!(Filter::from_json(json.as_bytes()).is_ok(), "{json}");
    }
}

/// The texts are go-monobank-sdk's, so a program meets one wording at both relays.
#[test]
fn filter_errors_have_the_shared_texts() {
    const EMPTY: &str = "must have at least one value (leave it out to match all)";
    let text = |json: &str| Filter::from_json(json.as_bytes()).unwrap_err().to_string();
    for name in ["accounts", "currencyCodes", "mcc", "categories"] {
        assert_eq!(
            text(&format!(r#"{{"{name}":[]}}"#)),
            format!(r#"the field "{name}" {EMPTY}"#)
        );
    }
    for (json, want) in [
        (
            r#"{"direction":"in"}"#,
            r#"the field "direction" must be "credit" or "debit""#,
        ),
        (
            r#"{"maxAmount":-1}"#,
            r#"the field "maxAmount" must be an integer from 0 to 9223372036854775807"#,
        ),
        (r#"{"hold":1}"#, r#"the field "hold" must be true or false"#),
        (
            r#"{"minAmount":2,"maxAmount":1}"#,
            r#"the field "minAmount" is above "maxAmount""#,
        ),
        (
            r#"{"mcc":[[2,1]]}"#,
            r#"the field "mcc" has a range whose first code is above its last"#,
        ),
        // Of more than one, the field that comes first in the protocol's table.
        (
            r#"{"categories":[],"currencyCodes":[],"minAmount":2,"maxAmount":1}"#,
            r#"the field "minAmount" is above "maxAmount""#,
        ),
        ("[]", "the filter must be a JSON object"),
        ("{", "the filter is not valid JSON"),
    ] {
        assert_eq!(text(json), want, "{json}");
    }
}

#[test]
fn a_lone_surrogate_in_a_filter_is_refused() {
    // I-JSON (RFC 7493, 2.1): a string must not hold a lone surrogate. In a value or in
    // a key, leading or trailing.
    for json in [
        r#"{"accounts":["\ud800"]}"#,
        r#"{"accounts":["a\udc00b"]}"#,
        r#"{"\ud800":1}"#,
        r#"{"categories":["Groceries\ud83d"]}"#,
    ] {
        let err = Filter::from_json(json.as_bytes()).unwrap_err();
        assert_eq!(err.code(), "BAD_FILTER", "{json}");
        assert!(serde_json::from_str::<Filter>(json).is_err(), "{json}");
    }
    // A pair is a character, as any other.
    let filter = Filter::from_json(br#"{"accounts":["\ud83d\ude00"]}"#).unwrap();
    assert_eq!(filter, Filter::default().accounts(["\u{1f600}"]));
}

#[test]
fn code_built_filters_out_of_range_are_caught() {
    assert!(
        Filter::default()
            .currency_codes([Currency::new(1000)])
            .check()
            .is_err()
    );
    assert!(Filter::default().mcc_codes([10_000u16]).check().is_err());
    assert!(
        Filter::default()
            .mcc_range(5814u16, 5811u16)
            .check()
            .is_err()
    );
    assert!(
        Filter::default()
            .mcc_range(5811u16, 5814u16)
            .check()
            .is_ok()
    );
    // Decided by the maintainer, 2026-12-17: the same rules as JSON.
    let none: [&str; 0] = [];
    assert!(Filter::default().accounts(none).check().is_err());
    assert!(Filter::default().currency_codes([]).check().is_err());
    assert!(
        Filter::default()
            .mcc_codes(Vec::<u16>::new())
            .check()
            .is_err()
    );
    assert!(Filter::default().categories([]).check().is_err());
    assert!(
        Filter::default()
            .min_amount(101)
            .max_amount(100)
            .check()
            .is_err()
    );
    assert!(Filter::default().min_amount(1 << 63).check().is_err());
    assert!(Filter::default().max_amount(u64::MAX).check().is_err());
    assert!(
        Filter::default()
            .min_amount(100)
            .max_amount(i64::MAX.unsigned_abs())
            .check()
            .is_ok()
    );
}

#[test]
fn disjoint_filters_by_field() {
    let pairs = [
        (
            Filter::default().accounts(["a"]),
            Filter::default().accounts(["b"]),
            true,
        ),
        (
            Filter::default().accounts(["a", "b"]),
            Filter::default().accounts(["b"]),
            false,
        ),
        (
            Filter::default().direction(Direction::Credit),
            Filter::default().direction(Direction::Debit),
            true,
        ),
        (
            Filter::default().min_amount(100),
            Filter::default().max_amount(99),
            true,
        ),
        (
            Filter::default().min_amount(100),
            Filter::default().max_amount(100),
            false,
        ),
        (
            Filter::default().currency_codes([Currency::UAH]),
            Filter::default().currency_codes([Currency::USD]),
            true,
        ),
        (
            Filter::default().mcc_range(5811u16, 5814u16),
            Filter::default().mcc_codes([5814u16]),
            false,
        ),
        (
            Filter::default().mcc_range(5811u16, 5814u16),
            Filter::default().mcc_codes([5815u16]),
            true,
        ),
        (
            Filter::default().categories([Category::Fuel]),
            Filter::default().categories([Category::Health]),
            true,
        ),
        (
            Filter::default().hold(true),
            Filter::default().hold(false),
            true,
        ),
        (Filter::default().hold(true), Filter::default(), false),
        (Filter::default(), Filter::default(), false),
    ];
    for (a, b, disjoint) in pairs {
        assert_eq!(a.is_disjoint(&b), disjoint, "{a:?} {b:?}");
        assert_eq!(b.is_disjoint(&a), disjoint, "{b:?} {a:?}");
    }
}

#[test]
fn debug_hides_the_accounts() {
    let filter = Filter::default().accounts(["UA213223130000026007233566001"]);
    assert!(!format!("{filter:?}").contains("UA21"));
}

fn any_filter() -> impl Strategy<Value = Filter> {
    let accounts = prop::option::of(prop::collection::vec(
        prop::sample::select(vec!["a", "b", "c"]),
        1..3,
    ));
    let direction = prop::option::of(prop::sample::select(vec![
        Direction::Credit,
        Direction::Debit,
    ]));
    let amounts = (prop::option::of(0u64..2000), prop::option::of(0u64..2000));
    let currencies = prop::option::of(prop::collection::vec(
        prop::sample::select(vec![980u16, 840, 978]),
        1..3,
    ));
    let mcc = prop::option::of(prop::collection::vec(
        (5400u16..5420, 0u16..5, any::<bool>()),
        1..3,
    ));
    let categories = prop::option::of(prop::collection::vec(
        prop::sample::select(filter::all_categories().to_vec()),
        1..3,
    ));
    let hold = prop::option::of(any::<bool>());
    (
        accounts, direction, amounts, currencies, mcc, categories, hold,
    )
        .prop_map(
            |(accounts, direction, (min, max), currencies, mcc, categories, hold)| {
                let mut f = Filter::default();
                if let Some(accounts) = accounts {
                    f = f.accounts(accounts);
                }
                if let Some(direction) = direction {
                    f = f.direction(direction);
                }
                // `minAmount` above `maxAmount` is a bad filter: keep them in order.
                let (min, max) = match (min, max) {
                    (Some(a), Some(b)) => (Some(a.min(b)), Some(a.max(b))),
                    other => other,
                };
                if let Some(min) = min {
                    f = f.min_amount(min);
                }
                if let Some(max) = max {
                    f = f.max_amount(max);
                }
                if let Some(currencies) = currencies {
                    f = f.currency_codes(currencies.into_iter().map(Currency::new));
                }
                if let Some(mcc) = mcc {
                    for (from, width, single) in mcc {
                        f = if single {
                            f.mcc_codes([from])
                        } else {
                            f.mcc_range(from, from + width)
                        };
                    }
                }
                if let Some(categories) = categories {
                    f = f.categories(categories);
                }
                if let Some(hold) = hold {
                    f = f.hold(hold);
                }
                f
            },
        )
}

fn any_event() -> impl Strategy<Value = WebhookEvent> {
    (
        prop::sample::select(vec!["a", "b", "c"]),
        -2500i64..2500,
        prop::sample::select(vec![980u16, 840, 978]),
        5395u16..5430,
        any::<bool>(),
    )
        .prop_map(|(account, amount, currency, mcc, hold)| {
            event_with(account, "t", amount, currency, mcc, hold)
        })
}

proptest! {
    #[test]
    fn json_round_trips(filter in any_filter()) {
        let json = serde_json::to_vec(&filter).unwrap();
        prop_assert_eq!(Filter::from_json(&json).unwrap(), filter);
    }

    #[test]
    fn disjoint_filters_never_both_match(a in any_filter(), b in any_filter(), e in any_event()) {
        if a.is_disjoint(&b) {
            prop_assert!(!(a.matches(&e) && b.matches(&e)));
        }
    }

    #[test]
    fn amounts_are_inclusive_bounds_of_the_absolute_amount(
        min in 0u64..3000, max in 0u64..3000, e in any_event()
    ) {
        prop_assume!(min <= max);
        let amount = statement(&e).statement_item.amount.unsigned_abs();
        let filter = Filter::default().min_amount(min).max_amount(max);
        prop_assert_eq!(filter.matches(&e), min <= amount && amount <= max);
    }

    #[test]
    fn fields_combine_with_and(a in any_filter(), e in any_event()) {
        // A filter matches exactly when each of its fields alone does.
        let json = serde_json::to_value(&a).unwrap();
        let each = json.as_object().unwrap().iter().all(|(name, value)| {
            let one = serde_json::json!({ name: value });
            Filter::from_value(&one).unwrap().matches(&e)
        });
        prop_assert_eq!(a.matches(&e), each);
    }

    #[test]
    fn unknown_fields_are_refused(name in "[a-zA-Z]{1,12}") {
        let known = ["accounts", "direction", "minAmount", "maxAmount", "currencyCodes", "mcc", "categories", "hold"];
        prop_assume!(!known.contains(&name.as_str()));
        let json = serde_json::json!({ name: true });
        prop_assert_eq!(Filter::from_value(&json).unwrap_err().code(), "BAD_FILTER");
    }
}

#[tokio::test(start_paused = true)]
async fn a_slow_attempt_delays_its_retries_from_its_end() {
    // Each attempt takes 5 s (the whole timeout) and fails: the next one starts 60 s
    // and then 600 s after the previous one ended.
    let calls = Arc::new(StdMutex::new(Vec::new()));
    let sender = {
        let calls = Arc::clone(&calls);
        Sender::Fake(Arc::new(move |_url, _forward| {
            let calls = Arc::clone(&calls);
            Box::pin(async move {
                calls.lock().unwrap().push(Instant::now());
                tokio::time::sleep(Duration::from_secs(5)).await;
                Outcome::Retry(Failure::Timeout)
            })
        }))
    };
    let relay = Relay::new(
        vec![target("https://t.example/a", Filter::default())],
        Some(sender),
        Arc::new(MemoryDeduper::new()),
    );
    let start = Instant::now();
    relay
        .relay(
            &signed_headers(),
            body("tx1").as_bytes(),
            Some(&event("tx1")),
            LEASE,
            Instant::now(),
        )
        .await
        .unwrap();
    settle(Duration::from_secs(2_000)).await;
    let starts: Vec<u64> = calls
        .lock()
        .unwrap()
        .iter()
        .map(|t| (*t - start).as_secs())
        .collect();
    assert_eq!(starts, [0, 65, 670]);
    assert_eq!(relay.targets()[0].dropped, 1);
}

#[tokio::test(start_paused = true)]
async fn a_second_shutdown_waits_for_the_first_and_drops_nothing() {
    let calls = Arc::new(AtomicUsize::new(0));
    let sender = {
        let calls = Arc::clone(&calls);
        Sender::Fake(Arc::new(move |_url, _forward| {
            calls.fetch_add(1, Ordering::SeqCst);
            Box::pin(async {
                tokio::time::sleep(Duration::from_secs(1)).await;
                Outcome::Delivered
            })
        }))
    };
    let relay = Relay::new(
        vec![target("https://t.example/a", Filter::default())],
        Some(sender),
        Arc::new(MemoryDeduper::new()),
    );
    for n in 0..8 {
        relay
            .relay(
                &signed_headers(),
                body(&format!("tx{n}")).as_bytes(),
                Some(&event(&format!("tx{n}"))),
                LEASE,
                Instant::now(),
            )
            .await
            .unwrap();
    }
    tokio::join!(
        relay.shutdown(Duration::from_secs(5)),
        relay.shutdown(Duration::from_secs(5)),
    );
    let status = &relay.targets()[0];
    assert_eq!(
        (
            status.delivered,
            status.dropped,
            status.queued,
            status.in_flight
        ),
        (8, 0, 0, 0)
    );
    assert_eq!(calls.load(Ordering::SeqCst), 8);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_shutdown_while_the_apps_choice_works_refuses_the_event_and_records_nothing() {
    let (entered, started) = std::sync::mpsc::channel();
    let (go, wait) = std::sync::mpsc::channel::<()>();
    let (entered, wait) = (Mutex::new(entered), Mutex::new(wait));
    let choice = Rule::Predicate(Arc::new(move |_: &StatementEvent| {
        entered.lock().unwrap().send(()).unwrap();
        wait.lock().unwrap().recv().unwrap();
        true
    }));
    let url = TargetUrl::parse("https://code.example/", false).unwrap();
    let script = Script::new(Outcome::Delivered);
    let record = Arc::new(MemoryDeduper::new());
    let relay = Arc::new(Relay::new(
        vec![Target::new(url, choice)],
        Some(script.sender()),
        Arc::<MemoryDeduper>::clone(&record),
    ));
    let relaying = tokio::spawn({
        let relay = Arc::clone(&relay);
        async move {
            let (body, event) = (body("tx1"), event("tx1"));
            let (headers, now) = (signed_headers(), Instant::now());
            relay
                .relay(&headers, body.as_bytes(), Some(&event), LEASE, now)
                .await
        }
    });
    tokio::task::spawn_blocking(move || started.recv().unwrap())
        .await
        .unwrap();
    // The choice holds nothing that shutdown waits for.
    let shutdown = relay.shutdown(Duration::from_secs(5));
    tokio::time::timeout(Duration::from_secs(2), shutdown)
        .await
        .unwrap();
    go.send(()).unwrap();
    let refused = relaying.await.unwrap().unwrap_err();
    assert!(matches!(refused, WebhookError::ShuttingDown), "{refused:?}");
    let status = &relay.targets()[0];
    assert_eq!((status.queued, status.delivered, status.dropped), (0, 0, 0));
    assert_eq!(script.attempts(), 0);
    // The record is free: the redelivery is new to the next instance.
    let key = format!("relay|{}", event("tx1").dedup_key().unwrap());
    let claim = record.claim(&key, LEASE).await.unwrap();
    assert!(matches!(claim, Claim::Claimed(_)));
}

#[test]
fn what_a_filter_dropped_is_timed_from_the_first_loss_not_logged() {
    let first = Instant::now();
    let later = first + Duration::from_secs(300);
    let mut refused = Refused::default();
    refused.add(RefusedBy::Filter, first);
    refused.add(RefusedBy::Key, later);
    refused.add(RefusedBy::Filter, later);
    assert_eq!(refused.since, Some(first));
    let id = TargetId::of_static("https://t.example/", 0);
    let logged: Vec<_> = refused.take(&id).collect();
    assert!(
        matches!(
            logged.as_slice(),
            [
                Notice::Refused {
                    by: RefusedBy::Filter,
                    lost: 2,
                    ..
                },
                Notice::Refused {
                    by: RefusedBy::Key,
                    lost: 1,
                    ..
                },
            ]
        ),
        "{logged:?}"
    );
    // Logged: the next loss starts the time again.
    assert_eq!(refused.since, None);
    refused.add(RefusedBy::Key, later);
    assert_eq!(refused.since, Some(later));
}

#[tokio::test(start_paused = true)]
async fn a_delivery_past_the_stop_check_is_queued_before_shutdown_takes_the_queues() {
    // The record's claim takes 200 ms; shutdown starts 50 ms in. The event must be
    // delivered by the time shutdown returns (by one task), or refused with nothing
    // sent.
    let script = Script::new(Outcome::Delivered);
    let relay = Arc::new(Relay::new(
        vec![target("https://t.example/a", Filter::default())],
        Some(script.sender()),
        Arc::new(SlowRecord(MemoryDeduper::new(), Duration::from_millis(200))),
    ));
    let relaying = {
        let relay = Arc::clone(&relay);
        tokio::spawn(async move {
            relay
                .relay(
                    &signed_headers(),
                    body("tx1").as_bytes(),
                    Some(&event("tx1")),
                    LEASE,
                    Instant::now(),
                )
                .await
        })
    };
    tokio::time::sleep(Duration::from_millis(50)).await;
    relay.shutdown(Duration::from_secs(5)).await;
    let status = &relay.targets()[0];
    match relaying.await.unwrap() {
        Ok(()) => {
            assert_eq!((status.delivered, status.dropped), (1, 0));
            assert_eq!(script.most.load(Ordering::SeqCst), 1);
        }
        Err(err) => {
            assert!(matches!(err, WebhookError::ShuttingDown), "{err:?}");
            assert_eq!(status.delivered + status.dropped, 0);
            assert_eq!(script.attempts(), 0);
        }
    }
    // After shutdown, nothing more gets in.
    let err = relay
        .relay(
            &signed_headers(),
            body("tx2").as_bytes(),
            Some(&event("tx2")),
            LEASE,
            Instant::now(),
        )
        .await
        .unwrap_err();
    assert!(matches!(err, WebhookError::ShuttingDown), "{err:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn deliveries_racing_shutdown_on_many_threads_are_sent_or_refused() {
    // On a multi-threaded runtime a delivery can pass the stop check while shutdown
    // takes the target tasks; the gate keeps that from leaving an event in a queue
    // nobody drains, or starting a second task for a target. Many targets make each
    // delivery's enqueue loop (which starts their tasks) long enough to race.
    const CALLS: usize = 16;
    const TARGETS: usize = 32;
    for round in 0..500 {
        let script = Script::new(Outcome::Delivered);
        let targets = (0..TARGETS)
            .map(|n| target(&format!("https://t{n}.example/a"), Filter::default()))
            .collect();
        let relay = Arc::new(relay(targets, &script));
        let start = Arc::new(tokio::sync::Barrier::new(CALLS + 1));
        let calls: Vec<_> = (0..CALLS)
            .map(|n| {
                let relay = Arc::clone(&relay);
                let start = Arc::clone(&start);
                tokio::spawn(async move {
                    start.wait().await;
                    // Spread the calls out, so shutdown lands in the middle of them.
                    for _ in 0..n % 8 {
                        tokio::task::yield_now().await;
                    }
                    relay
                        .relay(
                            &signed_headers(),
                            body(&format!("tx{n}")).as_bytes(),
                            Some(&event(&format!("tx{n}"))),
                            LEASE,
                            Instant::now(),
                        )
                        .await
                })
            })
            .collect();
        start.wait().await;
        for _ in 0..round % 8 {
            tokio::task::yield_now().await;
        }
        relay.shutdown(Duration::from_secs(5)).await;
        let delivered: Vec<u64> = relay.targets().iter().map(|t| t.delivered).collect();
        let attempts = script.attempts();
        let tasks_left = relay
            .statics
            .iter()
            .filter(|registration| registration.target.lock().worker.is_some())
            .count();
        let mut sent = 0u64;
        for call in calls {
            match call.await.unwrap() {
                Ok(()) => sent += 1,
                Err(WebhookError::ShuttingDown) => {}
                Err(other) => panic!("round {round}: {other:?}"),
            }
        }
        // Give a task started behind shutdown's back the time to show itself.
        tokio::time::sleep(Duration::from_millis(1)).await;
        assert_eq!(
            tasks_left, 0,
            "round {round}: target tasks started after shutdown"
        );
        assert!(
            delivered.iter().all(|&d| d == sent),
            "round {round}: {sent} queued, delivered by shutdown {delivered:?}"
        );
        assert_eq!(
            script.attempts(),
            attempts,
            "round {round}: sent after shutdown"
        );
        for status in relay.targets() {
            assert_eq!((status.dropped, status.queued, status.in_flight), (0, 0, 0));
        }
    }
}

/// A record whose claim takes the given time.
struct SlowRecord(MemoryDeduper, Duration);

impl Deduper for SlowRecord {
    fn claim<'a>(
        &'a self,
        key: &'a str,
        lease: Duration,
    ) -> monobank_core::BoxFuture<'a, Result<Claim>> {
        Box::pin(async move {
            tokio::time::sleep(self.1).await;
            self.0.claim(key, lease).await
        })
    }

    fn confirm<'a>(&'a self, key: &'a str) -> monobank_core::BoxFuture<'a, Result<()>> {
        self.0.confirm(key)
    }

    fn release<'a>(
        &'a self,
        key: &'a str,
        token: &'a ClaimToken,
    ) -> monobank_core::BoxFuture<'a, Result<()>> {
        self.0.release(key, token)
    }
}

#[tokio::test(start_paused = true)]
async fn a_hung_record_does_not_hold_shutdown_past_its_timeout() {
    let script = Script::new(Outcome::Delivered);
    // Longer than the shutdown may take, shorter than the 2 s a store call has.
    let record = Arc::new(SlowRecord(
        MemoryDeduper::new(),
        Duration::from_millis(1_500),
    ));
    let relay = Arc::new(Relay::new(
        vec![target("https://t.example/a", Filter::default())],
        Some(script.sender()),
        Arc::<SlowRecord>::clone(&record),
    ));
    let relaying = {
        let relay = Arc::clone(&relay);
        tokio::spawn(async move {
            relay
                .relay(
                    &signed_headers(),
                    body("tx1").as_bytes(),
                    Some(&event("tx1")),
                    LEASE,
                    Instant::now(),
                )
                .await
        })
    };
    tokio::time::sleep(Duration::from_millis(50)).await;
    let start = Instant::now();
    relay.shutdown(Duration::from_secs(1)).await;
    assert!(Instant::now() - start <= Duration::from_secs(1));
    // When the claim comes back, the event is refused and its record freed, so the
    // bank's redelivery (to the next instance) is relayed.
    let err = relaying.await.unwrap().unwrap_err();
    assert!(matches!(err, WebhookError::ShuttingDown), "{err:?}");
    assert_eq!(script.attempts(), 0);
    let again = record.0.claim("relay|acc|tx1", LEASE).await.unwrap();
    assert!(matches!(again, Claim::Claimed(_)), "{again:?}");
}

/// The plan's filter table, read straight from the filter's JSON, for comparison
/// with `Filter::matches`.
fn reference_matches(filter: &serde_json::Value, e: &StatementEvent) -> bool {
    let item = &e.statement_item;
    let amount = item.amount;
    let abs = amount.unsigned_abs();
    filter
        .as_object()
        .unwrap()
        .iter()
        .all(|(field, value)| match field.as_str() {
            "accounts" => value
                .as_array()
                .unwrap()
                .iter()
                .any(|a| a.as_str() == Some(e.account.as_str())),
            "direction" => match value.as_str().unwrap() {
                "credit" => amount > 0,
                "debit" => amount < 0,
                other => panic!("{other}"),
            },
            "minAmount" => abs >= value.as_u64().unwrap(),
            "maxAmount" => abs <= value.as_u64().unwrap(),
            "currencyCodes" => value
                .as_array()
                .unwrap()
                .iter()
                .any(|c| c.as_u64() == Some(u64::from(item.currency_code.numeric()))),
            "mcc" => value.as_array().unwrap().iter().any(|entry| {
                let code = u64::from(item.mcc.unwrap().code());
                match entry {
                    serde_json::Value::Array(pair) => {
                        pair[0].as_u64().unwrap() <= code && code <= pair[1].as_u64().unwrap()
                    }
                    single => single.as_u64() == Some(code),
                }
            }),
            "categories" => value
                .as_array()
                .unwrap()
                .iter()
                .any(|c| c.as_str() == item.mcc.map(|mcc| mcc.category().as_str())),
            "hold" => value.as_bool() == item.hold,
            other => panic!("{other}"),
        })
}

proptest! {
    #[test]
    fn matches_agrees_with_the_plans_table(filter in any_filter(), e in any_event()) {
        let json = serde_json::to_value(&filter).unwrap();
        prop_assert_eq!(filter.matches(&e), reference_matches(&json, statement(&e)));
    }

    /// For an event the SDK parses, the relay's reading of the body and the typed
    /// event agree, so a filter used in code selects as a relay does.
    #[test]
    fn the_body_and_the_parsed_event_give_the_same_keys(
        account in "[a-zA-Z0-9_-]{1,16}",
        amount in any::<i64>(),
        currency in 0u16..1000,
        mcc in 0u16..10000,
        hold in any::<bool>(),
    ) {
        let body = body_with(&account, "t", amount, currency, mcc, hold);
        let event = parse(body.as_bytes()).unwrap();
        prop_assert_eq!(RawEvent::from_body(body.as_bytes()), RawEvent::from_event(&event));
    }
}

/// The quoted name escapes the set of the bank-error text (#368), in JSON's `\uXXXX`
/// form with lowercase hex, a surrogate pair beyond the BMP; visible text stays as is.
#[test]
fn an_unknown_field_name_escapes_invisible_characters() {
    let cases = [
        ("a\u{200b}b", r#"unknown field "a\u200bb""#),
        ("a\u{202e}b", r#"unknown field "a\u202eb""#),
        ("\u{feff}a", r#"unknown field "\ufeffa""#),
        ("a\u{7f}\u{85}b", r#"unknown field "a\u007f\u0085b""#),
        (
            "a\u{fff9}\u{fffa}\u{fffb}b",
            r#"unknown field "a\ufff9\ufffa\ufffbb""#,
        ),
        ("a\u{e0001}b", r#"unknown field "a\udb40\udc01b""#),
        ("a\u{2028}b\u{2029}", r#"unknown field "a\u2028b\u2029""#),
        // What serde_json already escaped keeps its form.
        ("a\n\u{1f}\"\\", r#"unknown field "a\n\u001f\"\\""#),
        // Visible text, Ukrainian and emoji included, and U+FFFC are left alone.
        (
            "сума_amount🐞\u{fffc}",
            "unknown field \"сума_amount🐞\u{fffc}\"",
        ),
    ];
    for (name, text) in cases {
        assert_eq!(filter::unknown_field_text(name), text, "{name:?}");
    }
}

/// go-monobank-sdk #500: over every Unicode scalar value, a character is escaped in a
/// quoted name exactly when the bank-error text escapes it (`"` and `\` are JSON's own),
/// and the name reads back as sent.
#[test]
fn an_unknown_field_name_escapes_the_set_of_the_bank_error_text() {
    for c in (0..=0x10_ffff_u32).filter_map(char::from_u32) {
        let name = c.to_string();
        let text = filter::unknown_field_text(&name);
        let quoted = text.strip_prefix("unknown field ").unwrap();
        let escaped = quoted != format!("\"{c}\"");
        let expected = monobank_core::is_hidden_char(c) || matches!(c, '"' | '\\');
        assert_eq!(escaped, expected, "U+{:04X}", u32::from(c));
        let back: String = serde_json::from_str(quoted).unwrap();
        assert_eq!(back, name, "U+{:04X}", u32::from(c));
    }
}

proptest! {
    /// go-monobank-sdk's `FuzzQuoteName`: the quoted name reads back through a JSON
    /// parser as its first 64 characters, and no character of the bank-error text's
    /// hidden set is left raw in the text.
    #[test]
    fn an_unknown_field_name_reads_back_as_json(
        name in prop_oneof![
            any::<String>(),
            "[\\x00-\\x1f\u{7f}-\u{9f}\u{2028}\u{2029}\u{200b}\u{202e}\u{feff}\u{fff9}-\u{fffb}\u{e0001}\"\\\\<>&`a-zж🐞]{0,80}",
        ],
    ) {
        let text = filter::unknown_field_text(&name);
        let quoted = text.strip_prefix("unknown field ").unwrap();
        let back: String = serde_json::from_str(quoted).unwrap();
        prop_assert_eq!(back, name.chars().take(64).collect::<String>());
        prop_assert!(
            !quoted.contains(monobank_core::is_hidden_char),
            "a raw character of the hidden set"
        );
    }
}

/// A record whose store took the claim, but too late for the 2 s a call to it has.
struct LateRecord(MemoryDeduper);

impl Deduper for LateRecord {
    fn claim<'a>(
        &'a self,
        key: &'a str,
        lease: Duration,
    ) -> monobank_core::BoxFuture<'a, Result<Claim>> {
        Box::pin(async move {
            let claim = self.0.claim(key, lease).await?;
            if matches!(claim, Claim::Claimed(_)) {
                tokio::time::sleep(Duration::from_secs(3)).await;
            }
            Ok(claim)
        })
    }

    fn confirm<'a>(&'a self, key: &'a str) -> monobank_core::BoxFuture<'a, Result<()>> {
        self.0.confirm(key)
    }

    fn release<'a>(
        &'a self,
        key: &'a str,
        token: &'a ClaimToken,
    ) -> monobank_core::BoxFuture<'a, Result<()>> {
        self.0.release(key, token)
    }
}

/// The claim is in the store and nothing was sent: a repeat must not pass for relayed.
#[tokio::test(start_paused = true)]
async fn a_record_claimed_too_late_does_not_lose_the_event() {
    let script = Script::new(Outcome::Delivered);
    let relay = Relay::new(
        vec![target("https://t.example/a", Filter::default())],
        Some(script.sender()),
        Arc::new(LateRecord(MemoryDeduper::new())),
    );
    let headers = signed_headers();
    let (text, event) = (body("tx1"), event("tx1"));
    let deliver = || {
        relay.relay(
            &headers,
            text.as_bytes(),
            Some(&event),
            LEASE,
            Instant::now(),
        )
    };
    let late = deliver().await.unwrap_err();
    assert!(matches!(late, WebhookError::Deduper(_)), "{late:?}");
    let repeat = deliver().await.unwrap_err();
    assert!(matches!(repeat, WebhookError::InProgress), "{repeat:?}");
    assert_eq!(script.attempts(), 0);
}
