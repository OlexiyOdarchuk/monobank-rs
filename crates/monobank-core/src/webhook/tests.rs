use std::borrow::Cow;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use super::*;
use crate::error::InvalidRequest;

/// A fetcher that counts its calls and answers from a script: `Ok(id)` gives a key
/// with that id, `Err` a failure. After the script, it repeats its last answer.
struct Bank {
    calls: AtomicUsize,
    answers: Vec<Option<&'static str>>,
    delay: Duration,
}

impl Bank {
    fn new(answers: &[Option<&'static str>]) -> Arc<Self> {
        Arc::new(Self {
            calls: AtomicUsize::new(0),
            answers: answers.to_vec(),
            delay: Duration::from_millis(100),
        })
    }

    fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }

    fn cache(self: &Arc<Self>) -> KeyCache<u32> {
        let bank = Arc::clone(self);
        KeyCache::new(move || {
            let bank = Arc::clone(&bank);
            Box::pin(async move {
                let n = bank.calls.fetch_add(1, Ordering::SeqCst);
                tokio::time::sleep(bank.delay).await;
                let answer = bank
                    .answers
                    .get(n)
                    .or_else(|| bank.answers.last())
                    .copied()
                    .flatten();
                match answer {
                    Some(id) => Ok(BankKey::new(u32::try_from(n).unwrap()).with_id(id)),
                    None => Err(Error::InvalidRequest(InvalidRequest::new("bank down"))),
                }
            })
        })
    }
}

const THROTTLE: Duration = DEFAULT_MIN_REFRESH_INTERVAL;

#[tokio::test(start_paused = true)]
async fn get_fetches_once_and_caches() {
    let bank = Bank::new(&[Some("k1")]);
    let keys = bank.cache();
    assert!(keys.cached().is_none());
    let first = keys.get().await.unwrap();
    let second = keys.get().await.unwrap();
    assert!(Arc::ptr_eq(&first, &second));
    assert_eq!(first.id(), Some("k1"));
    assert_eq!(bank.calls(), 1);
    // The id it already has: no fetch.
    keys.refresh_if("k1").await.unwrap();
    assert_eq!(bank.calls(), 1);
}

#[tokio::test(start_paused = true)]
async fn concurrent_refreshes_fetch_once_and_throttle() {
    let bank = Bank::new(&[Some("k1"), Some("k2"), Some("k3")]);
    let keys = Arc::new(bank.cache());
    keys.get().await.unwrap();
    tokio::time::advance(THROTTLE).await;

    // 50 requests naming the rotated key at once: one fetch, all get its result.
    let tasks: Vec<_> = (0..50)
        .map(|_| {
            let keys = Arc::clone(&keys);
            tokio::spawn(async move { keys.refresh_if("k2").await.unwrap() })
        })
        .collect();
    for t in tasks {
        assert_eq!(t.await.unwrap().id(), Some("k2"));
    }
    assert_eq!(bank.calls(), 2);

    // Another unknown id inside 30 s (a forged request): no fetch, the cached key.
    tokio::time::advance(THROTTLE - Duration::from_secs(1)).await;
    let key = keys.refresh_if("forged").await.unwrap();
    assert_eq!(key.id(), Some("k2"));
    assert_eq!(bank.calls(), 2);

    // After the interval, it may fetch again.
    tokio::time::advance(Duration::from_secs(1)).await;
    let key = keys.refresh_if("k3").await.unwrap();
    assert_eq!(key.id(), Some("k3"));
    assert_eq!(bank.calls(), 3);
}

#[tokio::test(start_paused = true)]
async fn concurrent_forged_ids_fetch_once() {
    // Each request names another id; none matches what the bank returns.
    let bank = Bank::new(&[Some("k1")]);
    let keys = Arc::new(bank.cache());
    let tasks: Vec<_> = (0..50)
        .map(|i| {
            let keys = Arc::clone(&keys);
            tokio::spawn(async move { keys.refresh_if(&format!("forged-{i}")).await.unwrap() })
        })
        .collect();
    for t in tasks {
        assert_eq!(t.await.unwrap().id(), Some("k1"));
    }
    assert_eq!(bank.calls(), 1);
}

