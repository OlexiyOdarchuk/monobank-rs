//! What goes over the wire and what comes back broken, through both clients.

#![cfg(all(feature = "blocking", feature = "tokio"))]
#![allow(
    clippy::panic,
    clippy::unwrap_used,
    reason = "helpers outside #[test] functions: clippy.toml allows these only inside them"
)]

mod support;

use std::io::{Read, Write};
use std::net::TcpListener;
use std::str::FromStr;
use std::time::Duration;

use monobank_business::payments::{PaymentReceiver, PaymentRequest};
use monobank_business::payslips::{
    Identification, PayslipAttribute, PayslipBatch, PayslipEmployee, Period,
};
use monobank_business::salary::{
    NewSalaryContact, RecipientSearch, RegistryReference, SalaryContactId,
};
use monobank_business::webhooks::WebhookSettings;
use monobank_business::{
    Client, Currency, Error, Iban, IdempotencyKey, Inn, Money, RetryPolicy, Secret, blocking,
};
use support::{TOKEN, mount, setup};
use wiremock::matchers::any;
use wiremock::{Mock, MockServer, ResponseTemplate};

/// Spaces and Cyrillic, which the spec of `payment/prepare` allows in a key.
const KEY: &str = "замовлення 42 / №7";

fn payment() -> PaymentRequest {
    PaymentRequest::new(
        Iban::new("UA293220010000026000000000001"),
        PaymentReceiver::new(
            Iban::new("UA213223130000026007233566001"),
            "21133352",
            "ТОВ Приклад",
        ),
        "Оплата за рахунком 42, без ПДВ",
        Money::new(150_000, Currency::UAH),
    )
}

fn blocking_on(url: String) -> blocking::Client {
    blocking::Client::builder(TOKEN)
        .base_url(url)
        .retry(RetryPolicy::none())
        .build()
        .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn an_idempotency_key_reaches_the_bank_as_its_utf8_bytes() {
    let (server, client) = setup().await;
    mount(
        &server,
        "POST",
        "/ext/v1/payment/prepare",
        200,
        r#"{"id": "p1"}"#,
    )
    .await;
    let key: IdempotencyKey = KEY.parse().unwrap();
    client.prepare_payment(&payment(), &key).await.unwrap();
    let url = server.uri();
    tokio::task::spawn_blocking(move || blocking_on(url).prepare_payment(&payment(), &key))
        .await
        .unwrap()
        .unwrap();
    let sent = server.received_requests().await.unwrap();
    assert_eq!(sent.len(), 2);
    for request in sent {
        assert_eq!(
            request.headers.get("idempotency-key").unwrap().as_bytes(),
            KEY.as_bytes()
        );
    }
}

const SHORT: &str = "Content-Length: 500\r\nConnection: close\r\n\r\n{\"result\": {";
/// Announces more than the 8 MiB a call reads.
const TOO_LARGE: &str = "Content-Length: 100000000\r\nConnection: close\r\n\r\n";

/// A server that answers every request with a 200 that goes on as `rest` says, and
/// closes the connection.
fn breaking_server(rest: &'static str) -> String {
    let head = "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n";
    answering_server(format!("{head}{rest}"))
}

/// A server that answers every request with `answer` and closes the connection.
fn answering_server(answer: String) -> String {
    answering_in_turn(vec![answer])
}

/// As [`answering_server`], with the next of `answers` each time and then the last one.
fn answering_in_turn(answers: Vec<String>) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for (i, stream) in listener.incoming().enumerate() {
            let mut stream = stream.unwrap();
            // The whole request first: closing with unread data resets the connection.
            let mut request = Vec::new();
            let mut chunk = [0; 4096];
            loop {
                let read = stream.read(&mut chunk).unwrap();
                request.extend_from_slice(chunk.get(..read).unwrap());
                let text = String::from_utf8_lossy(&request).to_lowercase();
                let Some(end) = text.find("\r\n\r\n") else {
                    assert!(read > 0);
                    continue;
                };
                let length = text
                    .lines()
                    .find_map(|line| line.strip_prefix("content-length:"))
                    .map_or(0, |value| value.trim().parse().unwrap());
                if read == 0 || request.len() >= end + 4 + length {
                    break;
                }
            }
            let answer = answers.get(i).or_else(|| answers.last()).unwrap();
            stream.write_all(answer.as_bytes()).unwrap();
        }
    });
    url
}

