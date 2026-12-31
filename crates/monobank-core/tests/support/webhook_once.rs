//! One delivery, one run of the handler (#456): what the ready route of every receiver
//! promises, on axum and actix-web alike. Each API crate's `tests/support/webhook_subject.rs`
//! includes this file by its path and says how its bank signs ([`Subject`]).
//!
//! The routes run in process, so the tests use tokio's paused clock, and dropping the
//! future of a request is a sender that hung up.

#![allow(
    dead_code,
    reason = "each test binary that includes this file uses a part of it"
)]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "helpers and the shared tests are outside #[test] functions: clippy.toml \
              allows these only inside them"
)]

use std::future::Future;
use std::pin::{Pin, pin};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use http::HeaderMap;
use monobank_core::webhook::{Claim, ClaimToken, Deduper, MemoryDeduper, WebhookNotice};
use monobank_core::{BoxFuture, Error, Result};
use tokio::sync::Semaphore;
use tokio::time::{Instant, timeout};

const SECOND: Duration = Duration::from_secs(1);
/// Longer than any lease, shorter than the time a mock bank's key is trusted for.
const PAST_THE_LEASE: Duration = Duration::from_secs(61);

type LocalFuture<T> = Pin<Box<dyn Future<Output = T>>>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Framework {
    Axum,
    Actix,
    /// actix-web behind a real socket, on the real clock: what its HTTP parser and its
    /// own extractors do to a request, which a request made in process skips.
    ActixSocket,
}

/// The signed deliveries a test sends.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Event {
    /// The one most tests send, and send again.
    First,
    /// Another state of the payment, order or invoice of `First`; for an API without
    /// states, another transaction of its account.
    NextState,
    /// An event of another payment, order, invoice or account.
    Other,
}

pub(crate) const PATH: &str = "/hook";

/// What the ready routes are built with.
pub(crate) struct Setup {
    pub(crate) framework: Framework,
    pub(crate) store: Arc<Store>,
    pub(crate) handler_timeout: Option<Duration>,
    pub(crate) script: Arc<Script>,
    pub(crate) notices: Arc<Notices>,
}

/// The variants the receiver's `on_notice` hook got.
#[derive(Default)]
pub(crate) struct Notices(Mutex<Vec<&'static str>>);

impl Notices {
    /// The hook to give the receiver.
    pub(crate) fn hook(self: Arc<Self>) -> impl Fn(&WebhookNotice) + Send + Sync + 'static {
        move |notice| {
            self.0.lock().unwrap().push(match notice {
                WebhookNotice::NotRecorded(_) => "NotRecorded",
                WebhookNotice::NotReleased(_) => "NotReleased",
                WebhookNotice::Stale { .. } => "Stale",
                _ => "another",
            });
        }
    }

    fn seen(&self) -> Vec<&'static str> {
        self.0.lock().unwrap().clone()
    }
}

/// Whose signature a delivery carries.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Signer {
    Bank,
    /// Made as the bank makes it, with a key or secret that is not the bank's.
    Stranger,
    /// None at all.
    Nobody,
}

/// What a receiver does with a signed body that is no whole event.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[allow(dead_code)] // each API's test uses one of the two
pub(crate) enum Odd {
    /// Hands it on as unparsed, answered 200.
    Unparsed,
    /// Has no such event: 400.
    Refused,
}

pub(crate) trait Subject {
    /// The API's name, which begins the key of each of its events in a store.
    const API: &'static str;
    /// Whether two states of one payment, order or invoice are handled in turn.
    const IN_TURN: bool;
    /// Whether `GET` and `HEAD` are answered 200: the personal webhook alone.
    const ANSWERS_GET: bool = false;
    /// What becomes of [`odd_bodies`](Self::odd_bodies).
    const ODD: Odd;

    /// The ready route of a receiver whose bank's key, if it has one, is fetched
    /// already: the clock is paused from here on.
    fn route(setup: Setup) -> impl Future<Output = Route>;

    fn body(event: Event) -> String;

    fn sign(signer: Signer, body: &str) -> HeaderMap;

    /// Bodies that are no whole event: not JSON, a field of another type, one that is
    /// needed and missing or empty, a key that came twice.
    fn odd_bodies() -> Vec<String>;

    /// The body of `First` with `value` in the place of a field of another JSON type.
    fn misread(value: &str) -> String;

    /// `event` as the bank sends it.
    fn signed(event: Event) -> (HeaderMap, String) {
        genuine::<Self>(Self::body(event))
    }

    /// `event`'s body with no signature, with a genuine one of another body, and with
    /// one made by a key that is not the bank's.
    fn forged(event: Event) -> [(HeaderMap, String); 3] {
        forgeries::<Self>(&Self::body(event))
    }
}

