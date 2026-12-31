//! What a call that changes something tells its caller for every kind of answer: one table
//! for all the API crates, run through the async and the blocking client against a bank on
//! this machine. Each crate's `tests/write_answers.rs` lists its calls
//! ([`__every_write_answers`](crate::__every_write_answers)); the rules are
//! ARCHITECTURE.md's ("Retries and rate limits", "Failure behaviour"), written once in
//! [`Write::cases`]. Internal to the SDK's crates, for their tests.

#![allow(
    clippy::unwrap_used,
    clippy::missing_panics_doc,
    reason = "test support, built only with the feature `__report-names`"
)]

use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::{Error, RetryPolicy};

/// The clients' `max_response_size` in these tests.
pub const LIMIT: usize = 4096;

/// How a call may be repeated.
#[derive(Clone, Copy, PartialEq)]
pub enum Repeat {
    /// Sent once.
    Never,
    /// Repeated with this idempotency key.
    Key(&'static str),
    /// A delete of one object: not finding it on a repeat means that it is gone.
    DeleteOne,
    /// A delete of a list: not finding it on a repeat says nothing.
    DeleteList,
}

/// One answer of the bank.
#[derive(Clone)]
pub struct Reply {
    /// `None`: the connection is closed without an answer.
    status: Option<u16>,
    body: String,
    /// The connection is closed before the announced end of the body.
    cut: bool,
}

impl Reply {
    pub fn new(status: u16, body: impl Into<String>) -> Self {
        Self {
            status: Some(status),
            body: body.into(),
            cut: false,
        }
    }

    #[must_use]
    pub fn cut(mut self) -> Self {
        self.cut = true;
        self
    }

    fn none() -> Self {
        Self {
            status: None,
            ..Self::new(0, "")
        }
    }
}

/// A bank on this machine that gives the answers it is told to.
pub struct Bank {
    url: String,
    script: Arc<Mutex<Script>>,
}

#[derive(Default)]
struct Script {
    replies: Vec<Reply>,
    /// The `Idempotency-Key` of each request so far.
    requests: Vec<Option<String>>,
}

impl Default for Bank {
    fn default() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let script = Arc::new(Mutex::new(Script::default()));
        let shared = Arc::clone(&script);
        std::thread::spawn(move || {
            for connection in listener.incoming() {
                // A client that has read enough may close first.
                let _ = answer(connection.unwrap(), &shared);
            }
        });
        Self { url, script }
    }
}

impl Bank {
    #[must_use]
    pub fn url(&self) -> &str {
        &self.url
    }

    /// Answers the next requests with `replies` in turn, then with the last one again.
    pub fn answers(&self, replies: &[Reply]) {
        *self.script.lock().unwrap() = Script {
            replies: replies.to_vec(),
            requests: Vec::new(),
        };
    }

    /// The idempotency key of each request since [`answers`](Self::answers).
    #[must_use]
    pub fn requests(&self) -> Vec<Option<String>> {
        self.script.lock().unwrap().requests.clone()
    }
}

fn answer(mut connection: TcpStream, script: &Mutex<Script>) -> std::io::Result<()> {
    let mut request = BufReader::new(connection.try_clone()?);
    let (mut length, mut key, mut line) = (0, None, String::new());
    while request.read_line(&mut line)? > 2 {
        if let Some((name, value)) = line.split_once(':') {
            match name.to_ascii_lowercase().as_str() {
                "content-length" => length = value.trim().parse().unwrap(),
                "idempotency-key" => key = Some(value.trim().to_owned()),
                _ => {}
            }
        }
        line.clear();
    }
    request.read_exact(&mut vec![0; length])?;
    let reply = {
        let mut script = script.lock().unwrap();
        let at = script.requests.len().min(script.replies.len() - 1);
        script.requests.push(key);
        script.replies.get(at).unwrap().clone()
    };
    let Some(status) = reply.status else {
        return Ok(());
    };
    write!(
        connection,
        "HTTP/1.1 {status} -\r\ncontent-type: application/json\r\nconnection: close\r\n"
    )?;
    if status != 204 {
        let length = reply.body.len() + if reply.cut { 10 } else { 0 };
        write!(connection, "content-length: {length}\r\n")?;
    }
    write!(connection, "\r\n")?;
    if status != 204 {
        connection.write_all(reply.body.as_bytes())?;
    }
    Ok(())
}

