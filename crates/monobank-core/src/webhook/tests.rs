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
const FAILURE_PAUSE: Duration = Duration::from_secs(5);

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
    tokio::time::advance(FAILURE_PAUSE - Duration::from_millis(1)).await;
    keys.refresh_if("k2").await.unwrap();
    assert_eq!(bank.calls(), 2);

    // The next allowed refresh, 5 s after the failure, tries again.
    tokio::time::advance(Duration::from_millis(1)).await;
    assert_eq!(keys.refresh_if("k2").await.unwrap().id(), Some("k2"));
    assert_eq!(bank.calls(), 3);

    // After a success it is the whole interval again.
    tokio::time::advance(FAILURE_PAUSE).await;
    keys.refresh_if("forged").await.unwrap();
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

    tokio::time::advance(FAILURE_PAUSE).await;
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
        (WebhookError::InProgress, StatusCode::SERVICE_UNAVAILABLE),
        (WebhookError::ShuttingDown, StatusCode::SERVICE_UNAVAILABLE),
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
    assert_eq!(Delivery::<u8>::New(1).into_new(), Some(1));
    assert_eq!(Delivery::<u8>::Duplicate.into_new(), None);
    assert!(Delivery::<u8>::Duplicate.is_duplicate());
    let stale = Delivery::<u8, &str>::Stale("old");
    assert!(stale.is_stale() && !stale.is_duplicate());
    assert_eq!(stale.into_new(), None);
    let other = Delivery::<u8, &str, &str>::OtherAccount("not ours");
    assert!(other.is_other_account() && !other.is_stale() && !other.is_duplicate());
    assert_eq!(other.into_new(), None);
    // With the default `S` and `O`, `Stale` and `OtherAccount` cannot occur and a match
    // needs no arm for them.
    match Delivery::<u8>::Duplicate {
        Delivery::New(_) | Delivery::Duplicate => {}
    }
}

#[test]
fn blocks_are_send_sync_static() {
    fn check<T: Send + Sync + 'static>() {}
    check::<KeyCache<[u8; 65]>>();
    check::<MemoryDeduper>();
    check::<Claim>();
    check::<Pending<String>>();
    check::<ClaimToken>();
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

#[derive(Debug)]
struct Event(Option<&'static str>);

impl DedupKey for Event {
    fn dedup_key(&self) -> Option<Cow<'_, str>> {
        self.0.map(Cow::Borrowed)
    }
}

const LEASE: Duration = DEFAULT_LEASE;

/// A deduper whose store is down.
struct Broken;

impl Deduper for Broken {
    fn claim<'a>(&'a self, _: &'a str, _: Duration) -> crate::BoxFuture<'a, crate::Result<Claim>> {
        Box::pin(async { Err(Error::Deduper("store down".into())) })
    }

    fn confirm<'a>(&'a self, _: &'a str) -> crate::BoxFuture<'a, crate::Result<()>> {
        Box::pin(async { Err(Error::Deduper("store down".into())) })
    }

    fn release<'a>(
        &'a self,
        _: &'a str,
        _: &'a ClaimToken,
    ) -> crate::BoxFuture<'a, crate::Result<()>> {
        Box::pin(async { Err(Error::Deduper("store down".into())) })
    }
}

/// A deduper that claims, then cannot confirm or release.
struct ClaimsOnly(MemoryDeduper);

impl Deduper for ClaimsOnly {
    fn claim<'a>(
        &'a self,
        key: &'a str,
        lease: Duration,
    ) -> crate::BoxFuture<'a, crate::Result<Claim>> {
        self.0.claim(key, lease)
    }

    fn confirm<'a>(&'a self, key: &'a str) -> crate::BoxFuture<'a, crate::Result<()>> {
        Box::pin(async move { Broken.confirm(key).await })
    }

    fn release<'a>(
        &'a self,
        key: &'a str,
        token: &'a ClaimToken,
    ) -> crate::BoxFuture<'a, crate::Result<()>> {
        Box::pin(async move { Broken.release(key, token).await })
    }
}

/// A handler that counts its runs and fails when told to.
fn counting<'a>(runs: &'a AtomicUsize, fail: bool) -> impl FnOnce(Event) -> BoxResult<'a> + 'a {
    move |_| {
        Box::pin(async move {
            runs.fetch_add(1, Ordering::SeqCst);
            if fail { Err("database down") } else { Ok(()) }
        })
    }
}

type BoxResult<'a> = std::pin::Pin<Box<dyn Future<Output = Result<(), &'static str>> + Send + 'a>>;

#[tokio::test(start_paused = true)]
async fn a_failing_handler_releases_so_the_redelivery_is_processed() {
    let dedup = MemoryDeduper::new();
    let runs = AtomicUsize::new(0);

    let err = handle_with(&dedup, Event(Some("tx1")), LEASE, counting(&runs, true))
        .await
        .unwrap_err();
    assert_eq!(err.status(), StatusCode::INTERNAL_SERVER_ERROR);
    assert!(dedup.is_empty(), "the failed event was released");

    // The bank's redelivery runs the handler again, and now it works.
    handle_with(&dedup, Event(Some("tx1")), LEASE, counting(&runs, false))
        .await
        .unwrap();
    assert_eq!(runs.load(Ordering::SeqCst), 2);

    // A third delivery is a duplicate: answered Ok, the handler does not run, also
    // long after any lease.
    tokio::time::advance(LEASE * 100).await;
    handle_with(&dedup, Event(Some("tx1")), LEASE, counting(&runs, false))
        .await
        .unwrap();
    assert_eq!(runs.load(Ordering::SeqCst), 2);
}