/// A whole event with a key twice where the SDK reads none: at the top, deeper, in an
/// array, and written with an escape.
fn with_a_repeated_key<S: Subject>() -> impl Iterator<Item = String> {
    [
        r#""new":1,"new":1"#,
        r#""new":{"a":{"b":1,"c":2,"b":1}}"#,
        r#""new":[0,{"a":1,"a":2}]"#,
        r#""new":1,"\u006eew":2"#,
    ]
    .into_iter()
    .map(|member| S::body(Event::First).replacen('{', &format!("{{{member},"), 1))
}

fn genuine<S: Subject + ?Sized>(body: String) -> (HeaderMap, String) {
    (S::sign(Signer::Bank, &body), body)
}

fn forgeries<S: Subject + ?Sized>(body: &str) -> [(HeaderMap, String); 3] {
    [
        (S::sign(Signer::Nobody, body), body.to_owned()),
        (S::sign(Signer::Bank, "another body"), body.to_owned()),
        (S::sign(Signer::Stranger, body), body.to_owned()),
    ]
}

/// Sends a request and gives the status and the `Allow` header.
type Call = Box<dyn Fn(http::Method, HeaderMap, String) -> LocalFuture<(u16, Option<String>)>>;

/// A ready route in process.
pub(crate) struct Route {
    call: Call,
    wait: Box<dyn Fn(Duration) -> LocalFuture<usize>>,
    // Whatever the receiver needs alive: a mock bank.
    _keep: Box<dyn std::any::Any>,
}

impl Route {
    pub(crate) fn axum(
        router: axum::Router,
        wait: impl Fn(Duration) -> LocalFuture<usize> + 'static,
        keep: impl std::any::Any,
    ) -> Self {
        use tower::ServiceExt as _;
        let app = axum::Router::new().nest(PATH, router);
        Self {
            call: Box::new(move |method, headers, body| {
                let mut request = http::Request::builder()
                    .method(method)
                    .uri(PATH)
                    .body(axum::body::Body::from(body))
                    .unwrap();
                *request.headers_mut() = headers;
                let app = app.clone();
                Box::pin(async move {
                    let answer = app.oneshot(request).await.unwrap();
                    let allow = answer.headers().get("allow");
                    let allow = allow.map(|allow| allow.to_str().unwrap().to_owned());
                    (answer.status().as_u16(), allow)
                })
            }),
            wait: Box::new(wait),
            _keep: Box::new(keep),
        }
    }

    pub(crate) async fn actix(
        resource: actix_web::Resource,
        wait: impl Fn(Duration) -> LocalFuture<usize> + 'static,
        keep: impl std::any::Any,
    ) -> Self {
        use actix_web::test::{TestRequest, call_service, init_service};
        let app = Rc::new(init_service(actix_web::App::new().service(resource)).await);
        Self {
            call: Box::new(move |method, headers, body| {
                let method = actix_web::http::Method::from_bytes(method.as_str().as_bytes());
                let request = TestRequest::default().method(method.unwrap()).uri(PATH);
                let request = headers
                    .iter()
                    .fold(request, |request, (name, value)| {
                        request.append_header((name.as_str(), value.as_bytes()))
                    })
                    .set_payload(body)
                    .to_request();
                let app = Rc::clone(&app);
                Box::pin(async move {
                    let answer = call_service(&*app, request).await;
                    let allow = answer.headers().get("allow");
                    let allow = allow.map(|allow| allow.to_str().unwrap().to_owned());
                    (answer.status().as_u16(), allow)
                })
            }),
            wait: Box::new(wait),
            _keep: Box::new(keep),
        }
    }

    /// The resource on a server of its own, spoken to in bytes.
    pub(crate) fn actix_socket(
        resource: impl Fn() -> actix_web::Resource + Clone + Send + 'static,
        wait: impl Fn(Duration) -> LocalFuture<usize> + 'static,
        keep: impl std::any::Any,
    ) -> Self {
        tokio::time::resume();
        let server = actix_web::HttpServer::new(move || actix_web::App::new().service(resource()))
            .workers(1)
            .disable_signals()
            .bind(("127.0.0.1", 0))
            .unwrap();
        let address = *server.addrs().first().unwrap();
        let running = tokio::spawn(server.run());
        Self {
            call: Box::new(move |method, headers, body| {
                Box::pin(async move { over_the_socket(address, &method, &headers, &body).await })
            }),
            wait: Box::new(wait),
            _keep: Box::new((running, keep)),
        }
    }

    fn send(&self, (headers, body): (HeaderMap, String)) -> LocalFuture<u16> {
        let answer = (self.call)(http::Method::POST, headers, body);
        Box::pin(async move { answer.await.0 })
    }
}

