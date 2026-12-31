//! The deletes are repeated after a temporary failure. A 404 on a repeat means done
//! where the path names one object, and stays an error for a list, where it may mean
//! that nothing was deleted. Both clients.

#![cfg(all(feature = "blocking", feature = "tokio"))]
#![allow(
    clippy::unwrap_used,
    reason = "helpers outside #[test] functions: clippy.toml allows unwrap only inside them"
)]

mod support;

use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use monobank_business::payslips::{Identification, Period};
use monobank_business::salary::SalaryContactId;
use monobank_business::{Client, Error, Result, RetryPolicy, blocking};
use monobank_core::StatusCode;
use support::TOKEN;
use wiremock::matchers::any;
use wiremock::{Mock, MockServer, ResponseTemplate};

const ID: &str = "123e4567-e89b-12d3-a456-426614174000";
const UNKNOWN: &str = "outcome is unknown";

#[derive(Clone, Copy, Debug)]
enum Delete {
    Contact,
    Contacts,
    Payslips,
    Import,
}

const DELETES: [Delete; 4] = [
    Delete::Contact,
    Delete::Contacts,
    Delete::Payslips,
    Delete::Import,
];

impl Delete {
    /// Whether the path names one object: a contact by its id, a month's import.
    fn one_object(self) -> bool {
        matches!(self, Self::Contact | Self::Import)
    }
}

fn january() -> Period {
    Period::new(2026, 1).unwrap()
}

fn retries() -> RetryPolicy {
    RetryPolicy::default()
        .base_delay(Duration::from_millis(1))
        .max_delay(Duration::from_secs(1))
}

async fn run_async(url: &str, delete: Delete) -> Result<()> {
    let client = Client::builder(TOKEN)
        .base_url(url)
        .retry(retries())
        .build()?;
    match delete {
        Delete::Contact => {
            client
                .delete_salary_contact(&SalaryContactId::new(ID))
                .await
        }
        Delete::Contacts => {
            client
                .delete_salary_contacts(&[SalaryContactId::new(ID)])
                .await
        }
        Delete::Payslips => {
            client
                .delete_payslips(january(), &[Identification::new("3262002039")])
                .await
        }
        Delete::Import => client.delete_payslip_import(january()).await,
    }
}

fn run_blocking(url: &str, delete: Delete) -> Result<()> {
    let client = blocking::Client::builder(TOKEN)
        .base_url(url)
        .retry(retries())
        .build()?;
    match delete {
        Delete::Contact => client.delete_salary_contact(&SalaryContactId::new(ID)),
        Delete::Contacts => client.delete_salary_contacts(&[SalaryContactId::new(ID)]),
        Delete::Payslips => client.delete_payslips(january(), &[Identification::new("3262002039")]),
        Delete::Import => client.delete_payslip_import(january()),
    }
}

/// A server that answers with `statuses` one after another, the last one from then on.
async fn answering(statuses: &[u16]) -> MockServer {
    let server = MockServer::start().await;
    for (i, status) in statuses.iter().enumerate() {
        let mut answer = ResponseTemplate::new(*status);
        if *status == 429 {
            answer = answer.insert_header("retry-after", "0");
        }
        let mock = Mock::given(any()).respond_with(answer);
        let priority = u8::try_from(i + 1).unwrap();
        if i + 1 < statuses.len() {
            mock.up_to_n_times(1)
                .with_priority(priority)
                .mount(&server)
                .await;
        } else {
            mock.with_priority(priority).mount(&server).await;
        }
    }
    server
}

struct Outcome {
    delete: Delete,
    result: Result<()>,
    sent: usize,
    who: String,
}

/// Each delete through each client against `statuses`.
async fn outcomes(statuses: &[u16]) -> Vec<Outcome> {
    let mut outcomes = Vec::new();
    for delete in DELETES {
        for is_blocking in [false, true] {
            let server = answering(statuses).await;
            let url = server.uri();
            let result = if is_blocking {
                tokio::task::spawn_blocking(move || run_blocking(&url, delete))
                    .await
                    .unwrap()
            } else {
                run_async(&url, delete).await
            };
            outcomes.push(Outcome {
                delete,
                result,
                sent: server.received_requests().await.unwrap().len(),
                who: format!("{delete:?}, blocking {is_blocking}, {statuses:?}"),
            });
        }
    }
    outcomes
}

fn status_of(result: &Result<()>) -> Option<StatusCode> {
    match result {
        Err(Error::Api(error)) => Some(error.status()),
        _ => None,
    }
}

fn says_unknown(result: &Result<()>) -> bool {
    matches!(result, Err(error) if error.to_string().contains(UNKNOWN))
}