#[tokio::test(start_paused = true)]
async fn a_dropped_handler_is_run_again_by_the_redelivery_after_the_lease() {
    let dedup = MemoryDeduper::new();
    let runs = AtomicUsize::new(0);

    // The bank hangs up after 5 s and the framework drops the request's future while
    // the handler is still running.
    let dropped = tokio::time::timeout(
        Duration::from_secs(5),
        handle_with(&dedup, Event(Some("tx1")), LEASE, |_| async {
            runs.fetch_add(1, Ordering::SeqCst);
            std::future::pending::<Result<(), &str>>().await
        }),
    )
    .await;
    assert!(dropped.is_err());
    assert_eq!(runs.load(Ordering::SeqCst), 1);

    // Inside the lease the claim holds: 503, the handler does not run.
    let err = handle_with(&dedup, Event(Some("tx1")), LEASE, counting(&runs, false))
        .await
        .unwrap_err();
    assert!(matches!(err, WebhookError::InProgress), "{err:?}");
    assert_eq!(err.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(runs.load(Ordering::SeqCst), 1);

    // The bank's redelivery 60 s later: the lease ran out, the handler runs.
    tokio::time::advance(Duration::from_secs(55)).await;
    handle_with(&dedup, Event(Some("tx1")), LEASE, counting(&runs, false))
        .await
        .unwrap();
    assert_eq!(runs.load(Ordering::SeqCst), 2);
    let delivery = claim(&dedup, Event(Some("tx1")), LEASE).await.unwrap();
    assert!(delivery.is_duplicate());
}

#[tokio::test(start_paused = true)]
async fn a_concurrent_duplicate_gets_503_and_the_first_one_decides() {
    for first_fails in [false, true] {
        let dedup = Arc::new(MemoryDeduper::new());
        let runs = Arc::new(AtomicUsize::new(0));
        let (finish, finished) = tokio::sync::oneshot::channel::<()>();
        let first = {
            let dedup = Arc::clone(&dedup);
            let runs = Arc::clone(&runs);
            tokio::spawn(async move {
                handle_with(&*dedup, Event(Some("tx1")), LEASE, |_| async move {
                    runs.fetch_add(1, Ordering::SeqCst);
                    let _ = finished.await;
                    if first_fails {
                        Err("database down")
                    } else {
                        Ok(())
                    }
                })
                .await
            })
        };
        // Let the first delivery claim the key and start its handler.
        while runs.load(Ordering::SeqCst) == 0 {
            tokio::task::yield_now().await;
        }

        let err = handle_with(&*dedup, Event(Some("tx1")), LEASE, counting(&runs, false))
            .await
            .unwrap_err();
        assert!(matches!(err, WebhookError::InProgress), "{err:?}");
        assert!(matches!(
            claim(&*dedup, Event(Some("tx1")), LEASE).await,
            Err(WebhookError::InProgress)
        ));
        assert_eq!(runs.load(Ordering::SeqCst), 1, "the duplicate did not run");

        finish.send(()).unwrap();
        assert_eq!(first.await.unwrap().is_err(), first_fails);

        // The bank's next delivery: a duplicate after a success, run after a failure.
        handle_with(&*dedup, Event(Some("tx1")), LEASE, counting(&runs, false))
            .await
            .unwrap();
        let expected = if first_fails { 2 } else { 1 };
        assert_eq!(runs.load(Ordering::SeqCst), expected);
    }
}

#[tokio::test(start_paused = true)]
async fn a_handler_that_outlives_its_lease_does_not_release_the_next_claim() {
    let dedup = Arc::new(MemoryDeduper::new());
    let (finish, finished) = tokio::sync::oneshot::channel::<()>();
    let slow = {
        let dedup = Arc::clone(&dedup);
        tokio::spawn(async move {
            handle_with(&*dedup, Event(Some("tx1")), LEASE, |_| async move {
                let _ = finished.await;
                Err::<(), _>("too late anyway")
            })
            .await
        })
    };
    tokio::task::yield_now().await;
    tokio::time::advance(LEASE).await;

    // The redelivery after the lease claims the key...
    let pending = claim(&*dedup, Event(Some("tx1")), LEASE)
        .await
        .unwrap()
        .into_new()
        .unwrap();
    // ...and the slow handler failing now releases only its own claim (by its token),
    // which leaves the redelivery's alone.
    finish.send(()).unwrap();
    assert!(slow.await.unwrap().is_err());
    assert!(matches!(
        claim(&*dedup, Event(Some("tx1")), LEASE).await,
        Err(WebhookError::InProgress)
    ));
    pending.confirm().await;
    assert!(
        claim(&*dedup, Event(Some("tx1")), LEASE)
            .await
            .unwrap()
            .is_duplicate()
    );
}

#[tokio::test(start_paused = true)]
async fn a_pending_event_handled_later_confirms_or_releases() {
    let dedup: Arc<dyn Deduper> = Arc::new(MemoryDeduper::new());
    let runs = AtomicUsize::new(0);

    // Claimed first, handled after other work (a relay queueing it): a failure
    // releases the claim, so the redelivery is processed.
    let Delivery::New(pending) = claim(Arc::clone(&dedup), Event(Some("tx1")), LEASE)
        .await
        .unwrap()
    else {
        panic!("new");
    };
    let err = pending.handle(counting(&runs, true)).await.unwrap_err();
    assert_eq!(err.status(), StatusCode::INTERNAL_SERVER_ERROR);

    let Delivery::New(pending) = claim(Arc::clone(&dedup), Event(Some("tx1")), LEASE)
        .await
        .unwrap()
    else {
        panic!("released, so new again");
    };
    pending.handle(counting(&runs, false)).await.unwrap();
    assert!(
        claim(&*dedup, Event(Some("tx1")), LEASE)
            .await
            .unwrap()
            .is_duplicate()
    );
    assert_eq!(runs.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn an_event_without_a_key_always_runs() {
    let dedup = MemoryDeduper::new();
    let runs = AtomicUsize::new(0);
    for fail in [false, true, false] {
        let _ = handle_with(&dedup, Event(None), LEASE, counting(&runs, fail)).await;
    }
    assert_eq!(runs.load(Ordering::SeqCst), 3);
    assert!(dedup.is_empty());
}

#[tokio::test]
async fn a_broken_deduper_does_not_run_the_handler() {
    let runs = AtomicUsize::new(0);
    let err = handle_with(&Broken, Event(Some("tx1")), LEASE, counting(&runs, false))
        .await
        .unwrap_err();
    assert_eq!(err.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(runs.load(Ordering::SeqCst), 0);
    assert!(matches!(
        claim(&Broken, Event(Some("tx1")), LEASE).await,
        Err(WebhookError::Deduper(_))
    ));
}

#[tokio::test(start_paused = true)]
async fn confirm_or_release_failing_keeps_the_handlers_result() {
    let dedup = ClaimsOnly(MemoryDeduper::new());
    let runs = AtomicUsize::new(0);
    // Processed but not confirmed: still Ok, the bank must not deliver again.
    handle_with(&dedup, Event(Some("ok")), LEASE, counting(&runs, false))
        .await
        .unwrap();
    // Failed and not released: still the handler's 500.
    let err = handle_with(&dedup, Event(Some("bad")), LEASE, counting(&runs, true))
        .await
        .unwrap_err();
    assert!(matches!(err, WebhookError::Handler(_)), "{err:?}");
    // Both claims hold until the lease runs out, then the keys are free.
    for key in ["ok", "bad"] {
        assert!(matches!(
            claim(&dedup, Event(Some(key)), LEASE).await,
            Err(WebhookError::InProgress)
        ));
    }
    tokio::time::advance(LEASE).await;
    for key in ["ok", "bad"] {
        assert!(
            !claim(&dedup, Event(Some(key)), LEASE)
                .await
                .unwrap()
                .is_duplicate()
        );
    }
}

#[tokio::test(start_paused = true)]
async fn claim_then_confirm_or_release_by_the_caller() {
    let dedup = MemoryDeduper::new();
    let pending = claim(&dedup, Event(Some("tx1")), LEASE)
        .await
        .unwrap()
        .into_new()
        .unwrap();
    assert_eq!(pending.event().0, Some("tx1"));
    assert!(format!("{pending:?}").starts_with("Pending"));
    assert!(matches!(
        claim(&dedup, Event(Some("tx1")), LEASE).await,
        Err(WebhookError::InProgress)
    ));
    // What `receive`'s caller does when its processing fails...
    pending.release().await.unwrap();
    let pending = claim(&dedup, Event(Some("tx1")), LEASE)
        .await
        .unwrap()
        .into_new()
        .unwrap();
    // ...and when it succeeds.
    pending.confirm().await;
    assert!(
        claim(&dedup, Event(Some("tx1")), LEASE)
            .await
            .unwrap()
            .is_duplicate()
    );

    // A pending event that is dropped, or turned into its event, holds the claim
    // until the lease runs out.
    let event = claim(&dedup, Event(Some("tx2")), LEASE)
        .await
        .unwrap()
        .into_new()
        .unwrap()
        .into_event();
    assert_eq!(event.0, Some("tx2"));
    assert!(matches!(
        claim(&dedup, Event(Some("tx2")), LEASE).await,
        Err(WebhookError::InProgress)
    ));
    tokio::time::advance(LEASE).await;
    assert!(
        !claim(&dedup, Event(Some("tx2")), LEASE)
            .await
            .unwrap()
            .is_duplicate()
    );

    // Without a key: always new, nothing recorded, nothing to confirm or release.
    for _ in 0..2 {
        let keyless = claim(&dedup, Event(None), LEASE).await.unwrap();
        keyless.into_new().unwrap().confirm().await;
    }
    let keyless = claim(&dedup, Event(None), LEASE).await.unwrap();
    keyless.into_new().unwrap().release().await.unwrap();
    assert_eq!(dedup.len(), 2);

    // A store that fails on confirm and release: confirm only logs (the claim then
    // holds until its lease runs out), release reports it.
    let broken = ClaimsOnly(MemoryDeduper::new());
    let confirmed = claim(&broken, Event(Some("a")), LEASE)
        .await
        .unwrap()
        .into_new()
        .unwrap();
    confirmed.confirm().await;
    assert!(matches!(
        claim(&broken, Event(Some("a")), LEASE).await,
        Err(WebhookError::InProgress)
    ));
    let released = claim(&broken, Event(Some("b")), LEASE)
        .await
        .unwrap()
        .into_new()
        .unwrap();
    let err = released.release().await.unwrap_err();
    assert_eq!(err.status(), StatusCode::SERVICE_UNAVAILABLE);
}

#[tokio::test]
async fn an_empty_key_is_no_key() {
    let dedup = MemoryDeduper::new();
    for confirm in [true, false] {
        let pending = claim(&dedup, Event(Some("")), LEASE)
            .await
            .unwrap()
            .into_new()
            .unwrap();
        if confirm {
            pending.confirm().await;
        } else {
            pending.release().await.unwrap();
        }
    }
    assert!(dedup.is_empty());
}

#[cfg(feature = "axum")]
#[test]
fn in_progress_answers_503_with_a_fixed_text() {
    use axum::response::IntoResponse;
    let response = WebhookError::InProgress.into_response();
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
}

mod interleavings {
    //! Deliveries of one webhook, interleaved in any order with the clock: each claims,
    //! then succeeds (confirm), fails (release with its token, whenever that is, also
    //! after its lease ran out) or never finishes (a dropped future, a crash).

    use proptest::prelude::*;

    use super::*;

    #[derive(Debug, Clone, Copy)]
    enum Step {
        Claim(usize),
        Succeed(usize),
        Fail(usize),
        Wait(u64),
    }

    #[derive(Debug, Clone, Copy, PartialEq)]
    enum Delivery {
        NotYet,
        Holding { since: u64 },
        Over,
    }

    const DELIVERIES: usize = 4;

    fn kind(claim: &Claim) -> &'static str {
        match claim {
            Claim::Claimed(_) => "claimed",
            Claim::InProgress => "in progress",
            Claim::Done => "done",
        }
    }
    const LEASE_SECS: u64 = 30;

    fn step() -> impl Strategy<Value = Step> {
        prop_oneof![
            (0..DELIVERIES).prop_map(Step::Claim),
            (0..DELIVERIES).prop_map(Step::Succeed),
            (0..DELIVERIES).prop_map(Step::Fail),
            // Mostly around the lease's end, where the states change.
            prop_oneof![Just(1_u64), Just(29), Just(30), Just(31), 0..45_u64].prop_map(Step::Wait),
        ]
    }

    fn run(steps: &[Step]) -> Result<(), TestCaseError> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .start_paused(true)
            .build()
            .unwrap();
        runtime.block_on(async {
            let lease = Duration::from_secs(LEASE_SECS);
            let dedup = MemoryDeduper::with_capacity(8);
            let mut deliveries = [Delivery::NotYet; DELIVERIES];
            let mut tokens: [Option<ClaimToken>; DELIVERIES] = Default::default();
            let mut confirmed = false;
            let mut now = 0_u64;
            let holds = |d: &Delivery, now: u64| {
                matches!(d, Delivery::Holding { since } if now - since < LEASE_SECS)
            };
            for &step in steps {
                match step {
                    Step::Wait(secs) => {
                        tokio::time::advance(Duration::from_secs(secs)).await;
                        now += secs;
                    }
                    Step::Claim(i) => {
                        if deliveries[i] != Delivery::NotYet {
                            continue;
                        }
                        let others_hold = deliveries
                            .iter()
                            .enumerate()
                            .any(|(j, d)| j != i && holds(d, now));
                        let found = dedup.claim("tx", lease).await.unwrap();
                        let expected = if confirmed {
                            "done"
                        } else if others_hold {
                            "in progress"
                        } else {
                            "claimed"
                        };
                        prop_assert_eq!(kind(&found), expected, "{:?} at {}s", deliveries, now);
                        deliveries[i] = if let Claim::Claimed(token) = found {
                            tokens[i] = Some(token);
                            Delivery::Holding { since: now }
                        } else {
                            Delivery::Over
                        };
                    }
                    Step::Succeed(i) => {
                        if let Delivery::Holding { .. } = deliveries[i] {
                            dedup.confirm("tx").await.unwrap();
                            confirmed = true;
                            deliveries[i] = Delivery::Over;
                        }
                    }
                    Step::Fail(i) => {
                        if let (Delivery::Holding { .. }, Some(token)) = (deliveries[i], &tokens[i]) {
                            dedup.release("tx", token).await.unwrap();
                            deliveries[i] = Delivery::Over;
                        }
                    }
                }
            }
            // Never lost: once every lease has run out, the next delivery is processed,
            // unless one of them was.
            tokio::time::advance(lease).await;
            let last = dedup.claim("tx", lease).await.unwrap();
            let expected = if confirmed { "done" } else { "claimed" };
            prop_assert_eq!(kind(&last), expected);
            Ok(())
        })
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(2_000))]

        #[test]
        fn deliveries_never_overlap_and_are_never_lost(
            steps in proptest::collection::vec(step(), 1..40)
        ) {
            run(&steps)?;
        }
    }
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

/// The bank waits 5 s, and sends the webhook again after about 60 s: a fetch that hangs
/// from the first delivery must not cost the repeat too, neither with no key yet nor with
/// one the bank has replaced.
#[tokio::test(start_paused = true)]
async fn a_hung_fetch_does_not_cost_the_repeat_60_s_later() {
    let three = Duration::from_secs(3);
    // An interval longer than the limit must not stretch it, nor the pause after it.
    for interval in [THROTTLE, Duration::from_secs(600)] {
        for repeat in [58, 60, 61, 63, 64, 66] {
            for hung in [0, 1] {
                let calls = Arc::new(AtomicUsize::new(0));
                let keys = {
                    let calls = Arc::clone(&calls);
                    KeyCache::new(move || {
                        let n = calls.fetch_add(1, Ordering::SeqCst);
                        Box::pin(async move {
                            if n == hung {
                                std::future::pending::<()>().await;
                            }
                            Ok(BankKey::new(0_u32).with_id(format!("k{n}")))
                        })
                    })
                    .min_refresh_interval(interval)
                };
                if hung == 1 {
                    assert_eq!(keys.get().await.unwrap().id(), Some("k0"));
                    tokio::time::advance(interval).await;
                }
                let new = format!("k{}", hung + 1);
                let start = Instant::now();
                let at = |millis| tokio::time::sleep_until(start + Duration::from_millis(millis));
                assert!(
                    tokio::time::timeout(three, keys.refresh_if(&new))
                        .await
                        .is_err()
                );
                // Until the limit other deliveries carry the hung fetch on.
                at(41_000).await;
                assert!(
                    tokio::time::timeout(three, keys.refresh_if(&new))
                        .await
                        .is_err()
                );
                // The limit is 45 s and the pause after it 5 s: no new fetch before both.
                at(49_999).await;
                let early = keys.refresh_if(&new).await;
                assert!(early.map_or(true, |key| key.id() == Some("k0")));
                assert_eq!(calls.load(Ordering::SeqCst), hung + 1);
                at(repeat * 1_000).await;
                let key = tokio::time::timeout(three, keys.refresh_if(&new)).await;
                assert_eq!(
                    key.unwrap().unwrap().id(),
                    Some(new.as_str()),
                    "at {repeat} s"
                );
                assert_eq!(calls.load(Ordering::SeqCst), hung + 2);
            }
        }
    }
}

/// The limit holds for a caller that waits without a timeout of its own, and for those
/// waiting behind it.
#[tokio::test(start_paused = true)]
async fn a_hung_fetch_ends_for_those_who_wait_for_it() {
    let calls = Arc::new(AtomicUsize::new(0));
    let keys = odd_first_fetch("hang", &calls);
    let start = Instant::now();
    let (first, second) = tokio::join!(keys.get(), keys.get());
    assert!(first.is_err() && second.is_err());
    assert_eq!(start.elapsed().as_secs(), 45);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    tokio::time::advance(FAILURE_PAUSE).await;
    assert_eq!(keys.get().await.unwrap().id(), Some("k1"));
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

#[test]
fn log_names_only_identify_the_variant() {
    for (error, expected) in [
        (WebhookError::from(SignatureError::Mismatch), "Signature"),
        (
            WebhookError::from(InvalidBody::new("private field")),
            "InvalidBody",
        ),
        (WebhookError::TooLarge { limit: 42 }, "TooLarge"),
        (WebhookError::from(KeyUnavailable::new()), "KeyUnavailable"),
        (WebhookError::InProgress, "InProgress"),
        (WebhookError::ShuttingDown, "ShuttingDown"),
        (
            WebhookError::Deduper(Error::Deduper("private key".into())),
            "Deduper",
        ),
        (WebhookError::handler("private data"), "Handler"),
        (WebhookError::TokensUnavailable(None), "TokensUnavailable"),
        (
            WebhookError::TokensUnavailable(Some("private store".into())),
            "TokensUnavailable",
        ),
        (
            WebhookError::OutsideWindow {
                seconds_behind: 301,
            },
            "OutsideWindow",
        ),
        (WebhookError::UnsupportedVersion, "UnsupportedVersion"),
        (WebhookError::IncompleteBody, "IncompleteBody"),
    ] {
        assert_eq!(error.log_name(), expected);
    }
}

// corp-api retries a 408, a 429 and a 5xx, and no other 4xx (spec, tag `webhooks`).
// The maintainer's decisions of 2026-12-23 (#177): a token list that cannot be read or
// is empty, a valid signature outside the window and an unknown signature version are
// answered 503, a body that did not arrive whole 408.
#[test]
fn answers_the_bank_retries() {
    for (error, expected) in [
        (WebhookError::TokensUnavailable(None), 503),
        (WebhookError::TokensUnavailable(Some("store".into())), 503),
        (
            WebhookError::OutsideWindow {
                seconds_behind: 301,
            },
            503,
        ),
        (
            WebhookError::OutsideWindow {
                seconds_behind: -301,
            },
            503,
        ),
        (WebhookError::UnsupportedVersion, 503),
        (WebhookError::IncompleteBody, 408),
    ] {
        assert_eq!(error.status().as_u16(), expected, "{}", error.log_name());
    }
}

#[test]
fn the_window_says_which_way_the_clock_is_off() {
    let behind = WebhookError::OutsideWindow {
        seconds_behind: 301,
    }
    .to_string();
    let ahead = WebhookError::OutsideWindow {
        seconds_behind: -400,
    }
    .to_string();
    assert!(
        behind.contains("301 s behind this server's clock"),
        "{behind}"
    );
    assert!(
        ahead.contains("400 s ahead of this server's clock"),
        "{ahead}"
    );
    // The token store's own error is the source, not part of the text.
    let error = WebhookError::TokensUnavailable(Some("PRIVATE".into()));
    assert!(!error.to_string().contains("PRIVATE"));
    assert!(std::error::Error::source(&error).is_some());
    assert!(std::error::Error::source(&WebhookError::TokensUnavailable(None)).is_none());
}

#[test]
fn only_what_needs_a_look_is_logged_as_a_warning() {
    use tracing::Level;

    for (error, expected) in [
        (WebhookError::from(SignatureError::Mismatch), Level::DEBUG),
        (WebhookError::TooLarge { limit: 42 }, Level::DEBUG),
        (WebhookError::from(KeyUnavailable::new()), Level::DEBUG),
        (WebhookError::InProgress, Level::DEBUG),
        (WebhookError::ShuttingDown, Level::DEBUG),
        (WebhookError::from(InvalidBody::new("field")), Level::WARN),
        (
            WebhookError::Deduper(Error::Deduper("store".into())),
            Level::WARN,
        ),
        (WebhookError::handler("failed"), Level::WARN),
        (WebhookError::IncompleteBody, Level::DEBUG),
        (WebhookError::TokensUnavailable(None), Level::WARN),
        (
            WebhookError::OutsideWindow {
                seconds_behind: 301,
            },
            Level::WARN,
        ),
        (WebhookError::UnsupportedVersion, Level::ERROR),
    ] {
        assert_eq!(error.log_level(), expected, "{}", error.log_name());
    }
}

fn deliveries(dedup: impl Deduper + 'static) -> Deliveries {
    Deliveries::new(Arc::new(dedup), LEASE, "test", None)
}

/// An event that is a state of an object.
struct State(&'static str, &'static str);

impl DedupKey for State {
    fn dedup_key(&self) -> Option<Cow<'_, str>> {
        Some(Cow::Owned(format!("{}|{}", self.0, self.1)))
    }

    fn serial_key(&self) -> Option<Cow<'_, str>> {
        Some(Cow::Borrowed(self.0))
    }
}

