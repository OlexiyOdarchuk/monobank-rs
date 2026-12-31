//! The webhook receiver against a mock bank: the key fetched with the merchant's
//! client, and the axum router and the actix-web resource over a real socket. The receiver's key and dedup logic,
//! with paused time, is tested in `src/webhook/receiver.rs`.

#![cfg(feature = "tokio")]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "helpers and the shared tests run on each framework are outside #[test] \
              functions: clippy.toml allows these only inside them"
)]

mod support;

use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use monobank_acquiring::webhook::{HeaderMap, Receiver, WebhookError, WebhookEvent, WebhookKey};
use monobank_acquiring::{IntervalLimiter, RetryPolicy};
use p256::ecdsa::signature::Signer as _;
use p256::ecdsa::{Signature, SigningKey};
use p256::pkcs8::EncodePublicKey as _;
use p256::pkcs8::LineEnding;
use support::{TOKEN, setup, setup_with};
use wiremock::matchers::path;
use wiremock::{Mock, MockServer, ResponseTemplate};

fn bank_key() -> SigningKey {
    let scalar: Vec<u8> = (1..=32).collect();
    SigningKey::from_slice(&scalar).unwrap()
}

/// The key as `/api/merchant/pubkey` gives it: base64 of a PEM.
fn key_field(signer: &SigningKey) -> String {
    let pem = signer
        .verifying_key()
        .to_public_key_pem(LineEnding::LF)
        .unwrap();
    STANDARD.encode(pem)
}

fn signed(signer: &SigningKey, body: &str) -> HeaderMap {
    let signature: Signature = signer.sign(body.as_bytes());
    let mut headers = HeaderMap::new();
    let value = STANDARD.encode(signature.to_der().as_bytes());
    headers.insert("x-sign", value.parse().unwrap());
    headers
}

fn body(status: &str) -> String {
    format!(
        r#"{{"invoiceId":"p2_9ZgpZVsl3","status":"{status}","amount":4200,"ccy":980,"modifiedDate":"2026-12-16T10:01:00Z"}}"#
    )
}

/// A mock bank that serves `signer`'s key, and a receiver whose client asks it.
async fn bank(signer: &SigningKey) -> (MockServer, Receiver) {
    bank_with_deduper(signer, monobank_acquiring::webhook::MemoryDeduper::new()).await
}