async fn over_the_socket(
    address: std::net::SocketAddr,
    method: &http::Method,
    headers: &HeaderMap,
    body: &str,
) -> (u16, Option<String>) {
    use std::fmt::Write as _;
    use std::io::{Read as _, Write as _};

    let mut request = format!(
        "{method} {PATH} HTTP/1.1\r\nhost: localhost\r\nconnection: close\r\ncontent-length: {}\r\n",
        body.len()
    );
    for (name, value) in headers {
        write!(request, "{name}: {}\r\n", value.to_str().unwrap()).unwrap();
    }
    let request = format!("{request}\r\n{body}");
    let exchange = move || {
        let mut socket = std::net::TcpStream::connect(address).unwrap();
        socket.write_all(request.as_bytes()).unwrap();
        let mut answer = String::new();
        socket.read_to_string(&mut answer).unwrap();
        answer
    };
    let answer = tokio::task::spawn_blocking(exchange).await.unwrap();
    let status = answer.split(' ').nth(1).unwrap().parse().unwrap();
    let allow = answer.lines().find_map(|line| {
        let (name, value) = line.split_once(": ")?;
        name.eq_ignore_ascii_case("allow").then(|| value.to_owned())
    });
    (status, allow)
}

/// What the handler does: counts its runs, waits when told to, fails when told to.
pub(crate) struct Script {
    runs: AtomicUsize,
    /// Runs whose event was a whole one, not an unparsed body.
    whole: AtomicUsize,
    active: AtomicUsize,
    most_active: AtomicUsize,
    held: AtomicBool,
    gate: Semaphore,
    fails: AtomicBool,
}

struct Active<'a>(&'a Script);

impl Drop for Active<'_> {
    fn drop(&mut self) {
        self.0.active.fetch_sub(1, Ordering::SeqCst);
    }
}

impl Script {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            runs: AtomicUsize::new(0),
            whole: AtomicUsize::new(0),
            active: AtomicUsize::new(0),
            most_active: AtomicUsize::new(0),
            held: AtomicBool::new(false),
            gate: Semaphore::new(0),
            fails: AtomicBool::new(false),
        })
    }

    /// The handler of the route; `whole` is false for a body handed on as unparsed.
    pub(crate) async fn run(self: Arc<Self>, whole: bool) -> std::result::Result<(), &'static str> {
        self.runs.fetch_add(1, Ordering::SeqCst);
        self.whole.fetch_add(usize::from(whole), Ordering::SeqCst);
        let active = self.active.fetch_add(1, Ordering::SeqCst) + 1;
        let _active = Active(&self);
        self.most_active.fetch_max(active, Ordering::SeqCst);
        if self.held.load(Ordering::SeqCst) {
            self.gate.acquire().await.unwrap().forget();
        }
        if self.fails.swap(false, Ordering::SeqCst) {
            Err("the database is down")
        } else {
            Ok(())
        }
    }

    /// Handlers wait from now on until [`open`](Self::open).
    fn hold(&self) {
        self.held.store(true, Ordering::SeqCst);
    }

    /// Later runs no longer wait; those waiting go on.
    fn open(&self) {
        self.held.store(false, Ordering::SeqCst);
        self.gate.add_permits(self.active.load(Ordering::SeqCst));
    }

    fn runs(&self) -> usize {
        self.runs.load(Ordering::SeqCst)
    }

    fn active(&self) -> usize {
        self.active.load(Ordering::SeqCst)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Fault {
    None,
    ConfirmFails,
    ConfirmHangs,
    ClaimHangs,
    ReleaseHangs,
    ReleaseFails,
}

/// A deduper that counts what it is asked and breaks when told to.
pub(crate) struct Store {
    memory: MemoryDeduper,
    asked: AtomicUsize,
    claimed: Mutex<Vec<String>>,
    fault: Mutex<Fault>,
}

impl Store {
    fn new(fault: Fault) -> Arc<Self> {
        Arc::new(Self {
            memory: MemoryDeduper::new(),
            asked: AtomicUsize::new(0),
            claimed: Mutex::default(),
            fault: Mutex::new(fault),
        })
    }

    fn asked(&self) -> usize {
        self.asked.load(Ordering::SeqCst)
    }

    fn fault(&self) -> Fault {
        *self.fault.lock().unwrap()
    }

    async fn call(&self, hangs: Fault) {
        self.asked.fetch_add(1, Ordering::SeqCst);
        if self.fault() == hangs {
            std::future::pending::<()>().await;
        }
    }
}

impl Deduper for Store {
    fn claim<'a>(&'a self, key: &'a str, lease: Duration) -> BoxFuture<'a, Result<Claim>> {
        Box::pin(async move {
            self.claimed.lock().unwrap().push(key.to_owned());
            self.call(Fault::ClaimHangs).await;
            self.memory.claim(key, lease).await
        })
    }

    fn confirm<'a>(&'a self, key: &'a str) -> BoxFuture<'a, Result<()>> {
        Box::pin(async move {
            self.call(Fault::ConfirmHangs).await;
            if self.fault() == Fault::ConfirmFails {
                return Err(Error::Deduper("the store is down".into()));
            }
            self.memory.confirm(key).await
        })
    }

    fn release<'a>(&'a self, key: &'a str, token: &'a ClaimToken) -> BoxFuture<'a, Result<()>> {
        Box::pin(async move {
            self.call(Fault::ReleaseHangs).await;
            if self.fault() == Fault::ReleaseFails {
                return Err(Error::Deduper("the store is down".into()));
            }
            self.memory.release(key, token).await
        })
    }
}