#[tokio::test(start_paused = true)]
async fn failed_fetch_keeps_the_old_key_and_retries_later() {
    let bank = Bank::new(&[Some("k1"), None, Some("k2")]);
    let keys = bank.cache();
    let old = keys.get().await.unwrap();
    tokio::time::advance(THROTTLE).await;

    // The bank is down: the old key stays.
    let key = keys.refresh_if("k2").await.unwrap();
    assert!(Arc::ptr_eq(&key, &old));
    assert_eq!(bank.calls(), 2);

    // Throttled: no new attempt yet.
    tokio::time::advance(THROTTLE / 2).await;
    keys.refresh_if("k2").await.unwrap();
    assert_eq!(bank.calls(), 2);

    // The next allowed refresh tries again.
    tokio::time::advance(THROTTLE / 2).await;
    assert_eq!(keys.refresh_if("k2").await.unwrap().id(), Some("k2"));
    assert_eq!(bank.calls(), 3);
}

#[tokio::test(start_paused = true)]
async fn no_key_at_all_is_an_error_with_the_cause() {
    let bank = Bank::new(&[None, Some("k1")]);
    let keys = bank.cache();
    let err = keys.get().await.unwrap_err();
    assert!(err.fetch_error().is_some());
    assert!(std::error::Error::source(&err).is_some());
    // Throttled: the same cause, no new fetch.
    let err = keys.get().await.unwrap_err();
    assert!(err.fetch_error().is_some());
    assert_eq!(bank.calls(), 1);
    let webhook = WebhookError::from(err);
    assert_eq!(webhook.status(), StatusCode::SERVICE_UNAVAILABLE);

    tokio::time::advance(THROTTLE).await;
    assert_eq!(keys.get().await.unwrap().id(), Some("k1"));
    assert_eq!(bank.calls(), 2);
}

#[tokio::test(start_paused = true)]
async fn refresh_after_failure_replaces_a_key_once() {
    let bank = Bank::new(&[Some("a"), Some("a"), Some("a")]);
    let keys = Arc::new(bank.cache());
    let failed = keys.get().await.unwrap();
    tokio::time::advance(THROTTLE).await;

    let tasks: Vec<_> = (0..50)
        .map(|_| {
            let keys = Arc::clone(&keys);
            let failed = Arc::clone(&failed);
            tokio::spawn(async move { keys.refresh_after_failure(&failed).await.unwrap() })
        })
        .collect();
    let mut results = Vec::new();
    for t in tasks {
        results.push(t.await.unwrap());
    }
    assert_eq!(bank.calls(), 2);
    let new = keys.cached().unwrap();
    assert!(!Arc::ptr_eq(&new, &failed));
    assert!(results.iter().all(|k| Arc::ptr_eq(k, &new)));

    // The new key failed too (a forged request): throttled, the same key back.
    let again = keys.refresh_after_failure(&new).await.unwrap();
    assert!(Arc::ptr_eq(&again, &new));
    assert_eq!(bank.calls(), 2);
}

#[tokio::test(start_paused = true)]
async fn a_dropped_fetch_is_resumed_by_the_next_caller() {
    let bank = Bank::new(&[Some("k1"), Some("k2")]);
    let keys = bank.cache();
    keys.get().await.unwrap();
    tokio::time::advance(THROTTLE).await;
    // A client that drops its request while the fetch runs.
    let dropped = tokio::time::timeout(Duration::from_millis(10), keys.refresh_if("k2")).await;
    assert!(dropped.is_err());
    assert_eq!(bank.calls(), 2);
    // The next caller carries that fetch on: the new key, and no second fetch.
    assert_eq!(keys.refresh_if("k2").await.unwrap().id(), Some("k2"));
    assert_eq!(bank.calls(), 2);
}

#[tokio::test(start_paused = true)]
async fn dropped_requests_do_not_keep_the_cache_empty() {
    // The bank rotates its key every round; a forged request each interval starts the
    // fetch and disconnects 10 ms in, before the fetch ends.
    let ids = ["r0", "r1", "r2", "r3", "r4"];
    let bank = Bank::new(&ids.map(Some));
    let keys = bank.cache();
    for (round, id) in ids.into_iter().enumerate() {
        let dropped = tokio::time::timeout(Duration::from_millis(10), keys.refresh_if("x")).await;
        assert!(dropped.is_err());
        tokio::time::advance(Duration::from_secs(5)).await;
        // The bank's real webhook a few seconds later gets the key from that fetch.
        assert_eq!(keys.refresh_if(id).await.unwrap().id(), Some(id));
        assert_eq!(bank.calls(), round + 1);
        tokio::time::advance(THROTTLE).await;
    }
}

