//! The webhook receiver against a mock bank: the key fetched with the merchant's
//! client, and the axum router over a real socket. The receiver's key and dedup logic,
//! with paused time, is tested in `src/webhook/receiver.rs`.

#![allow(
    clippy::unwrap_used,
    reason = "helpers outside #[test] functions: clippy.toml allows unwrap only inside them"
)]

mod support;

use std::sync::atomic::{AtomicUsize, Ordering};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use monobank_acquiring::invoice::Invoice;
use monobank_acquiring::webhook::{HeaderMap, Receiver, WebhookError, WebhookKey};
use p256::ecdsa::signature::Signer as _;
use p256::ecdsa::{Signature, SigningKey};
use p256::pkcs8::EncodePublicKey as _;
use p256::pkcs8::LineEnding;
use support::{TOKEN, setup};
use wiremock::MockServer;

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
    let (server, client) = setup().await;
    let answer = format!(r#"{{"key":"{}"}}"#, key_field(signer));
    support::mount(&server, "GET", "/api/merchant/pubkey", 200, &answer).await;
    (server, Receiver::new(client))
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
                |invoice: Invoice| {
                    runs.fetch_add(1, Ordering::SeqCst);
                    async move {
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

#[cfg(feature = "axum")]
mod router {
    use std::sync::Arc;
    use std::time::Duration;

    use monobank_acquiring::invoice::InvoiceStatus;
    use monobank_acquiring::webhook::{Claim, ClaimToken, Deduper};
    use monobank_acquiring::{BoxFuture, Result};

    use super::*;
    use monobank_acquiring::reqwest::StatusCode;

    async fn serve(router: axum::Router) -> String {
        let app = axum::Router::new().nest("/monobank/acquiring", router);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        format!("http://{address}/monobank/acquiring")
    }

    #[tokio::test]
    async fn the_router_answers_the_bank() {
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
            .into_router(move |invoice: Invoice| {
                let seen = Arc::clone(&seen);
                async move {
                    if invoice.status == InvoiceStatus::Failure {
                        return Err("handler failed");
                    }
                    seen.lock().unwrap().push(invoice.status);
                    Ok(())
                }
            });
        let url = serve(router).await;
        let http = monobank_acquiring::reqwest::Client::new();

        // A GET needs no key and gets 200.
        let ping = http.get(&url).send().await.unwrap();
        assert_eq!(ping.status(), StatusCode::OK);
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

        // Each failure reached the hook once, the one axum refused while reading too.
        assert_eq!(*rejected.lock().unwrap(), vec![503, 500, 413]);
    }

    /// A router whose handler sleeps `ms` and then counts, panicking on its first run
    /// for a `failure`.
    async fn slow_router(
        ms: u64,
        started: &Arc<AtomicUsize>,
        finished: &Arc<AtomicUsize>,
    ) -> (MockServer, axum::Router) {
        let (server, receiver) = bank(&bank_key()).await;
        let started = Arc::clone(started);
        let finished = Arc::clone(finished);
        let router = receiver.into_router(move |invoice: Invoice| {
            let started = Arc::clone(&started);
            let finished = Arc::clone(&finished);
            async move {
                let first = started.fetch_add(1, Ordering::SeqCst) == 0;
                tokio::time::sleep(Duration::from_millis(ms)).await;
                assert!(
                    !(first && invoice.status == InvoiceStatus::Failure),
                    "handler panics on its first run"
                );
                finished.fetch_add(1, Ordering::SeqCst);
                Ok::<_, std::convert::Infallible>(())
            }
        });
        (server, router)
    }

    #[tokio::test]
    async fn a_bank_that_hangs_up_does_not_lose_the_state() {
        // The client gives up after 200 ms while the handler still runs (800 ms). The
        // handler must finish, so the redelivery is rightly a duplicate.
        let started = Arc::new(AtomicUsize::new(0));
        let finished = Arc::new(AtomicUsize::new(0));
        let (_server, router) = slow_router(800, &started, &finished).await;
        let url = serve(router).await;
        let paid = body("success");
        let impatient = monobank_acquiring::reqwest::Client::builder()
            .timeout(Duration::from_millis(200))
            .build()
            .unwrap();
        let sent = impatient
            .post(&url)
            .headers(signed(&bank_key(), &paid))
            .body(paid.clone())
            .send()
            .await;
        assert!(sent.is_err(), "the client gave up first");
        tokio::time::sleep(Duration::from_millis(1_000)).await;
        assert_eq!(started.load(Ordering::SeqCst), 1);
        assert_eq!(
            finished.load(Ordering::SeqCst),
            1,
            "the handler ran to the end"
        );

        let again = monobank_acquiring::reqwest::Client::new()
            .post(&url)
            .headers(signed(&bank_key(), &paid))
            .body(paid)
            .send()
            .await
            .unwrap();
        assert_eq!(again.status(), StatusCode::OK);
        assert_eq!(
            started.load(Ordering::SeqCst),
            1,
            "a duplicate does not run"
        );
    }

    #[tokio::test]
    async fn a_delivery_while_the_handler_runs_is_503_and_the_next_a_duplicate() {
        let started = Arc::new(AtomicUsize::new(0));
        let finished = Arc::new(AtomicUsize::new(0));
        let (_server, router) = slow_router(800, &started, &finished).await;
        let url = serve(router).await;
        let paid = body("success");
        let deliver = || {
            monobank_acquiring::reqwest::Client::new()
                .post(&url)
                .headers(signed(&bank_key(), &paid))
                .body(paid.clone())
                .send()
        };
        let first = tokio::spawn(deliver());
        tokio::time::sleep(Duration::from_millis(300)).await;
        let during = deliver().await.unwrap();
        assert_eq!(during.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(first.await.unwrap().unwrap().status(), StatusCode::OK);
        let after = deliver().await.unwrap();
        assert_eq!(after.status(), StatusCode::OK);
        assert_eq!(started.load(Ordering::SeqCst), 1, "the handler ran once");
    }

    #[tokio::test]
    async fn a_panicking_handler_answers_500_and_the_redelivery_runs_it_again() {
        let started = Arc::new(AtomicUsize::new(0));
        let finished = Arc::new(AtomicUsize::new(0));
        let (_server, router) = slow_router(0, &started, &finished).await;
        let url = serve(router).await;
        let failed = body("failure");
        let http = monobank_acquiring::reqwest::Client::new();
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
        assert_eq!(started.load(Ordering::SeqCst), 2);
        assert_eq!(finished.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn a_panicking_hook_keeps_the_answer_and_runs_once() {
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
            .into_router(|_: Invoice| async { Ok::<_, std::convert::Infallible>(()) });
        let url = serve(router).await;
        let unsigned = monobank_acquiring::reqwest::Client::new()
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

    #[tokio::test]
    async fn a_panic_outside_the_handler_answers_500_and_is_reported_once() {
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
            .into_router(move |_: Invoice| {
                handler_runs.fetch_add(1, Ordering::SeqCst);
                async { Ok::<_, std::convert::Infallible>(()) }
            });
        let url = serve(router).await;
        let paid = body("success");
        let answer = monobank_acquiring::reqwest::Client::new()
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
}
