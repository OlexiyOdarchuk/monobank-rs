//! What `Error::may_have_been_done` says beyond the tables of the API crates
//! (`write_answers`), through the async and the blocking client.

#![cfg(all(feature = "__report-names", feature = "blocking"))]
#![allow(
    clippy::unwrap_used,
    reason = "helpers outside #[test] functions: clippy.toml allows unwrap only inside them"
)]

use std::error::Error as _;
use std::fmt::Write as _;
use std::io::{Read as _, Write as _};
use std::net::TcpListener;
use std::sync::atomic::{AtomicUsize, Ordering};

use monobank_core::write_answers::{Bank, Repeat, Reply, Write, retry};
use monobank_core::{
    ApiRequest, Authorizer, Call, Error, IdempotencyKey, NoAuth, RetryClass, SignableRequest,
    Transport, blocking,
};

const DEFAULT: &str = "https://api.monobank.ua";

/// The result of `call` through both clients of `url`.
async fn both(
    url: &str,
    call: impl Fn() -> Call<()>,
    auth: impl Fn() -> Box<dyn Authorizer>,
) -> [Result<(), Error>; 2] {
    let client = Transport::builder(DEFAULT).base_url(url).retry(retry());
    let client = client.build().unwrap();
    let blocking = blocking::Transport::builder(DEFAULT)
        .base_url(url)
        .retry(retry());
    let blocking = blocking.build().unwrap();
    [
        client.execute_call(call(), &*auth()).await,
        blocking.execute_call(call(), &*auth()),
    ]
}

fn no_auth() -> Box<dyn Authorizer> {
    Box::new(NoAuth)
}

fn keyed() -> Call<()> {
    let key: IdempotencyKey = "123e4567-e89b-12d3-a456-426614174000".parse().unwrap();
    Call::empty(ApiRequest::post("/x").idempotency_key(key))
}

// Every answer of the tables, to a read: a `GET`, a `POST` that only reads, and a `GET` that
// its caller repeats itself.
#[tokio::test]
async fn a_read_is_never_done() {
    let bank = Bank::default();
    let table = Write {
        name: "read",
        repeat: Repeat::Never,
        status: 200,
        answer: None,
        code_is_data: false,
    };
    let mut failed = 0;
    for case in table.cases() {
        let get = || Call::empty(ApiRequest::get("/x"));
        let post = || Call::empty(ApiRequest::post("/x").retry(RetryClass::Safe));
        let once = || {
            let request = ApiRequest::get("/x").retry(RetryClass::Never);
            Call::empty(request.only_reads())
        };
        let calls: [fn() -> Call<()>; 3] = [get, post, once];
        for call in calls {
            bank.answers(case.replies());
            for result in both(bank.url(), call, no_auth).await {
                if let Err(error) = result {
                    failed += 1;
                    assert!(!error.may_have_been_done(), "{error}");
                    assert!(!error.to_string().contains(" may "), "{error}");
                }
            }
        }
    }
    assert!(failed > 60, "{failed}");
}