/// Three attempts without a wait between them.
#[must_use]
pub fn retry() -> RetryPolicy {
    RetryPolicy::default().base_delay(Duration::ZERO)
}

/// A call of the table.
pub struct Write {
    pub name: &'static str,
    pub repeat: Repeat,
    /// The status of its success.
    pub status: u16,
    /// Its answer, `None` for a call that returns nothing.
    pub answer: Option<&'static str>,
    /// Whether an `errCode` beside that answer is part of it
    /// ([`Call::with_code_in_data`](crate::Call::with_code_in_data)).
    pub code_is_data: bool,
}

/// The mark of a call whose answer explains a payment by its `errCode`.
pub const CODE_IS_DATA: bool = true;

/// The kind of a result.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Kind {
    Done,
    /// The bank's `errCode` in a success.
    Refused,
    Api(u16),
    NoAnswer,
    BrokenOff,
    Unread,
    TooLarge,
}

/// One kind of answer and what the call must make of it.
pub struct Case {
    name: &'static str,
    replies: Vec<Reply>,
    kind: Kind,
    /// Whether the error says that the write may have been done.
    noted: bool,
    sent: usize,
}

impl Case {
    #[must_use]
    pub fn replies(&self) -> &[Reply] {
        &self.replies
    }
}

const NOTED: bool = true;
const PLAIN: bool = false;

