//! `poll_invoice` against a mock bank, in real time (short intervals). The loop itself,
//! with paused time, is tested in `src/poll.rs`.

#![allow(
    clippy::unwrap_used,
    reason = "helpers outside #[test] functions: clippy.toml allows unwrap only inside them"
)]

mod support;

use std::time::{Duration, Instant};

use monobank_acquiring::invoice::InvoiceStatus;
use monobank_acquiring::poll::{PollOptions, PollOutcome};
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
        matches!(&error, Error::Api(e) if e.is_not_found()),
        "{error:?}"
    );

    let error = client
        .poll_invoice(&InvoiceId::new(" "), options())
        .await
        .unwrap_err();
    assert!(matches!(error, Error::InvalidRequest(_)));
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
    let PollOutcome::TimedOut(Some(last)) = outcome else {
        panic!("{outcome:?}");
    };
    assert_eq!(last.status, InvoiceStatus::Created);
    // Reads at about 0, 1.5 and 3 s: the limiter, not the 500 ms interval, decides.
    let reads = server.received_requests().await.unwrap().len();
    assert_eq!(reads, 3, "reads: {reads}");
    assert!(started.elapsed() < Duration::from_millis(4500));
}
