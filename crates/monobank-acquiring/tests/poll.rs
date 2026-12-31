//! `poll_invoice` against a mock bank, in real time (short intervals). The loop itself,
//! with paused time, is tested in `src/poll.rs`.

#![cfg(feature = "tokio")]
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    reason = "helpers outside #[test] functions: clippy.toml allows them only inside them"
)]

mod support;

use std::time::{Duration, Instant};

use monobank_acquiring::invoice::InvoiceStatus;
use monobank_acquiring::poll::{PollOptions, PollOutcome, PollTimeout};
use monobank_acquiring::{Error, IntervalLimiter, InvoiceId};
use support::{query, setup, setup_with};
use wiremock::matchers::{method, path};
use wiremock::{Mock, ResponseTemplate};

fn invoice(status: &str) -> String {
    format!(r#"{{"invoiceId":"p2_9ZgpZVsl3","status":"{status}","amount":4200,"ccy":980}}"#)
}

fn answer(status: u16, body: &str) -> ResponseTemplate {
    ResponseTemplate::new(status).set_body_raw(body.as_bytes().to_vec(), "application/json")
}

fn options() -> PollOptions {
    PollOptions::new(Duration::from_secs(20)).interval(Duration::from_millis(500))
}

/// The error of a poll that ran out of time with no state.
fn cause(outcome: PollOutcome) -> Error {
    match outcome {
        PollOutcome::TimedOut(PollTimeout {
            last: None,
            error: Some(error),
            ..
        }) => error,
        other => panic!("{other:?}"),
    }
}

/// The mock bank speaks plain HTTP: no wait makes it speak TLS.
#[cfg(any(feature = "rustls", feature = "native-tls"))]
#[tokio::test]
async fn a_host_that_does_not_speak_tls_ends_the_poll_at_once() {
    let server = wiremock::MockServer::start().await;
    let base = server.uri().replace("http://", "https://");
    let client = monobank_acquiring::Client::builder(support::TOKEN)
        .base_url(&base)
        .retry(monobank_acquiring::RetryPolicy::none())
        .build()
        .unwrap();
    let options = PollOptions::new(Duration::from_secs(600)).interval(Duration::from_secs(300));
    let id = InvoiceId::new("p2_9ZgpZVsl3");
    let started = Instant::now();
    let failed = client.poll_invoice(&id, options).await.unwrap_err();
    assert!(matches!(failed.error, Error::Transport(_)), "{failed:?}");
    #[cfg(feature = "blocking")]
    {
        let failed = tokio::task::spawn_blocking(move || {
            monobank_acquiring::blocking::Client::builder(support::TOKEN)
                .base_url(&base)
                .retry(monobank_acquiring::RetryPolicy::none())
                .build()
                .unwrap()
                .poll_invoice(&id, options)
        })
        .await
        .unwrap()
        .unwrap_err();
        assert!(matches!(failed.error, Error::Transport(_)), "{failed:?}");
    }
    assert!(started.elapsed() < Duration::from_secs(300));
}

#[tokio::test]
async fn an_unreadable_answer_ends_the_poll_with_the_state_before_it() {
    let (server, client) = setup().await;
    for (body, times) in [(invoice("processing"), 1), ("{}".to_owned(), 9)] {
        Mock::given(method("GET"))
            .and(path("/api/merchant/invoice/status"))
            .respond_with(answer(200, &body))
            .up_to_n_times(times)
            .mount(&server)
            .await;
    }
    let failed = client
        .poll_invoice(&InvoiceId::new("p2_9ZgpZVsl3"), options())
        .await
        .unwrap_err();
    assert!(matches!(failed.error, Error::Decode(_)), "{failed:?}");
    let last = failed.last.unwrap();
    assert_eq!(last.status, InvoiceStatus::Processing);
}

#[tokio::test]
async fn reads_the_status_until_it_settles() {
    let (server, client) = setup().await;
    Mock::given(method("GET"))
        .and(path("/api/merchant/invoice/status"))
        .respond_with(answer(200, &invoice("processing")))
        .up_to_n_times(2)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/merchant/invoice/status"))
        .respond_with(answer(200, &invoice("expired")))
        .mount(&server)
        .await;

    let outcome = client
        .poll_invoice(&InvoiceId::new("p2_9ZgpZVsl3"), options())
        .await
        .unwrap();
    let PollOutcome::Done(invoice) = outcome else {
        panic!("{outcome:?}");
    };
    assert_eq!(invoice.status, InvoiceStatus::Expired);
    let requests = server.received_requests().await.unwrap();
    assert_eq!(requests.len(), 3);
    for request in &requests {
        support::assert_call(request, "GET", "/api/merchant/invoice/status");
        assert_eq!(
            query(request),
            [("invoiceId".to_owned(), "p2_9ZgpZVsl3".to_owned())]
        );
    }
}

#[tokio::test]
async fn a_429_is_waited_out_and_other_errors_end_the_poll() {
    let (server, client) = setup().await;
    Mock::given(method("GET"))
        .and(path("/api/merchant/invoice/status"))
        .respond_with(
            answer(429, r#"{"errCode":"TMR","errText":"too many requests"}"#)
                .insert_header("retry-after", "1"),
        )
        .up_to_n_times(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/merchant/invoice/status"))
        .respond_with(answer(200, &invoice("success")))
        .mount(&server)
        .await;
    let started = Instant::now();
    let outcome = client
        .poll_invoice(&InvoiceId::new("p2_9ZgpZVsl3"), options())
        .await
        .unwrap();
    assert!(matches!(outcome, PollOutcome::Done(_)), "{outcome:?}");
    assert!(
        started.elapsed() >= Duration::from_secs(1),
        "Retry-After is honoured"
    );

    let (server, client) = setup().await;
    support::mount(
        &server,
        "GET",
        "/api/merchant/invoice/status",
        404,
        r#"{"errCode":"NOT_FOUND","errText":"invoice not found"}"#,
    )
    .await;
    let error = client
        .poll_invoice(&InvoiceId::new("nope"), options())
        .await
        .unwrap_err();
    assert!(
        matches!(&error.error, Error::Api(e) if e.is_not_found()),
        "{error:?}"
    );

    // A blank id is refused even when there is no time to read.
    for options in [options(), PollOptions::new(Duration::ZERO)] {
        let error = client
            .poll_invoice(&InvoiceId::new(" "), options)
            .await
            .unwrap_err();
        assert!(matches!(error.error, Error::InvalidRequest(_)));
    }
}

#[tokio::test]
async fn a_retry_after_past_any_deadline_ends_the_poll_without_a_panic() {
    let (server, client) = setup().await;
    Mock::given(method("GET"))
        .and(path("/api/merchant/invoice/status"))
        .respond_with(
            answer(429, r#"{"errCode":"TMR","errText":"too many requests"}"#)
                .insert_header("retry-after", "18446744073709551615"),
        )
        .mount(&server)
        .await;
    let started = Instant::now();
    let outcome = client
        .poll_invoice(&InvoiceId::new("p2_9ZgpZVsl3"), options())
        .await
        .unwrap();
    assert!(matches!(cause(outcome), Error::Api(e) if e.is_rate_limited()));
    assert!(started.elapsed() < Duration::from_secs(5), "no wait at all");
}

#[tokio::test]
async fn a_5xx_is_read_again_and_one_lasting_to_the_deadline_keeps_the_last_state() {
    let (server, client) = setup().await;
    Mock::given(method("GET"))
        .and(path("/api/merchant/invoice/status"))
        .respond_with(answer(200, &invoice("processing")))
        .up_to_n_times(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/merchant/invoice/status"))
        .respond_with(answer(503, r#"{"errText":"unavailable"}"#))
        .up_to_n_times(2)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/merchant/invoice/status"))
        .respond_with(answer(200, &invoice("success")))
        .up_to_n_times(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/merchant/invoice/status"))
        .respond_with(answer(500, r#"{"errText":"internal"}"#))
        .mount(&server)
        .await;
    let outcome = client
        .poll_invoice(&InvoiceId::new("p2_9ZgpZVsl3"), options())
        .await
        .unwrap();
    let PollOutcome::Done(paid) = outcome else {
        panic!("{outcome:?}");
    };
    assert_eq!(paid.status, InvoiceStatus::Success);
    assert_eq!(server.received_requests().await.unwrap().len(), 4);

    // Now only 500s are left: the poll reads until the deadline and keeps the state it
    // had (none here), instead of failing on the first.
    let outcome = client
        .poll_invoice(
            &InvoiceId::new("p2_9ZgpZVsl3"),
            PollOptions::new(Duration::from_millis(1800)).interval(Duration::from_millis(500)),
        )
        .await
        .unwrap();
    assert!(matches!(cause(outcome), Error::Api(e) if e.status() == 500));
    assert!(server.received_requests().await.unwrap().len() >= 6);
}

#[tokio::test]
async fn a_bank_that_cannot_be_reached_is_read_again_until_the_deadline() {
    // Nothing listens on port 1 of this machine: each read is a transport error.
    let client = monobank_acquiring::Client::builder(support::TOKEN)
        .base_url("http://127.0.0.1:1")
        .retry(monobank_acquiring::RetryPolicy::none())
        .build()
        .unwrap();
    let started = Instant::now();
    let outcome = client
        .poll_invoice(
            &InvoiceId::new("p2_9ZgpZVsl3"),
            // Windows takes 2 seconds to refuse a connection.
            PollOptions::new(Duration::from_secs(6)).interval(Duration::from_millis(500)),
        )
        .await
        .unwrap();
    assert!(matches!(cause(outcome), Error::Transport(e) if e.is_connect()));
    assert!(started.elapsed() >= Duration::from_millis(1000));
}

#[tokio::test]
async fn the_rate_limiter_paces_the_reads_and_its_wait_counts_against_the_timeout() {
    let (server, client) =
        setup_with(|b| b.rate_limiter(IntervalLimiter::new(Duration::from_millis(1500)))).await;
    support::mount(
        &server,
        "GET",
        "/api/merchant/invoice/status",
        200,
        &invoice("created"),
    )
    .await;
    let started = Instant::now();
    let outcome = client
        .poll_invoice(
            &InvoiceId::new("p2_9ZgpZVsl3"),
            PollOptions::new(Duration::from_millis(3500)).interval(Duration::from_millis(500)),
        )
        .await
        .unwrap();
    let PollOutcome::TimedOut(PollTimeout {
        last: Some(last), ..
    }) = outcome
    else {
        panic!("{outcome:?}");
    };
    assert_eq!(last.status, InvoiceStatus::Created);
    // Reads at about 0, 1.5 and 3 s: the limiter, not the 500 ms interval, decides.
    let reads = server.received_requests().await.unwrap().len();
    assert_eq!(reads, 3, "reads: {reads}");
    assert!(started.elapsed() < Duration::from_millis(4500));
}