#[tokio::test(start_paused = true)]
async fn nothing_is_held_once_everybody_left() {
    let d = deliveries(MemoryDeduper::new());
    let first = d
        .receive(State("a", "1"), d.direct())
        .await
        .unwrap()
        .into_new()
        .unwrap();
    // Waiters that give up: a repeat, and another state.
    for state in ["1", "2"] {
        let waiting = d.receive(State("a", state), d.direct());
        assert!(
            tokio::time::timeout(Duration::from_secs(1), waiting)
                .await
                .is_err(),
            "{state}"
        );
    }
    assert_eq!(d.wait(Duration::ZERO).await, 1, "a pending event runs");
    first.confirm().await;
    assert_eq!(d.wait(Duration::ZERO).await, 0);
    assert_eq!(d.keys_in_memory(), 0);
}

#[tokio::test(start_paused = true)]
async fn a_dropped_or_opened_pending_event_lets_the_next_delivery_ask_the_store() {
    let d = deliveries(MemoryDeduper::new());
    for open in [false, true] {
        let pending = d
            .receive(Event(Some("tx1")), d.direct())
            .await
            .unwrap()
            .into_new()
            .unwrap();
        if open {
            let _ = pending.into_event();
        } else {
            drop(pending);
        }
        // The claim in the store holds until its lease ends, as after a crash.
        let again = d.receive(Event(Some("tx1")), d.direct()).await;
        assert!(matches!(again, Err(WebhookError::InProgress)));
        assert_eq!(d.keys_in_memory(), 0);
        tokio::time::advance(LEASE).await;
    }
}

