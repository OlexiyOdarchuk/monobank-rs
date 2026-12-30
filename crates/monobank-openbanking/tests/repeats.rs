//! Revoking a consent and cancelling a payment are repeated after a lost connection,
//! 429 and 5xx, and a 404 on a repeat means the work is done. Over a local server that
//! answers with the given statuses in turn.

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
    BlockingRateLimiter, BoxFuture, Client, ConsentId, Environment, Error, PaymentId,
    RateLimitContext, RateLimiter, Result, RetryPolicy, blocking,
};

/// Serves `statuses`, one connection each, and counts the requests.
fn serve(listener: TcpListener, statuses: &'static [u16]) -> Arc<AtomicUsize> {
    let requests = Arc::new(AtomicUsize::new(0));
    let seen = Arc::clone(&requests);
    std::thread::spawn(move || {
        for (stream, status) in listener.incoming().zip(statuses) {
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
            let answer =
                format!("HTTP/1.1 {status} X\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
            stream.write_all(answer.as_bytes()).unwrap();
        }
    });
    requests
}

fn server(statuses: &'static [u16]) -> (SocketAddr, Arc<AtomicUsize>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    (address, serve(listener, statuses))
}

/// An address nothing listens at until the second attempt asks the limiter for its
/// turn, so the first attempt's connection is refused.
struct Late {
    address: SocketAddr,
    attempts: AtomicUsize,
}

impl Late {
    fn new() -> Arc<Self> {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        Arc::new(Self {
            address: listener.local_addr().unwrap(),
            attempts: AtomicUsize::new(0),
        })
    }

    fn attempt(&self) {
        if self.attempts.fetch_add(1, Ordering::SeqCst) == 1 {
            serve(TcpListener::bind(self.address).unwrap(), &[404]);
        }
    }
}

impl RateLimiter for Late {
    fn acquire<'a>(&'a self, _: RateLimitContext<'a>) -> BoxFuture<'a, Result<()>> {
        self.attempt();
        Box::pin(async { Ok(()) })
    }
}

impl BlockingRateLimiter for Late {
    fn acquire_blocking(&self, _: RateLimitContext<'_>) -> Result<()> {
        self.attempt();
        Ok(())
    }
}

/// Both calls on the async client, each against its own `address()`.
async fn asynchronous(address: impl Fn() -> (SocketAddr, Option<Arc<Late>>)) -> [Result<()>; 2] {
    let client = || {
        let (address, limiter) = address();
        let mut builder = Client::builder(Environment::Stage)
            .configure_reqwest_0_13(|http| http)
            .base_url(format!("http://{address}"))
            .retry(RetryPolicy::default());
        if let Some(limiter) = limiter {
            builder = builder.rate_limiter(limiter);
        }
        builder.build().unwrap()
    };
    [
        client().revoke_consent(&ConsentId::new("c-1")).await,
        client()
            .cancel_payment(PaymentProduct::CreditTransfers, &PaymentId::new("p-1"))
            .await,
    ]
}

/// The same on the blocking client.
fn blocked(address: impl Fn() -> (SocketAddr, Option<Arc<Late>>)) -> [Result<()>; 2] {
    let client = || {
        let (address, limiter) = address();
        let leaf = rcgen::generate_simple_self_signed(vec!["localhost".into()]).unwrap();
        let mut builder = blocking::Client::builder(Environment::Stage)
            .base_url(format!("http://{address}"))
            .identity(leaf.cert.pem(), leaf.signing_key.serialize_pem())
            .retry(RetryPolicy::default());
        if let Some(limiter) = limiter {
            builder = builder.rate_limiter(limiter);
        }
        builder.build().unwrap()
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

fn assert_not_found(results: [Result<()>; 2]) {
    for result in results {
        let Err(Error::Api(error)) = result else {
            panic!("{result:?}");
        };
        assert_eq!(error.status(), 404);
    }
}

/// A server of its own for each call; the counters show how often each was asked.
fn each(statuses: &'static [u16]) -> ([(SocketAddr, Arc<AtomicUsize>); 2], AtomicUsize) {
    ([server(statuses), server(statuses)], AtomicUsize::new(0))
}

#[tokio::test]
async fn a_404_on_a_repeat_is_done() {
    for statuses in [&[503, 404], &[429, 404], &[502, 204]] {
        let (servers, next) = each(statuses);
        assert_done(asynchronous(|| (servers[next.fetch_add(1, Ordering::SeqCst)].0, None)).await);
        for (_, requests) in &servers {
            assert_eq!(requests.load(Ordering::SeqCst), 2);
        }
    }
}

#[test]
fn a_404_on_a_repeat_is_done_in_the_blocking_client() {
    for statuses in [&[503, 404], &[429, 404], &[502, 204]] {
        let (servers, next) = each(statuses);
        assert_done(blocked(|| {
            (servers[next.fetch_add(1, Ordering::SeqCst)].0, None)
        }));
        for (_, requests) in &servers {
            assert_eq!(requests.load(Ordering::SeqCst), 2);
        }
    }
}

#[tokio::test]
async fn a_404_at_once_is_an_error() {
    let (servers, next) = each(&[404]);
    assert_not_found(asynchronous(|| (servers[next.fetch_add(1, Ordering::SeqCst)].0, None)).await);
}

#[test]
fn a_404_at_once_is_an_error_in_the_blocking_client() {
    let (servers, next) = each(&[404]);
    assert_not_found(blocked(|| {
        (servers[next.fetch_add(1, Ordering::SeqCst)].0, None)
    }));
}

/// No earlier attempt reached the bank, so the 404 is the first answer there is.
#[tokio::test]
async fn a_404_after_a_refused_connection_is_an_error() {
    assert_not_found(
        asynchronous(|| {
            let late = Late::new();
            (late.address, Some(late))
        })
        .await,
    );
}

#[test]
fn a_404_after_a_refused_connection_is_an_error_in_the_blocking_client() {
    assert_not_found(blocked(|| {
        let late = Late::new();
        (late.address, Some(late))
    }));
}
