//! The callback receiver: signature, size, redeliveries, a failed handler, and the axum
//! router and the actix-web resource over a real socket. There is no bank to fake: the store's own secret signs
//! the callbacks, so the receiver makes no request.

#![cfg(feature = "tokio")]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "helpers and the shared tests run on each framework are outside #[test] \
              functions: clippy.toml allows these only inside them"
)]

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use hmac::{Hmac, KeyInit as _, Mac};
use monobank_installment::webhook::{
    Claim, ClaimToken, DEFAULT_LEASE, DEFAULT_MAX_BODY_BYTES, Deduper, Delivery, HeaderMap,
    MemoryDeduper, Receiver, WebhookError,
};
use monobank_installment::{BoxFuture, Client, OrderState, OrderStateInfo, OrderSubState, Result};
use sha2::Sha256;

const STORE_ID: &str = "test_store_with_confirm";
/// The sandbox's public secret, also the one in `src/callback.rs`'s vector.
const SECRET: &str = "secret_98765432--123-123";
const ORDER_ID: &str = "fa4a8249-336e-4e6d-9b85-79bc8be62377";

fn client() -> Client {
    Client::new(STORE_ID, SECRET)
}

fn receiver() -> Receiver {
    Receiver::new(client())
}

fn body(state: &str, sub_state: &str) -> String {
    format!(r#"{{"order_id":"{ORDER_ID}","state":"{state}","order_sub_state":"{sub_state}"}}"#)
}

/// What the bank sends when the buyer accepts.
fn accepted() -> String {
    body("IN_PROCESS", "WAITING_FOR_STORE_CONFIRM")
}

/// What it sends when the order fails.
fn failed() -> String {
    body("FAIL", "CONFIRM_TIME_EXPIRED")
}

fn signature(secret: &str, body: &str) -> String {
    let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes()).unwrap();
    mac.update(body.as_bytes());
    STANDARD.encode(mac.finalize().into_bytes())
}

fn signed(body: &str) -> HeaderMap {
    with_signature(&signature(SECRET, body))
}

fn with_signature(value: &str) -> HeaderMap {
    let mut headers = HeaderMap::new();
    headers.insert("signature", value.parse().unwrap());
    headers
}

/// Handles a delivery with a handler that counts its runs; the status answered.
async fn deliver(receiver: &Receiver, headers: &HeaderMap, body: &str, runs: &AtomicUsize) -> u16 {
    let result = receiver
        .handle(
            headers,
            body.as_bytes(),
            |state: OrderStateInfo| async move {
                assert_eq!(state.order_id.as_str(), ORDER_ID);
                runs.fetch_add(1, Ordering::SeqCst);
                Ok::<_, std::convert::Infallible>(())
            },
        )
        .await;
    match result {
        Ok(()) => 200,
        Err(error) => error.status().as_u16(),
    }
}

#[test]
fn is_clone_send_sync_static_and_hides_the_secret() {
    fn assert_traits<T: Clone + Send + Sync + 'static>() {}
    assert_traits::<Receiver>();
    let builder = Receiver::builder(Client::new(STORE_ID, "very-secret-store-key"));
    assert!(!format!("{builder:?}").contains("very-secret-store-key"));
    let receiver = builder.build().unwrap();
    let debug = format!("{receiver:?}");
    assert!(!debug.contains("very-secret-store-key"), "{debug}");
    assert!(debug.contains("on_rejected: false"), "{debug}");
}