fn outcome_unknown<T: std::fmt::Debug>(result: Result<T, Error>, applied: bool) {
    let Err(error @ (Error::Transport(_) | Error::ResponseTooLarge(_))) = result else {
        panic!("{result:?}");
    };
    let text = error.to_string();
    assert_eq!(text.contains("may have been done"), applied, "{text}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_broken_answer_to_a_change_says_the_outcome_is_unknown() {
    for rest in [SHORT, TOO_LARGE] {
        changes_and_reads(breaking_server(rest)).await;
    }
}

async fn changes_and_reads(url: String) {
    let batch = || {
        PayslipBatch::new(
            Period::new(2026, 1).unwrap(),
            vec![PayslipEmployee::new(
                Identification::new("3262002039"),
                vec![PayslipAttribute::new("Базова зарплата", 1).value("50000")],
            )],
        )
    };
    let client = Client::builder(TOKEN)
        .base_url(url.clone())
        .retry(RetryPolicy::none())
        .build()
        .unwrap();
    let january = Period::new(2026, 1).unwrap();
    outcome_unknown(client.upload_payslips(&batch()).await, true);
    outcome_unknown(client.send_payslips(january).await, true);
    outcome_unknown(client.accounts().await, false);

    // The calls whose answer has no body to read (`empty()`).
    let id = || SalaryContactId::new("123e4567-e89b-12d3-a456-426614174000");
    let contact = || {
        NewSalaryContact::new(Inn::new("3096889974").into())
            .last_name("Петренко")
            .first_name("Петро")
    };
    let reference = || RegistryReference::new("salary-2026-09-acme-001");
    let webhook = || {
        WebhookSettings::new("monobusiness-client-id")
            .token_secret(Secret::new("monobusiness-client-secret"))
            .signing_secret(Secret::new("signing-secret"))
            .token_url("https://api.company.example/webhooks/token")
            .hook_url("https://api.company.example/webhooks/payments")
    };
    let person = || [Identification::new("3262002039")];
    outcome_unknown(client.create_salary_contact(&contact()).await, true);
    outcome_unknown(client.finalize_salary_registry(&reference()).await, true);
    outcome_unknown(client.save_webhook(&webhook()).await, true);
    outcome_unknown(client.delete_salary_contact(&id()).await, true);
    outcome_unknown(client.delete_salary_contacts(&[id()]).await, true);
    outcome_unknown(client.delete_payslips(january, &person()).await, true);
    outcome_unknown(client.delete_payslip_import(january).await, true);
    tokio::task::spawn_blocking(move || {
        let client = blocking_on(url);
        outcome_unknown(client.upload_payslips(&batch()), true);
        outcome_unknown(client.send_payslips(january), true);
        outcome_unknown(client.accounts(), false);
        outcome_unknown(client.create_salary_contact(&contact()), true);
        outcome_unknown(client.finalize_salary_registry(&reference()), true);
        outcome_unknown(client.save_webhook(&webhook()), true);
        outcome_unknown(client.delete_salary_contact(&id()), true);
        outcome_unknown(client.delete_salary_contacts(&[id()]), true);
        outcome_unknown(client.delete_payslips(january, &person()), true);
        outcome_unknown(client.delete_payslip_import(january), true);
    })
    .await
    .unwrap();
}

/// A write whose answer has no model: a body that was announced and never came is not a
/// success, a body that really is empty is one.
#[tokio::test(flavor = "multi_thread")]
async fn an_announced_body_that_never_comes_is_not_an_empty_one() {
    const LOST: [&str; 2] = [
        "200 OK\r\nContent-Length: 500\r\n\r\n",
        "200 OK\r\nTransfer-Encoding: chunked\r\n\r\n",
    ];
    // The server closes after one answer. Unsaid, the next request can go out on the pooled
    // connection as it closes, and is reset. The lost ones end their connection anyway.
    const EMPTY: [&str; 4] = [
        "200 OK\r\nConnection: close\r\nContent-Length: 0\r\n\r\n",
        "200 OK\r\nConnection: close\r\nTransfer-Encoding: chunked\r\n\r\n0\r\n\r\n",
        "204 No Content\r\nConnection: close\r\n\r\n",
        "204 No Content\r\nConnection: close\r\nContent-Length: 0\r\n\r\n",
    ];
    for (answers, fails) in [(&LOST[..], true), (&EMPTY[..], false)] {
        for answer in answers {
            let url = answering_server(format!("HTTP/1.1 {answer}"));
            let id = || SalaryContactId::new("123e4567-e89b-12d3-a456-426614174000");
            let client = Client::builder(TOKEN)
                .base_url(url.clone())
                .retry(RetryPolicy::none())
                .build()
                .unwrap();
            let reference = || RegistryReference::new("salary-2026-09-acme-001");
            let check = |result: Result<(), Error>| {
                if fails {
                    outcome_unknown(result, true);
                } else {
                    result.unwrap_or_else(|e| panic!("{answer:?}: {e:?}"));
                }
            };
            check(client.finalize_salary_registry(&reference()).await);
            check(client.delete_salary_contact(&id()).await);
            check(
                client
                    .delete_payslip_import(Period::new(2026, 1).unwrap())
                    .await,
            );
            tokio::task::spawn_blocking(move || {
                let client = blocking_on(url);
                let check = |result: Result<(), Error>| {
                    if fails {
                        outcome_unknown(result, true);
                    } else {
                        result.unwrap_or_else(|e| panic!("{answer:?}: {e:?}"));
                    }
                };
                check(client.finalize_salary_registry(&reference()));
                check(client.delete_salary_contact(&id()));
                check(client.delete_payslip_import(Period::new(2026, 1).unwrap()));
            })
            .await
            .unwrap();
        }
    }
}

/// The bank refuses with a 200: a call that returns nothing must not report success.
#[tokio::test(flavor = "multi_thread")]
async fn a_refusal_with_a_success_status_is_an_error() {
    let server = MockServer::start().await;
    let refusal = r#"{"errCode":"FORBIDDEN","errText":"no"}"#;
    Mock::given(any())
        .respond_with(ResponseTemplate::new(200).set_body_raw(refusal, "application/json"))
        .mount(&server)
        .await;
    let client = Client::builder(TOKEN)
        .base_url(server.uri())
        .retry(RetryPolicy::none())
        .build()
        .unwrap();
    let reference = RegistryReference::new("salary-2026-09-acme-001");
    let in_async = client.finalize_salary_registry(&reference).await;
    let url = server.uri();
    let in_blocking =
        tokio::task::spawn_blocking(move || blocking_on(url).finalize_salary_registry(&reference))
            .await
            .unwrap();
    for result in [in_async, in_blocking] {
        let error = result.unwrap_err();
        let api = error.api_error().unwrap_or_else(|| panic!("{error:?}"));
        assert_eq!(
            (api.status().as_u16(), api.code()),
            (200, Some("FORBIDDEN"))
        );
    }
}

/// Every change of corp-api answered with a status that leaves the outcome unknown says
/// so, marked or not. A `POST` that only reads does not.
#[tokio::test(flavor = "multi_thread")]
async fn an_answer_that_leaves_a_change_unknown_says_so() {
    for (status, unknown) in [
        (408, true),
        (429, false),
        (500, true),
        (202, true),
        (400, false),
    ] {
        let server = MockServer::start().await;
        Mock::given(any())
            .respond_with(ResponseTemplate::new(status))
            .mount(&server)
            .await;
        let client = Client::builder(TOKEN)
            .base_url(server.uri())
            .retry(RetryPolicy::none())
            .build()
            .unwrap();
        let says = |text: String| {
            assert_eq!(
                text.contains("may have been done"),
                unknown,
                "{status}: {text}"
            );
            assert!(!text.contains("same idempotency key"), "{text}");
        };
        let january = Period::new(2026, 1).unwrap();
        says(client.send_payslips(january).await.unwrap_err().to_string());
        let id = SalaryContactId::new("123e4567-e89b-12d3-a456-426614174000");
        says(
            client
                .delete_salary_contact(&id)
                .await
                .unwrap_err()
                .to_string(),
        );
        let reference = RegistryReference::new("salary-2026-09-acme-001");
        let finalized = client.finalize_salary_registry(&reference).await;
        says(finalized.unwrap_err().to_string());

        let search = RecipientSearch::new(reference.into(), Inn::new("3096889974").into());
        let reads = [
            client.accounts().await.unwrap_err().to_string(),
            client
                .search_salary_registry_recipients(&search)
                .await
                .unwrap_err()
                .to_string(),
        ];
        for text in reads {
            assert!(!text.contains("may have been done"), "{status}: {text}");
        }
    }
}

const PREPARE: &str = "/ext/v1/payment/prepare";

/// The first answers, one per status, then `body` with the last status.
async fn answering(statuses: &[u16], body: &str) -> MockServer {
    let server = MockServer::start().await;
    for (i, status) in statuses.iter().enumerate() {
        let mut answer = ResponseTemplate::new(*status).set_body_string(body);
        if *status == 429 {
            answer = answer.insert_header("retry-after", "0");
        }
        let mock = Mock::given(any())
            .respond_with(answer)
            .with_priority(u8::try_from(i + 1).unwrap());
        if i + 1 < statuses.len() {
            mock.up_to_n_times(1).mount(&server).await;
        } else {
            mock.mount(&server).await;
        }
    }
    server
}

/// The error text of `prepare_payment` through each client.
async fn preparing(statuses: &[u16], body: &str) -> [String; 2] {
    let retry = || {
        RetryPolicy::default()
            .base_delay(Duration::from_millis(1))
            .max_delay(Duration::from_secs(1))
    };
    let key = || IdempotencyKey::from_str(KEY).unwrap();
    let server = answering(statuses, body).await;
    let client = Client::builder(TOKEN)
        .base_url(server.uri())
        .retry(retry())
        .build()
        .unwrap();
    let first = client.prepare_payment(&payment(), &key()).await;
    assert_eq!(
        server.received_requests().await.unwrap().len(),
        statuses.len()
    );
    let server = answering(statuses, body).await;
    let url = server.uri();
    let second = tokio::task::spawn_blocking(move || {
        blocking::Client::builder(TOKEN)
            .base_url(url)
            .retry(retry())
            .build()
            .unwrap()
            .prepare_payment(&payment(), &key())
    })
    .await
    .unwrap();
    let requests = server.received_requests().await.unwrap();
    assert!(requests.iter().all(|r| r.url.path() == PREPARE));
    [first, second].map(|result| result.unwrap_err().to_string())
}

/// A refusal of a repeat does not undo an attempt that may have arrived.
#[tokio::test(flavor = "multi_thread")]
async fn a_refused_repeat_of_a_keyed_call_says_the_earlier_attempt_may_have_worked() {
    const EARLIER: &str = "an earlier attempt may have been carried out";
    for statuses in [&[502, 403][..], &[500, 404], &[502, 429, 400]] {
        for text in preparing(statuses, "").await {
            assert!(text.contains(EARLIER), "{statuses:?}: {text}");
            assert!(
                text.contains("same idempotency key"),
                "{statuses:?}: {text}"
            );
        }
    }
    // Nothing earlier, or only a refusal.
    for statuses in [&[403][..], &[429, 403]] {
        for text in preparing(statuses, "").await {
            assert!(!text.contains(EARLIER), "{statuses:?}: {text}");
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn an_answer_that_cannot_be_read_says_to_repeat_with_the_same_key() {
    for text in preparing(&[200], "{}").await {
        assert!(text.contains("may have been done"), "{text}");
        assert!(text.contains("same idempotency key"), "{text}");
    }
}

/// The status of a refusal still says it is one when its body is cut off.
#[tokio::test(flavor = "multi_thread")]
async fn a_cut_off_refusal_of_a_repeated_keyed_call_says_the_same() {
    let server = || {
        answering_in_turn(vec![
            "HTTP/1.1 502 Bad Gateway\r\nConnection: close\r\nContent-Length: 0\r\n\r\n".to_owned(),
            "HTTP/1.1 403 Forbidden\r\nConnection: close\r\nContent-Length: 500\r\n\r\n{"
                .to_owned(),
        ])
    };
    let retry = || RetryPolicy::default().base_delay(Duration::from_millis(1));
    let key = || IdempotencyKey::from_str(KEY).unwrap();
    let client = Client::builder(TOKEN)
        .base_url(server())
        .retry(retry())
        .build()
        .unwrap();
    let first = client.prepare_payment(&payment(), &key()).await;
    let url = server();
    let second = tokio::task::spawn_blocking(move || {
        blocking::Client::builder(TOKEN)
            .base_url(url)
            .retry(retry())
            .build()
            .unwrap()
            .prepare_payment(&payment(), &key())
    })
    .await
    .unwrap();
    for result in [first, second] {
        let Err(Error::Api(error)) = result else {
            panic!("{result:?}");
        };
        assert_eq!(error.status().as_u16(), 403);
        let text = error.to_string();
        assert!(
            text.contains("an earlier attempt may have been carried out"),
            "{text}"
        );
        assert!(text.contains("same idempotency key"), "{text}");
    }
}
