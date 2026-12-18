//! A refused connection, in a test binary of its own.
//!
//! The test needs a port that refuses connections, and the only portable way to get one
//! is to bind a listener, note the port and drop it. That frees the port for the next
//! `bind(0)`: a test beside this one in the same process (a mock server) can be handed
//! it before the client connects, and then both tests count or read each other's
//! connections. A test alone in its binary has nobody to race with.
//!
//! Holding the port with a socket that is bound but never listens does not work either:
//! Linux and Windows refuse a connect to it, but macOS drops the segment, so the connect
//! hangs until the connect timeout and the test would no longer check a refusal.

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
async fn transport_errors_are_retried_only_when_safe() {
    // A port nothing listens on: bind, note the port, close.
    let port = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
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

    let auth = CountingAuth::default();
    let err = t
        .execute::<ClientInfo>(ApiRequest::post("/x"), &auth)
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Transport(_)));
    assert_eq!(auth.0.load(Ordering::SeqCst), 1);

    // A DELETE may have been applied before the connection broke.
    let auth = CountingAuth::default();
    let err = t
        .execute::<ClientInfo>(ApiRequest::delete("/x"), &auth)
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Transport(_)));
    assert_eq!(auth.0.load(Ordering::SeqCst), 1);
}