struct Bench {
    route: Route,
    store: Arc<Store>,
    script: Arc<Script>,
    notices: Arc<Notices>,
}

async fn bench<S: Subject>(framework: Framework, fault: Fault, limit: Option<Duration>) -> Bench {
    let (store, script) = (Store::new(fault), Script::new());
    let notices = Arc::new(Notices::default());
    let route = S::route(Setup {
        framework,
        store: Arc::clone(&store),
        handler_timeout: limit,
        script: Arc::clone(&script),
        notices: Arc::clone(&notices),
    })
    .await;
    // What fetching the key asked for is not part of a test.
    store.asked.store(0, Ordering::SeqCst);
    store.claimed.lock().unwrap().clear();
    script.runs.store(0, Ordering::SeqCst);
    script.whole.store(0, Ordering::SeqCst);
    Bench {
        route,
        store,
        script,
        notices,
    }
}

/// The bank's repeat comes while the handler still runs, long after the claim's lease:
/// it waits and gets the first one's result, and the handler runs once.
pub(crate) async fn a_repeat_waits_for_a_handler_that_outlives_its_lease<S: Subject>(
    on: Framework,
) {
    let Bench { route, script, .. } = bench::<S>(on, Fault::None, None).await;
    script.hold();
    let mut first = pin!(route.send(S::signed(Event::First)));
    assert!(timeout(PAST_THE_LEASE, &mut first).await.is_err());
    let mut repeat = pin!(route.send(S::signed(Event::First)));
    assert!(timeout(PAST_THE_LEASE, &mut repeat).await.is_err());
    assert_eq!(script.runs(), 1, "one run while the first one lasts");
    script.open();
    assert_eq!(first.await, 200);
    assert_eq!(repeat.await, 200);
    assert_eq!(script.runs(), 1);
}

/// The first run fails: a repeat that waited for it runs the handler again.
pub(crate) async fn a_waiting_repeat_runs_after_a_failure<S: Subject>(on: Framework) {
    let Bench { route, script, .. } = bench::<S>(on, Fault::None, None).await;
    script.hold();
    let mut first = pin!(route.send(S::signed(Event::First)));
    assert!(timeout(SECOND, &mut first).await.is_err());
    let mut repeat = pin!(route.send(S::signed(Event::First)));
    assert!(timeout(SECOND, &mut repeat).await.is_err());
    script.fails.store(true, Ordering::SeqCst);
    script.open();
    assert_eq!(first.await, 500);
    assert_eq!(repeat.await, 200);
    assert_eq!(script.runs(), 2);
    assert_eq!(script.most_active.load(Ordering::SeqCst), 1);
}

/// A repeat waits as long as its request lives: once its sender hung up it is not
/// handled, even when the first run fails. The bank has no answer to it, so it sends
/// another one.
pub(crate) async fn a_repeat_whose_sender_hung_up_stops_waiting<S: Subject>(on: Framework) {
    let Bench { route, script, .. } = bench::<S>(on, Fault::None, None).await;
    script.hold();
    let mut first = pin!(route.send(S::signed(Event::First)));
    assert!(timeout(SECOND, &mut first).await.is_err());
    let mut repeat = route.send(S::signed(Event::First));
    assert!(timeout(SECOND, &mut repeat).await.is_err());
    drop(repeat);
    script.fails.store(true, Ordering::SeqCst);
    script.open();
    assert_eq!(first.await, 500);
    assert_eq!((route.wait)(PAST_THE_LEASE).await, 0);
    assert_eq!(script.runs(), 1);
    assert_eq!(route.send(S::signed(Event::First)).await, 200);
    assert_eq!(script.runs(), 2);
}

