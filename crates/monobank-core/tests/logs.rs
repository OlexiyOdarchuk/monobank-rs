//! No token, body, query string or id reaches `tracing`.
//!
//! Its own test binary: the subscriber is installed for this thread only, and no
//! other test should share the callsite cache with it.

#![allow(
    clippy::unwrap_used,
    reason = "helpers outside #[test] functions: clippy.toml allows unwrap only inside them"
)]

use std::fmt::{self, Write as _};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[cfg(feature = "blocking")]
use monobank_core::blocking;
use monobank_core::webhook::{InvalidBody, WebhookError};
use monobank_core::{
    ApiRequest, BoxFuture, Error, NoAuth, RateLimitContext, RateLimiter, RetryPolicy, Secret,
    TokenAuth, Transport,
};
use tracing::field::{Field, Visit};
use tracing::span::{Attributes, Id, Record};
use tracing::{Event, Metadata, Subscriber};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

/// Writes every span, field update and event as a line of text.
#[derive(Clone, Default)]
struct Capture {
    lines: Arc<Mutex<Vec<String>>>,
    next_id: Arc<AtomicU64>,
}

struct Line(String);

impl Visit for Line {
    fn record_debug(&mut self, field: &Field, value: &dyn fmt::Debug) {
        let _ = write!(self.0, " {}={:?}", field.name(), value);
    }
}

impl Subscriber for Capture {
    fn enabled(&self, _: &Metadata<'_>) -> bool {
        true
    }

    fn new_span(&self, attrs: &Attributes<'_>) -> Id {
        let mut line = Line(format!("span {}:", attrs.metadata().name()));
        attrs.record(&mut line);
        self.lines.lock().unwrap().push(line.0);
        Id::from_u64(self.next_id.fetch_add(1, Ordering::SeqCst) + 1)
    }

    fn record(&self, _: &Id, values: &Record<'_>) {
        let mut line = Line("record:".to_owned());
        values.record(&mut line);
        self.lines.lock().unwrap().push(line.0);
    }

    fn record_follows_from(&self, _: &Id, _: &Id) {}

    fn event(&self, event: &Event<'_>) {
        let mut line = Line(format!("event {}:", event.metadata().target()));
        event.record(&mut line);
        self.lines.lock().unwrap().push(line.0);
    }

    fn enter(&self, _: &Id) {}

    fn exit(&self, _: &Id) {}
}

const SECRETS: [&str; 9] = [
    "LIMITER-KEY-SECRET",
    "STORE-SECRET",
    "TOKEN-SECRET",
    "QUERY-SECRET",
    "PATH-SECRET",
    "REQUEST-BODY-SECRET",
    "RESPONSE-BODY-SECRET",
    "HANDLER-SECRET",
    "WEBHOOK-BODY-SECRET",
];

/// Fails before a repeat, with an error that names the key and its store: as
/// `Error::RateLimiter`, or as an error that prints what it holds.
struct FailsOnRepeat {
    asked: AtomicUsize,
    as_rate_limiter: bool,
}

impl RateLimiter for FailsOnRepeat {
    fn acquire<'a>(
        &'a self,
        call: RateLimitContext<'a>,
    ) -> BoxFuture<'a, monobank_core::Result<()>> {
        let as_rate_limiter = self.as_rate_limiter;
        let first = self.asked.fetch_add(1, Ordering::SeqCst) == 0;
        let key = call.key().unwrap_or_default().to_owned();
        Box::pin(async move {
            if first {
                return Ok(());
            }
            let error = format!("redis://STORE-SECRET is down, key {key}");
            Err(if as_rate_limiter {
                Error::RateLimiter(error.into())
            } else {
                Error::InsecureUrl(error)
            })
        })
    }
}

/// A limiter that fails before a repeat is only logged: a `warn` without the error it
/// wraps, which is the user's and may hold the key or the store's address.
async fn a_limiter_that_fails_on_a_repeat_is_logged_without_its_source(
    as_rate_limiter: bool,
    logged: &str,
) {
    let capture = Capture::default();
    let _guard = tracing::subscriber::set_default(capture.clone());
    let server = MockServer::start().await;
    Mock::given(path("/x/PATH-SECRET"))
        .respond_with(ResponseTemplate::new(503))
        .mount(&server)
        .await;
    let transport = Transport::builder("https://api.monobank.ua")
        .base_url(server.uri())
        .retry(RetryPolicy::default().base_delay(Duration::from_millis(1)))
        .rate_limiter(FailsOnRepeat {
            asked: AtomicUsize::new(0),
            as_rate_limiter,
        })
        .build()
        .unwrap();
    let request = ApiRequest::get("/x/{id}")
        .param("id", "PATH-SECRET")
        .query("q", "QUERY-SECRET")
        .limiter_key("LIMITER-KEY-SECRET");
    let err = transport
        .execute::<serde_json::Value>(request, &NoAuth)
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Api(_)), "{err:?}");

    let lines = capture.lines.lock().unwrap();
    let ours: Vec<&String> = lines
        .iter()
        .filter(|line| line.contains("the rate limiter failed before a repeat"))
        .collect();
    assert_eq!(ours.len(), 1, "{lines:?}");
    assert!(ours.iter().all(|line| line.contains(logged)), "{ours:?}");
    for secret in SECRETS {
        assert!(!lines.iter().any(|l| l.contains(secret)), "{secret}");
    }
}

