//! Revoking a consent and cancelling a payment are repeated, and a 404 on a repeat
//! means the work is done, by core's rule (tested there): these check that the two calls
//! use it. Over a local server that gives the answers in turn.

// The async client reaches a plain-http server without a certificate only with
// `configure_reqwest_0_13`.
#![cfg(all(feature = "reqwest-0_13", feature = "blocking", feature = "rustls"))]
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    reason = "helpers outside #[test] functions: clippy.toml allows these only inside them"
)]

use std::io::{Read as _, Write as _};
use std::net::{SocketAddr, TcpListener};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use monobank_openbanking::payment::PaymentProduct;
use monobank_openbanking::{
    Client, ConsentId, Environment, Error, PaymentId, Result, RetryPolicy, blocking,
};

/// A status and its body.
type Answers = &'static [(u16, &'static str)];

/// Serves `answers`, one connection each, and counts the requests.
fn serve(listener: TcpListener, answers: Answers) -> Arc<AtomicUsize> {
    let requests = Arc::new(AtomicUsize::new(0));
    let seen = Arc::clone(&requests);
    std::thread::spawn(move || {
        for (stream, (status, body)) in listener.incoming().zip(answers) {
            let mut stream = stream.unwrap();
            // A DELETE has no body, so the end of the headers is the end of it.
            let mut request = Vec::new();
            let mut chunk = [0; 1024];
            while !request.windows(4).any(|w| w == b"\r\n\r\n") {
                let read = stream.read(&mut chunk).unwrap();
                if read == 0 {
                    break;
                }
                request.extend_from_slice(chunk.get(..read).unwrap());
            }
            seen.fetch_add(1, Ordering::SeqCst);
            let answer = format!(
                "HTTP/1.1 {status} X\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            stream.write_all(answer.as_bytes()).unwrap();
        }
    });
    requests
}

fn server(answers: Answers) -> (SocketAddr, Arc<AtomicUsize>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    (address, serve(listener, answers))
}

/// Both calls on the async client, each against its own `address()`.
async fn asynchronous(address: impl Fn() -> SocketAddr) -> [Result<()>; 2] {
    let client = || {
        Client::builder(Environment::Stage)
            .configure_reqwest_0_13(|http| http)
            .base_url(format!("http://{}", address()))
            .retry(RetryPolicy::default())
            .build()
            .unwrap()
    };
    [
        client().revoke_consent(&ConsentId::new("c-1")).await,
        client()
            .cancel_payment(PaymentProduct::CreditTransfers, &PaymentId::new("p-1"))
            .await,
    ]
}

/// The same on the blocking client.
fn blocked(address: impl Fn() -> SocketAddr) -> [Result<()>; 2] {
    let client = || {
        let leaf = rcgen::generate_simple_self_signed(vec!["localhost".into()]).unwrap();
        blocking::Client::builder(Environment::Stage)
            .base_url(format!("http://{}", address()))
            .identity(leaf.cert.pem(), leaf.signing_key.serialize_pem())
            .retry(RetryPolicy::default())
            .build()
            .unwrap()
    };
    [
        client().revoke_consent(&ConsentId::new("c-1")),
        client().cancel_payment(PaymentProduct::CreditTransfers, &PaymentId::new("p-1")),
    ]
}

fn assert_done(results: [Result<()>; 2]) {
    for result in results {
        assert!(result.is_ok(), "{result:?}");
    }
}

/// A 404 that stays an error, and whether it says the outcome is unknown.
fn assert_not_found(results: [Result<()>; 2], unknown: bool) {
    for result in results {
        let Err(Error::Api(error)) = result else {
            panic!("{result:?}");
        };
        assert_eq!(error.status(), 404);
        let told = error.to_string();
        assert_eq!(told.contains("outcome is unknown"), unknown, "{told}");
    }
}

/// The answers of a repeated 404 that is done, and of one that is not.
const DONE: [Answers; 2] = [&[(503, ""), (404, "")], &[(502, ""), (404, "{}")]];
const REFUSED_FIRST: Answers = &[(429, ""), (404, "")];
const UNKNOWN: [Answers; 2] = [
    &[(503, ""), (404, "<html>not found</html>")],
    &[(503, ""), (404, "not found")],
];

/// A server of its own for each call; the counters show how often each was asked.
fn each(answers: Answers) -> ([(SocketAddr, Arc<AtomicUsize>); 2], AtomicUsize) {
    ([server(answers), server(answers)], AtomicUsize::new(0))
}

/// Runs both calls against `answers` and hands the results to `check`.
async fn run_async(answers: Answers, check: impl Fn([Result<()>; 2])) {
    let (servers, next) = each(answers);
    check(asynchronous(|| servers.get(next.fetch_add(1, Ordering::SeqCst)).unwrap().0).await);
    for (_, requests) in &servers {
        assert_eq!(requests.load(Ordering::SeqCst), 2);
    }
}

fn run_blocking(answers: Answers, check: impl Fn([Result<()>; 2])) {
    let (servers, next) = each(answers);
    check(blocked(|| {
        servers.get(next.fetch_add(1, Ordering::SeqCst)).unwrap().0
    }));
    for (_, requests) in &servers {
        assert_eq!(requests.load(Ordering::SeqCst), 2);
    }
}

#[tokio::test]
async fn a_repeated_404_is_done_only_with_an_empty_or_json_body_after_a_lost_attempt() {
    for answers in DONE {
        run_async(answers, assert_done).await;
    }
    // A 429 is a refusal: the 404 after it is the first answer about the object.
    run_async(REFUSED_FIRST, |results| assert_not_found(results, false)).await;
    for answers in UNKNOWN {
        run_async(answers, |results| assert_not_found(results, true)).await;
    }
}

#[test]
fn the_blocking_client_does_the_same() {
    for answers in DONE {
        run_blocking(answers, assert_done);
    }
    run_blocking(REFUSED_FIRST, |results| assert_not_found(results, false));
    for answers in UNKNOWN {
        run_blocking(answers, |results| assert_not_found(results, true));
    }
}