async fn bank_with_deduper(
    signer: &SigningKey,
    deduper: impl monobank_acquiring::webhook::Deduper + 'static,
) -> (MockServer, Receiver) {
    let (server, client) = setup().await;
    let answer = format!(r#"{{"key":"{}"}}"#, key_field(signer));
    support::mount(&server, "GET", "/api/merchant/pubkey", 200, &answer).await;
    (
        server,
        Receiver::builder(client).deduper(deduper).build().unwrap(),
    )
}

async fn key_calls(server: &MockServer) -> usize {
    server.received_requests().await.unwrap().len()
}

#[tokio::test]
async fn the_key_is_fetched_with_the_merchants_token_once() {
    let signer = bank_key();
    let (server, receiver) = bank(&signer).await;
    let runs = AtomicUsize::new(0);
    for status in ["processing", "success", "success"] {
        let body = body(status);
        receiver
            .handle(
                &signed(&signer, &body),
                body.as_bytes(),
                |event: WebhookEvent| {
                    runs.fetch_add(1, Ordering::SeqCst);
                    async move {
                        let invoice = event.as_invoice().unwrap();
                        assert_eq!(invoice.invoice_id.as_str(), "p2_9ZgpZVsl3");
                        Ok::<_, std::convert::Infallible>(())
                    }
                },
            )
            .await
            .unwrap();
    }
    assert_eq!(runs.load(Ordering::SeqCst), 2, "the third is a redelivery");
    let requests = server.received_requests().await.unwrap();
    assert_eq!(requests.len(), 1, "the key is kept");
    support::assert_call(&requests[0], "GET", "/api/merchant/pubkey");
    assert_eq!(requests[0].headers.get("x-token").unwrap(), TOKEN);
    let expected = WebhookKey::from_base64_pem(&key_field(&signer)).unwrap();
    assert_eq!(receiver.cached_key(), Some(expected));
}

/// The merchant client's limiter paces its other calls only. With it, a fetch repeated
/// after a failure would wait out the interval, past the time the key cache gives a fetch.
#[tokio::test]
async fn the_key_is_fetched_past_the_rate_limiter_of_the_client() {
    let signer = bank_key();
    let (server, client) = setup_with(|b| {
        b.retry(RetryPolicy::default().base_delay(Duration::from_millis(1)))
            .rate_limiter(IntervalLimiter::new(Duration::from_secs(60)))
    })
    .await;
    Mock::given(path("/api/merchant/pubkey"))
        .respond_with(ResponseTemplate::new(503))
        .up_to_n_times(1)
        .mount(&server)
        .await;
    let answer = format!(r#"{{"key":"{}"}}"#, key_field(&signer));
    support::mount(&server, "GET", "/api/merchant/pubkey", 200, &answer).await;
    let receiver = Receiver::builder(client.clone()).build().unwrap();
    // The first attempt gets 503, the repeat gets the key: within the delivery's wait.
    let body = body("success");
    receiver
        .handle(
            &signed(&signer, &body),
            body.as_bytes(),
            |_: WebhookEvent| async { Ok::<_, std::convert::Infallible>(()) },
        )
        .await
        .unwrap();
    let requests = server.received_requests().await.unwrap();
    assert_eq!(requests.len(), 2);
    // The same client otherwise: the merchant's token.
    for request in &requests {
        support::assert_call(request, "GET", "/api/merchant/pubkey");
        assert_eq!(request.headers.get("x-token").unwrap(), TOKEN);
    }
    // The client itself keeps its limiter: the first call takes the slot, the next waits.
    // The mock does not know the call: 404, not repeated.
    client.merchant_details().await.unwrap_err();
    let next = tokio::time::timeout(Duration::from_millis(200), client.merchant_details()).await;
    assert!(next.is_err(), "{next:?}");
}

#[tokio::test]
async fn a_key_the_sdk_cannot_read_is_503() {
    let (server, client) = setup().await;
    support::mount(
        &server,
        "GET",
        "/api/merchant/pubkey",
        200,
        r#"{"key":"bm90IGEga2V5"}"#,
    )
    .await;
    let receiver = Receiver::new(client);
    let body = body("success");
    let error = receiver
        .receive(&signed(&bank_key(), &body), body.as_bytes())
        .await
        .unwrap_err();
    assert!(
        matches!(error, WebhookError::KeyUnavailable(_)),
        "{error:?}"
    );
    assert_eq!(error.status(), 503);
    let WebhookError::KeyUnavailable(unavailable) = error else {
        unreachable!()
    };
    assert!(matches!(
        unavailable.fetch_error(),
        Some(monobank_acquiring::Error::Decode(_))
    ));
}

#[tokio::test]
async fn an_unsigned_post_never_reaches_the_bank() {
    let (server, receiver) = bank(&bank_key()).await;
    let body = body("success");
    let error = receiver
        .receive(&HeaderMap::new(), body.as_bytes())
        .await
        .unwrap_err();
    assert_eq!(error.status(), 401);
    assert_eq!(key_calls(&server).await, 0);
}

/// A host that reads the body itself (the Laravel routes, a framework of your own)
/// reports what it refused before `handle` through the receiver: logged, given to
/// `on_rejected` and answered with the receiver's statuses (#334).
#[tokio::test]
async fn refusals_made_before_handle_reach_the_hook() {
    let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let hook = std::sync::Arc::clone(&seen);
    let receiver = Receiver::builder(setup().await.1)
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
    let receiver = Receiver::builder(setup().await.1)
        .on_rejected(|_: &WebhookError| panic!("the hook fails"))
        .build()
        .unwrap();
    assert_eq!(receiver.refuse_too_large().status().as_u16(), 413);
    assert_eq!(receiver.refuse_incomplete_body().status().as_u16(), 408);
}

#[cfg(any(feature = "axum", feature = "actix-web"))]
mod router {
    use std::sync::Arc;
    use std::time::Duration;
    use tokio::sync::Notify;

    use monobank_acquiring::invoice::InvoiceStatus;
    use monobank_acquiring::webhook::{Claim, ClaimToken, Deduper, MemoryDeduper};
    use monobank_acquiring::{BoxFuture, Result};

    use super::*;
    use http::StatusCode;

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

    const PATH: &str = "/monobank/acquiring";

    /// Serves the receiver at [`PATH`] on a local port with `framework`'s ready router
    /// or resource; returns its URL.
    async fn serve<F, Fut, E>(framework: Framework, ready: Ready<F>) -> String
    where
        F: Fn(WebhookEvent) -> Fut + Clone + Send + Sync + 'static,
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
        let signer = bank_key();
        let (server, client) = setup().await;
        let answer = format!(r#"{{"key":"{}"}}"#, key_field(&signer));
        support::mount(&server, "GET", "/api/merchant/pubkey", 200, &answer).await;
        let statuses = Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen = Arc::clone(&statuses);
        let rejected = Arc::new(std::sync::Mutex::new(Vec::new()));
        let hook = Arc::clone(&rejected);
        let router = Receiver::builder(client)
            .max_body_bytes(4096)
            .on_rejected(move |error: &WebhookError| {
                hook.lock().unwrap().push(error.status().as_u16());
            })
            .build()
            .unwrap()
            .ready(move |event: WebhookEvent| {
                let invoice = event.into_invoice().unwrap();
                let seen = Arc::clone(&seen);
                async move {
                    if invoice.status == InvoiceStatus::Failure {
                        return Err("handler failed");
                    }
                    seen.lock().unwrap().push(invoice.status);
                    Ok(())
                }
            });
        let url = serve(framework, router).await;
        let http = reqwest::Client::new();

        // The docs name only POST.
        for request in [http.get(&url), http.head(&url), http.put(&url)] {
            let refused = request.send().await.unwrap();
            assert_eq!(refused.status(), StatusCode::METHOD_NOT_ALLOWED);
            assert_eq!(refused.headers()["allow"], "POST");
        }
        assert_eq!(key_calls(&server).await, 0);

        let post =
            |body: String, headers: HeaderMap| http.post(&url).headers(headers).body(body).send();
        let paid = body("success");
        for _ in 0..2 {
            let ok = post(paid.clone(), signed(&signer, &paid)).await.unwrap();
            assert_eq!(ok.status(), StatusCode::OK);
        }
        assert_eq!(*statuses.lock().unwrap(), vec![InvoiceStatus::Success]);

        // Checked with a key fetched before it came, and the refresh throttled: the
        // receiver cannot tell it from the bank's webhook with a new key, so 503.
        let forged = post(body("reversed"), signed(&signer, &paid))
            .await
            .unwrap();
        assert_eq!(forged.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(key_calls(&server).await, 1);

        let failing = body("failure");
        let failed = post(failing.clone(), signed(&signer, &failing))
            .await
            .unwrap();
        assert_eq!(failed.status(), StatusCode::INTERNAL_SERVER_ERROR);

        let huge = " ".repeat(5000);
        let too_large = post(huge.clone(), signed(&signer, &huge)).await.unwrap();
        assert_eq!(too_large.status(), StatusCode::PAYLOAD_TOO_LARGE);

        let put = http.put(&url).send().await.unwrap();
        assert_eq!(put.status(), StatusCode::METHOD_NOT_ALLOWED);
        assert_eq!(put.headers()["allow"], "POST");

        // Each failure reached the hook once, the one axum refused while reading too.
        assert_eq!(*rejected.lock().unwrap(), vec![503, 500, 413]);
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

    async fn gated_router(
        gate: &Arc<Gate>,
    ) -> (
        MockServer,
        Ready<impl Fn(WebhookEvent) -> GatedRun + Clone + Send + Sync + 'static>,
    ) {
        let (server, receiver) = bank_with_deduper(&bank_key(), Arc::clone(gate)).await;
        let gate = Arc::clone(gate);
        let router = receiver.ready(move |event: WebhookEvent| -> GatedRun {
            let invoice = event.into_invoice().unwrap();
            let gate = Arc::clone(&gate);
            Box::pin(async move {
                let first = gate.started.fetch_add(1, Ordering::SeqCst) == 0;
                if first {
                    gate.entered.notify_one();
                    gate.resume.notified().await;
                }
                assert!(
                    !(first && invoice.status == InvoiceStatus::Failure),
                    "handler panics on its first run"
                );
                gate.finished.fetch_add(1, Ordering::SeqCst);
                Ok(())
            })
        });
        (server, router)
    }

    async fn a_bank_that_hangs_up_does_not_lose_the_state(framework: Framework) {
        let gate = Arc::new(Gate::default());
        let (_server, router) = gated_router(&gate).await;
        // The request owns this lock until the framework drops its future. Wait for
        // that drop before letting the handler return.
        let request = Arc::new(tokio::sync::Mutex::new(()));
        let router = router.holding(Arc::clone(&request));
        let url = serve(framework, router).await;
        let paid = body("success");
        let sent = reqwest::Client::new()
            .post(&url)
            .headers(signed(&bank_key(), &paid))
            .body(paid.clone())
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
                .headers(signed(&bank_key(), &paid))
                .body(paid)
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
        let (_server, router) = gated_router(&gate).await;
        let url = serve(framework, router).await;
        let paid = body("success");
        let deliver = || {
            reqwest::Client::new()
                .post(&url)
                .headers(signed(&bank_key(), &paid))
                .body(paid.clone())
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
        let (_server, router) = gated_router(&gate).await;
        let url = serve(framework, router).await;
        let failed = body("failure");
        let http = reqwest::Client::new();
        let deliver = || {
            http.post(&url)
                .headers(signed(&bank_key(), &failed))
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
        // An unsigned POST is refused before the key: no key endpoint needed.
        let (_server, client) = setup().await;
        let calls = Arc::new(AtomicUsize::new(0));
        let hook_calls = Arc::clone(&calls);
        let router = Receiver::builder(client)
            .on_rejected(move |_: &WebhookError| {
                hook_calls.fetch_add(1, Ordering::SeqCst);
                panic!("the hook failed");
            })
            .build()
            .unwrap()
            .ready(|_: WebhookEvent| async { Ok::<_, std::convert::Infallible>(()) });
        let url = serve(framework, router).await;
        let unsigned = reqwest::Client::new()
            .post(&url)
            .body(body("success"))
            .send()
            .await
            .unwrap();
        assert_eq!(unsigned.status(), StatusCode::UNAUTHORIZED);
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    /// A deduper that panics when it is asked to claim: a panic in `handle` outside
    /// the handler's own task.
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
        let signer = bank_key();
        let (server, client) = setup().await;
        let answer = format!(r#"{{"key":"{}"}}"#, key_field(&signer));
        support::mount(&server, "GET", "/api/merchant/pubkey", 200, &answer).await;
        let rejected = Arc::new(std::sync::Mutex::new(Vec::new()));
        let hook = Arc::clone(&rejected);
        let runs = Arc::new(AtomicUsize::new(0));
        let handler_runs = Arc::clone(&runs);
        let router = Receiver::builder(client)
            .deduper(PanickingDeduper)
            .on_rejected(move |error: &WebhookError| {
                hook.lock().unwrap().push(error.status().as_u16());
            })
            .build()
            .unwrap()
            .ready(move |_: WebhookEvent| {
                handler_runs.fetch_add(1, Ordering::SeqCst);
                async { Ok::<_, std::convert::Infallible>(()) }
            });
        let url = serve(framework, router).await;
        let paid = body("success");
        let answer = reqwest::Client::new()
            .post(&url)
            .headers(signed(&signer, &paid))
            .body(paid)
            .send()
            .await
            .unwrap();
        assert_eq!(answer.status(), StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(runs.load(Ordering::SeqCst), 0);
        assert_eq!(*rejected.lock().unwrap(), vec![500]);
    }

    /// A deduper whose store is down.
    struct DownDeduper;

    impl Deduper for DownDeduper {
        fn claim<'a>(&'a self, _: &'a str, _: Duration) -> BoxFuture<'a, Result<Claim>> {
            Box::pin(async { Err(monobank_acquiring::Error::Deduper("store down".into())) })
        }

        fn confirm<'a>(&'a self, _: &'a str) -> BoxFuture<'a, Result<()>> {
            Box::pin(async { Ok(()) })
        }

        fn release<'a>(&'a self, _: &'a str, _: &'a ClaimToken) -> BoxFuture<'a, Result<()>> {
            Box::pin(async { Ok(()) })
        }
    }

    /// A store that is down answers 503, which the bank retries, without the handler.
    async fn a_deduper_that_fails_answers_503_and_is_reported(framework: Framework) {
        let signer = bank_key();
        let (server, client) = setup().await;
        let answer = format!(r#"{{"key":"{}"}}"#, key_field(&signer));
        support::mount(&server, "GET", "/api/merchant/pubkey", 200, &answer).await;
        let rejected = Arc::new(std::sync::Mutex::new(Vec::new()));
        let hook = Arc::clone(&rejected);
        let runs = Arc::new(AtomicUsize::new(0));
        let handler_runs = Arc::clone(&runs);
        let router = Receiver::builder(client)
            .deduper(DownDeduper)
            .on_rejected(move |error: &WebhookError| {
                hook.lock().unwrap().push(error.status().as_u16());
            })
            .build()
            .unwrap()
            .ready(move |_: WebhookEvent| {
                handler_runs.fetch_add(1, Ordering::SeqCst);
                async { Ok::<_, std::convert::Infallible>(()) }
            });
        let url = serve(framework, router).await;
        let paid = body("success");
        let answer = reqwest::Client::new()
            .post(&url)
            .headers(signed(&signer, &paid))
            .body(paid)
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
        let sign = signed(&bank_key(), "another body")["x-sign"]
            .to_str()
            .unwrap()
            .to_owned();
        let request = format!(
            "POST /{path} HTTP/1.1\r\nHost: {host}\r\nContent-Type: application/json\r\n\
             Content-Length: 100\r\nConnection: close\r\nX-Sign: {sign}\r\n\r\n{{\"invoiceId\""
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
        let (_server, client) = setup().await;
        let rejected = Arc::new(std::sync::Mutex::new(Vec::new()));
        let hook = Arc::clone(&rejected);
        let runs = Arc::new(AtomicUsize::new(0));
        let handler_runs = Arc::clone(&runs);
        let router = Receiver::builder(client)
            .body_timeout(Duration::from_millis(100))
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
        let (server, client) = setup().await;
        let rejected = Arc::new(std::sync::Mutex::new(Vec::new()));
        let hook = Arc::clone(&rejected);
        let runs = Arc::new(AtomicUsize::new(0));
        let handler_runs = Arc::clone(&runs);
        let deduper = Arc::new(MemoryDeduper::new());
        let router = Receiver::builder(client)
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
        assert_eq!(key_calls(&server).await, 0);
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

    on_each_framework!(
        a_request_without_a_signature_is_401_before_its_body,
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