/// A direct call is answered before the bank gives up on it (5 s, personal), whatever
/// the first delivery does: 3 s from its arrival, then 503.
#[tokio::test(start_paused = true)]
async fn a_direct_call_waits_3_seconds_at_most() {
    let d = deliveries(MemoryDeduper::new());
    let first = d
        .receive(State("a", "1"), d.direct())
        .await
        .unwrap()
        .into_new()
        .unwrap();
    let runs = AtomicUsize::new(0);
    // A repeat, and another state of the same object.
    for state in ["1", "2"] {
        let start = Instant::now();
        let received = d.receive(State("a", state), d.direct()).await;
        assert!(matches!(received, Err(WebhookError::InProgress)), "{state}");
        assert_eq!(start.elapsed().as_secs(), 3, "{state}");
        let start = Instant::now();
        let handled = d
            .handle(State("a", state), d.direct(), |_| async {
                runs.fetch_add(1, Ordering::SeqCst);
                Ok::<_, &str>(())
            })
            .await;
        assert!(matches!(handled, Err(WebhookError::InProgress)), "{state}");
        assert_eq!(start.elapsed().as_secs(), 3, "{state}");
    }
    // The time goes from the arrival: what the key fetch took is gone.
    let origin = d.direct();
    tokio::time::advance(Duration::from_secs(2)).await;
    let start = Instant::now();
    let late = d.receive(State("a", "2"), origin).await;
    assert!(matches!(late, Err(WebhookError::InProgress)));
    assert_eq!(start.elapsed().as_secs(), 1);
    // Once it is free, a delivery with no time left takes it all the same.
    let origin = d.direct();
    tokio::time::advance(Duration::from_secs(4)).await;
    first.confirm().await;
    assert!(
        d.receive(State("a", "2"), origin)
            .await
            .unwrap()
            .into_new()
            .is_some()
    );
    assert_eq!(runs.load(Ordering::SeqCst), 0);
    assert_eq!(d.keys_in_memory(), 0);
}