/// What a 404 after an attempt that went out must give.
fn repeated_404(delete: Delete, result: &Result<()>, who: &str) {
    if delete.one_object() {
        assert!(result.is_ok(), "{who}: {result:?}");
    } else {
        assert_eq!(status_of(result), Some(StatusCode::NOT_FOUND), "{who}");
        assert!(says_unknown(result), "{who}: {result:?}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_delete_is_repeated_after_a_temporary_failure() {
    for statuses in [[500, 200], [502, 200], [503, 200], [504, 200], [429, 200]] {
        for o in outcomes(&statuses).await {
            assert!(o.result.is_ok(), "{}: {:?}", o.who, o.result);
            assert_eq!(o.sent, 2, "{}", o.who);
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_404_on_a_repeat_means_done_only_for_one_object() {
    for statuses in [
        &[502, 404][..],
        &[504, 404],
        &[500, 503, 404],
        &[502, 429, 404],
    ] {
        for o in outcomes(statuses).await {
            repeated_404(o.delete, &o.result, &o.who);
            assert_eq!(o.sent, statuses.len(), "{}", o.who);
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_404_on_the_first_attempt_is_a_plain_error() {
    for o in outcomes(&[404]).await {
        assert_eq!(
            status_of(&o.result),
            Some(StatusCode::NOT_FOUND),
            "{}",
            o.who
        );
        assert!(!says_unknown(&o.result), "{}: {:?}", o.who, o.result);
        assert_eq!(o.sent, 1, "{}", o.who);
    }
}

#[test]
fn a_first_404_of_the_blocking_client_is_a_plain_error() {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    for delete in DELETES {
        let server = runtime.block_on(answering(&[404]));
        let result = run_blocking(&server.uri(), delete);
        assert_eq!(
            status_of(&result),
            Some(StatusCode::NOT_FOUND),
            "{delete:?}"
        );
        assert!(!says_unknown(&result), "{delete:?}: {result:?}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn other_answers_to_a_repeat_stay_errors() {
    for o in outcomes(&[502, 403]).await {
        assert_eq!(
            status_of(&o.result),
            Some(StatusCode::FORBIDDEN),
            "{}",
            o.who
        );
        assert_eq!(o.sent, 2, "{}", o.who);
    }
    for o in outcomes(&[502]).await {
        assert_eq!(
            status_of(&o.result),
            Some(StatusCode::BAD_GATEWAY),
            "{}",
            o.who
        );
        assert_eq!(o.sent, 3, "{}", o.who);
    }
}

/// A 429 is a refusal: no attempt before the 404 can have deleted anything.
#[tokio::test(flavor = "multi_thread")]
async fn a_429_is_not_an_attempt() {
    for statuses in [&[429, 404][..], &[429, 429, 404]] {
        for o in outcomes(statuses).await {
            assert_eq!(
                status_of(&o.result),
                Some(StatusCode::NOT_FOUND),
                "{}",
                o.who
            );
            assert!(!says_unknown(&o.result), "{}: {:?}", o.who, o.result);
            assert_eq!(o.sent, statuses.len(), "{}", o.who);
        }
    }
}

/// A 502, then `status` with `rest` written after the status line.
fn gateway_server(status: u16, rest: &'static str) -> (String, Arc<AtomicUsize>) {
    serving(move |count| {
        if count == 0 {
            Some(
                "HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    .to_owned(),
            )
        } else {
            Some(format!(
                "HTTP/1.1 {status} X\r\nConnection: close\r\n{rest}"
            ))
        }
    })
}

/// The result of `delete` through each client against a server made by `server`.
async fn through_both(
    delete: Delete,
    server: impl Fn() -> (String, Arc<AtomicUsize>),
) -> [(Result<()>, String); 2] {
    let (url, seen) = server();
    let first = run_async(&url, delete).await;
    assert_eq!(seen.load(Ordering::SeqCst), 2, "{delete:?}");
    let (url, seen) = server();
    let second = tokio::task::spawn_blocking(move || run_blocking(&url, delete))
        .await
        .unwrap();
    assert_eq!(seen.load(Ordering::SeqCst), 2, "{delete:?} blocking");
    [
        (first, format!("{delete:?}")),
        (second, format!("{delete:?} blocking")),
    ]
}

/// An empty or JSON 404 is the bank's; anything else may come from a gateway.
#[tokio::test(flavor = "multi_thread")]
async fn the_body_of_a_repeated_404_tells_whose_it_is() {
    const BANK: [&str; 3] = [
        "Content-Length: 0\r\n\r\n",
        "Content-Length: 2\r\n\r\n\r\n",
        "Content-Length: 27\r\n\r\n{\"errorDescription\":\"none\"}",
    ];
    const GATEWAY: [&str; 7] = [
        // JSON, but no object: a gateway may answer so too.
        "Content-Length: 4\r\n\r\nnull",
        "Content-Length: 11\r\n\r\n\"Not Found\"",
        "Content-Length: 2\r\n\r\n[]",
        "Content-Type: text/html\r\nContent-Length: 13\r\n\r\n<html></html>",
        "Content-Length: 9\r\n\r\nnot found",
        "Content-Length: 500\r\n\r\n{\"errorDescr",
        "Content-Length: 100000000\r\n\r\n{}",
    ];
    for delete in DELETES {
        for rest in BANK {
            for (result, who) in through_both(delete, || gateway_server(404, rest)).await {
                repeated_404(delete, &result, &format!("{who} {rest:?}"));
            }
        }
        for rest in GATEWAY {
            for (result, who) in through_both(delete, || gateway_server(404, rest)).await {
                let who = format!("{who} {rest:?}");
                assert_eq!(
                    status_of(&result),
                    Some(StatusCode::NOT_FOUND),
                    "{who}: {result:?}"
                );
                assert!(says_unknown(&result), "{who}: {result:?}");
            }
        }
    }
}

/// Another refusal of a repeat may only mean that the first attempt worked.
#[tokio::test(flavor = "multi_thread")]
async fn a_refused_repeat_says_the_earlier_attempt_may_have_worked() {
    const EARLIER: &str = "an earlier attempt may have been carried out";
    for delete in DELETES {
        for (status, rest) in [
            (400, "Content-Length: 0\r\n\r\n"),
            (403, "Content-Length: 500\r\n\r\n{"),
        ] {
            for (result, who) in through_both(delete, || gateway_server(status, rest)).await {
                assert_eq!(
                    status_of(&result).map(StatusCode::as_u16),
                    Some(status),
                    "{who}: {result:?}"
                );
                let text = result.unwrap_err().to_string();
                assert!(text.contains(EARLIER), "{who}: {text}");
            }
        }
    }
    // On the first attempt there is nothing earlier.
    for o in outcomes(&[400]).await {
        let text = o.result.unwrap_err().to_string();
        assert!(!text.contains(EARLIER), "{}: {text}", o.who);
    }
}

/// Reads each request whole, then writes what `answer` says for the number of requests
/// before it (`None`: nothing), and closes.
fn serving(
    answer: impl Fn(usize) -> Option<String> + Send + 'static,
) -> (String, Arc<AtomicUsize>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let seen = Arc::new(AtomicUsize::new(0));
    let count = Arc::clone(&seen);
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            // The head, then as much body as it announces: closing with unread data
            // would reset the connection.
            let mut request = Vec::new();
            let mut chunk = [0; 4096];
            loop {
                let read = stream.read(&mut chunk).unwrap();
                if read == 0 {
                    break;
                }
                request.extend_from_slice(chunk.get(..read).unwrap());
                let text = String::from_utf8_lossy(&request).to_lowercase();
                let Some(end) = text.find("\r\n\r\n") else {
                    continue;
                };
                let length: usize = text
                    .lines()
                    .find_map(|line| line.strip_prefix("content-length:"))
                    .map_or(0, |value| value.trim().parse().unwrap());
                if request.len() >= end + 4 + length {
                    break;
                }
            }
            if let Some(text) = answer(count.fetch_add(1, Ordering::SeqCst)) {
                stream.write_all(text.as_bytes()).unwrap();
            }
        }
    });
    (url, seen)
}

/// Closes the first request without an answer; answers 404 from then on.
fn dropping_server() -> (String, Arc<AtomicUsize>) {
    serving(|count| {
        (count > 0).then(|| {
            "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_owned()
        })
    })
}

#[tokio::test(flavor = "multi_thread")]
async fn a_lost_answer_counts_as_an_attempt() {
    for delete in DELETES {
        let (url, seen) = dropping_server();
        let result = run_async(&url, delete).await;
        repeated_404(delete, &result, &format!("{delete:?}"));
        assert_eq!(seen.load(Ordering::SeqCst), 2, "{delete:?}");

        let (url, seen) = dropping_server();
        let result = tokio::task::spawn_blocking(move || run_blocking(&url, delete))
            .await
            .unwrap();
        repeated_404(delete, &result, &format!("{delete:?} blocking"));
        assert_eq!(seen.load(Ordering::SeqCst), 2, "{delete:?} blocking");
    }
}