#[tokio::test(start_paused = true)]
async fn a_signed_callback_runs_the_handler_once_and_a_repeat_is_a_duplicate() {
    let receiver = receiver();
    let runs = AtomicUsize::new(0);
    let accepted = accepted();
    let headers = signed(&accepted);
    assert_eq!(deliver(&receiver, &headers, &accepted, &runs).await, 200);
    assert_eq!(deliver(&receiver, &headers, &accepted, &runs).await, 200);
    assert_eq!(runs.load(Ordering::SeqCst), 1);

    // Another state of the same order is new.
    let failed = failed();
    assert_eq!(
        deliver(&receiver, &signed(&failed), &failed, &runs).await,
        200
    );
    assert_eq!(runs.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn the_handler_gets_the_state_the_bank_sent() {
    let receiver = receiver();
    let accepted = accepted();
    let seen = Mutex::new(None);
    receiver
        .handle(&signed(&accepted), accepted.as_bytes(), |state| {
            *seen.lock().unwrap() = Some(state);
            async { Ok::<_, std::convert::Infallible>(()) }
        })
        .await
        .unwrap();
    let state = seen.lock().unwrap().take().unwrap();
    assert_eq!(state.order_id.as_str(), ORDER_ID);
    assert_eq!(state.state, OrderState::InProcess);
    assert_eq!(
        state.order_sub_state,
        Some(OrderSubState::WaitingForStoreConfirm)
    );
}

/// Signed bodies that are no order state: blank ids and states, and garbage.
const UNREADABLE: [&str; 8] = [
    r#"{"order_id":"","state":"IN_PROCESS"}"#,
    r#"{"order_id":"  ","state":"IN_PROCESS"}"#,
    r#"{"order_id":"a","state":""}"#,
    r#"{"order_id":"a","state":" "}"#,
    r#"{"hello":"world"}"#,
    "not json",
    // Signed byte for byte: a byte order mark is not skipped here, as in an answer.
    "\u{feff}{\"order_id\":\"a\",\"state\":\"IN_PROCESS\"}",
    "",
];

/// No signature, one that is no signature, another body's and a foreign store's.
fn unsigned(body: &str) -> [HeaderMap; 4] {
    [
        HeaderMap::new(),
        with_signature("not base64!"),
        with_signature(&signature(SECRET, "another body")),
        with_signature(&signature("another secret", body)),
    ]
}

/// A deduper that counts what it is asked to do.
#[derive(Clone, Default)]
struct Counting(Arc<AtomicUsize>);

impl Deduper for Counting {
    fn claim<'a>(&'a self, _: &'a str, _: Duration) -> BoxFuture<'a, Result<Claim>> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Box::pin(async { Ok(Claim::Done) })
    }

    fn confirm<'a>(&'a self, _: &'a str) -> BoxFuture<'a, Result<()>> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Box::pin(async { Ok(()) })
    }

    fn release<'a>(&'a self, _: &'a str, _: &'a ClaimToken) -> BoxFuture<'a, Result<()>> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Box::pin(async { Ok(()) })
    }
}