/// A `Pending` that is never dropped blocks its event and its object until its lease
/// ends, as its claim in the store does, and not for the life of the process.
#[tokio::test(start_paused = true)]
async fn a_leaked_pending_event_blocks_until_its_lease_ends() {
    let d = deliveries(MemoryDeduper::new());
    let leaked = d.receive(State("a", "1"), d.direct()).await.unwrap();
    std::mem::forget(leaked);
    tokio::time::sleep(LEASE - Duration::from_secs(1)).await;
    // Still held: this one waits the last second, and then has its turn.
    let start = Instant::now();
    let next = d.receive(State("a", "2"), d.direct()).await.unwrap();
    assert_eq!(start.elapsed().as_secs(), 1);
    next.into_new().unwrap().confirm().await;
    let again = d.receive(State("a", "1"), d.direct()).await.unwrap();
    again.into_new().unwrap().confirm().await;
    // Nothing says that the leaked one was dealt with.
    assert_eq!(d.wait(Duration::ZERO).await, 1);
    assert_eq!(d.keys_in_memory(), 0);
}

/// `Pending::handle` runs a handler, which is alive for as long as it runs: its event is
/// held past the lease, as in a receiver's `handle`.
#[tokio::test(start_paused = true)]
async fn a_pending_event_being_handled_is_held_past_its_lease() {
    let d = deliveries(MemoryDeduper::new());
    let pending = d
        .receive(Event(Some("tx1")), d.direct())
        .await
        .unwrap()
        .into_new()
        .unwrap();
    let handling = tokio::spawn(pending.handle(|_| async {
        tokio::time::sleep(LEASE * 2).await;
        Ok::<_, &str>(())
    }));
    tokio::time::sleep(LEASE + Duration::from_secs(1)).await;
    let repeat = d.receive(Event(Some("tx1")), d.direct()).await;
    assert!(matches!(repeat, Err(WebhookError::InProgress)));
    handling.await.unwrap().unwrap();
    let repeat = d.receive(Event(Some("tx1")), d.direct()).await.unwrap();
    assert!(repeat.is_duplicate());
}