/// The sender hung up and the server stopped: the handler runs on, and the app waits
/// for it, up to its limit.
pub(crate) async fn the_app_waits_for_a_handler_whose_sender_hung_up<S: Subject>(on: Framework) {
    let Bench { route, script, .. } = bench::<S>(on, Fault::None, None).await;
    assert_eq!((route.wait)(Duration::ZERO).await, 0, "nothing runs yet");
    script.hold();
    let mut first = route.send(S::signed(Event::First));
    assert!(timeout(SECOND, &mut first).await.is_err());
    drop(first);
    let start = Instant::now();
    assert_eq!((route.wait)(5 * SECOND).await, 1, "still running");
    assert_eq!(start.elapsed().as_secs(), 5);
    let mut wait = (route.wait)(PAST_THE_LEASE);
    assert!(timeout(SECOND, &mut wait).await.is_err());
    script.open();
    assert_eq!(wait.await, 0);
    assert_eq!(script.active(), 0);
    // It was recorded too, not only run.
    assert_eq!(route.send(S::signed(Event::First)).await, 200);
    assert_eq!(script.runs(), 1);
}

/// The handler succeeded and the store could not record it, or did not answer within
/// 2 s: the process remembers, and a repeat is answered 200 without the handler, also
/// after the lease. A forged one is refused all the same.
pub(crate) async fn handled_but_not_recorded_is_not_handled_again<S: Subject>(on: Framework) {
    for (fault, seconds) in [(Fault::ConfirmFails, 0), (Fault::ConfirmHangs, 2)] {
        let Bench { route, script, .. } = bench::<S>(on, fault, None).await;
        let start = Instant::now();
        assert_eq!(route.send(S::signed(Event::First)).await, 200, "{fault:?}");
        assert_eq!(start.elapsed().as_secs(), seconds, "{fault:?}");
        assert_eq!(route.send(S::signed(Event::First)).await, 200, "{fault:?}");
        for forged in S::forged(Event::First) {
            assert_refused(route.send(forged).await);
        }
        tokio::time::advance(PAST_THE_LEASE).await;
        assert_eq!(route.send(S::signed(Event::First)).await, 200, "{fault:?}");
        assert_eq!(script.runs(), 1, "{fault:?}");
        // Another event is not taken for it.
        assert_eq!(route.send(S::signed(Event::Other)).await, 200);
        assert_eq!(script.runs(), 2, "{fault:?}");
        // For the next receiver, which may talk to a mock server.
        tokio::time::resume();
    }
}

/// A store that does not answer costs 2 s, not the whole exchange.
pub(crate) async fn a_store_that_hangs_is_given_two_seconds<S: Subject>(on: Framework) {
    let Bench { route, script, .. } = bench::<S>(on, Fault::ClaimHangs, None).await;
    let start = Instant::now();
    assert_eq!(route.send(S::signed(Event::First)).await, 503);
    assert_eq!(start.elapsed().as_secs(), 2);
    assert_eq!(script.runs(), 0);

    tokio::time::resume();
    let Bench { route, script, .. } = bench::<S>(on, Fault::ReleaseHangs, None).await;
    script.fails.store(true, Ordering::SeqCst);
    let start = Instant::now();
    assert_eq!(route.send(S::signed(Event::First)).await, 500);
    assert_eq!(start.elapsed().as_secs(), 2);
}

/// Two states of one payment, order or invoice at once: the second waits for the
/// first, also after its sender hung up, since it is another event and must not be lost.
/// Other events, and the transactions of one account, do not wait.
pub(crate) async fn states_of_one_object_run_in_turn<S: Subject>(on: Framework) {
    let Bench { route, script, .. } = bench::<S>(on, Fault::None, None).await;
    script.hold();
    let mut first = pin!(route.send(S::signed(Event::First)));
    assert!(timeout(SECOND, &mut first).await.is_err());
    let mut next = route.send(S::signed(Event::NextState));
    assert!(timeout(PAST_THE_LEASE, &mut next).await.is_err());
    assert_eq!(script.runs(), if S::IN_TURN { 1 } else { 2 });
    let mut other = pin!(route.send(S::signed(Event::Other)));
    assert!(timeout(SECOND, &mut other).await.is_err());
    assert_eq!(script.active(), if S::IN_TURN { 2 } else { 3 });
    drop(next);
    script.open();
    assert_eq!(first.await, 200);
    assert_eq!(other.await, 200);
    assert_eq!((route.wait)(PAST_THE_LEASE).await, 0);
    assert_eq!(script.runs(), 3, "the next state was handled");
}

/// Off by default; with a limit, a handler past it is stopped, answered 500 and
/// released, so the repeat runs.
pub(crate) async fn the_handler_limit_is_opt_in<S: Subject>(on: Framework) {
    let Bench { route, script, .. } = bench::<S>(on, Fault::None, None).await;
    script.hold();
    let mut unlimited = pin!(route.send(S::signed(Event::First)));
    assert!(timeout(3600 * SECOND, &mut unlimited).await.is_err());
    script.open();
    assert_eq!(unlimited.await, 200);

    tokio::time::resume();
    let limit = Some(10 * SECOND);
    let Bench { route, script, .. } = bench::<S>(on, Fault::None, limit).await;
    script.hold();
    let start = Instant::now();
    assert_eq!(route.send(S::signed(Event::First)).await, 500);
    assert_eq!(start.elapsed().as_secs(), 10);
    assert_eq!(script.active(), 0, "it was stopped, not left behind");
    script.open();
    assert_eq!(route.send(S::signed(Event::First)).await, 200);
    assert_eq!(script.runs(), 2);
}

