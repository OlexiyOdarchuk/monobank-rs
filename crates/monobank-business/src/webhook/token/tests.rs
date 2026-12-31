//! The expected values come from go-monobank-sdk's `business/token_handler.go` and its
//! tests on `main` (2026-12-24): the vectors there were computed with openssl, not
//! with either SDK:
//!
//! ```text
//! printf 'monobank/business/token/1\n%s\n%s' 29817394 monobusiness-client-id |
//!     openssl dgst -sha256 -hmac test-token-secret-for-the-vectors -binary |
//!     basenc --base64url | tr -d =
//! ```

use std::collections::HashSet;
use std::sync::Mutex;

use super::*;

const LOGIN: &str = "monobusiness-client-id";
const SECRET: &str = "test-token-secret-for-the-vectors"; // 33 bytes
const OTHER: &str = "another-token-secret-for-a-rotation";

/// The minute of Unix time 1789043696.
const MINUTE: i64 = 29_817_394;
const AT: i64 = 1_789_043_696;
const VECTOR: &str = "kk9Cqz0JmR60ZWuYhyUQjIwG5iaaXbG_5OSl7ioiRvo";
/// The same at the minute 29817395.
const VECTOR_NEXT: &str = "xrujkqwtEf1xuOSP_3xFoxy8_sjSNJ7G3nVw5hqLCWU";
/// The same as `VECTOR` with the login клієнт.
const VECTOR_UKRAINIAN: &str = "vfA8sHURQd5hgDz1romMFBFjUrMQYOQ1kyvAq7NTrGo";

fn at(second: i64) -> Timestamp {
    Timestamp::from_second(second).unwrap()
}

fn pair(login: &str, secret: &str) -> TokenCredentials {
    TokenCredentials::new(login, Secret::new(secret))
}

fn endpoint() -> TokenEndpoint {
    TokenEndpoint::new(pair(LOGIN, SECRET)).unwrap()
}

fn json_headers() -> HeaderMap {
    let mut headers = HeaderMap::new();
    headers.insert("content-type", "application/json".parse().unwrap());
    headers
}

fn request(id: &str, secret: &str) -> Vec<u8> {
    serde_json::to_vec(&serde_json::json!({"client_id": id, "client_secret": secret})).unwrap()
}

fn issue_at(endpoint: &TokenEndpoint, id: &str, secret: &str, now: Timestamp) -> String {
    endpoint
        .issue_at(&json_headers(), &request(id, secret), now)
        .unwrap()
        .access_token
        .expose_secret()
        .to_owned()
}

fn active(endpoint: &TokenEndpoint, now: Timestamp) -> Vec<String> {
    endpoint
        .active_tokens_at(now)
        .iter()
        .map(|t| t.expose_secret().to_owned())
        .collect()
}

#[test]
fn tokens_match_the_vectors() {
    assert_eq!(access_token(LOGIN, SECRET, MINUTE), VECTOR);
    assert_eq!(access_token(LOGIN, SECRET, MINUTE + 1), VECTOR_NEXT);
    assert_eq!(access_token("клієнт", SECRET, MINUTE), VECTOR_UKRAINIAN);
    assert_eq!(unix_minute(at(AT)), MINUTE);
}

#[test]
fn minutes_are_rounded_down() {
    let start = MINUTE * 60;
    let nanos = |s: i64, n: i32| Timestamp::new(s, n).unwrap();
    assert_eq!(unix_minute(nanos(start - 1, 999_999_999)), MINUTE - 1);
    assert_eq!(unix_minute(at(start)), MINUTE);
    assert_eq!(unix_minute(nanos(start + 59, 999_999_999)), MINUTE);
    assert_eq!(unix_minute(at(start + 60)), MINUTE + 1);
}

#[test]
fn every_input_counts() {
    let mut seen = HashSet::new();
    for login in ["a", "b", "1\na"] {
        for secret in [SECRET, OTHER] {
            for minute in 0..20 {
                let token = access_token(login, secret, minute);
                assert_eq!(URL_SAFE_NO_PAD.decode(&token).unwrap().len(), 32);
                seen.insert(token);
            }
        }
    }
    assert_eq!(seen.len(), 3 * 2 * 20);
}

/// A token is in force for the whole `expires_in` and a minute more, and never
/// 12 minutes after it was issued, wherever in a minute it was issued.
#[test]
fn a_token_lives_its_whole_lifetime() {
    let endpoint = endpoint();
    for base in [0, MINUTE * 60] {
        for second in [0, 1, 30, 58, 59] {
            let issued = base + second;
            let token = access_token(LOGIN, SECRET, unix_minute(at(issued)));
            let valid = |after: i64| active(&endpoint, at(issued + after)).contains(&token);
            for after in 0..=i64::from(TOKEN_EXPIRES_IN) + 60 {
                assert!(
                    valid(after),
                    "issued at second {second}: refused after {after} s"
                );
            }
            // The last second is the end of the 12th minute.
            let last = 12 * 60 - 1 - second;
            for after in last - 2..=last + 120 {
                assert_eq!(
                    valid(after),
                    after <= last,
                    "second {second}, after {after}"
                );
            }
        }
    }
}