/// A store that takes 1.5 s to record or to free an event.
struct Slow(MemoryDeduper);

const SLOW: Duration = Duration::from_millis(1500);

impl Deduper for Slow {
    fn claim<'a>(
        &'a self,
        key: &'a str,
        lease: Duration,
    ) -> crate::BoxFuture<'a, crate::Result<Claim>> {
        self.0.claim(key, lease)
    }
    fn confirm<'a>(&'a self, key: &'a str) -> crate::BoxFuture<'a, crate::Result<()>> {
        Box::pin(async move {
            tokio::time::sleep(SLOW).await;
            self.0.confirm(key).await
        })
    }
    fn release<'a>(
        &'a self,
        key: &'a str,
        token: &'a ClaimToken,
    ) -> crate::BoxFuture<'a, crate::Result<()>> {
        Box::pin(async move {
            tokio::time::sleep(SLOW).await;
            self.0.release(key, token).await
        })
    }
}

/// Confirmed or released a second before the lease ends, and the store is slow: the event
/// is held until the store has answered, not until the lease ends.
#[tokio::test(start_paused = true)]
async fn a_pending_event_is_held_while_the_store_records_or_frees_it() {
    for confirm in [true, false] {
        let d = deliveries(Slow(MemoryDeduper::new()));
        let first = d.receive(Event(Some("tx1")), d.direct()).await.unwrap();
        let pending = first.into_new().unwrap();
        tokio::time::sleep(LEASE - Duration::from_secs(1)).await;
        let start = Instant::now();
        let ending = tokio::spawn(async move {
            if confirm {
                pending.confirm().await;
            } else {
                pending.release().await.unwrap();
            }
        });
        tokio::task::yield_now().await;
        let repeat = d.receive(Event(Some("tx1")), d.direct()).await.unwrap();
        assert_eq!(start.elapsed(), SLOW, "confirm: {confirm}");
        assert_eq!(repeat.is_duplicate(), confirm);
        ending.await.unwrap();
    }
}

