//! The blocking client with no async client next to it: these tests also run in a build
//! with `blocking` and without `tokio`. The comparison of the two clients, endpoint by
//! endpoint, is in `blocking.rs`.

#![cfg(feature = "blocking")]
#![allow(
    clippy::unwrap_used,
    reason = "helpers outside #[test] functions: clippy.toml allows unwrap only inside them"
)]

mod support;

use std::time::{Duration, Instant};

use monobank_acquiring::invoice::InvoiceStatus;
use monobank_acquiring::poll::{PollOptions, PollOutcome, PollTimeout};
use monobank_acquiring::{Error, InvoiceId, RetryPolicy, blocking};
use support::{TOKEN, assert_call, nothing_sent, query};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const ROUTE: &str = "/api/merchant/invoice/status";

fn invoice(status: &str) -> ResponseTemplate {
    let body =
        format!(r#"{{"invoiceId":"p2_9ZgpZVsl3","status":"{status}","amount":4200,"ccy":980}}"#);
    ResponseTemplate::new(200).set_body_raw(body.into_bytes(), "application/json")
}

/// The first read gets `first`, every later one `then`.
async fn answering(first: ResponseTemplate, then: ResponseTemplate) -> MockServer {
    let server = MockServer::start().await;
    let status = || Mock::given(method("GET")).and(path(ROUTE));
    status()
        .respond_with(first)
        .up_to_n_times(1)
        .mount(&server)
        .await;
    status().respond_with(then).mount(&server).await;
    server
}

/// `call` on a blocking client of `server`, off the async runtime.
async fn with_client<T: Send + 'static, E: Send + 'static>(
    server: &MockServer,
    call: impl FnOnce(&blocking::Client) -> Result<T, E> + Send + 'static,
) -> Result<T, E> {
    let client = blocking::Client::builder(TOKEN)
        .base_url(server.uri())
        .retry(RetryPolicy::none())
        .build()
        .unwrap();
    tokio::task::spawn_blocking(move || call(&client))
        .await
        .unwrap()
}

/// Far more time than the tests need: none of them waits for it to run out.
fn patient() -> PollOptions {
    PollOptions::new(Duration::from_secs(600)).interval(Duration::from_millis(500))
}

#[tokio::test(flavor = "multi_thread")]
async fn a_call_sends_the_token_and_reads_the_answer() {
    let server = answering(invoice("success"), invoice("success")).await;
    let read = with_client(&server, |c| {
        c.invoice_status(&InvoiceId::new("p2_9ZgpZVsl3"))
    })
    .await
    .unwrap();
    assert_eq!(read.status, InvoiceStatus::Success);
    let request = support::only_request(&server).await;
    assert_call(&request, "GET", ROUTE);
    assert_eq!(
        query(&request),
        [("invoiceId".to_owned(), "p2_9ZgpZVsl3".to_owned())]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_bad_argument_is_refused_before_anything_is_sent() {
    let server = MockServer::start().await;
    let err = with_client(&server, |c| c.invoice_status(&InvoiceId::new(" ")))
        .await
        .unwrap_err();
    assert!(matches!(err, Error::InvalidRequest(_)), "{err}");
    assert!(nothing_sent(&server).await);
}

#[tokio::test(flavor = "multi_thread")]
async fn poll_invoice_refuses_a_blank_id_even_with_no_time_to_read() {
    let server = MockServer::start().await;
    for timeout in [Duration::ZERO, Duration::from_secs(600)] {
        let err = with_client(&server, move |c| {
            c.poll_invoice(&InvoiceId::new(" "), PollOptions::new(timeout))
        })
        .await
        .unwrap_err();
        assert!(matches!(err.error, Error::InvalidRequest(_)), "{err}");
    }
    assert!(nothing_sent(&server).await);
}

#[tokio::test(flavor = "multi_thread")]
async fn poll_invoice_reads_again_until_the_invoice_settles() {
    let server = answering(invoice("processing"), invoice("success")).await;
    let outcome = with_client(&server, |c| {
        c.poll_invoice(&InvoiceId::new("p2_9ZgpZVsl3"), patient())
    })
    .await
    .unwrap();
    assert!(
        matches!(&outcome, PollOutcome::Done(i) if i.status == InvoiceStatus::Success),
        "{outcome:?}"
    );
    assert_eq!(server.received_requests().await.unwrap().len(), 2);
}

/// The second answer asks for a pause longer than the whole poll, so the poll ends there
/// whatever the reads took: nothing here depends on how fast the machine is.
#[tokio::test(flavor = "multi_thread")]
async fn poll_invoice_times_out_with_the_last_state() {
    let busy = ResponseTemplate::new(429)
        .insert_header("retry-after", "3600")
        .set_body_raw(r#"{"errCode":"TMR"}"#, "application/json");
    let server = answering(invoice("processing"), busy).await;
    let started = Instant::now();
    let outcome = with_client(&server, |c| {
        c.poll_invoice(&InvoiceId::new("p2_9ZgpZVsl3"), patient())
    })
    .await
    .unwrap();
    assert!(
        matches!(&outcome, PollOutcome::TimedOut(PollTimeout { last: Some(i), error: Some(_), .. }) if i.status == InvoiceStatus::Processing),
        "{outcome:?}"
    );
    assert_eq!(server.received_requests().await.unwrap().len(), 2);
    assert!(
        started.elapsed() < Duration::from_secs(600),
        "no wait for the pause"
    );
}
