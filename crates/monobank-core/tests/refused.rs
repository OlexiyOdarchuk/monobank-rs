//! A refused connection, in a test binary of its own.
//!
//! `refusing_port` keeps its port from everything else, so the test also starts its server
//! on the port that refused the first attempt.

#[path = "support/refusing_port.rs"]
mod refusing_port;

use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use http::header::HeaderValue;
use monobank_core::{ApiRequest, Authorizer, Error, RetryPolicy, SignableRequest, Transport};
use serde::Deserialize;

/// Counts its calls and sends the count, so each attempt is visibly signed anew.
#[derive(Default)]
struct CountingAuth(AtomicUsize);

impl Authorizer for CountingAuth {
    fn authorize(&self, request: &mut SignableRequest<'_>) -> monobank_core::Result<()> {
        let n = self.0.fetch_add(1, Ordering::SeqCst) + 1;
        request
            .headers_mut()
            .insert("x-attempt", HeaderValue::from(n));
        Ok(())
    }
}

#[derive(Debug, Deserialize, PartialEq)]
struct ClientInfo {
    name: String,
}

#[tokio::test]
async fn refused_connections_are_retried_for_every_method() {
    let (port, _held) = refusing_port::refusing_port();
    let t = Transport::builder("https://api.monobank.ua")
        .base_url(format!("http://127.0.0.1:{port}"))
        .retry(
            RetryPolicy::default()
                .base_delay(Duration::from_millis(1))
                .max_delay(Duration::from_secs(5)),
        )
        .build()
        .unwrap();

    let auth = CountingAuth::default();
    let err = t
        .execute::<ClientInfo>(ApiRequest::get("/x").query("q", "secret"), &auth)
        .await
        .unwrap_err();
    let Error::Transport(e) = &err else {
        panic!("{err:?}")
    };
    // Refused, not timed out: a connect that hangs until the timeout is `is_connect` too,
    // and would pass the rest of this test while no longer checking a refusal.
    assert!(
        e.is_connect() && e.is_request() && !e.is_body() && !e.is_timeout(),
        "{e:?}"
    );
    assert_eq!(auth.0.load(Ordering::SeqCst), 3);
    // The URL (with its query) is not part of the error, nor of its source.
    let source = std::error::Error::source(&err).map(|s| format!("{s} {s:?}"));
    for text in [err.to_string(), format!("{err:?}"), source.unwrap()] {
        assert!(!text.contains("secret"), "{text}");
    }

    for (method, request) in [
        ("POST", ApiRequest::post("/x")),
        ("DELETE", ApiRequest::delete("/x")),
    ] {
        // A fresh port for each case: the previous server may still be closing.
        let (port, _held) = refusing_port::refusing_port();
        let addr = std::net::SocketAddr::from(([127, 0, 0, 1], port));
        let t = Transport::builder("https://api.monobank.ua")
            .base_url(format!("http://{addr}"))
            .retry(
                RetryPolicy::default()
                    .max_attempts(2)
                    .base_delay(Duration::ZERO),
            )
            .build()
            .unwrap();
        let auth = StartOnRetry {
            addr,
            attempts: AtomicUsize::new(0),
        };
        let answer = t.execute::<ClientInfo>(request, &auth).await.unwrap();
        assert_eq!(answer.body.name, method);
        assert_eq!(auth.attempts.load(Ordering::SeqCst), 2);
    }
}

// Binding during the second authorization guarantees that the first connect
// fails and the second has a listener, independent of scheduling and jitter.
struct StartOnRetry {
    addr: std::net::SocketAddr,
    attempts: AtomicUsize,
}

impl Authorizer for StartOnRetry {
    #[allow(clippy::unwrap_used, reason = "only the test starts this local server")]
    fn authorize(&self, _: &mut SignableRequest<'_>) -> monobank_core::Result<()> {
        if self.attempts.fetch_add(1, Ordering::SeqCst) == 1 {
            let listener = TcpListener::bind(self.addr).unwrap();
            std::thread::spawn(move || {
                let (mut socket, _) = listener.accept().unwrap();
                let mut head = BufReader::new(&socket).lines().map(Result::unwrap);
                let line = head.next().unwrap();
                let method = line.split_whitespace().next().unwrap();
                for header in head {
                    if header.is_empty() {
                        break;
                    }
                }
                let body = serde_json::json!({"name":method}).to_string();
                write!(
                    socket,
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}",
                    body.len()
                )
                .unwrap();
            });
        }
        Ok(())
    }
}