/// The call that records the event is dropped halfway: it was handled all the same.
#[tokio::test(start_paused = true)]
async fn a_confirm_cut_short_is_remembered() {
    struct Hangs(MemoryDeduper);
    impl Deduper for Hangs {
        fn claim<'a>(
            &'a self,
            key: &'a str,
            lease: Duration,
        ) -> crate::BoxFuture<'a, crate::Result<Claim>> {
            self.0.claim(key, lease)
        }
        fn confirm<'a>(&'a self, _: &'a str) -> crate::BoxFuture<'a, crate::Result<()>> {
            Box::pin(std::future::pending())
        }
        fn release<'a>(
            &'a self,
            key: &'a str,
            token: &'a ClaimToken,
        ) -> crate::BoxFuture<'a, crate::Result<()>> {
            self.0.release(key, token)
        }
    }
    let d = deliveries(Hangs(MemoryDeduper::new()));
    let runs = AtomicUsize::new(0);
    let call = d.handle(Event(Some("tx1")), d.direct(), counting(&runs, false));
    assert!(
        tokio::time::timeout(Duration::from_secs(1), call)
            .await
            .is_err()
    );
    d.handle(Event(Some("tx1")), d.direct(), counting(&runs, false))
        .await
        .unwrap();
    assert_eq!(runs.load(Ordering::SeqCst), 1);
}

/// When a store call before the handler ends: at the later of 4 s after the arrival and
/// 2 s of such calls together, and after 2 s of its own at most.
#[tokio::test(start_paused = true)]
async fn the_stores_have_the_later_of_four_seconds_and_two_together() {
    const HANGS: u64 = 3_600_000;
    let ms = Duration::from_millis;
    // The wait for the key, then what each call takes, and when the last one ended (after
    // the arrival) and whether it answered.
    for (key, calls, ended, answered) in [
        (0, &[HANGS][..], 2_000, false),
        (0, &[1_100, 1_100, 1_100], 3_300, true),
        (0, &[1_900, 1_900], 3_800, true),
        (0, &[1_900, 1_900, 1_900], 4_000, false),
        (0, &[0, HANGS], 2_000, false),
        (0, &[1_000, HANGS], 3_000, false),
        (0, &[2_000, HANGS], 4_000, false),
        (3_000, &[HANGS], 5_000, false),
        (3_000, &[1_900], 4_900, true),
        (3_000, &[900, HANGS], 5_000, false),
        (3_000, &[0, HANGS], 5_000, false),
        (2_500, &[900, HANGS], 4_500, false),
        (60_000, &[900, 1_000, HANGS], 62_000, false),
    ] {
        let arrived = Instant::now();
        let stores = StoreTime::new(arrived);
        tokio::time::sleep(ms(key)).await;
        let mut last = true;
        for (n, call) in calls.iter().enumerate() {
            let result = stores
                .clone()
                .run(async {
                    tokio::time::sleep(ms(*call)).await;
                    Ok(())
                })
                .await;
            last = result.is_ok();
            assert!(last || n + 1 == calls.len(), "{key} {calls:?}: call {n}");
        }
        let took = arrived.elapsed().as_millis();
        assert!(
            (ended..ended + 10).contains(&took),
            "{key} {calls:?}: {took}"
        );
        assert_eq!(last, answered, "{key} {calls:?}");
    }
}

/// Time between the calls is not the stores', and `least` is granted when none is left.
#[tokio::test(start_paused = true)]
async fn only_the_calls_use_up_the_time_of_the_stores() {
    let second = Duration::from_secs(1);
    let stores = StoreTime::new(Instant::now());
    let call = |time| async move {
        tokio::time::sleep(time).await;
        Ok(())
    };
    tokio::time::sleep(second * 10).await;
    stores.run(call(second)).await.unwrap();
    tokio::time::sleep(second * 10).await;
    let start = Instant::now();
    assert!(stores.run(call(second * 9)).await.is_err());
    assert_eq!(start.elapsed().as_secs(), 1);
    // Nothing is left: only an answer that is there is taken.
    stores.run(async { Ok(()) }).await.unwrap();
    assert!(stores.run(call(second)).await.is_err());
    let start = Instant::now();
    assert!(stores.run_at_least(second, call(second * 9)).await.is_err());
    assert_eq!(start.elapsed().as_secs(), 1);
}

/// The claim of a delivery that waited 3 s for the bank's key has 2 s all the same.
#[tokio::test(start_paused = true)]
async fn a_hung_claim_after_the_wait_for_the_key_is_503_within_five_seconds() {
    struct Hung;
    impl Deduper for Hung {
        fn claim<'a>(
            &'a self,
            _: &'a str,
            _: Duration,
        ) -> crate::BoxFuture<'a, crate::Result<Claim>> {
            Box::pin(std::future::pending())
        }
        fn confirm<'a>(&'a self, _: &'a str) -> crate::BoxFuture<'a, crate::Result<()>> {
            Box::pin(std::future::pending())
        }
        fn release<'a>(
            &'a self,
            _: &'a str,
            _: &'a ClaimToken,
        ) -> crate::BoxFuture<'a, crate::Result<()>> {
            Box::pin(std::future::pending())
        }
    }
    let d = deliveries(Hung);
    let mut origin = d.direct();
    let arrived = Instant::now();
    tokio::time::sleep(Duration::from_secs(3)).await;
    let Err(error) = d.claim(Event(Some("tx1")), &mut origin).await else {
        panic!("claimed");
    };
    assert!(matches!(error, WebhookError::Deduper(_)), "{error:?}");
    let took = arrived.elapsed().as_millis();
    assert!((5_000..5_010).contains(&took), "{took}");
}

#[tokio::test(start_paused = true)]
async fn the_last_1024_unrecorded_events_are_remembered() {
    let d = deliveries(ClaimsOnly(MemoryDeduper::new()));
    let keys: Vec<&'static str> = (0..=1024)
        .map(|n: usize| &*Box::leak(n.to_string().into_boxed_str()))
        .collect();
    let runs = AtomicUsize::new(0);
    for key in &keys {
        d.handle(Event(Some(key)), d.direct(), counting(&runs, false))
            .await
            .unwrap();
    }
    assert_eq!(d.keys_in_memory(), 1024);
    tokio::time::advance(LEASE).await;
    for (key, more) in [(keys[1], 0), (keys[1024], 0), (keys[0], 1)] {
        let before = runs.load(Ordering::SeqCst);
        d.handle(Event(Some(key)), d.direct(), counting(&runs, false))
            .await
            .unwrap();
        assert_eq!(runs.load(Ordering::SeqCst) - before, more, "{key}");
    }
}