/// The signature is checked before the body is read: an unsigned body that could not be
/// read is 401, not 400.
#[tokio::test]
async fn the_signature_is_checked_before_the_body_is_read() {
    let deduper = Counting::default();
    let receiver = Receiver::builder(client())
        .deduper(deduper.clone())
        .build()
        .unwrap();
    let runs = AtomicUsize::new(0);
    for body in UNREADABLE {
        for headers in unsigned(body) {
            assert_eq!(
                deliver(&receiver, &headers, body, &runs).await,
                401,
                "{body}"
            );
        }
    }
    assert_eq!(runs.load(Ordering::SeqCst), 0);
    assert_eq!(deduper.0.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn a_callback_with_a_blank_id_or_state_is_refused() {
    let receiver = receiver();
    let runs = AtomicUsize::new(0);
    for body in [
        r#"{"order_id":"","state":"IN_PROCESS"}"#,
        r#"{"order_id":"  ","state":"IN_PROCESS"}"#,
        r#"{"order_id":"a","state":""}"#,
        r#"{"order_id":"a","state":" "}"#,
    ] {
        assert_eq!(
            deliver(&receiver, &signed(body), body, &runs).await,
            400,
            "{body}"
        );
    }
    assert_eq!(runs.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn forged_and_broken_callbacks_never_reach_the_handler() {
    let receiver = receiver();
    let runs = AtomicUsize::new(0);
    let accepted = accepted();
    let genuine = signature(SECRET, &accepted);

    // 401: no signature, one that is not base64 of 32 bytes (also an empty one, and
    // one that is not text), another body's, and another secret's.
    let mut binary = HeaderMap::new();
    binary.insert(
        "signature",
        http::HeaderValue::from_bytes(b"\xff\xfe").unwrap(),
    );
    let other_body = signature(SECRET, &failed());
    let other_secret = signature("another secret", &accepted);
    let forged = [
        HeaderMap::new(),
        with_signature(""),
        with_signature("not base64!"),
        with_signature(&genuine[..43]),
        binary,
        with_signature(&other_body),
        with_signature(&other_secret),
    ];
    for headers in &forged {
        assert_eq!(deliver(&receiver, headers, &accepted, &runs).await, 401);
    }
    // A genuine signature of another body does not cover this one.
    let tampered = body("SUCCESS", "ACTIVE");
    assert_eq!(
        deliver(&receiver, &signed(&accepted), &tampered, &runs).await,
        401
    );

    // 400: signed, but not an order state. 500: a client with an empty secret, which
    // would let anyone sign.
    let hello = r#"{"hello":"world"}"#;
    assert_eq!(deliver(&receiver, &signed(hello), hello, &runs).await, 400);
    let empty = Receiver::new(Client::new(STORE_ID, ""));
    assert_eq!(
        deliver(
            &empty,
            &with_signature(&signature("", &accepted)),
            &accepted,
            &runs
        )
        .await,
        500
    );

    assert_eq!(runs.load(Ordering::SeqCst), 0, "no handler ran");
    // The failed deliveries recorded nothing: the genuine one is new.
    assert_eq!(
        deliver(&receiver, &signed(&accepted), &accepted, &runs).await,
        200
    );
    assert_eq!(runs.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn the_body_limit_is_checked_before_the_signature() {
    let receiver = receiver();
    let runs = AtomicUsize::new(0);
    let accepted = accepted();

    // Over 1 MiB: 413 though the signature is genuine; at exactly 1 MiB it is read (and
    // refused for its signature, which does not cover the padding).
    let over = format!("{accepted}{}", " ".repeat(DEFAULT_MAX_BODY_BYTES));
    assert_eq!(deliver(&receiver, &signed(&over), &over, &runs).await, 413);
    let exact = format!(
        "{accepted}{}",
        " ".repeat(DEFAULT_MAX_BODY_BYTES - accepted.len())
    );
    assert_eq!(exact.len(), DEFAULT_MAX_BODY_BYTES);
    assert_eq!(
        deliver(&receiver, &signed(&accepted), &exact, &runs).await,
        401
    );
    // A signed body of exactly 1 MiB is within the limit: JSON allows the whitespace.
    assert_eq!(
        deliver(&receiver, &signed(&exact), &exact, &runs).await,
        200
    );

    // Your own limit.
    let small = Receiver::builder(client())
        .max_body_bytes(64)
        .build()
        .unwrap();
    assert!(accepted.len() > 64);
    assert_eq!(
        deliver(&small, &signed(&accepted), &accepted, &runs).await,
        413
    );
    assert_eq!(runs.load(Ordering::SeqCst), 1, "only the exact one ran");
}

#[tokio::test(start_paused = true)]
async fn a_failed_handler_is_500_and_the_redelivery_runs_it_again() {
    let receiver = receiver();
    let accepted = accepted();
    let headers = signed(&accepted);
    let error = receiver
        .handle(&headers, accepted.as_bytes(), |_| async {
            Err("database down")
        })
        .await
        .unwrap_err();
    assert!(matches!(error, WebhookError::Handler(_)), "{error:?}");
    assert_eq!(error.status().as_u16(), 500);

    // The claim was released: nothing waits for the lease, and the redelivery runs.
    let runs = AtomicUsize::new(0);
    assert_eq!(deliver(&receiver, &headers, &accepted, &runs).await, 200);
    assert_eq!(runs.load(Ordering::SeqCst), 1);
    // Now it is done.
    assert_eq!(deliver(&receiver, &headers, &accepted, &runs).await, 200);
    assert_eq!(runs.load(Ordering::SeqCst), 1);
}

#[tokio::test(start_paused = true)]
async fn receive_claims_until_confirm_or_release_or_the_lease_ends() {
    let receiver = receiver();
    let accepted = accepted();
    let headers = signed(&accepted);
    let Delivery::New(pending) = receiver
        .receive(&headers, accepted.as_bytes())
        .await
        .unwrap()
    else {
        panic!("a first delivery is new");
    };
    assert_eq!(pending.event().state, OrderState::InProcess);

    // Before confirm: another delivery waits 3 s, then is 503.
    let second = receiver.receive(&headers, accepted.as_bytes());
    let second = tokio::time::timeout(Duration::from_secs(4), second).await;
    assert!(matches!(second, Ok(Err(WebhookError::InProgress))));

    // Released: the next delivery is new again.
    pending.release().await.unwrap();
    let Delivery::New(pending) = receiver
        .receive(&headers, accepted.as_bytes())
        .await
        .unwrap()
    else {
        panic!("a released state is new again");
    };
    pending.confirm().await;
    assert!(
        receiver
            .receive(&headers, accepted.as_bytes())
            .await
            .unwrap()
            .is_duplicate()
    );

    // Dropped without either: 503 while the lease holds, new after it.
    let failed = failed();
    let headers = signed(&failed);
    let Delivery::New(claimed) = receiver.receive(&headers, failed.as_bytes()).await.unwrap()
    else {
        panic!("new");
    };
    drop(claimed);
    tokio::time::advance(DEFAULT_LEASE - Duration::from_millis(1)).await;
    assert!(matches!(
        receiver.receive(&headers, failed.as_bytes()).await,
        Err(WebhookError::InProgress)
    ));
    tokio::time::advance(Duration::from_millis(1)).await;
    let Delivery::New(_claimed) = receiver.receive(&headers, failed.as_bytes()).await.unwrap()
    else {
        panic!("the lease ran out: new again");
    };
}

/// A deduper whose store is down.
struct DownDeduper;

impl Deduper for DownDeduper {
    fn claim<'a>(&'a self, _: &'a str, _: Duration) -> BoxFuture<'a, Result<Claim>> {
        Box::pin(async {
            Err(monobank_installment::InvalidRequest::new("the store is down").into())
        })
    }

    fn confirm<'a>(&'a self, _: &'a str) -> BoxFuture<'a, Result<()>> {
        Box::pin(async { Ok(()) })
    }

    fn release<'a>(&'a self, _: &'a str, _: &'a ClaimToken) -> BoxFuture<'a, Result<()>> {
        Box::pin(async { Ok(()) })
    }
}

#[tokio::test]
async fn a_deduper_that_fails_is_503_and_the_handler_does_not_run() {
    let receiver = Receiver::builder(client())
        .deduper(DownDeduper)
        .build()
        .unwrap();
    let runs = AtomicUsize::new(0);
    let accepted = accepted();
    assert_eq!(
        deliver(&receiver, &signed(&accepted), &accepted, &runs).await,
        503
    );
    assert_eq!(runs.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn a_deduper_of_your_own_is_shared_by_receivers() {
    let shared = Arc::new(MemoryDeduper::new());
    let first = Receiver::builder(client())
        .deduper(Arc::clone(&shared))
        .build()
        .unwrap();
    let second = Receiver::builder(client()).deduper(shared).build().unwrap();
    let runs = AtomicUsize::new(0);
    let accepted = accepted();
    let headers = signed(&accepted);
    assert_eq!(deliver(&first, &headers, &accepted, &runs).await, 200);
    assert_eq!(deliver(&second, &headers, &accepted, &runs).await, 200);
    assert_eq!(
        runs.load(Ordering::SeqCst),
        1,
        "the second saw the first's record"
    );
}

#[tokio::test]
async fn every_rejection_reaches_on_rejected_and_answers_do_not() {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let hook_seen = Arc::clone(&seen);
    let store = Arc::new(MemoryDeduper::new());
    let another_instance = Receiver::builder(client())
        .deduper(Arc::clone(&store))
        .build()
        .unwrap();
    let receiver = Receiver::builder(client())
        .deduper(store)
        .max_body_bytes(256)
        .on_rejected(move |error: &WebhookError| {
            let kind = match error {
                WebhookError::Signature(_) => "Signature",
                WebhookError::TooLarge { .. } => "TooLarge",
                WebhookError::InvalidBody(_) => "InvalidBody",
                WebhookError::InProgress => "InProgress",
                WebhookError::Handler(_) => "Handler",
                _ => "other",
            };
            hook_seen
                .lock()
                .unwrap()
                .push((kind, error.status().as_u16()));
        })
        .build()
        .unwrap();
    assert!(format!("{receiver:?}").contains("on_rejected: true"));
    let runs = AtomicUsize::new(0);
    let accepted = accepted();

    // 401: no signature.
    deliver(&receiver, &HeaderMap::new(), &accepted, &runs).await;
    // 413.
    let huge = " ".repeat(300);
    deliver(&receiver, &signed(&huge), &huge, &runs).await;
    // 400: signed, but not an order state.
    let hello = r#"{"hello":"world"}"#;
    deliver(&receiver, &signed(hello), hello, &runs).await;
    // 503: another instance of the service is processing the state.
    let headers = signed(&accepted);
    let Delivery::New(pending) = another_instance
        .receive(&headers, accepted.as_bytes())
        .await
        .unwrap()
    else {
        panic!("new");
    };
    assert!(
        receiver
            .receive(&headers, accepted.as_bytes())
            .await
            .is_err()
    );
    pending.release().await.unwrap();
    // 500: the handler failed.
    let error = receiver
        .handle(&headers, accepted.as_bytes(), |_| async {
            Err("database down")
        })
        .await;
    assert!(error.is_err());
    // 200s are not rejections: a new state, then its duplicate.
    for _ in 0..2 {
        assert_eq!(deliver(&receiver, &headers, &accepted, &runs).await, 200);
    }

    assert_eq!(
        *seen.lock().unwrap(),
        vec![
            ("Signature", 401),
            ("TooLarge", 413),
            ("InvalidBody", 400),
            ("InProgress", 503),
            ("Handler", 500),
        ]
    );
}

#[tokio::test]
async fn a_panicking_hook_keeps_the_answer_and_runs_once() {
    let calls = Arc::new(AtomicUsize::new(0));
    let hook_calls = Arc::clone(&calls);
    let receiver = Receiver::builder(client())
        .on_rejected(move |_: &WebhookError| {
            hook_calls.fetch_add(1, Ordering::SeqCst);
            panic!("the hook failed");
        })
        .build()
        .unwrap();
    let runs = AtomicUsize::new(0);
    assert_eq!(
        deliver(&receiver, &HeaderMap::new(), &accepted(), &runs).await,
        401
    );
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

#[test]
fn build_checks_the_lease() {
    let builder = || Receiver::builder(client());
    assert!(builder().build().is_ok());
    for lease in [
        Duration::ZERO,
        Duration::from_millis(999),
        Duration::from_secs(60),
    ] {
        assert!(builder().dedup_lease(lease).build().is_err(), "{lease:?}");
    }
    for lease in [Duration::from_secs(1), Duration::from_secs(59)] {
        assert!(builder().dedup_lease(lease).build().is_ok(), "{lease:?}");
    }
}

/// A host that reads the body itself (the Laravel routes, a framework of your own)
/// reports what it refused before `handle` through the receiver: logged, given to
/// `on_rejected` and answered with the receiver's statuses (#334).
#[tokio::test]
async fn refusals_made_before_handle_reach_the_hook() {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let hook = Arc::clone(&seen);
    let receiver = Receiver::builder(client())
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
    let receiver = Receiver::builder(client())
        .on_rejected(|_: &WebhookError| panic!("the hook fails"))
        .build()
        .unwrap();
    assert_eq!(receiver.refuse_too_large().status().as_u16(), 413);
    assert_eq!(receiver.refuse_incomplete_body().status().as_u16(), 408);
}

#[cfg(any(feature = "axum", feature = "actix-web"))]
mod router {
    use http::StatusCode;
    use tokio::sync::Notify;

    use super::*;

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

    const PATH: &str = "/monobank/installment";

    /// Serves the receiver at [`PATH`] on a local port with `framework`'s ready router
    /// or resource; returns its URL.
    async fn serve<F, Fut, E>(framework: Framework, ready: Ready<F>) -> String
    where
        F: Fn(OrderStateInfo) -> Fut + Clone + Send + Sync + 'static,
        Fut: Future<Output = std::result::Result<(), E>> + Send + 'static,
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

    async fn the_router_answers_the_bank(framework: Framework) {
        let started = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&started);
        let rejected = Arc::new(Mutex::new(Vec::new()));
        let hook = Arc::clone(&rejected);
        let router = Receiver::builder(client())
            .max_body_bytes(4096)
            .on_rejected(move |error: &WebhookError| {
                hook.lock().unwrap().push(error.status().as_u16());
            })
            .build()
            .unwrap()
            .ready(move |state: OrderStateInfo| {
                let seen = Arc::clone(&seen);
                async move {
                    if state.state == OrderState::Fail {
                        return Err("handler failed");
                    }
                    seen.lock().unwrap().push(state.state);
                    Ok(())
                }
            });
        let url = serve(framework, router).await;
        let http = reqwest::Client::new();

        // The docs name only POST.
        for request in [http.get(&url), http.head(&url), http.put(&url)] {
            let refused = request.send().await.unwrap();
            assert_eq!(refused.status(), StatusCode::METHOD_NOT_ALLOWED);
            assert_eq!(refused.headers().get("allow").unwrap(), "POST");
        }

        let post =
            |body: String, headers: HeaderMap| http.post(&url).headers(headers).body(body).send();
        let accepted = accepted();
        for _ in 0..2 {
            let ok = post(accepted.clone(), signed(&accepted)).await.unwrap();
            assert_eq!(ok.status(), StatusCode::OK);
        }
        assert_eq!(*started.lock().unwrap(), vec![OrderState::InProcess]);

        // Forged: the same body with another body's signature.
        let forged = post(body("SUCCESS", "ACTIVE"), signed(&accepted))
            .await
            .unwrap();
        assert_eq!(forged.status(), StatusCode::UNAUTHORIZED);
        assert_eq!(forged.text().await.unwrap(), "invalid signature");

        let failing = failed();
        let handler_failed = post(failing.clone(), signed(&failing)).await.unwrap();
        assert_eq!(handler_failed.status(), StatusCode::INTERNAL_SERVER_ERROR);

        let huge = " ".repeat(5000);
        let too_large = post(huge.clone(), signed(&huge)).await.unwrap();
        assert_eq!(too_large.status(), StatusCode::PAYLOAD_TOO_LARGE);

        let put = http.put(&url).send().await.unwrap();
        assert_eq!(put.status(), StatusCode::METHOD_NOT_ALLOWED);
        assert_eq!(put.headers()["allow"], "POST");

        // Each failure reached the hook once, the one axum refused while reading too.
        assert_eq!(*rejected.lock().unwrap(), vec![401, 500, 413]);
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
        fn claim<'a>(&'a self, key: &'a str, lease: Duration) -> BoxFuture<'a, Result<Claim>> {
            self.dedup.claim(key, lease)
        }

        fn confirm<'a>(&'a self, key: &'a str) -> BoxFuture<'a, Result<()>> {
            Box::pin(async move {
                self.dedup.confirm(key).await?;
                self.confirmed.notify_one();
                Ok(())
            })
        }

        fn release<'a>(&'a self, key: &'a str, token: &'a ClaimToken) -> BoxFuture<'a, Result<()>> {
            self.dedup.release(key, token)
        }
    }

    /// A run of the gated handler.
    type GatedRun = BoxFuture<'static, std::result::Result<(), std::convert::Infallible>>;

    fn gated_router(
        gate: &Arc<Gate>,
    ) -> Ready<impl Fn(OrderStateInfo) -> GatedRun + Clone + Send + Sync + 'static> {
        let gate = Arc::clone(gate);
        Receiver::builder(client())
            .deduper(Arc::clone(&gate))
            .build()
            .unwrap()
            .ready(move |state: OrderStateInfo| -> GatedRun {
                let gate = Arc::clone(&gate);
                Box::pin(async move {
                    let first = gate.started.fetch_add(1, Ordering::SeqCst) == 0;
                    if first {
                        gate.entered.notify_one();
                        gate.resume.notified().await;
                    }
                    assert!(
                        !(first && state.state == OrderState::Fail),
                        "handler panics on its first run"
                    );
                    gate.finished.fetch_add(1, Ordering::SeqCst);
                    Ok(())
                })
            })
    }

    async fn a_bank_that_hangs_up_does_not_lose_the_state(framework: Framework) {
        let gate = Arc::new(Gate::default());
        let router = gated_router(&gate);
        // The request owns this lock until the framework drops its future. Wait for
        // that drop before letting the handler return.
        let request = Arc::new(tokio::sync::Mutex::new(()));
        let router = router.holding(Arc::clone(&request));
        let url = serve(framework, router).await;
        let accepted = accepted();
        let sent = reqwest::Client::new()
            .post(&url)
            .headers(signed(&accepted))
            .body(accepted.clone())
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

            let again = reqwest::Client::new()
                .post(&url)
                .headers(signed(&accepted))
                .body(accepted)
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

    async fn a_delivery_while_the_handler_runs_gets_its_result_and_the_next_is_a_duplicate(
        framework: Framework,
    ) {
        let gate = Arc::new(Gate::default());
        let router = gated_router(&gate);
        let url = serve(framework, router).await;
        let accepted = accepted();
        let deliver = || {
            reqwest::Client::new()
                .post(&url)
                .headers(signed(&accepted))
                .body(accepted.clone())
                .send()
        };
        tokio::time::timeout(Duration::from_secs(20), async {
            let first = tokio::spawn(deliver());
            gate.entered.notified().await;
            let during = tokio::spawn(deliver());
            gate.resume.notify_one();
            assert_eq!(first.await.unwrap().unwrap().status(), StatusCode::OK);
            assert_eq!(during.await.unwrap().unwrap().status(), StatusCode::OK);
            let after = deliver().await.unwrap();
            assert_eq!(after.status(), StatusCode::OK);
            assert_eq!(
                gate.started.load(Ordering::SeqCst),
                1,
                "the handler ran once"
            );
        })
        .await
        .expect("concurrent delivery, completion and duplicate");
    }

    async fn a_panicking_handler_answers_500_and_the_redelivery_runs_it_again(
        framework: Framework,
    ) {
        let gate = Arc::new(Gate::default());
        gate.resume.notify_one();
        let router = gated_router(&gate);
        let url = serve(framework, router).await;
        let failed = failed();
        let http = reqwest::Client::new();
        let deliver = || {
            http.post(&url)
                .headers(signed(&failed))
                .body(failed.clone())
                .send()
        };
        let first = deliver().await.unwrap();
        assert_eq!(first.status(), StatusCode::INTERNAL_SERVER_ERROR);
        let second = deliver().await.unwrap();
        assert_eq!(second.status(), StatusCode::OK);
        assert_eq!(gate.started.load(Ordering::SeqCst), 2);
        assert_eq!(gate.finished.load(Ordering::SeqCst), 1);
    }

    async fn a_panicking_hook_keeps_the_answer_and_runs_once(framework: Framework) {
        let calls = Arc::new(AtomicUsize::new(0));
        let hook_calls = Arc::clone(&calls);
        let router = Receiver::builder(client())
            .on_rejected(move |_: &WebhookError| {
                hook_calls.fetch_add(1, Ordering::SeqCst);
                panic!("the hook failed");
            })
            .build()
            .unwrap()
            .ready(|_: OrderStateInfo| async { Ok::<_, std::convert::Infallible>(()) });
        let url = serve(framework, router).await;
        let unsigned = reqwest::Client::new()
            .post(&url)
            .body(accepted())
            .send()
            .await
            .unwrap();
        assert_eq!(unsigned.status(), StatusCode::UNAUTHORIZED);
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    /// A deduper that panics when it is asked to claim: a panic in `handle` outside the
    /// handler's own task.
    struct PanickingDeduper;

    impl Deduper for PanickingDeduper {
        #[allow(clippy::panic, reason = "the panic is what this test deduper is for")]
        fn claim<'a>(&'a self, _: &'a str, _: Duration) -> BoxFuture<'a, Result<Claim>> {
            panic!("the store is broken")
        }

        fn confirm<'a>(&'a self, _: &'a str) -> BoxFuture<'a, Result<()>> {
            Box::pin(async { Ok(()) })
        }

        fn release<'a>(&'a self, _: &'a str, _: &'a ClaimToken) -> BoxFuture<'a, Result<()>> {
            Box::pin(async { Ok(()) })
        }
    }

    async fn a_panic_outside_the_handler_answers_500_and_is_reported_once(framework: Framework) {
        let rejected = Arc::new(Mutex::new(Vec::new()));
        let hook = Arc::clone(&rejected);
        let runs = Arc::new(AtomicUsize::new(0));
        let handler_runs = Arc::clone(&runs);
        let router = Receiver::builder(client())
            .deduper(PanickingDeduper)
            .on_rejected(move |error: &WebhookError| {
                hook.lock().unwrap().push(error.status().as_u16());
            })
            .build()
            .unwrap()
            .ready(move |_: OrderStateInfo| {
                handler_runs.fetch_add(1, Ordering::SeqCst);
                async { Ok::<_, std::convert::Infallible>(()) }
            });
        let url = serve(framework, router).await;
        let accepted = accepted();
        let answer = reqwest::Client::new()
            .post(&url)
            .headers(signed(&accepted))
            .body(accepted)
            .send()
            .await
            .unwrap();
        assert_eq!(answer.status(), StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(runs.load(Ordering::SeqCst), 0);
        assert_eq!(*rejected.lock().unwrap(), vec![500]);
    }

    /// A store that is down answers 503, which the bank retries, without the handler.
    async fn a_deduper_that_fails_answers_503_and_is_reported(framework: Framework) {
        let rejected = Arc::new(Mutex::new(Vec::new()));
        let hook = Arc::clone(&rejected);
        let runs = Arc::new(AtomicUsize::new(0));
        let handler_runs = Arc::clone(&runs);
        let router = Receiver::builder(client())
            .deduper(DownDeduper)
            .on_rejected(move |error: &WebhookError| {
                hook.lock().unwrap().push(error.status().as_u16());
            })
            .build()
            .unwrap()
            .ready(move |_: OrderStateInfo| {
                handler_runs.fetch_add(1, Ordering::SeqCst);
                async { Ok::<_, std::convert::Infallible>(()) }
            });
        let url = serve(framework, router).await;
        let accepted = accepted();
        let answer = reqwest::Client::new()
            .post(&url)
            .headers(signed(&accepted))
            .body(accepted)
            .send()
            .await
            .unwrap();
        assert_eq!(answer.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(runs.load(Ordering::SeqCst), 0);
        assert_eq!(*rejected.lock().unwrap(), vec![503]);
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
        let sign = signature(SECRET, "another body");
        let request = format!(
            "POST /{path} HTTP/1.1\r\nHost: {host}\r\nContent-Type: application/json\r\n\
             Content-Length: 100\r\nConnection: close\r\nSignature: {sign}\r\n\r\n{{\"order_id\""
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
        let rejected = Arc::new(Mutex::new(Vec::new()));
        let hook = Arc::clone(&rejected);
        let runs = Arc::new(AtomicUsize::new(0));
        let handler_runs = Arc::clone(&runs);
        let router = Receiver::builder(client())
            .body_timeout(Duration::from_millis(100))
            .on_rejected(move |error: &WebhookError| {
                hook.lock()
                    .unwrap()
                    .push((error.log_name(), error.status().as_u16()));
            })
            .build()
            .unwrap()
            .ready(move |_: OrderStateInfo| {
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
        let rejected = Arc::new(Mutex::new(Vec::new()));
        let hook = Arc::clone(&rejected);
        let runs = Arc::new(AtomicUsize::new(0));
        let handler_runs = Arc::clone(&runs);
        let deduper = Arc::new(MemoryDeduper::new());
        let router = Receiver::builder(client())
            .deduper(Arc::clone(&deduper))
            .body_timeout(Duration::from_secs(3600))
            .on_rejected(move |error: &WebhookError| {
                hook.lock()
                    .unwrap()
                    .push((error.log_name(), error.status().as_u16()));
            })
            .build()
            .unwrap()
            .ready(move |_: OrderStateInfo| {
                handler_runs.fetch_add(1, Ordering::SeqCst);
                async { Ok::<_, std::convert::Infallible>(()) }
            });
        let url = serve(framework, router).await;
        let signs = [
            "",
            "Signature: \r\n",
            "Signature: not base64!\r\n",
            "Signature: AAAA\r\n",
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
        // No body at all is no exception here.
        assert_eq!(post_part(&url, "Content-Length: 0\r\n", b"").await, 401);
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

    async fn the_router_checks_the_signature_before_the_body(framework: Framework) {
        let deduper = Counting::default();
        let runs = Arc::new(AtomicUsize::new(0));
        let counted = Arc::clone(&runs);
        let router = Receiver::builder(client())
            .deduper(deduper.clone())
            .build()
            .unwrap()
            .ready(move |_: OrderStateInfo| {
                counted.fetch_add(1, Ordering::SeqCst);
                async { Ok::<_, std::convert::Infallible>(()) }
            });
        let url = serve(framework, router).await;
        let http = reqwest::Client::new();
        for body in UNREADABLE {
            for headers in unsigned(body) {
                let answer = http.post(&url).headers(headers).body(body).send().await;
                assert_eq!(answer.unwrap().status(), StatusCode::UNAUTHORIZED, "{body}");
            }
        }
        assert_eq!(runs.load(Ordering::SeqCst), 0);
        assert_eq!(deduper.0.load(Ordering::SeqCst), 0);
    }

    on_each_framework!(
        a_request_without_a_signature_is_401_before_its_body,
        the_router_checks_the_signature_before_the_body,
        the_router_answers_the_bank,
        a_bank_that_hangs_up_does_not_lose_the_state,
        a_delivery_while_the_handler_runs_gets_its_result_and_the_next_is_a_duplicate,
        a_panicking_handler_answers_500_and_the_redelivery_runs_it_again,
        a_panicking_hook_keeps_the_answer_and_runs_once,
        a_panic_outside_the_handler_answers_500_and_is_reported_once,
        a_deduper_that_fails_answers_503_and_is_reported,
        body_timeout_and_disconnect_are_408_and_reported,
    );
}