// Its class still holds: one request to each client, also when the answer broke off.
#[tokio::test]
async fn a_read_that_is_sent_once_is_not_repeated() {
    let bank = Bank::default();
    let request = || ApiRequest::get("/x").retry(RetryClass::Never);
    for reply in [
        Reply::new(500, ""),
        Reply::new(429, ""),
        Reply::new(200, r#"{"a":"#).cut(),
    ] {
        bank.answers(std::slice::from_ref(&reply));
        let read = || Call::empty(request().only_reads());
        for result in both(bank.url(), read, no_auth).await {
            assert!(!result.unwrap_err().may_have_been_done());
        }
        assert_eq!(bank.requests().len(), 2);
    }
    // Without the mark such a `GET` may be a cancel, so it stays a write.
    bank.answers(&[Reply::new(500, "")]);
    for result in both(bank.url(), || Call::empty(request()), no_auth).await {
        assert!(result.unwrap_err().may_have_been_done());
    }
}

/// Signs the first attempt only.
#[derive(Default)]
struct SignsOnce(AtomicUsize);

impl Authorizer for SignsOnce {
    fn authorize(&self, _: &mut SignableRequest<'_>) -> monobank_core::Result<()> {
        match self.0.fetch_add(1, Ordering::SeqCst) {
            0 => Ok(()),
            _ => Err(Error::InsecureUrl("the key is gone".to_owned())),
        }
    }
}

#[tokio::test]
async fn a_failure_to_sign_the_repeat_does_not_hide_the_first_answer() {
    let bank = Bank::default();
    let signs_once = || -> Box<dyn Authorizer> { Box::new(SignsOnce::default()) };
    let read = || Call::empty(ApiRequest::get("/x"));
    let calls: [fn() -> Call<()>; 2] = [keyed, read];
    for (call, open) in calls.into_iter().zip([true, false]) {
        bank.answers(&[Reply::new(500, "")]);
        for result in both(bank.url(), call, signs_once).await {
            let error = result.unwrap_err();
            let status = error.api_error().map(|e| e.status().as_u16());
            assert_eq!(status, Some(500), "{error:?}");
            assert_eq!(error.may_have_been_done(), open, "{error}");
        }
    }
    // Nothing went out before the first attempt.
    let refuses = || -> Box<dyn Authorizer> { Box::new(SignsOnce(AtomicUsize::new(1))) };
    bank.answers(&[Reply::new(500, "")]);
    for result in both(bank.url(), keyed, refuses).await {
        let error = result.unwrap_err();
        assert!(matches!(error, Error::InsecureUrl(_)), "{error:?}");
        assert!(!error.may_have_been_done());
    }
    assert!(bank.requests().is_empty());
}

#[tokio::test]
async fn an_unreadable_location_is_not_quoted() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for connection in listener.incoming() {
            let mut connection = connection.unwrap();
            let _ = connection.read(&mut [0; 4096]);
            let _ = connection.write_all(
                b"HTTP/1.1 302 -\r\nlocation: http://[SECRET\xff\r\ncontent-length: 0\r\n\
                  connection: close\r\n\r\n",
            );
        }
    });
    let call = || Call::empty(ApiRequest::post("/x"));
    for result in both(&url, call, no_auth).await {
        let error = result.unwrap_err();
        let mut text = format!("{error} {error:?}");
        let mut cause = error.source();
        while let Some(error) = cause {
            write!(text, " {error} {error:?}").unwrap();
            cause = error.source();
        }
        assert!(!text.contains("SECRET"), "{text}");
    }
}

// Every 5xx but 501 and 505 passes: a call that may be repeated is, and no other.
#[tokio::test]
async fn a_5xx_is_repeated_when_the_call_may_be() {
    let bank = Bank::default();
    let get = || Call::empty(ApiRequest::get("/x"));
    let delete = || Call::empty(ApiRequest::delete("/x").retry(RetryClass::Safe));
    let post = || Call::empty(ApiRequest::post("/x"));
    let calls: [fn() -> Call<()>; 4] = [get, delete, keyed, post];
    for status in 500..=599 {
        let passes = status != 501 && status != 505;
        for (call, repeatable) in calls.into_iter().zip([true, true, true, false]) {
            let sent = if passes && repeatable { 2 } else { 1 };
            // Each client's second attempt gets a success.
            let (failure, success) = (Reply::new(status, ""), Reply::new(200, ""));
            if sent == 2 {
                bank.answers(&[failure.clone(), success.clone(), failure, success]);
            } else {
                bank.answers(&[failure]);
            }
            for result in both(bank.url(), call, no_auth).await {
                assert_eq!(result.is_ok(), sent == 2, "{status}: {result:?}");
            }
            assert_eq!(bank.requests().len(), 2 * sent, "{status}");
        }
    }
}

// The id of what was made is in a success, and a write is never repeated after one: so no
// later attempt can lose it, however many came before.
#[tokio::test]
async fn the_id_of_what_was_made_outlives_the_attempts() {
    let bank = Bank::default();
    let call = || keyed().with_answer_id("id");
    let failed = Reply::new(500, "");
    let lost = Reply::new(200, r#"{"a":"#).cut();
    for made in [
        Reply::new(200, r#"{"id":"made-1","a":"#).cut(),
        Reply::new(200, r#"{"errCode":"X","id":"made-1"}"#),
        Reply::new(200, r#"{"errCode":"X","id":"made-1","a":"#).cut(),
        Reply::new(202, r#"{"id":"made-1"}"#),
    ] {
        for before in 0..=2 {
            // One client after the other: each gets the whole script.
            let mut script = vec![failed.clone(); before];
            script.push(made.clone());
            let sent = script.len();
            script.extend(script.clone());
            script.push(lost.clone());
            bank.answers(&script);
            for result in both(bank.url(), call, no_auth).await {
                let error = result.unwrap_err();
                let id = match &error {
                    Error::Api(e) => e.id(),
                    Error::Transport(e) => e.id(),
                    _ => None,
                };
                assert_eq!(id, Some("made-1"), "{before}: {error:?}");
                assert!(error.to_string().ends_with("id made-1"), "{error}");
                assert!(error.may_have_been_done());
            }
            assert_eq!(bank.requests().len(), 2 * sent);
        }
    }
}