/// A delivery without a valid signature is refused at once and leaves no trace, idle or
/// beside a running handler of the same event: it does not wait, asks the store
/// nothing, runs nothing and is not waited for.
pub(crate) async fn a_forged_delivery_leaves_no_trace<S: Subject>(on: Framework) {
    let Bench {
        route,
        store,
        script,
        ..
    } = bench::<S>(on, Fault::None, None).await;
    for forged in S::forged(Event::First) {
        assert_refused(route.send(forged).await);
    }
    assert_eq!((store.asked(), script.runs()), (0, 0));
    assert_eq!((route.wait)(Duration::ZERO).await, 0);

    script.hold();
    let mut first = pin!(route.send(S::signed(Event::First)));
    assert!(timeout(SECOND, &mut first).await.is_err());
    let asked = store.asked();
    for event in [Event::First, Event::NextState, Event::Other] {
        for forged in S::forged(event) {
            // A receiver may wait for the bank's key, 3 s at most; never for the handler.
            let status = timeout(5 * SECOND, route.send(forged)).await;
            assert_refused(status.expect("a forged delivery waited for the handler"));
        }
    }
    assert_eq!((store.asked(), script.runs()), (asked, 1));
    script.open();
    assert_eq!(first.await, 200);
    // The genuine one that a forgery named is new.
    assert_eq!(route.send(S::signed(Event::Other)).await, 200);
    assert_eq!(script.runs(), 2);
}