#[tokio::test(start_paused = true)]
async fn rotation_is_not_blocked_by_dropped_requests() {
    let bank = Bank::new(&[Some("k1"), Some("k2")]);
    let keys = bank.cache();
    keys.get().await.unwrap();
    tokio::time::advance(THROTTLE).await;
    let dropped = tokio::time::timeout(Duration::from_millis(10), keys.refresh_if("x")).await;
    assert!(dropped.is_err());
    tokio::time::advance(Duration::from_secs(5)).await;
    // The real webhook naming the rotated key, inside the interval: it gets it.
    assert_eq!(keys.refresh_if("k2").await.unwrap().id(), Some("k2"));
    assert_eq!(bank.calls(), 2);
}

#[tokio::test(start_paused = true)]
async fn min_refresh_interval_is_configurable() {
    let bank = Bank::new(&[Some("k1"), Some("k2")]);
    let keys = bank.cache().min_refresh_interval(Duration::from_secs(5));
    keys.get().await.unwrap();
    tokio::time::advance(Duration::from_secs(5)).await;
    assert_eq!(keys.refresh_if("k2").await.unwrap().id(), Some("k2"));
}

#[tokio::test(start_paused = true)]
async fn debug_of_the_cache() {
    let bank = Bank::new(&[Some("k1")]);
    let keys = bank.cache();
    keys.get().await.unwrap();
    let debug = format!("{keys:?}");
    assert!(debug.contains("k1"), "{debug}");
    assert!(debug.contains("30s"), "{debug}");
}

#[test]
fn statuses() {
    let cases = [
        (
            WebhookError::from(SignatureError::Mismatch),
            StatusCode::UNAUTHORIZED,
        ),
        (
            WebhookError::from(InvalidBody::new("invoiceId is empty")),
            StatusCode::BAD_REQUEST,
        ),
        (
            WebhookError::TooLarge { limit: 1 },
            StatusCode::PAYLOAD_TOO_LARGE,
        ),
        (
            WebhookError::Deduper(Error::Deduper("redis down".into())),
            StatusCode::SERVICE_UNAVAILABLE,
        ),
        (
            WebhookError::handler("database down"),
            StatusCode::INTERNAL_SERVER_ERROR,
        ),
    ];
    for (error, status) in cases {
        assert_eq!(error.status(), status, "{error}");
    }
}

#[test]
fn invalid_body_does_not_quote_the_body() {
    let secret = "UA213223130000026007233566001";
    let serde = serde_json::from_str::<u32>(&format!("\"{secret}\"")).unwrap_err();
    assert!(
        serde.to_string().contains(secret),
        "the test needs a quoting error"
    );
    let error = WebhookError::from(InvalidBody::json(serde));
    let shown = format!("{error} {error:?} {error:#}");
    assert!(!shown.contains("UA2132"), "{shown}");
    assert!(shown.contains("another shape"), "{shown}");
    assert!(std::error::Error::source(&error).is_none());
    match &error {
        WebhookError::InvalidBody(body) => assert!(body.serde_error().is_some()),
        other => panic!("{other:?}"),
    }
}

#[test]
fn body_limit() {
    let body = vec![b'x'; DEFAULT_MAX_BODY_BYTES];
    assert!(check_body_size(&body, DEFAULT_MAX_BODY_BYTES).is_ok());
    let body = vec![b'x'; DEFAULT_MAX_BODY_BYTES + 1];
    let err = check_body_size(&body, DEFAULT_MAX_BODY_BYTES).unwrap_err();
    assert_eq!(err.status(), StatusCode::PAYLOAD_TOO_LARGE);
    assert!(err.to_string().contains("1048576"), "{err}");
}