/// An instance whose clock is up to a minute behind accepts the token.
#[test]
fn a_clock_a_minute_behind_accepts_the_token() {
    let endpoint = endpoint();
    for second in 0..60 {
        let issued = MINUTE * 60 + second;
        let token = access_token(LOGIN, SECRET, unix_minute(at(issued)));
        assert!(active(&endpoint, at(issued - 60)).contains(&token));
        assert!(!active(&endpoint, at(issued - 120)).contains(&token));
    }
}

#[test]
fn every_pair_has_its_tokens() {
    let both = TokenEndpoint::builder(pair(LOGIN, SECRET))
        .add_credentials(pair(LOGIN, OTHER))
        .build()
        .unwrap();
    let got = active(&both, at(AT));
    assert_eq!(got.len(), 2 * 13);
    assert!(got.contains(&VECTOR.to_owned()));
    assert!(got.contains(&access_token(LOGIN, OTHER, MINUTE)));
    assert_eq!(got.iter().collect::<HashSet<_>>().len(), 2 * 13);
}

#[test]
fn requests_are_read_field_by_field() {
    for (body, id, secret) in [
        (r#"{"client_id":"a","client_secret":"b"}"#, "a", "b"),
        (
            " {\n\"client_secret\" : \"b\", \"client_id\":\"\\u0061\" }\r\n",
            "a",
            "b",
        ),
        // Unknown fields are ignored, repeated ones and other cases included.
        (
            r#"{"grant_type":1,"grant_type":[{}],"Client_ID":"x","client_id":"a","client_secret":"b"}"#,
            "a",
            "b",
        ),
        (
            r#"{"client_id":" a ","client_secret":"\"\n"}"#,
            " a ",
            "\"\n",
        ),
    ] {
        let got = read_request(body.as_bytes()).unwrap();
        assert_eq!(got, (id.to_owned(), secret.to_owned()), "{body}");
    }

    let not_object = "the body is not a JSON object";
    for (body, want) in [
        ("", not_object),
        ("PRIVATE", not_object),
        (r#""PRIVATE""#, not_object),
        ("null", not_object),
        (r#"[{"client_id":"a"}]"#, not_object),
        (r#"{"client_id":"PRIVATE"#, not_object),
        (r#"{"client_id":"a","client_secret":"b"}{}"#, not_object),
        (r#"{"client_id":"a","client_secret":"b",}"#, not_object),
        ("client_id=PRIVATE&client_secret=PRIVATE", not_object),
        ("{}", "client_id: missing"),
        (r#"{"client_secret":"PRIVATE"}"#, "client_id: missing"),
        (
            r#"{"CLIENT_ID":"a","client_secret":"b"}"#,
            "client_id: missing",
        ),
        (r#"{"client_id":"PRIVATE"}"#, "client_secret: missing"),
        (
            r#"{"client_id":"","client_secret":"b"}"#,
            "client_id: empty",
        ),
        (
            r#"{"client_id":"a","client_secret":""}"#,
            "client_secret: empty",
        ),
        (
            r#"{"client_id":null,"client_secret":"b"}"#,
            "client_id: not a string",
        ),
        (
            r#"{"client_id":"a","client_secret":7}"#,
            "client_secret: not a string",
        ),
        (
            r#"{"client_id":["a"],"client_secret":"b"}"#,
            "client_id: not a string",
        ),
        (
            r#"{"client_id":"a","client_id":"a","client_secret":"b"}"#,
            "client_id: repeated",
        ),
        (
            r#"{"client_id":"a","client_secret":"b","client_\u0073ecret":"b"}"#,
            "client_secret: repeated",
        ),
        (
            r#"{"client_id":"a","client_secret":"PRIVATE","client_secret":"b"}"#,
            "client_secret: repeated",
        ),
        // The first field decides, as in go-monobank-sdk.
        (
            r#"{"client_secret":"","client_id":7}"#,
            "client_id: not a string",
        ),
    ] {
        let err = read_request(body.as_bytes()).unwrap_err();
        assert_eq!(err.to_string(), want, "{body}");
    }
    // Half a surrogate pair, and a byte that is not UTF-8: serde_json refuses the
    // whole body (go-monobank-sdk names the field; the answer is the same 400).
    for body in [
        &br#"{"client_id":"\ud800","client_secret":"b"}"#[..],
        b"{\"client_id\":\"a\",\"client_secret\":\"b\xff\"}",
    ] {
        assert!(read_request(body).is_err());
    }
    // Not byte for byte with go-monobank-sdk for such malformed keys: Go reads an
    // unknown key with invalid UTF-8 or a lone surrogate as U+FFFD and ignores it, while
    // serde_json refuses the body, so the answer here is 400. The bank never sends them
    // (decided by recommendation while the owner was away, 2026-12-24).
    for body in [
        &br#"{"client_id":"a","client_secret":"b","\ud800":1}"#[..],
        b"{\"client_id\":\"a\",\"client_secret\":\"b\",\"\xff\":1}",
    ] {
        assert!(read_request(body).is_err());
    }
}

#[test]
fn credentials_match_as_a_pair() {
    let pairs = pairs(&[pair("one", SECRET), pair("two", OTHER), pair("one", OTHER)]);
    for (id, secret, want) in [
        ("one", SECRET, Some(0)),
        ("two", OTHER, Some(1)),
        ("one", OTHER, Some(2)),
        ("two", SECRET, None), // each half is known, the pair is not
        ("one", &*format!("{SECRET}x"), None),
        ("one", &SECRET[..32], None),
        ("One", SECRET, None),
        ("one ", SECRET, None),
        (SECRET, "one", None),
        ("", "", None),
    ] {
        assert_eq!(find_pair(&pairs, id, secret), want, "{id:?}");
    }
}

#[test]
fn build_refuses_bad_credentials() {
    let good = "s".repeat(32);
    for (credentials, more) in [
        (pair("", &good), None),
        (pair("PRIVATE", ""), None),
        (pair("PRIVATE", &good), Some(pair("PRIVATE", ""))),
        (
            pair("PRIVATE", &good),
            Some(pair("PRIVATE", &format!("PRIVATE{}", "s".repeat(24)))),
        ),
    ] {
        let index = usize::from(more.is_some());
        let mut builder = TokenEndpoint::builder(credentials);
        if let Some(more) = more {
            builder = builder.add_credentials(more);
        }
        let err = builder.build().unwrap_err();
        assert!(matches!(err, crate::Error::InvalidRequest(_)), "{err:?}");
        assert!(!format!("{err} {err:?}").contains("PRIVATE"), "{err:?}");
        assert!(
            err.to_string().contains(&format!("credentials {index}:")),
            "{err}"
        );
    }
    // The length is in bytes: 16 two-byte letters are enough.
    for secret in [good, "ї".repeat(16)] {
        let endpoint = TokenEndpoint::new(pair("l", &secret)).unwrap();
        let refused = endpoint.issue(&json_headers(), &request("l", "wrong"));
        assert!(matches!(refused, Err(TokenError::Unauthorized)));
    }
}

#[test]
fn a_pair_says_its_own_problem() {
    let good = "s".repeat(32);
    for (login, secret, problem) in [
        ("l", good.clone(), None),
        ("", good, Some(CredentialsProblem::EmptyLogin)),
        ("l", String::new(), Some(CredentialsProblem::EmptySecret)),
        ("l", "s".repeat(31), Some(CredentialsProblem::ShortSecret)),
        // In bytes: 16 two-byte letters are enough, 15 and one byte are not.
        ("l", "ї".repeat(16), None),
        (
            "l",
            format!("{}s", "ї".repeat(15)),
            Some(CredentialsProblem::ShortSecret),
        ),
        // Blank is empty, as `WebhookSettings` has it.
        (
            " \u{a0}",
            "s".repeat(32),
            Some(CredentialsProblem::EmptyLogin),
        ),
        ("l", " ".repeat(32), Some(CredentialsProblem::EmptySecret)),
        // The login is checked first.
        ("", String::new(), Some(CredentialsProblem::EmptyLogin)),
    ] {
        assert_eq!(
            pair(login, &secret).problem(),
            problem,
            "{login:?} {secret:?}"
        );
    }
}

#[test]
fn a_build_error_names_the_first_bad_pair_by_its_place_and_problem() {
    let good = "s".repeat(32);
    let short = "s".repeat(31);
    for (first, more, text) in [
        (
            pair("", &good),
            vec![pair("", "")],
            "token endpoint credentials 0: the login is empty",
        ),
        (
            pair("l", &good),
            vec![pair("l", "")],
            "token endpoint credentials 1: the token secret is empty",
        ),
        (
            pair("l", &good),
            vec![pair("l", &good), pair("l", &short)],
            "token endpoint credentials 2: the token secret is shorter than 32 bytes",
        ),
    ] {
        let err = more
            .into_iter()
            .fold(
                TokenEndpoint::builder(first),
                TokenEndpointBuilder::add_credentials,
            )
            .build()
            .unwrap_err();
        assert_eq!(err.to_string(), format!("invalid request: {text}"));
    }
}

#[test]
fn the_answer_with_a_token_is_200_json_and_not_cached() {
    let issued = endpoint()
        .issue_at(&json_headers(), &request(LOGIN, SECRET), at(AT))
        .unwrap();
    let answer = issued.response();
    assert_eq!(answer.status(), StatusCode::OK);
    assert_eq!(answer.headers()["content-type"], "application/json");
    assert_eq!(answer.headers()["cache-control"], "no-store");
    assert_eq!(answer.headers().len(), 2);
    assert_eq!(answer.body(), &issued.body());
}

#[test]
fn issues_the_token_of_the_minute() {
    let issued = endpoint()
        .issue_at(&json_headers(), &request(LOGIN, SECRET), at(AT))
        .unwrap();
    assert_eq!(issued.access_token.expose_secret(), VECTOR);
    assert_eq!(issued.expires_in, 600);
    assert_eq!(
        String::from_utf8(issued.body()).unwrap(),
        format!("{{\"access_token\":\"{VECTOR}\",\"expires_in\":600}}\n")
    );
    assert!(active(&endpoint(), at(AT)).contains(&VECTOR.to_owned()));
    // Another instance with the same credentials, as after a restart.
    assert_eq!(issue_at(&endpoint(), LOGIN, SECRET, at(AT)), VECTOR);
}

/// Each pair gets the token of its own secret, so removing a pair ends its tokens
/// and no others.
#[test]
fn the_token_is_of_the_matched_pair() {
    let both = TokenEndpoint::builder(pair(LOGIN, SECRET))
        .add_credentials(pair(LOGIN, OTHER))
        .build()
        .unwrap();
    let only_new = TokenEndpoint::new(pair(LOGIN, OTHER)).unwrap();
    let now = at(AT);
    let in_force = active(&only_new, now);
    assert!(!in_force.contains(&issue_at(&both, LOGIN, SECRET, now)));
    assert!(in_force.contains(&issue_at(&both, LOGIN, OTHER, now)));
}

fn reporting(seen: &Arc<Mutex<Vec<String>>>) -> TokenEndpoint {
    let seen = Arc::clone(seen);
    TokenEndpoint::builder(pair(LOGIN, SECRET))
        .on_rejected(move |error| seen.lock().unwrap().push(error.to_string()))
        .build()
        .unwrap()
}

#[test]
fn refusals_have_a_fixed_answer_and_reach_the_hook() {
    let good = request(LOGIN, SECRET);
    let fits = [
        good.clone(),
        vec![b' '; MAX_TOKEN_REQUEST_BYTES - good.len()],
    ]
    .concat();
    assert!(endpoint().issue(&json_headers(), &fits).is_ok());

    let malformed = |body: &[u8]| {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let err = reporting(&seen).issue(&json_headers(), body).unwrap_err();
        (err, seen.lock().unwrap().clone())
    };
    let doubled = [good.as_slice(), good.as_slice()].concat();
    let renamed = String::from_utf8(good)
        .unwrap()
        .replace("client_id", "clientId");
    for body in [&b""[..], b"{}", &doubled, renamed.as_bytes()] {
        let (err, seen) = malformed(body);
        assert!(matches!(err, TokenError::Malformed(_)), "{err:?}");
        assert_eq!(err.status(), 400);
        assert_eq!(err.body(), b"{\"error\":\"malformed token request\"}\n");
        assert_eq!(seen.len(), 1);
    }

    let (err, seen) = malformed(&[fits, vec![b' ']].concat());
    assert!(matches!(
        err,
        TokenError::TooLarge {
            limit: MAX_TOKEN_REQUEST_BYTES
        }
    ));
    assert_eq!(err.status(), 413);
    assert_eq!(err.body(), b"{\"error\":\"request body too large\"}\n");
    assert_eq!(seen.len(), 1);

    let mut answers = HashSet::new();
    for (id, secret) in [("wrong", SECRET), (LOGIN, "wrong"), ("wrong", "wrong")] {
        let (err, seen) = malformed(&request(id, secret));
        assert!(matches!(err, TokenError::Unauthorized));
        assert_eq!(err.status(), 401);
        answers.insert((err.body(), seen));
    }
    // The answer does not tell which field is wrong.
    assert_eq!(answers.len(), 1);
    let (body, _) = answers.into_iter().next().unwrap();
    assert_eq!(body, b"{\"error\":\"unknown client credentials\"}\n");

    let broken = TokenError::IncompleteBody;
    assert_eq!(broken.status(), 408);
    assert_eq!(
        broken.body(),
        b"{\"error\":\"the body did not arrive whole\"}\n"
    );
}

/// A server that reads the body itself refuses an over-limit or cut-off body before
/// `issue` sees it. It reports the refusal through the endpoint: the hook gets it once,
/// like `issue`'s own, and the answer is the endpoint's (413 and 408, go-monobank-sdk's
/// texts).
#[test]
fn refusals_made_before_issue_reach_the_hook() {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let endpoint = reporting(&seen);

    let too_large = endpoint.refuse_too_large();
    assert!(matches!(
        too_large,
        TokenError::TooLarge {
            limit: MAX_TOKEN_REQUEST_BYTES
        }
    ));
    assert_eq!(too_large.status(), 413);
    assert_eq!(
        too_large.body(),
        b"{\"error\":\"request body too large\"}\n"
    );

    let incomplete = endpoint.refuse_incomplete_body();
    assert!(matches!(incomplete, TokenError::IncompleteBody));
    assert_eq!(incomplete.status(), 408);
    assert_eq!(
        incomplete.body(),
        b"{\"error\":\"the body did not arrive whole\"}\n"
    );

    assert_eq!(
        *seen.lock().unwrap(),
        [too_large.to_string(), incomplete.to_string()]
    );
}

#[test]
fn a_panicking_hook_changes_no_refusal_made_before_issue() {
    let endpoint = TokenEndpoint::builder(pair(LOGIN, SECRET))
        .on_rejected(|_| panic!("hook"))
        .build()
        .unwrap();
    assert_eq!(endpoint.refuse_too_large().status(), 413);
    assert_eq!(endpoint.refuse_incomplete_body().status(), 408);
}

/// A `Content-Type` other than `application/json`, or none, refuses nothing.
#[test]
fn an_unusual_content_type_refuses_nothing() {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let endpoint = reporting(&seen);
    for value in [
        None,
        Some("PRIVATE/x"),
        Some("application/json; charset=utf-8"),
    ] {
        let mut headers = HeaderMap::new();
        if let Some(value) = value {
            headers.insert("content-type", value.parse().unwrap());
        }
        assert!(
            endpoint.issue(&headers, &request(LOGIN, SECRET)).is_ok(),
            "{value:?}"
        );
    }
    assert!(seen.lock().unwrap().is_empty());
}

#[test]
fn a_panicking_hook_changes_no_answer() {
    let endpoint = TokenEndpoint::builder(pair(LOGIN, SECRET))
        .on_rejected(|_| panic!("hook"))
        .build()
        .unwrap();
    let refused = endpoint.issue(&json_headers(), &request(LOGIN, "wrong"));
    assert!(matches!(refused, Err(TokenError::Unauthorized)));
}

#[test]
fn nothing_shows_a_secret_or_a_token() {
    let (login, secret) = ("PRIVATE-login", "PRIVATE-secret-0123456789-0123456789");
    let seen = Arc::new(Mutex::new(Vec::new()));
    let endpoint = {
        let seen = Arc::clone(&seen);
        TokenEndpoint::builder(pair(login, secret))
            .add_credentials(pair(login, secret))
            .on_rejected(move |error| seen.lock().unwrap().push(format!("{error} {error:?}")))
            .build()
            .unwrap()
    };
    let issued = endpoint
        .issue(&json_headers(), &request(login, secret))
        .unwrap();
    let token = issued.access_token.expose_secret().to_owned();
    let clean = |where_: &str, out: &str| {
        assert!(
            !out.contains("PRIVATE") && !out.contains(&token),
            "{where_}: {out}"
        );
    };
    clean("credentials", &format!("{:?}", pair(login, secret)));
    clean(
        "builder",
        &format!("{:?}", TokenEndpoint::builder(pair(login, secret))),
    );
    clean("endpoint", &format!("{endpoint:?}"));
    clean("issued", &format!("{issued:?}"));

    for body in [
        "PRIVATE".to_owned(),
        r#"{"client_id":"PRIVATE"}"#.to_owned(),
        r#"{"client_id":"PRIVATE","client_secret":"PRIVATE"}"#.to_owned(),
        format!(r#"{{"client_id":"{login}","client_secret":"PRIVATE"}}"#),
        r#"{"PRIVATE":1}"#.to_owned(),
        r#"{"client_id":["PRIVATE"],"client_secret":"PRIVATE"}"#.to_owned(),
        "PRIVATE".repeat(10_000),
    ] {
        let err = endpoint
            .issue(&json_headers(), body.as_bytes())
            .unwrap_err();
        clean("answer", &String::from_utf8(err.body()).unwrap());
        clean("error", &format!("{err} {err:?}"));
    }
    let seen = seen.lock().unwrap();
    assert_eq!(seen.len(), 7);
    for report in seen.iter() {
        clean("hook", report);
    }
}

/// A token the endpoint issues opens the receiver; one past its time, or of a pair
/// that was removed, does not.
#[tokio::test]
async fn the_receiver_takes_the_issued_tokens() {
    use super::super::Receiver;
    use std::fmt::Write as _;

    const SIGNING: &str = "signing-secret";
    const BODY: &str = r#"{"version":1,"payment":{"id":"pay","time":1789043696,"amount":1.00,"currencyCode":"UAH","reverse":false,"status":"PENDING"}}"#;
    let deliver = |tokens: TokenEndpoint, token: String| async move {
        let receiver = Receiver::new(Secret::new(SIGNING), move || tokens.active_tokens()).unwrap();
        let time = Timestamp::now().as_second().to_string();
        let (event, delivery) = (
            "8e2dfb3c-b479-4623-a239-b0cc1b850d41",
            "c886ec90-a348-42ad-8340-f8fa25807ec9",
        );
        let mut mac = Hmac::<Sha256>::new_from_slice(SIGNING.as_bytes()).unwrap();
        mac.update(format!("{time}.{event}.{delivery}.payment.incoming.").as_bytes());
        mac.update(BODY.as_bytes());
        let signature = mac
            .finalize()
            .into_bytes()
            .iter()
            .fold(String::new(), |mut s, b| {
                write!(s, "{b:02x}").unwrap();
                s
            });
        let mut headers = json_headers();
        for (name, value) in [
            ("authorization", format!("Bearer {token}")),
            ("x-bank-event-id", event.into()),
            ("x-bank-delivery-id", delivery.into()),
            ("x-bank-event-type", "payment.incoming".into()),
            ("x-bank-timestamp", time),
            ("x-bank-signature-version", "1".into()),
            ("x-bank-signature", signature),
        ] {
            headers.insert(name, value.parse().unwrap());
        }
        match receiver.receive(&headers, BODY.as_bytes()).await {
            Ok(_) => 200,
            Err(error) => error.status().as_u16(),
        }
    };

    let now = Timestamp::now().as_second();
    let fresh = issue_at(&endpoint(), LOGIN, SECRET, at(now));
    let edge = issue_at(&endpoint(), LOGIN, SECRET, at(now - 600));
    let stale = issue_at(&endpoint(), LOGIN, SECRET, at(now - 13 * 60));
    assert_eq!(deliver(endpoint(), fresh.clone()).await, 200);
    assert_eq!(deliver(endpoint(), edge).await, 200);
    assert_eq!(deliver(endpoint(), format!("{fresh}x")).await, 401);
    assert_eq!(deliver(endpoint(), stale).await, 401);

    // Replacing the secret: both pairs side by side take tokens of either.
    let both = TokenEndpoint::builder(pair(LOGIN, OTHER))
        .add_credentials(pair(LOGIN, SECRET))
        .build()
        .unwrap();
    assert_eq!(deliver(both.clone(), fresh.clone()).await, 200);
    let new = issue_at(&both, LOGIN, OTHER, at(now));
    assert_eq!(deliver(both, new).await, 200);
    let only_new = TokenEndpoint::new(pair(LOGIN, OTHER)).unwrap();
    assert_eq!(deliver(only_new, fresh).await, 401);
}

/// The answers of the ready endpoints, the same on every framework: the tests run once
/// with each framework that is on (the list at the end).
#[cfg(any(feature = "axum", feature = "actix-web"))]
mod router {
    use super::*;

    #[derive(Clone, Copy, Debug)]
    enum Framework {
        #[cfg(feature = "axum")]
        Axum,
        #[cfg(feature = "actix-web")]
        Actix,
    }

    /// A request body: whole, streamed with no `Content-Length` (in two chunks), or a
    /// first chunk followed by a broken connection or a delay.
    enum Sent {
        Whole(Vec<u8>),
        Chunked(Vec<u8>),
        BrokenAfter(&'static [u8]),
        Delayed(Vec<u8>),
    }

    fn delayed<B: From<Vec<u8>>, E>(
        mut body: Vec<u8>,
    ) -> impl futures_util::Stream<Item = Result<B, E>> {
        use futures_util::StreamExt as _;
        let rest = body.split_off(body.len() / 2);
        futures_util::stream::once(async move { Ok(B::from(body)) }).chain(
            futures_util::stream::once(async move {
                tokio::time::sleep(Duration::from_secs(12)).await;
                Ok(B::from(rest))
            }),
        )
    }

    impl From<&str> for Sent {
        fn from(body: &str) -> Self {
            Self::Whole(body.as_bytes().to_vec())
        }
    }

    impl From<Vec<u8>> for Sent {
        fn from(body: Vec<u8>) -> Self {
            Self::Whole(body)
        }
    }

    /// Sends `method` with `body` and `Content-Type: application/json` to `endpoint`
    /// served by `framework`, in process; returns the status, headers and body.
    async fn send(
        framework: Framework,
        endpoint: TokenEndpoint,
        method: &str,
        body: Sent,
    ) -> (u16, HeaderMap, Vec<u8>) {
        send_as(framework, endpoint, method, Some("application/json"), body).await
    }

    /// As [`send`], with `content_type` (`None`: no such header).
    async fn send_as(
        framework: Framework,
        endpoint: TokenEndpoint,
        method: &str,
        content_type: Option<&str>,
        body: Sent,
    ) -> (u16, HeaderMap, Vec<u8>) {
        match framework {
            #[cfg(feature = "axum")]
            Framework::Axum => {
                use axum::body::{Body, Bytes};
                use tower::ServiceExt as _;

                let body = match body {
                    Sent::Whole(body) => Body::from(body),
                    Sent::Chunked(mut body) => {
                        let second = body.split_off(body.len() / 2);
                        Body::from_stream(futures_util::stream::iter([
                            Ok::<_, std::io::Error>(Bytes::from(body)),
                            Ok(Bytes::from(second)),
                        ]))
                    }
                    Sent::Delayed(body) => {
                        Body::from_stream(delayed::<Bytes, std::io::Error>(body))
                    }
                    Sent::BrokenAfter(first) => Body::from_stream(futures_util::stream::iter([
                        Ok(Bytes::from_static(first)),
                        Err(std::io::Error::other("PRIVATE connection reset")),
                    ])),
                };
                let mut request = http::Request::builder().method(method).uri("/");
                if let Some(content_type) = content_type {
                    request = request.header("content-type", content_type);
                }
                let request = request.body(body).unwrap();
                let answer = endpoint.into_router().oneshot(request).await.unwrap();
                let (parts, body) = answer.into_parts();
                let body = axum::body::to_bytes(body, usize::MAX).await.unwrap();
                (parts.status.as_u16(), parts.headers, body.to_vec())
            }
            #[cfg(feature = "actix-web")]
            Framework::Actix => {
                use actix_web::dev::Payload;
                use actix_web::error::PayloadError;
                use actix_web::test::{TestRequest, call_service, init_service, read_body};
                use actix_web::web::Bytes;

                let app =
                    init_service(actix_web::App::new().service(endpoint.into_actix_resource("/")))
                        .await;
                type Stream = std::pin::Pin<
                    Box<dyn futures_util::Stream<Item = Result<Bytes, PayloadError>>>,
                >;
                let streamed = |request: TestRequest, chunks: Vec<Result<Bytes, PayloadError>>| {
                    let payload: Stream = Box::pin(futures_util::stream::iter(chunks));
                    request
                        .to_request()
                        .replace_payload(Payload::Stream { payload })
                        .0
                };
                let mut request = TestRequest::default()
                    .method(actix_web::http::Method::from_bytes(method.as_bytes()).unwrap())
                    .uri("/");
                if let Some(content_type) = content_type {
                    request = request.insert_header(("content-type", content_type));
                }
                let request = match body {
                    // `set_payload` also sets `Content-Length`.
                    Sent::Whole(body) => request.set_payload(body).to_request(),
                    Sent::Chunked(mut body) => {
                        let second = body.split_off(body.len() / 2);
                        streamed(
                            request,
                            vec![Ok(Bytes::from(body)), Ok(Bytes::from(second))],
                        )
                    }
                    Sent::Delayed(body) => {
                        let payload: Stream = Box::pin(delayed(body));
                        request
                            .to_request()
                            .replace_payload(Payload::Stream { payload })
                            .0
                    }
                    Sent::BrokenAfter(first) => streamed(
                        request,
                        vec![
                            Ok(Bytes::from_static(first)),
                            Err(PayloadError::Incomplete(None)),
                        ],
                    ),
                };
                let answer = call_service(&app, request).await;
                let status = answer.status().as_u16();
                let mut headers = HeaderMap::new();
                for (name, value) in answer.headers() {
                    headers.append(
                        http::HeaderName::from_bytes(name.as_str().as_bytes()).unwrap(),
                        http::HeaderValue::from_bytes(value.as_bytes()).unwrap(),
                    );
                }
                (status, headers, read_body(answer).await.to_vec())
            }
        }
    }

    async fn body_timeout_can_be_shortened_or_disabled(framework: Framework) {
        tokio::time::pause();
        for (seconds, expected) in [(2, 408), (0, 200)] {
            let seen = Arc::new(Mutex::new(Vec::new()));
            let hook = Arc::clone(&seen);
            let endpoint = TokenEndpoint::builder(pair(LOGIN, SECRET))
                .body_timeout(Duration::from_secs(seconds))
                .on_rejected(move |error| hook.lock().unwrap().push(error.log_name()))
                .build()
                .unwrap();
            let start = tokio::time::Instant::now();
            let body = Sent::Delayed(request(LOGIN, SECRET));
            let (status, _, answer) = send(framework, endpoint, "POST", body).await;
            assert_eq!(status, expected);
            if expected == 408 {
                assert!(
                    (Duration::from_secs(2)..Duration::from_millis(2_005))
                        .contains(&start.elapsed())
                );
                assert_eq!(answer, b"{\"error\":\"the body did not arrive whole\"}\n");
                assert_eq!(*seen.lock().unwrap(), ["IncompleteBody"]);
            } else {
                assert!(seen.lock().unwrap().is_empty());
            }
        }
    }

    async fn issues_a_token(framework: Framework) {
        let (status, headers, body) =
            send(framework, endpoint(), "POST", request(LOGIN, SECRET).into()).await;
        assert_eq!(status, 200);
        assert_eq!(headers["content-type"], "application/json");
        assert_eq!(headers["cache-control"], "no-store");
        let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(json["expires_in"], 600);
        assert!(
            active(&endpoint(), Timestamp::now())
                .contains(&json["access_token"].as_str().unwrap().to_owned())
        );
        assert!(body.ends_with(b"}\n"));
    }

    async fn other_methods_get_405_and_are_not_reported(framework: Framework) {
        let seen = Arc::new(Mutex::new(Vec::new()));
        for method in ["GET", "HEAD", "PUT", "OPTIONS"] {
            let body = request(LOGIN, SECRET).into();
            let (status, headers, body) = send(framework, reporting(&seen), method, body).await;
            assert_eq!(status, 405, "{method}");
            assert_eq!(headers["allow"], "POST", "{method}");
            assert!(headers.get("cache-control").is_none(), "{method}");
            if method != "HEAD" {
                assert_eq!(headers["content-type"], "application/json", "{method}");
                assert_eq!(body, b"{\"error\":\"method not allowed\"}\n", "{method}");
            }
        }
        assert!(seen.lock().unwrap().is_empty());
    }

    async fn refusals_are_answered_and_reported(framework: Framework) {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let good = request(LOGIN, SECRET);
        let fits = [
            good.clone(),
            vec![b' '; MAX_TOKEN_REQUEST_BYTES - good.len()],
        ]
        .concat();
        let sent = send(framework, reporting(&seen), "POST", fits.clone().into()).await;
        assert_eq!(sent.0, 200);

        let over = [fits, vec![b' ']].concat();
        for (body, status, text) in [
            (Sent::Whole(over.clone()), 413, "request body too large"),
            // No `Content-Length` to refuse it by: cut off while it is read.
            (Sent::Chunked(over), 413, "request body too large"),
            (
                Sent::BrokenAfter(b"{\"client_id\":"),
                408,
                "the body did not arrive whole",
            ),
            ("{}".into(), 400, "malformed token request"),
            (
                request(LOGIN, "wrong").into(),
                401,
                "unknown client credentials",
            ),
        ] {
            let before = seen.lock().unwrap().len();
            let (got, headers, body) = send(framework, reporting(&seen), "POST", body).await;
            assert_eq!(got, status, "{text}");
            assert_eq!(headers["content-type"], "application/json", "{text}");
            assert!(headers.get("cache-control").is_none(), "{text}");
            assert_eq!(body, format!("{{\"error\":\"{text}\"}}\n").into_bytes());
            assert_eq!(seen.lock().unwrap().len(), before + 1, "{text}: one report");
        }
        let seen = seen.lock().unwrap();
        assert_eq!(seen.len(), 5);
        assert!(
            seen.iter().all(|report| !report.contains("PRIVATE")),
            "{seen:?}"
        );
    }

    /// The content type refuses nothing, as in `issue`: another one, or none, is
    /// answered as `application/json` would be.
    async fn any_content_type_is_taken(framework: Framework) {
        for content_type in [Some("text/plain"), None] {
            let body = request(LOGIN, SECRET).into();
            let (status, headers, _) =
                send_as(framework, endpoint(), "POST", content_type, body).await;
            assert_eq!(status, 200, "{content_type:?}");
            assert_eq!(headers["cache-control"], "no-store", "{content_type:?}");
        }
    }

    /// Runs each test above once with every framework that is on.
    macro_rules! on_each_framework {
        ($($name:ident),* $(,)?) => {
            #[cfg(feature = "axum")]
            mod on_axum {
                $(
                    #[tokio::test]
                    async fn $name() {
                        super::$name(super::Framework::Axum).await;
                    }
                )*
            }
            #[cfg(feature = "actix-web")]
            mod on_actix {
                $(
                    #[tokio::test]
                    async fn $name() {
                        super::$name(super::Framework::Actix).await;
                    }
                )*
            }
        };
    }

    on_each_framework!(
        body_timeout_can_be_shortened_or_disabled,
        issues_a_token,
        other_methods_get_405_and_are_not_reported,
        refusals_are_answered_and_reported,
        any_content_type_is_taken,
    );
}
