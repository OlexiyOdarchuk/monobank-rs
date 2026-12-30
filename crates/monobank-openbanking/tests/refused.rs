//! A 404 after a refused connection, for revoking a consent and cancelling a payment:
//! no earlier attempt reached the bank, so it is the first answer there is, an error.
//!
//! A test binary of its own, with one test: the port that refuses the first attempt is
//! freed and bound again, and a test beside it could be handed that port in between.
//! (`monobank-core`'s `tests/refused.rs` says why the port cannot be held instead.)

// The async client reaches a plain-http server without a certificate only with
// `configure_reqwest_0_13`.
#![cfg(all(feature = "reqwest-0_13", feature = "blocking", feature = "rustls"))]
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    reason = "helpers outside #[test] functions: clippy.toml allows these only inside them"
)]

use std::io::{BufRead as _, BufReader, Write as _};
use std::net::{SocketAddr, TcpListener};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use monobank_openbanking::payment::PaymentProduct;
use monobank_openbanking::{
    BlockingRateLimiter, BoxFuture, Client, ConsentId, Environment, Error, PaymentId,
    RateLimitContext, RateLimiter, Result, RetryPolicy, blocking,
};

/// An address nothing listens at until the second attempt asks the limiter for its
/// turn, so the first attempt's connection is refused and the second is answered 404.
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
            let listener = TcpListener::bind(self.address).unwrap();
            std::thread::spawn(move || {
                let (mut stream, _) = listener.accept().unwrap();
                // A DELETE has no body, so the empty line ends the request.
                for line in BufReader::new(&stream).lines() {
                    if line.unwrap().is_empty() {
                        break;
                    }
                }
                stream
                    .write_all(b"HTTP/1.1 404 X\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                    .unwrap();
            });
        }
    }

    fn base_url(&self) -> String {
        format!("http://{}", self.address)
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

fn assert_not_found(late: &Late, result: Result<()>) {
    let Err(Error::Api(error)) = result else {
        panic!("{result:?}");
    };
    assert_eq!(error.status(), 404);
    assert_eq!(late.attempts.load(Ordering::SeqCst), 2);
}

#[test]
fn a_404_after_a_refused_connection_is_an_error() {
    let consent = ConsentId::new("c-1");
    let payment = PaymentId::new("p-1");
    let product = PaymentProduct::CreditTransfers;

    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let client = |late: &Arc<Late>| {
        Client::builder(Environment::Stage)
            .configure_reqwest_0_13(|http| http)
            .base_url(late.base_url())
            .rate_limiter(Arc::clone(late))
            .retry(RetryPolicy::default())
            .build()
            .unwrap()
    };
    let late = Late::new();
    assert_not_found(
        &late,
        runtime.block_on(client(&late).revoke_consent(&consent)),
    );
    let late = Late::new();
    let cancelled = runtime.block_on(client(&late).cancel_payment(product, &payment));
    assert_not_found(&late, cancelled);

    let client = |late: &Arc<Late>| {
        let leaf = rcgen::generate_simple_self_signed(vec!["localhost".into()]).unwrap();
        blocking::Client::builder(Environment::Stage)
            .base_url(late.base_url())
            .identity(leaf.cert.pem(), leaf.signing_key.serialize_pem())
            .rate_limiter(Arc::clone(late))
            .retry(RetryPolicy::default())
            .build()
            .unwrap()
    };
    let late = Late::new();
    assert_not_found(&late, client(&late).revoke_consent(&consent));
    let late = Late::new();
    assert_not_found(&late, client(&late).cancel_payment(product, &payment));
}