#[tokio::test]
async fn nothing_private_in_logs() {
    // In this test, not one of its own: see the top of the file.
    for (as_rate_limiter, logged) in [
        (true, "the client-side rate limiter failed"),
        (false, "not an Error::RateLimiter"),
    ] {
        a_limiter_that_fails_on_a_repeat_is_logged_without_its_source(as_rate_limiter, logged)
            .await;
    }

    let capture = Capture::default();
    let _guard = tracing::subscriber::set_default(capture.clone());

    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/ok/PATH-SECRET"))
        .respond_with(ResponseTemplate::new(200).set_body_string(r#"{"a":"RESPONSE-BODY-SECRET"}"#))
        .mount(&server)
        .await;
    Mock::given(path("/retry/PATH-SECRET"))
        .respond_with(
            ResponseTemplate::new(503)
                .set_body_string(r#"{"errorDescription":"RESPONSE-BODY-SECRET"}"#),
        )
        .mount(&server)
        .await;
    Mock::given(path("/bad/PATH-SECRET"))
        .respond_with(
            ResponseTemplate::new(400).set_body_string(r#"{"errText":"RESPONSE-BODY-SECRET"}"#),
        )
        .mount(&server)
        .await;

    let transport = Transport::builder("https://api.monobank.ua")
        .base_url(server.uri())
        .retry(RetryPolicy::default().base_delay(Duration::from_millis(1)))
        .build()
        .unwrap();
    let auth = TokenAuth::new(Secret::from("TOKEN-SECRET"));
    let body = serde_json::json!({ "note": "REQUEST-BODY-SECRET" });

    let ok = ApiRequest::post("/ok/{id}")
        .param("id", "PATH-SECRET")
        .query("q", "QUERY-SECRET")
        .json(&body)
        .unwrap();
    transport
        .execute::<serde_json::Value>(ok, &auth)
        .await
        .unwrap();
    let retried = ApiRequest::get("/retry/{id}")
        .param("id", "PATH-SECRET")
        .query("q", "QUERY-SECRET");
    transport
        .execute::<serde_json::Value>(retried, &auth)
        .await
        .unwrap_err();
    let bad = ApiRequest::get("/bad/{id}")
        .param("id", "PATH-SECRET")
        .query("q", "QUERY-SECRET");
    transport
        .execute::<serde_json::Value>(bad, &auth)
        .await
        .unwrap_err();
    // A transport error: nothing listens on the port any more.
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let closed = Transport::builder("https://api.monobank.ua")
        .base_url(format!("http://127.0.0.1:{port}"))
        .retry(RetryPolicy::default().base_delay(Duration::from_millis(1)))
        .build()
        .unwrap();
    let unreachable = ApiRequest::get("/down/{id}")
        .param("id", "PATH-SECRET")
        .query("q", "QUERY-SECRET");
    closed
        .execute::<serde_json::Value>(unreachable, &auth)
        .await
        .unwrap_err();

    // All a receiver logs of a rejection: the variant and the status. A panicking
    // hook gets the error itself, and core logs nothing of it.
    for error in [
        WebhookError::handler("HANDLER-SECRET"),
        WebhookError::from(InvalidBody::new("WEBHOOK-BODY-SECRET")),
    ] {
        assert!(!error.notify(Some(&|_| panic!("hook failed"))));
        tracing::warn!(variant = error.log_name(), status = error.status().as_u16());
    }

    let lines = capture.lines.lock().unwrap().clone();
    let all = lines.join("\n");
    // How each call ended: a good one, 503 three times, 400, no connection.
    let recorded = |field: &str| -> Vec<&str> {
        let start = format!("record: {field}=");
        lines
            .iter()
            .filter_map(|line| line.strip_prefix(&start))
            .collect()
    };
    let kinds = [r#""ok""#, r#""api""#, r#""api""#, r#""transport""#];
    assert_eq!(recorded("outcome"), kinds);
    let codes = [r#""OK""#, r#""ERROR""#, r#""ERROR""#, r#""ERROR""#];
    assert_eq!(recorded("otel.status_code"), codes);
    // A new attempt takes the status of the one before away: 0 until it has its own.
    let statuses = ["200", "503", "0", "503", "0", "503", "400", "0", "0"];
    assert_eq!(recorded("status"), statuses);
    // The span is there, with what it should have.
    assert!(
        all.contains("span monobank.request: method=POST path=\"/ok/{id}\""),
        "{all}"
    );
    assert!(all.contains("status=503"), "{all}");
    assert!(all.contains("attempt=3"), "{all}");
    assert!(all.contains("retrying"), "{all}");
    for secret in SECRETS {
        assert!(
            !all.contains(secret),
            "{secret} leaked into the logs:\n{all}"
        );
    }
}

/// Passes the records of `log` on to `tracing`, as `tracing-subscriber` does by default.
struct ToTracing;

impl log::Log for ToTracing {
    fn enabled(&self, _: &log::Metadata<'_>) -> bool {
        true
    }

    fn log(&self, record: &log::Record<'_>) {
        tracing::trace!(from = record.target(), "{}", record.args());
    }

    fn flush(&self) {}
}

/// The text of the rows a hex dump prints, 16 bytes a row, joined.
fn dumped(lines: &[String]) -> String {
    lines
        .iter()
        .filter_map(|line| line.rsplit("  ").next())
        .collect()
}

/// Answers every request on one port over HTTP/2 without TLS.
async fn http2_server() -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        while let Ok((tcp, _)) = listener.accept().await {
            tokio::spawn(async move {
                let mut connection = h2::server::handshake(tcp).await.unwrap();
                while let Some(Ok((_, mut respond))) = connection.accept().await {
                    let mut stream = respond
                        .send_response(http::Response::new(()), false)
                        .unwrap();
                    let body = bytes::Bytes::from_static(br#"{"a":"RESPONSE-BODY-SECRET"}"#);
                    stream.send_data(body, true).unwrap();
                }
            });
        }
    });
    url
}

/// At `trace`, with the records of the HTTP libraries in `tracing` too.
#[tokio::test]
async fn the_http_libraries_put_no_token_into_tracing() {
    let _ = log::set_logger(&ToTracing);
    log::set_max_level(log::LevelFilter::Trace);
    let request = || {
        ApiRequest::post("/ok")
            .json(&serde_json::json!({ "note": "REQUEST-BODY-SECRET" }))
            .unwrap()
    };
    let http1 = MockServer::start().await;
    Mock::given(path("/ok"))
        .respond_with(ResponseTemplate::new(200).set_body_string(r#"{"a":"RESPONSE-BODY-SECRET"}"#))
        .mount(&http1)
        .await;
    let check = |capture: &Capture, client: &str| {
        let lines = capture.lines.lock().unwrap();
        assert!(!lines.is_empty(), "{client}");
        let all = format!("{}\n{}", lines.join("\n"), dumped(&lines));
        for secret in SECRETS {
            assert!(!all.contains(secret), "{client}: {secret} in\n{all}");
        }
    };

    for url in [http1.uri(), http2_server().await] {
        let capture = Capture::default();
        let _guard = tracing::subscriber::set_default(capture.clone());
        let mut builder = Transport::builder("https://api.monobank.ua").base_url(&url);
        if url != http1.uri() {
            builder = builder.configure_reqwest_0_13(reqwest::ClientBuilder::http2_prior_knowledge);
        }
        let auth = TokenAuth::new(Secret::from("TOKEN-SECRET"));
        builder
            .build()
            .unwrap()
            .execute::<serde_json::Value>(request(), &auth)
            .await
            .unwrap();
        check(&capture, &url);
    }

    #[cfg(feature = "blocking")]
    {
        let capture = Capture::default();
        let seen = capture.clone();
        let url = http1.uri();
        let call = monobank_core::Call::<serde_json::Value>::json(request());
        tokio::task::spawn_blocking(move || {
            let _guard = tracing::subscriber::set_default(seen);
            blocking::Transport::builder("https://api.monobank.ua")
                .base_url(url)
                .build()
                .unwrap()
                .execute_call(call, &TokenAuth::new(Secret::from("TOKEN-SECRET")))
                .unwrap();
        })
        .await
        .unwrap();
        check(&capture, "blocking");
    }
}