impl Write {
    /// The columns of the table: every kind of answer, with the result the rules give it.
    #[must_use]
    pub fn cases(&self) -> Vec<Case> {
        use Kind::{Api, BrokenOff, Done, NoAnswer, Refused, TooLarge, Unread};
        let right = Reply::new(self.status, self.answer.unwrap_or_default());
        let success = |body: &str| Reply::new(self.status, body);
        let status = |status| Reply::new(status, "");
        let none = Reply::none;
        let mut cases = Vec::new();
        let mut case = |name, replies: &[Reply], (kind, noted, sent)| {
            cases.push(Case {
                name,
                replies: replies.to_vec(),
                kind,
                noted,
                sent,
            });
        };

        case("whole", std::slice::from_ref(&right), (Done, PLAIN, 1));
        // A 204 has no body that could say anything else.
        if self.status != 204 {
            let refusal = r#"{"errCode":"X","errText":"no"}"#;
            case("refusal", &[success(refusal)], (Refused, NOTED, 1));
            // The good answer with one more field: a call that returns nothing reads `{}`.
            let with = |field: &str, value: serde_json::Value| {
                let answer = self.answer.unwrap_or("{}");
                let mut answer: serde_json::Value = serde_json::from_str(answer).unwrap();
                let fields = answer.as_object_mut().unwrap();
                fields.insert(field.into(), value);
                [success(&answer.to_string())]
            };
            let explained = if self.code_is_data {
                (Done, PLAIN, 1)
            } else {
                (Refused, NOTED, 1)
            };
            let refused = (Refused, NOTED, 1);
            case(
                "errCode beside the answer",
                &with("errCode", "X".into()),
                explained,
            );
            case(
                "errCode 0 beside the answer",
                &with("errCode", 0.into()),
                explained,
            );
            case(
                "errorCode beside the answer",
                &with("errorCode", "X".into()),
                refused,
            );
            let described = with("errorDescription", "no".into());
            case("errorDescription beside the answer", &described, refused);
            for (name, field) in [
                ("an empty errCode", "errCode"),
                ("an empty errorCode", "errorCode"),
                ("an empty errorDescription", "errorDescription"),
            ] {
                let empty = serde_json::json!([false, {"a": " "}]);
                case(name, &with(field, empty), (Done, PLAIN, 1));
            }
            // The answer with `fields` before its own; a field in both is there twice.
            let before = |fields: &str| {
                let answer = self.answer.unwrap_or("{}");
                let rest = answer.trim_start().strip_prefix('{').unwrap();
                let comma = if rest.trim() == "}" { "" } else { "," };
                [success(&format!("{{{fields}{comma}{rest}"))]
            };
            let unread = (Unread, NOTED, 1);
            let answer: serde_json::Value =
                serde_json::from_str(self.answer.unwrap_or("{}")).unwrap();
            for (field, value) in answer.as_object().unwrap() {
                let twice = before(&format!(r#""{field}":{value}"#));
                case("a field twice", &twice, unread);
            }
            let twice = [success(r#"{"errCode":"Y","errCode":"X"}"#)];
            case("only an errCode, twice", &twice, refused);
            let twice = before(r#""zzUnread":1,"zzUnread":2"#);
            case("a field nobody reads, twice", &twice, (Done, PLAIN, 1));
            for (name, field) in [
                ("errCode twice", "errCode"),
                ("errorCode twice", "errorCode"),
                ("errorDescription twice", "errorDescription"),
            ] {
                let told = if self.code_is_data && field == "errCode" {
                    unread
                } else {
                    refused
                };
                for (first, second, expected) in [
                    (r#""X""#, r#""X""#, told),
                    (r#""""#, r#""X""#, told),
                    (r#""X""#, r#""""#, told),
                    (r#""X""#, "true", told),
                    ("null", r#"" ""#, unread),
                ] {
                    let twice = before(&format!(r#""{field}":{first},"{field}":{second}"#));
                    case(name, &twice, expected);
                }
            }
            case("a page", &[success("<html>")], (Unread, NOTED, 1));
            case("plain text", &[success("deleted")], (Unread, NOTED, 1));
            let cut = [success(r#"{"a":"#).cut()];
            case("broken off", &cut, (BrokenOff, NOTED, 1));
            let cut = [success(self.answer.unwrap_or("{}")).cut()];
            case("broken off after its data", &cut, (Done, PLAIN, 1));
            let long = [success(&format!("\"{}\"", "a".repeat(2 * LIMIT)))];
            case("oversized", &long, (TooLarge, NOTED, 1));
        }
        case("202", &[status(202)], (Api(202), NOTED, 1));
        // Not followed, and it does not say that nothing was done: a 303 often says it was.
        for (name, code) in [
            ("301", 301),
            ("302", 302),
            ("303", 303),
            ("304", 304),
            ("307", 307),
            ("308", 308),
        ] {
            case(name, &[status(code)], (Api(code), NOTED, 1));
        }
        // No status of HTTP's, or one that is no answer: neither says that nothing was done.
        case("101", &[status(101)], (Api(101), NOTED, 1));
        case("600", &[status(600)], (Api(600), NOTED, 1));
        case("999", &[status(999)], (Api(999), NOTED, 1));
        case("400", &[status(400)], (Api(400), PLAIN, 1));
        case("408", &[status(408)], (Api(408), NOTED, 1));

        // The rest depends on whether the SDK repeats the call: `once` is what a call
        // that is sent once comes to, as its first answer is its last.
        let mut either = |name, replies: &[Reply], once: (Kind, bool), repeated| {
            let expected = match self.repeat {
                Repeat::Never => (once.0, once.1, 1),
                _ => repeated,
            };
            case(name, replies, expected);
        };
        let (limited, failed, lost) = ((Api(429), PLAIN), (Api(500), NOTED), (NoAnswer, NOTED));
        either("no answer", &[none()], lost, (NoAnswer, NOTED, 3));
        either("500", &[status(500)], failed, (Api(500), NOTED, 3));
        either("429", &[status(429)], limited, (Api(429), PLAIN, 3));
        either(
            "429, whole",
            &[status(429), right.clone()],
            limited,
            (Done, PLAIN, 2),
        );
        either(
            "500, whole",
            &[status(500), right.clone()],
            failed,
            (Done, PLAIN, 2),
        );
        either("no answer, whole", &[none(), right], lost, (Done, PLAIN, 2));
        // A refusal says nothing of an earlier attempt that may have arrived.
        either(
            "500, 429",
            &[status(500), status(429)],
            failed,
            (Api(429), NOTED, 3),
        );
        either(
            "no answer, 400",
            &[none(), status(400)],
            lost,
            (Api(400), NOTED, 2),
        );
        either(
            "500, 302",
            &[status(500), status(302)],
            failed,
            (Api(302), NOTED, 2),
        );
        either(
            "429, 404",
            &[status(429), status(404)],
            limited,
            (Api(404), PLAIN, 2),
        );
        let gone = match self.repeat {
            Repeat::DeleteOne => (Done, PLAIN, 2),
            _ => (Api(404), NOTED, 2),
        };
        either("500, 404", &[status(500), status(404)], failed, gone);
        either("no answer, 404", &[none(), status(404)], lost, gone);
        // The bank's words for "no such object" are no refusal of the delete.
        let not_found = Reply::new(404, r#"{"errCode":"NF"}"#);
        either("500, 404 NF", &[status(500), not_found], failed, gone);
        // A gateway's page, or a body that breaks off, may not be the bank's 404.
        for (name, body) in [
            ("500, 404 page", Reply::new(404, "<html>Not Found</html>")),
            ("500, 404 cut", Reply::new(404, r#"{"errCode":"N"#).cut()),
            ("500, 404 half", Reply::new(404, r#"{"errCode":"N"#)),
        ] {
            let expected = (Api(404), NOTED, 2);
            either(name, &[status(500), body], failed, expected);
        }
        for (name, code) in [("500, 101", 101), ("500, 600", 600)] {
            let expected = (Api(code), NOTED, 2);
            either(name, &[status(500), status(code)], failed, expected);
        }
        cases
    }
}

/// What the calls of a crate came to.
#[derive(Default)]
pub struct Table {
    names: Vec<&'static str>,
    wrong: Vec<String>,
}

impl Table {
    pub fn add(&mut self, write: &Write) {
        self.names.push(write.name);
    }

    /// Checks `result` and the requests it took.
    pub fn check(
        &mut self,
        client: &str,
        write: &Write,
        case: &Case,
        result: &Result<(), Error>,
        requests: &[Option<String>],
    ) {
        let text = result.as_ref().err().map(ToString::to_string);
        let kind = match result {
            Ok(()) => Some(Kind::Done),
            Err(Error::Api(e)) if e.status().as_u16() == write.status => Some(Kind::Refused),
            Err(Error::Api(e)) => Some(Kind::Api(e.status().as_u16())),
            Err(Error::Transport(e)) if e.is_body() => Some(Kind::BrokenOff),
            Err(Error::Transport(e)) if !e.is_connect() => Some(Kind::NoAnswer),
            Err(Error::Decode(_)) => Some(Kind::Unread),
            Err(Error::ResponseTooLarge(_)) => Some(Kind::TooLarge),
            Err(_) => None,
        };
        let key = match write.repeat {
            Repeat::Key(key) => Some(key),
            _ => None,
        };
        // Every such text has the word, each in the call's own sentence, and no other does.
        let noted = text.as_deref().is_some_and(|text| text.contains(" may "));
        let flag = result.as_ref().is_err_and(Error::may_have_been_done);
        if kind != Some(case.kind)
            || flag != noted
            || noted != case.noted
            || requests.len() != case.sent
            || requests.iter().any(|sent| sent.as_deref() != key)
        {
            self.wrong.push(format!(
                "{} ({client}), {}: expected {:?}, noted: {}, sent: {}; got {text:?}, flag: {flag}, sent: {requests:?}",
                write.name, case.name, case.kind, case.noted, case.sent
            ));
        }
    }

    /// Fails if a result was wrong, if a call under `src` is neither in the table nor among
    /// the reads, or if one of `reads` is not a `GET`. `reading_posts` are the calls that
    /// only read although they are not.
    pub fn finish(&self, src: &Path, reads: &[&str], reading_posts: &[&str]) {
        let calls = crate::report::__calls_in(src);
        let listed = |call: &str| {
            let reads = reads.iter().chain(reading_posts);
            self.names.iter().chain(reads).any(|name| *name == call)
        };
        let missing: Vec<_> = calls.iter().filter(|call| !listed(call)).collect();
        assert!(
            !calls.is_empty() && missing.is_empty(),
            "add these calls to the table, or to the reads: {missing:#?}"
        );
        let mut texts = Vec::new();
        texts_under(src, &mut texts);
        for (names, only_get) in [(reads, true), (reading_posts, false)] {
            for name in names {
                let methods = methods_of(name, &texts);
                assert!(
                    !methods.is_empty() && methods.iter().all(|m| *m == "GET") == only_get,
                    "`{name}` is listed as a read, but its methods are {methods:?}"
                );
            }
        }
        assert!(self.wrong.is_empty(), "{:#?}", self.wrong);
    }
}

fn texts_under(path: &Path, texts: &mut Vec<String>) {
    if path.is_dir() {
        for entry in std::fs::read_dir(path).unwrap() {
            texts_under(&entry.unwrap().path(), texts);
        }
    } else if path.extension().is_some_and(|e| e == "rs") {
        texts.push(std::fs::read_to_string(path).unwrap());
    }
}

/// The HTTP methods of the call `name`: those that start a line of its
/// documentation in backticks, and those its body builds a request with.
fn methods_of(name: &str, texts: &[String]) -> Vec<&'static str> {
    const METHODS: [(&str, &str, &str); 5] = [
        ("GET", "/// `GET ", "ApiRequest::get("),
        ("POST", "/// `POST ", "ApiRequest::post("),
        ("PUT", "/// `PUT ", "ApiRequest::put("),
        ("PATCH", "/// `PATCH ", "ApiRequest::patch("),
        ("DELETE", "/// `DELETE ", "ApiRequest::delete("),
    ];
    let of_name = format!("fn {name}(");
    let mut found = Vec::new();
    for text in texts {
        for (at, _) in text.match_indices(&of_name) {
            let (above, below) = text.split_at(at);
            let (above, visibility) = above.rsplit_once('\n').unwrap_or(("", above));
            if !visibility.trim_start().starts_with("pub ") {
                continue;
            }
            let docs = above.lines().rev().map(str::trim_start);
            let docs = docs.take_while(|line| !line.is_empty() && !line.starts_with('}'));
            let indent = visibility.len() - visibility.trim_start().len();
            let end = format!("{}}}", " ".repeat(indent));
            let body = below.lines().take_while(|line| *line != end);
            let of_call: Vec<&str> = docs.chain(body).collect();
            found.extend(METHODS.iter().filter_map(|(method, doc, code)| {
                let has = |line: &&str| line.starts_with(doc) || line.contains(code);
                of_call.iter().any(has).then_some(*method)
            }));
        }
    }
    found
}

/// `"field":"made-1"`, or an open object with it for `result.keyId`.
fn id_in(field: &str) -> (String, &'static str) {
    match field.split_once('.') {
        Some((outer, inner)) => (format!(r#""{outer}":{{"{inner}":"made-1""#), "}"),
        None => (format!(r#""{field}":"made-1""#), ""),
    }
}

/// Answers without a readable result that have the id of what was made, and whether they have
/// the code `X` too.
#[must_use]
pub fn made(status: u16, field: &str) -> Vec<(Reply, bool)> {
    let (id, end) = id_in(field);
    let reply = |body: String| Reply::new(status, body);
    vec![
        (
            reply(format!(r#"{{"errCode":"X","errText":"no",{id}{end}}}"#)),
            true,
        ),
        (reply(format!(r#"{{"errorCode":"X",{id}{end}}}"#)), true),
        (Reply::new(202, format!("{{{id}{end}}}")), false),
        (
            Reply::new(202, format!(r#"{{"errCode":"X",{id}"#)).cut(),
            true,
        ),
        (reply(format!("{{{id}")).cut(), false),
        (reply(format!(r#"{{{id},"a":"b"#)).cut(), false),
        (reply(format!(r#"{{"errCode":"X",{id}"#)).cut(), true),
        // Broken in the middle, but the length is right.
        (reply(format!("{{{id},")), false),
        // Another field twice.
        (
            reply(format!(r#"{{"errCode":"","errCode":null,{id}{end}}}"#)),
            false,
        ),
        (
            reply(format!(r#"{{"errCode":"","errCode":"X",{id}{end}}}"#)),
            true,
        ),
        (
            reply(format!(r#"{{"errorCode":"X","errorCode":"",{id}{end}}}"#)),
            true,
        ),
    ]
}

/// Answers without a readable result that have the id of what was made twice, with equal
/// values and with two.
#[must_use]
pub fn made_twice(status: u16, field: &str) -> Vec<Reply> {
    let mut replies = Vec::new();
    for other in ["made-1", "made-2"] {
        let ids = match field.split_once('.') {
            Some((outer, inner)) => vec![
                format!(r#""{outer}":{{"{inner}":"made-1","{inner}":"{other}"}}"#),
                format!(r#""{outer}":{{"{inner}":"made-1"}},"{outer}":{{"{inner}":"{other}"}}"#),
            ],
            None => vec![format!(r#""{field}":"made-1","{field}":"{other}""#)],
        };
        for ids in ids {
            replies.extend([
                Reply::new(status, format!("{{{ids}}}")),
                Reply::new(status, format!(r#"{{"errCode":"X",{ids}}}"#)),
                Reply::new(202, format!("{{{ids}}}")),
                Reply::new(status, format!(r#"{{{ids},"a":"b"#)).cut(),
            ]);
        }
    }
    replies
}

/// Fails unless `result` is an error that says that the write may have been done and gives
/// none of the ids.
pub fn names_no_repeated_id(result: &Result<(), Error>, field: &str) {
    let error = result.as_ref().unwrap_err();
    let id = match error {
        Error::Api(e) => e.id(),
        Error::Decode(e) => e.id(),
        Error::Transport(e) => e.id(),
        _ => Some("another error"),
    };
    let shown = format!("{error} {error:?}");
    assert!(
        id.is_none() && error.may_have_been_done() && !shown.contains("made-"),
        "{field}: {result:?}: {shown}"
    );
}

/// Fails unless `result` is an error that has the id `made-1` of `field`, the code `X` if
/// there was one, and says that the write may have been done.
pub fn names_what_was_made(result: &Result<(), Error>, field: &str, code: bool) {
    let error = result.as_ref().unwrap_err();
    let id = match error {
        Error::Api(e) => e.id(),
        Error::Decode(e) => e.id(),
        Error::Transport(e) => e.id(),
        _ => None,
    };
    let shown = error.to_string();
    assert!(
        id == Some("made-1")
            && error.may_have_been_done()
            && shown.contains(" may ")
            && shown.ends_with(&format!("{field} made-1"))
            && shown.contains('X') == code,
        "{field}: {result:?}: {shown}"
    );
}

/// Every kind of answer that has the id `made-1` in `field` and no readable result.
#[must_use]
pub fn made_in_secret(status: u16, field: &str) -> Vec<Reply> {
    let whole = format!(r#"{{"errCode":"X","{field}":"made-1"}}"#);
    let (id, _) = id_in(field);
    let mut replies: Vec<Reply> = made(status, field)
        .into_iter()
        .map(|(reply, _)| reply)
        .collect();
    replies.extend([
        Reply::new(status, whole.as_str()).cut(),
        Reply::new(status, format!(r#"{{"{field}":["made-1"]}}"#)),
        Reply::new(
            status,
            format!(r#"{{{id},"acceptUrl":[],"deeplink":[]}} x"#),
        ),
        Reply::new(400, whole.as_str()),
        Reply::new(500, whole),
    ]);
    replies
}

/// Fails unless `result` is an error whose text, `Debug` and `id` do not have the id
/// `made-1`; its body does, if it has one.
pub fn hides_what_was_made(result: &Result<(), Error>) {
    let error = result.as_ref().unwrap_err();
    let shown = format!("{error} {error:?} {error:#?}");
    assert!(!shown.contains("made-1"), "{shown}");
    let (id, body) = match error {
        Error::Api(e) => (e.id(), Some(e.body())),
        Error::Decode(e) => (e.id(), Some(e.body())),
        Error::Transport(e) => (e.id(), None),
        _ => (Some("another error"), None),
    };
    let kept = body.is_none_or(|body| body.contains("made-1"));
    assert!(id.is_none() && kept, "{id:?}: {body:?}");
}

/// Checks that each call names the bank's id of what it made whenever the answer has it but
/// no result, and never an id that came twice: its field, after the status of a success.
#[doc(hidden)]
#[macro_export]
macro_rules! __names_what_was_made {
    ($bank:expr, $client:expr, $blocking:expr, $status:literal;
     $($name:ident($($arg:expr),*) => $field:literal;)*) => {$(
        for (reply, code) in $crate::write_answers::made($status, $field) {
            // A second request, with a key too, would lose the id to this answer.
            let lost = $crate::write_answers::Reply::new($status, r#"{"a":"#).cut();
            let replies = [reply, lost];
            for (_, result, requests) in $crate::__with_both!(
                $bank, &replies, $client, $blocking; $name($($arg),*)
            ) {
                ::core::assert_eq!(requests.len(), 1, "{}", ::core::stringify!($name));
                $crate::write_answers::names_what_was_made(&result, $field, code);
            }
        }
        for reply in $crate::write_answers::made_twice($status, $field) {
            let replies = ::core::slice::from_ref(&reply);
            for (_, result, _) in $crate::__with_both!(
                $bank, replies, $client, $blocking; $name($($arg),*)
            ) {
                $crate::write_answers::names_no_repeated_id(&result, $field);
            }
        }
    )*};
}

/// Checks that no error of these calls shows the id in the field: it is a secret, and only
/// the body has it.
#[doc(hidden)]
#[macro_export]
macro_rules! __hides_what_was_made {
    ($bank:expr, $client:expr, $blocking:expr, $status:literal;
     $($name:ident($($arg:expr),*) => $field:literal;)*) => {$(
        for reply in $crate::write_answers::made_in_secret($status, $field) {
            let replies = ::core::slice::from_ref(&reply);
            for (_, result, _) in $crate::__with_both!(
                $bank, replies, $client, $blocking; $name($($arg),*)
            ) {
                $crate::write_answers::hides_what_was_made(&result);
            }
        }
    )*};
}

/// A client of the bank: the builder with the settings every test here needs.
#[doc(hidden)]
#[macro_export]
macro_rules! __client_of {
    ($bank:expr, $builder:expr) => {
        $builder
            .base_url($bank.url())
            .retry($crate::write_answers::retry())
            .max_response_size($crate::write_answers::LIMIT)
            .build()
            .unwrap()
    };
}

/// Makes a call with the async and then with the blocking client, each answered with the
/// same replies: the name of the client, the result and the keys of the requests of each.
#[doc(hidden)]
#[macro_export]
macro_rules! __with_both {
    ($bank:expr, $replies:expr, $client:expr, $blocking:expr; $name:ident($($arg:expr),*)) => {{
        $bank.answers($replies);
        let result = $client.$name($($arg),*).await.map(drop);
        let first = ("async", result, $bank.requests());
        $bank.answers($replies);
        let result = $blocking.$name($($arg),*).map(drop);
        [first, ("blocking", result, $bank.requests())]
    }};
}

/// Runs the table over the calls of one client: how each may be repeated, the status of its
/// success and its answer, if it reads one, with `CODE_IS_DATA` after it if an `errCode` beside
/// it is part of it. [`Table::finish`](crate::write_answers::Table::finish)
/// then gives the verdict.
///
/// ```ignore
/// monobank_core::__every_write_answers!(table, bank, client, blocking;
///     create_order(&order) => Never, 201, r#"{"order_id":"1"}"#;
///     cancel_qr_cart(&qr) => Never, 200;
/// );
/// ```
#[doc(hidden)]
#[macro_export]
macro_rules! __every_write_answers {
    ($table:expr, $bank:expr, $client:expr, $blocking:expr;
     $($name:ident($($arg:expr),*) => $repeat:expr, $status:literal
       $(, $answer:literal $(, $code_is_data:ident)?)?;)*) => {$(
        let write = $crate::write_answers::Write {
            name: ::core::stringify!($name),
            repeat: $repeat,
            status: $status,
            answer: ::core::option::Option::None$(.or(::core::option::Option::Some($answer)))?,
            code_is_data: false $($(|| $crate::write_answers::$code_is_data)?)?,
        };
        $table.add(&write);
        for case in write.cases() {
            for (client, result, requests) in $crate::__with_both!(
                $bank, case.replies(), $client, $blocking; $name($($arg),*)
            ) {
                $table.check(client, &write, &case, &result, &requests);
            }
        }
    )*};
}