/// Repeats and states of a few objects at once: none waits for another for ever, no
/// object is handled twice at once, and each state runs once.
#[tokio::test(start_paused = true)]
async fn many_deliveries_of_a_few_objects_finish() {
    let d = deliveries(MemoryDeduper::new());
    let runs = Arc::new(AtomicUsize::new(0));
    let busy: Arc<[AtomicUsize; 2]> = Arc::default();
    let tasks: Vec<_> = (0..60)
        .map(|n| {
            let (d, runs, busy) = (d.clone(), Arc::clone(&runs), Arc::clone(&busy));
            tokio::spawn(async move {
                let object = n % 2;
                let state = State(["a", "b"][object], ["1", "2", "3"][n % 3]);
                // As a ready route: a direct call waits 3 s at most.
                let (_request, origin, _delivery) = d.detached();
                d.handle(state, origin, |_| async move {
                    assert_eq!(busy[object].fetch_add(1, Ordering::SeqCst), 0);
                    tokio::time::sleep(LEASE * 2).await;
                    busy[object].fetch_sub(1, Ordering::SeqCst);
                    runs.fetch_add(1, Ordering::SeqCst);
                    Ok::<_, &str>(())
                })
                .await
                .unwrap();
            })
        })
        .collect();
    for task in tasks {
        task.await.unwrap();
    }
    assert_eq!(runs.load(Ordering::SeqCst), 6);
    assert_eq!(d.keys_in_memory(), 0);
}

#[tokio::test(start_paused = true)]
async fn a_store_that_hangs_fails_the_free_functions_too() {
    struct Silent;
    impl Deduper for Silent {
        fn claim<'a>(
            &'a self,
            _: &'a str,
            _: Duration,
        ) -> crate::BoxFuture<'a, crate::Result<Claim>> {
            Box::pin(std::future::pending())
        }
        fn confirm<'a>(&'a self, _: &'a str) -> crate::BoxFuture<'a, crate::Result<()>> {
            Box::pin(std::future::pending())
        }
        fn release<'a>(
            &'a self,
            _: &'a str,
            _: &'a ClaimToken,
        ) -> crate::BoxFuture<'a, crate::Result<()>> {
            Box::pin(std::future::pending())
        }
    }
    let start = Instant::now();
    let result = claim(&Silent, Event(Some("tx1")), LEASE).await;
    assert!(matches!(result, Err(WebhookError::Deduper(_))));
    assert_eq!(start.elapsed().as_secs(), 2);
}

/// An origin with something to report, and the answer its report names: `None` once the
/// report was dropped without one.
fn watched(d: &Deliveries) -> (Origin, impl FnOnce() -> Option<u16>) {
    let (send, answers) = std::sync::mpsc::channel();
    let seen = crate::report::Sighting::new(move |status| send.send(status).unwrap());
    let origin = d.direct().with_sighting(Some(seen));
    let given = move || match answers.recv_timeout(Duration::from_secs(5)) {
        Ok(status) => Some(status),
        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => None,
        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => panic!("the report is still kept"),
    };
    (origin, given)
}

#[tokio::test(start_paused = true)]
async fn a_report_names_the_answer_of_the_handler() {
    let d = deliveries(MemoryDeduper::new());
    // With and without a key.
    for key in [Some("tx"), None] {
        let (origin, given) = watched(&d);
        let failed = d.handle(Event(key), origin, |_| async { Err("no") }).await;
        assert_eq!(failed.unwrap_err().status(), 500);
        assert_eq!(given(), Some(500), "{key:?}");

        let (origin, given) = watched(&d);
        let ok = |_| async { Ok::<_, String>(()) };
        d.handle(Event(key), origin, ok).await.unwrap();
        assert_eq!(given(), Some(200), "{key:?}");
    }
    // A repeat: 200, but no handler ran.
    let (origin, given) = watched(&d);
    let never = |_| async { Err("a repeat") };
    d.handle(Event(Some("tx")), origin, never).await.unwrap();
    assert_eq!(given(), None);
    // The store is down: 503.
    let broken = deliveries(Broken);
    let (origin, given) = watched(&broken);
    let refused = broken.handle(Event(Some("tx")), origin, never).await;
    assert_eq!(refused.unwrap_err().status(), 503);
    assert_eq!(given(), None);
}

#[tokio::test(start_paused = true)]
async fn a_handler_that_did_not_finish_leaves_no_report() {
    let d = deliveries(MemoryDeduper::new());
    let (origin, given) = watched(&d);
    let hangs = |_| std::future::pending::<Result<(), String>>();
    let cut = d.handle(Event(Some("cut")), origin, hangs);
    assert!(tokio::time::timeout(LEASE / 2, cut).await.is_err());
    assert_eq!(given(), None);

    let (origin, given) = watched(&d);
    let deliveries = d.clone();
    let panics = async move {
        let handler = |_| async { panic!("in the handler") };
        deliveries
            .handle::<_, _, _, String>(Event(Some("panic")), origin, handler)
            .await
    };
    assert!(tokio::spawn(panics).await.unwrap_err().is_panic());
    assert_eq!(given(), None);
}

/// The app answers what it gets from `receive`: only `confirm` tells how.
#[tokio::test(start_paused = true)]
async fn of_a_pending_event_only_a_confirmed_one_is_reported() {
    let d = deliveries(MemoryDeduper::new());
    let receive = async |key: &'static str| {
        let (origin, given) = watched(&d);
        let delivery = d.receive(Event(Some(key)), origin).await.unwrap();
        (delivery.into_new().unwrap(), given)
    };
    let (pending, given) = receive("confirmed").await;
    pending.confirm().await;
    assert_eq!(given(), Some(200));

    let (pending, given) = receive("released").await;
    pending.release().await.unwrap();
    assert_eq!(given(), None);

    let (pending, given) = receive("dropped").await;
    drop(pending);
    assert_eq!(given(), None);

    let (pending, given) = receive("opened").await;
    let _ = pending.into_event();
    assert_eq!(given(), None);

    let (pending, given) = receive("handled").await;
    let failed = pending.handle(|_| async { Err("no") }).await;
    assert_eq!(failed.unwrap_err().status(), 500);
    assert_eq!(given(), Some(500));
}