#[test]
fn key_unavailable_made_by_a_receiver_answers_503() {
    let error = WebhookError::from(KeyUnavailable::new());
    assert_eq!(error.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert!(KeyUnavailable::default().fetch_error().is_none());
}

#[test]
fn delivery_helpers() {
    assert_eq!(Delivery::New(1).into_new(), Some(1));
    assert_eq!(Delivery::<u8>::Duplicate.into_new(), None);
    assert!(Delivery::<u8>::Duplicate.is_duplicate());
}

#[test]
fn blocks_are_send_sync_static() {
    fn check<T: Send + Sync + 'static>() {}
    check::<KeyCache<[u8; 65]>>();
    check::<MemoryDeduper>();
    check::<Arc<dyn Deduper>>();
    check::<WebhookError>();
    check::<KeyUnavailable>();
    check::<Delivery<String>>();
}

#[cfg(feature = "axum")]
#[test]
fn into_response_has_the_status() {
    use axum::response::IntoResponse;
    let response = WebhookError::handler("SECRET detail").into_response();
    assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
}

struct Event(Option<&'static str>);

impl DedupKey for Event {
    fn dedup_key(&self) -> Option<Cow<'_, str>> {
        self.0.map(Cow::Borrowed)
    }
}

/// A deduper whose store is down.
struct Broken;

impl Deduper for Broken {
    fn first_seen<'a>(&'a self, _: &'a str) -> crate::BoxFuture<'a, crate::Result<bool>> {
        Box::pin(async { Err(Error::Deduper("store down".into())) })
    }

    fn forget<'a>(&'a self, _: &'a str) -> crate::BoxFuture<'a, crate::Result<()>> {
        Box::pin(async { Err(Error::Deduper("store down".into())) })
    }
}

#[tokio::test]
async fn a_failing_handler_forgets_so_the_redelivery_is_processed() {
    let dedup = MemoryDeduper::new();
    let runs = AtomicUsize::new(0);
    let run = |fail: bool| {
        let runs = &runs;
        move |_: Event| async move {
            runs.fetch_add(1, Ordering::SeqCst);
            if fail { Err("database down") } else { Ok(()) }
        }
    };

    let err = handle_with(&dedup, Event(Some("tx1")), run(true))
        .await
        .unwrap_err();
    assert_eq!(err.status(), StatusCode::INTERNAL_SERVER_ERROR);
    assert!(dedup.is_empty(), "the failed event was forgotten");

    // The bank's redelivery runs the handler again, and now it works.
    handle_with(&dedup, Event(Some("tx1")), run(false))
        .await
        .unwrap();
    assert_eq!(runs.load(Ordering::SeqCst), 2);

    // A third delivery is a duplicate: answered Ok, the handler does not run.
    handle_with(&dedup, Event(Some("tx1")), run(false))
        .await
        .unwrap();
    assert_eq!(runs.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn an_event_without_a_key_always_runs() {
    let dedup = MemoryDeduper::new();
    let runs = AtomicUsize::new(0);
    for _ in 0..2 {
        handle_with(&dedup, Event(None), |_| async {
            runs.fetch_add(1, Ordering::SeqCst);
            Ok::<_, std::convert::Infallible>(())
        })
        .await
        .unwrap();
    }
    assert_eq!(runs.load(Ordering::SeqCst), 2);
    assert!(dedup.is_empty());
}

#[tokio::test]
async fn a_broken_deduper_does_not_run_the_handler() {
    let err = handle_with(&Broken, Event(Some("tx1")), |_| async {
        panic!("must not run");
        #[allow(unreachable_code)]
        Ok::<_, std::convert::Infallible>(())
    })
    .await
    .unwrap_err();
    assert_eq!(err.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert!(matches!(
        claim(&Broken, Event(Some("tx1"))).await,
        Err(WebhookError::Deduper(_))
    ));
}

#[tokio::test]
async fn claim_records_and_leaves_forget_to_the_caller() {
    let dedup = MemoryDeduper::new();
    let delivery = claim(&dedup, Event(Some("tx1"))).await.unwrap();
    let event = delivery.into_new().unwrap();
    assert!(
        claim(&dedup, Event(Some("tx1")))
            .await
            .unwrap()
            .is_duplicate()
    );
    // What `receive`'s caller must do when its processing fails.
    dedup.forget(&event.dedup_key().unwrap()).await.unwrap();
    assert!(
        !claim(&dedup, Event(Some("tx1")))
            .await
            .unwrap()
            .is_duplicate()
    );
    assert!(!claim(&dedup, Event(None)).await.unwrap().is_duplicate());
}

/// A cache whose first fetch behaves as `first` says and whose later fetches return
/// key "k{n}".
fn odd_first_fetch(first: &'static str, calls: &Arc<AtomicUsize>) -> KeyCache<u32> {
    let calls = Arc::clone(calls);
    KeyCache::new(move || {
        let n = calls.fetch_add(1, Ordering::SeqCst);
        Box::pin(async move {
            if n == 0 {
                match first {
                    "panic" => panic!("the fetcher broke"),
                    _ => std::future::pending::<()>().await,
                }
            }
            Ok(BankKey::new(u32::try_from(n).unwrap()).with_id(format!("k{n}")))
        })
    })
}

#[tokio::test(start_paused = true)]
async fn a_panicking_fetch_does_not_break_the_cache() {
    let calls = Arc::new(AtomicUsize::new(0));
    let keys = Arc::new(odd_first_fetch("panic", &calls));
    let task = {
        let keys = Arc::clone(&keys);
        tokio::spawn(async move { keys.get().await.map(|_| ()) })
    };
    assert!(task.await.unwrap_err().is_panic());
    // Inside the interval: no new fetch, and no panic from the dead future either.
    assert!(keys.get().await.is_err());
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    tokio::time::advance(THROTTLE).await;
    assert_eq!(keys.get().await.unwrap().id(), Some("k1"));
}

#[tokio::test(start_paused = true)]
async fn a_hung_fetch_is_given_up_after_the_interval() {
    let calls = Arc::new(AtomicUsize::new(0));
    let keys = odd_first_fetch("hang", &calls);
    let five = Duration::from_secs(5);
    assert!(tokio::time::timeout(five, keys.get()).await.is_err());
    // Inside the interval the hung fetch is carried on, not replaced.
    assert!(tokio::time::timeout(five, keys.get()).await.is_err());
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    // Past the interval, but a parked fetch gets 60 s: still carried on.
    tokio::time::advance(THROTTLE).await;
    assert!(tokio::time::timeout(five, keys.get()).await.is_err());
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    tokio::time::advance(keys::PARKED_FETCH_LIMIT).await;
    let key = tokio::time::timeout(five, keys.get())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(key.id(), Some("k1"));
    assert_eq!(calls.load(Ordering::SeqCst), 2);
}

#[tokio::test(start_paused = true)]
async fn a_slow_fetch_finishes_with_a_short_interval() {
    // Interval 5 s, a fetch of 6 s, callers that give up after 5 s: the second
    // caller carries the first fetch on instead of throwing it away.
    let mut bank = Bank::new(&[Some("k1")]);
    Arc::get_mut(&mut bank).unwrap().delay = Duration::from_secs(6);
    let keys = bank.cache().min_refresh_interval(Duration::from_secs(5));
    let five = Duration::from_secs(5);
    let mut key = None;
    for _ in 0..4 {
        if let Ok(result) = tokio::time::timeout(five, keys.get()).await {
            key = Some(result.unwrap());
            break;
        }
    }
    assert_eq!(key.unwrap().id(), Some("k1"));
    assert_eq!(bank.calls(), 1);
}

#[tokio::test]
async fn an_empty_key_is_no_key() {
    let dedup = MemoryDeduper::new();
    for _ in 0..2 {
        assert!(!claim(&dedup, Event(Some(""))).await.unwrap().is_duplicate());
    }
    forget(&dedup, &Event(Some(""))).await.unwrap();
    assert!(dedup.is_empty());
}

#[tokio::test]
async fn forget_helper_makes_an_event_new_again() {
    let dedup = MemoryDeduper::new();
    let event = claim(&dedup, Event(Some("tx1")))
        .await
        .unwrap()
        .into_new()
        .unwrap();
    forget(&dedup, &event).await.unwrap();
    assert!(
        !claim(&dedup, Event(Some("tx1")))
            .await
            .unwrap()
            .is_duplicate()
    );
    forget(&dedup, &Event(None)).await.unwrap();
    let err = forget(&Broken, &event).await.unwrap_err();
    assert_eq!(err.status(), StatusCode::SERVICE_UNAVAILABLE);
}
