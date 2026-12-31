//! A refused connection is not an attempt: a 404 after it is the first answer the bank
//! gave. The server starts later on the same port, as in `refused.rs`.

#![cfg(all(feature = "blocking", feature = "tokio"))]
#![allow(
    clippy::unwrap_used,
    reason = "helpers outside #[test] functions: clippy.toml allows unwrap only inside them"
)]

#[path = "support/refusing_port.rs"]
mod refusing_port;

use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use monobank_core::{
    ApiRequest, Authorizer, Call, Error, RetryClass, RetryPolicy, SignableRequest, StatusCode,
    Transport, blocking,
};

/// Starts a server on `port` when the second attempt is signed, so the first one is
/// refused and the second one gets a 404.
struct ServerFromTheSecondAttempt {
    port: u16,
    /// Keeps the port from everything else until the server listens.
    _held: refusing_port::Held,
    attempts: AtomicUsize,
}

impl Authorizer for ServerFromTheSecondAttempt {
    fn authorize(&self, _: &mut SignableRequest<'_>) -> monobank_core::Result<()> {
        if self.attempts.fetch_add(1, Ordering::SeqCst) == 1 {
            let listener = TcpListener::bind(("127.0.0.1", self.port)).unwrap();
            std::thread::spawn(move || {
                let (mut stream, _) = listener.accept().unwrap();
                let mut request = Vec::new();
                let mut chunk = [0; 4096];
                while !request.windows(4).any(|w| w == b"\r\n\r\n") {
                    let read = stream.read(&mut chunk).unwrap();
                    assert!(read > 0);
                    request.extend_from_slice(chunk.get(..read).unwrap());
                }
                stream
                    .write_all(
                        b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                    )
                    .unwrap();
            });
        }
        Ok(())
    }
}

fn setup() -> (String, ServerFromTheSecondAttempt, ApiRequest, RetryPolicy) {
    let (port, held) = refusing_port::refusing_port();
    let auth = ServerFromTheSecondAttempt {
        port,
        _held: held,
        attempts: AtomicUsize::new(0),
    };
    let request = ApiRequest::delete("/x")
        .retry(RetryClass::Safe)
        .gone_if_repeated();
    let retry = RetryPolicy::default()
        .base_delay(Duration::from_millis(1))
        .max_delay(Duration::from_secs(5));
    (format!("http://127.0.0.1:{port}"), auth, request, retry)
}

fn is_404(error: &Error, auth: &ServerFromTheSecondAttempt) {
    assert!(
        matches!(error, Error::Api(e) if e.status() == StatusCode::NOT_FOUND),
        "{error:?}"
    );
    assert_eq!(auth.attempts.load(Ordering::SeqCst), 2);
}

#[test]
fn a_refused_connection_is_not_an_attempt() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let (url, auth, request, retry) = setup();
    let error = runtime
        .block_on(async {
            Transport::builder("https://api.monobank.ua")
                .base_url(url)
                .retry(retry)
                .build()
                .unwrap()
                .execute::<()>(request, &auth)
                .await
        })
        .unwrap_err();
    is_404(&error, &auth);

    let (url, auth, request, retry) = setup();
    let error = blocking::Transport::builder("https://api.monobank.ua")
        .base_url(url)
        .retry(retry)
        .build()
        .unwrap()
        .execute_call(Call::<()>::json(request), &auth)
        .unwrap_err();
    is_404(&error, &auth);
}