/// A signed body that is no whole event is handed on as unparsed, once, or refused where
/// the API has no such event; it never reaches the handler as a payment. Forged, it is
/// refused like any other delivery and leaves no trace.
pub(crate) async fn an_odd_body_is_no_payment<S: Subject>(on: Framework) {
    let mut bodies = S::odd_bodies();
    assert!(bodies.len() >= 5, "the usual ways to be odd");
    bodies.extend(with_a_repeated_key::<S>());
    let Bench {
        route,
        store,
        script,
        ..
    } = bench::<S>(on, Fault::None, None).await;
    for body in &bodies {
        for forged in forgeries::<S>(body) {
            assert_refused(route.send(forged).await);
        }
    }
    assert_eq!(
        (store.asked(), script.runs()),
        (0, 0),
        "a forged body left a trace"
    );
    assert_eq!((route.wait)(Duration::ZERO).await, 0);
    for body in &bodies {
        let before = script.runs();
        for _ in 0..2 {
            let status = route.send(genuine::<S>(body.clone())).await;
            match S::ODD {
                Odd::Unparsed => assert_eq!(status, 200, "{body}"),
                Odd::Refused => assert_eq!(status, 400, "{body}"),
            }
        }
        let runs = usize::from(S::ODD == Odd::Unparsed);
        assert_eq!(script.runs() - before, runs, "{body}");
    }
    assert_eq!(script.whole.load(Ordering::SeqCst), 0);
    // Whole events are told from them, one with new keys that differ, too.
    let new = S::body(Event::First).replacen('{', r#"{"new":[{"a":1,"A":"{\"a\":1"},{"a":1}],"#, 1);
    assert_eq!(route.send(genuine::<S>(new)).await, 200);
    assert_eq!(script.whole.load(Ordering::SeqCst), 1);
}

/// The reports of undocumented behaviour logged on this thread, or for it.
#[derive(Clone, Default)]
pub(crate) struct Reports {
    given: Arc<Mutex<Vec<String>>>,
    /// How many events had something to report, given or not.
    kept: Arc<AtomicUsize>,
}

impl tracing::Subscriber for Reports {
    fn enabled(&self, metadata: &tracing::Metadata<'_>) -> bool {
        metadata.target() == "monobank::report"
    }
    fn new_span(&self, _: &tracing::span::Attributes<'_>) -> tracing::span::Id {
        tracing::span::Id::from_u64(1)
    }
    fn record(&self, _: &tracing::span::Id, _: &tracing::span::Record<'_>) {}
    fn record_follows_from(&self, _: &tracing::span::Id, _: &tracing::span::Id) {}
    fn event(&self, event: &tracing::Event<'_>) {
        if *event.metadata().level() == tracing::Level::TRACE {
            self.kept.fetch_add(1, Ordering::SeqCst);
            return;
        }
        struct Text(String);
        impl tracing::field::Visit for Text {
            fn record_debug(&mut self, _: &tracing::field::Field, value: &dyn std::fmt::Debug) {
                use std::fmt::Write as _;
                write!(self.0, "{value:?} ").unwrap();
            }
        }
        let mut text = Text(String::new());
        event.record(&mut text);
        self.given.lock().unwrap().push(text.0);
    }
    fn enter(&self, _: &tracing::span::Id) {}
    fn exit(&self, _: &tracing::span::Id) {}
}

impl Reports {
    /// Those given so far, once `count` came or 5 s passed, and a moment more for one too
    /// many. In real time: the clock of the test is paused.
    pub(crate) async fn after(&self, count: usize) -> Vec<String> {
        let reports = Arc::clone(&self.given);
        let wait = move || {
            for _ in 0..250 {
                if reports.lock().unwrap().len() >= count {
                    break;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            std::thread::sleep(Duration::from_millis(100));
            reports.lock().unwrap().clone()
        };
        tokio::task::spawn_blocking(wait).await.unwrap()
    }
}

/// A report says what the bank was answered, so it is given once that is known: not while
/// the handler runs, not for a repeat, and never for a delivery the bank did not sign.
pub(crate) async fn a_report_names_the_answer_the_bank_got<S: Subject>(on: Framework) {
    // A report is given once in a process: a type for each framework, and none that
    // another test sends.
    let body = S::misread(if on == Framework::Axum { "true" } else { "[1]" });
    let reports = Reports::default();
    let _guard = tracing::subscriber::set_default(reports.clone());
    let Bench { route, script, .. } = bench::<S>(on, Fault::None, None).await;
    for forged in forgeries::<S>(&body) {
        assert_refused(route.send(forged).await);
    }
    assert_eq!(reports.after(0).await, [""; 0]);
    let kept = || reports.kept.load(Ordering::SeqCst);
    assert_eq!(kept(), 0, "something was kept of a forged body");
    let send = || route.send(genuine::<S>(body.clone()));
    if S::ODD == Odd::Refused {
        for _ in 0..2 {
            assert_eq!(send().await, 400);
        }
        let given = reports.after(1).await;
        assert_eq!(kept(), 2);
        assert!(
            matches!(&given[..], [one] if one.contains("answered 400")),
            "{given:?}"
        );
        return;
    }
    script.hold();
    script.fails.store(true, Ordering::SeqCst);
    let mut first = pin!(send());
    assert!(timeout(SECOND, &mut first).await.is_err());
    assert_eq!((script.active(), kept()), (1, 1));
    assert_eq!(reports.after(0).await, [""; 0], "the answer is not known");
    script.open();
    assert_eq!(first.await, 500);
    let given = reports.after(1).await;
    assert!(
        matches!(&given[..], [one] if one.contains("answered 500")),
        "{given:?}"
    );
    assert_eq!(send().await, 200);
    // A repeat, without a run.
    assert_eq!(send().await, 200);
    let given = reports.after(2).await;
    assert!(
        matches!(&given[..], [_, two] if two.contains("answered 200 and passed the event")),
        "{given:?}"
    );
}

/// Every key begins with the API's name, so receivers of several APIs can share a store.
pub(crate) async fn keys_begin_with_the_name_of_the_api<S: Subject>(on: Framework) {
    let Bench { route, store, .. } = bench::<S>(on, Fault::None, None).await;
    let mut sent = 0;
    for event in [Event::First, Event::NextState, Event::Other] {
        assert_eq!(route.send(S::signed(event)).await, 200);
        sent += 1;
    }
    if S::ODD == Odd::Unparsed {
        for body in S::odd_bodies() {
            assert_eq!(route.send(genuine::<S>(body)).await, 200);
            sent += 1;
        }
    }
    let claimed = store.claimed.lock().unwrap().clone();
    assert_eq!(claimed.len(), sent);
    for key in &claimed {
        let own = key
            .strip_prefix(S::API)
            .and_then(|key| key.strip_prefix('|'));
        assert!(own.is_some_and(|own| !own.is_empty()), "{key}");
    }
    let distinct: std::collections::HashSet<_> = claimed.iter().collect();
    assert_eq!(distinct.len(), claimed.len(), "every event has its own key");
}

/// `GET` and `HEAD` are answered 200 on the personal webhook alone, as its spec describes
/// a `GET` before the URL is accepted; every other method, and those elsewhere, 405 with
/// the methods that are served.
pub(crate) async fn only_the_personal_webhook_answers_get<S: Subject>(on: Framework) {
    use http::Method;
    let Bench {
        route,
        store,
        script,
        ..
    } = bench::<S>(on, Fault::None, None).await;
    for method in [Method::GET, Method::HEAD, Method::PUT, Method::DELETE] {
        let (headers, _) = S::signed(Event::First);
        let (status, allow) = (route.call)(method.clone(), headers, String::new()).await;
        if S::ANSWERS_GET && matches!(method, Method::GET | Method::HEAD) {
            assert_eq!(status, 200, "{method}");
        } else {
            let served = if S::ANSWERS_GET {
                "GET,HEAD,POST"
            } else {
                "POST"
            };
            assert_eq!((status, allow.as_deref()), (405, Some(served)), "{method}");
        }
    }
    assert_eq!((store.asked(), script.runs()), (0, 0));
}

/// The signature says whose the body is, not its `Content-Type`: a delivery with two is
/// handled like any other, and a forged one refused. actix-web's own parser refuses such a
/// request on a real socket (400, actix-http), before the receiver can see it.
pub(crate) async fn two_content_types_are_accepted<S: Subject>(on: Framework) {
    let on = [
        Some(on),
        matches!(on, Framework::Actix).then_some(Framework::ActixSocket),
    ];
    for on in on.into_iter().flatten() {
        let Bench { route, script, .. } = bench::<S>(on, Fault::None, None).await;
        let twice = |(mut headers, body): (HeaderMap, String)| {
            headers.insert("content-type", "application/json".parse().unwrap());
            headers.append("content-type", "text/plain".parse().unwrap());
            (headers, body)
        };
        if on == Framework::ActixSocket {
            let status = route.send(twice(S::signed(Event::First))).await;
            assert_eq!((status, script.runs()), (400, 0));
            assert_eq!(route.send(S::signed(Event::First)).await, 200);
            // Its clock runs already.
            continue;
        }
        for forged in S::forged(Event::First) {
            assert_refused(route.send(twice(forged)).await);
        }
        assert_eq!(script.runs(), 0, "{on:?}");
        assert_eq!(
            route.send(twice(S::signed(Event::First))).await,
            200,
            "{on:?}"
        );
        assert_eq!(script.runs(), 1, "{on:?}");
        tokio::time::resume();
    }
}

/// What went wrong and refused nothing reaches `on_notice`; a forged delivery causes
/// nothing there.
pub(crate) async fn a_store_that_fails_after_the_handler_is_noticed<S: Subject>(on: Framework) {
    for (fault, fails, status, notice) in [
        (Fault::None, true, 500, None),
        (Fault::ConfirmFails, false, 200, Some("NotRecorded")),
        (Fault::ConfirmHangs, false, 200, Some("NotRecorded")),
        (Fault::ReleaseFails, true, 500, Some("NotReleased")),
        (Fault::ReleaseHangs, true, 500, Some("NotReleased")),
    ] {
        let Bench {
            route,
            script,
            notices,
            ..
        } = bench::<S>(on, fault, None).await;
        for forged in S::forged(Event::First) {
            assert_refused(route.send(forged).await);
        }
        assert!(notices.seen().is_empty(), "{fault:?}: a forged delivery");
        script.fails.store(fails, Ordering::SeqCst);
        assert_eq!(
            route.send(S::signed(Event::First)).await,
            status,
            "{fault:?}"
        );
        assert_eq!(notices.seen(), Vec::from_iter(notice), "{fault:?}");
        tokio::time::resume();
    }
}

/// 401; or 503 where the receiver cannot fetch a newer key of the bank to be sure.
fn assert_refused(status: u16) {
    assert!(matches!(status, 401 | 503), "answered {status}");
}

/// The tests above for `$subject`, on each framework.
macro_rules! on_each_framework {
    ($subject:ty: $($name:ident),* $(,)?) => {$(
        mod $name {
            use super::*;

            #[tokio::test]
            async fn axum() {
                once::$name::<$subject>(once::Framework::Axum).await;
            }

            #[tokio::test]
            async fn actix() {
                once::$name::<$subject>(once::Framework::Actix).await;
            }
        }
    )*};
    ($subject:ty) => {
        once::on_each_framework!($subject:
            a_repeat_waits_for_a_handler_that_outlives_its_lease,
            a_waiting_repeat_runs_after_a_failure,
            a_repeat_whose_sender_hung_up_stops_waiting,
            the_app_waits_for_a_handler_whose_sender_hung_up,
            handled_but_not_recorded_is_not_handled_again,
            a_store_that_hangs_is_given_two_seconds,
            states_of_one_object_run_in_turn,
            the_handler_limit_is_opt_in,
            a_forged_delivery_leaves_no_trace,
            an_odd_body_is_no_payment,
            keys_begin_with_the_name_of_the_api,
            only_the_personal_webhook_answers_get,
            two_content_types_are_accepted,
            a_store_that_fails_after_the_handler_is_noticed,
        );
    };
}
pub(crate) use on_each_framework;
