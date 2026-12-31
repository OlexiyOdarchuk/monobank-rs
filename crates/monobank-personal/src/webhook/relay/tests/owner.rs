//! Whose events the relay passes on, with a bank on this machine and tokio's paused
//! clock. No event of a known account may be lost, and an event that is not passed on
//! because nobody could tell in time whose it is gives one warning.

use std::sync::Mutex as StdMutex;
use std::sync::atomic::AtomicU16;
use std::sync::mpsc;

use serde_json::{Value, json};
use tokio::task::JoinHandle;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, Request, Respond, ResponseTemplate};

use super::super::accounts::{Accounts, OwnerAccounts};
use super::super::deliver::tests::Lines;
use super::*;

/// Keeps the paused clock still while real sockets are waited for: tokio does not move
/// it on by itself while a blocking task runs. Only `tokio::time::advance` moves it.
struct StillClock(#[allow(dead_code)] mpsc::Sender<()>);

impl StillClock {
    fn new() -> Self {
        let (hold, held) = mpsc::channel::<()>();
        tokio::task::spawn_blocking(move || held.recv());
        Self(hold)
    }
}

/// The bank's client-info: `None` for `accounts` missing, then `accounts` and `jars`.
struct Listed {
    accounts: Option<Value>,
    jars: Vec<&'static str>,
}

impl Listed {
    fn accounts(ids: &[&str]) -> Self {
        let accounts = ids.iter().map(|id| {
            json!({
                "id": id, "sendId": "s", "balance": 0, "creditLimit": 0,
                "type": "black", "currencyCode": 980, "cashbackType": "UAH",
                "maskedPan": [], "iban": "UA733220010000026201234567890"
            })
        });
        Self {
            accounts: Some(accounts.collect()),
            jars: Vec::new(),
        }
    }
}

/// Client-info with `accounts`; an answer waits while `gate` is taken.
struct Bank {
    calls: Arc<AtomicUsize>,
    status: Arc<AtomicU16>,
    accounts: Arc<StdMutex<Listed>>,
    gate: Arc<Semaphore>,
}

impl Respond for Bank {
    fn respond(&self, _: &Request) -> ResponseTemplate {
        self.calls.fetch_add(1, Ordering::SeqCst);
        while self.gate.available_permits() == 0 {
            std::thread::sleep(Duration::from_millis(1));
        }
        let listed = self.accounts.lock().unwrap();
        let jars = listed.jars.iter().map(|id| {
            json!({
                "id": id, "sendId": "s", "title": "t", "description": "d",
                "currencyCode": 980, "balance": 0, "goal": 0
            })
        });
        let mut body = json!({
            "clientId": "c1", "name": "N", "permissions": "psfj",
            "jars": jars.collect::<Value>()
        });
        if let Some(accounts) = &listed.accounts {
            body["accounts"] = accounts.clone();
        }
        ResponseTemplate::new(self.status.load(Ordering::SeqCst)).set_body_json(body)
    }
}

struct World {
    relay: Arc<Relay>,
    owner: Arc<OwnerAccounts>,
    script: Arc<Script>,
    lines: Lines,
    calls: Arc<AtomicUsize>,
    status: Arc<AtomicU16>,
    accounts: Arc<StdMutex<Listed>>,
    gate: Arc<Semaphore>,
    _logs: tracing::subscriber::DefaultGuard,
    _clock: StillClock,
    _bank: MockServer,
}

impl Drop for World {
    /// A bank still holding an answer could not stop.
    fn drop(&mut self) {
        self.open();
    }
}

impl World {
    async fn new() -> Self {
        let server = MockServer::start().await;
        let (calls, status, gate) = (
            Arc::new(AtomicUsize::new(0)),
            Arc::new(AtomicU16::new(200)),
            Arc::new(Semaphore::new(1)),
        );
        let accounts = Arc::new(StdMutex::new(Listed::accounts(&["mine"])));
        Mock::given(method("GET"))
            .and(path("/personal/client-info"))
            .respond_with(Bank {
                calls: Arc::clone(&calls),
                status: Arc::clone(&status),
                accounts: Arc::clone(&accounts),
                gate: Arc::clone(&gate),
            })
            .mount(&server)
            .await;
        let client = Client::builder("token")
            .base_url(server.uri())
            .build()
            .unwrap();
        let script = Script::new(Outcome::Delivered);
        let owner = Arc::new(OwnerAccounts::new(client));
        let relay = relay(
            vec![target("https://t.example/a", Filter::default())],
            &script,
        )
        .with_accounts(Accounts::listed(&[], Some(Arc::clone(&owner))));
        let lines = Lines::default();
        let logs = tracing::subscriber::set_default(lines.clone());
        Self {
            relay: Arc::new(relay),
            owner,
            script,
            lines,
            calls,
            status,
            accounts,
            gate,
            _logs: logs,
            _clock: StillClock::new(),
            _bank: server,
        }
    }

    /// The bank holds its answers back from now on.
    fn shut(&self) {
        self.gate.forget_permits(1);
    }

    fn open(&self) {
        self.gate.add_permits(1);
    }

    /// The bank delivers an event of `account` that came in at `arrived`.
    fn send(&self, account: &str, id: &str, arrived: Instant) -> JoinHandle<()> {
        let answer = self.answer(account, id, arrived);
        tokio::spawn(async move { answer.await.unwrap() })
    }

    /// What [`send`](Self::send) is answered.
    fn answer(
        &self,
        account: &str,
        id: &str,
        arrived: Instant,
    ) -> impl Future<Output = std::result::Result<(), WebhookError>> + Send + 'static {
        let relay = Arc::clone(&self.relay);
        let body = body_with(account, id, -100, 980, 5411, false);
        async move {
            let event = parse(body.as_bytes()).unwrap();
            relay
                .relay(
                    &signed_headers(),
                    body.as_bytes(),
                    Some(&event),
                    LEASE,
                    arrived,
                )
                .await
        }
    }

    /// [`send`](Self::send) an event that came just now, and wait for its answer.
    async fn sent(&self, account: &str, id: &str) {
        soon(self.send(account, id, Instant::now())).await;
    }

    fn lists(&self, listed: Listed) {
        *self.accounts.lock().unwrap() = listed;
    }

    async fn client_id(&self) -> Option<String> {
        let owner = Arc::clone(&self.owner);
        let read = tokio::spawn(async move { owner.client_id().await });
        until("the clientId", || read.is_finished()).await;
        read.await.unwrap()
    }

    fn reads(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }

    async fn delivers(&self, wanted: usize) {
        until("the deliveries", || self.script.attempts() >= wanted).await;
        assert_eq!(self.script.attempts(), wanted);
    }

    /// How many warnings the relay gave: each about an event nobody could tell the
    /// account of in time, and none with an account.
    fn untold(&self) -> usize {
        let lines = self.lines.0.lock().unwrap();
        let ours = lines.iter().filter(|line| line.contains("monobank relay"));
        let warnings = ours.filter(|line| {
            assert!(
                !line.contains("mine") && !line.contains("stranger"),
                "{line}"
            );
            line.starts_with("WARN")
        });
        warnings
            .inspect(|line| assert!(line.contains("could not be told in time"), "{line}"))
            .count()
    }
}

/// Waits in real time, with the paused clock still.
async fn until(what: &str, done: impl Fn() -> bool) {
    let give_up = std::time::Instant::now() + Duration::from_secs(10);
    while !done() {
        assert!(std::time::Instant::now() < give_up, "waited for {what}");
        std::thread::sleep(Duration::from_millis(1));
        tokio::task::yield_now().await;
    }
}

/// Waits for an answer that needs no time on the paused clock.
async fn soon(task: JoinHandle<()>) {
    until("an answer", || task.is_finished()).await;
    task.await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn a_known_account_does_not_wait_for_a_read_in_progress() {
    let world = World::new().await;
    world.sent("mine", "1").await;
    tokio::time::advance(Duration::from_secs(61)).await;
    world.shut();
    let stranger = world.send("stranger", "2", Instant::now());
    until("the read", || world.reads() == 2).await;
    world.sent("mine", "3").await;
    world.delivers(2).await;
    world.open();
    soon(stranger).await;
    world.delivers(2).await;
    assert_eq!(world.untold(), 0);
}

#[tokio::test(start_paused = true)]
async fn a_late_event_of_a_known_account_is_relayed() {
    let world = World::new().await;
    world.sent("mine", "1").await;
    for (n, late) in [3, 4, 600].into_iter().enumerate() {
        let arrived = Instant::now();
        tokio::time::advance(Duration::from_secs(late)).await;
        world.shut();
        let stranger = world.send("stranger", &format!("s{n}"), Instant::now());
        soon(world.send("mine", &format!("late{n}"), arrived)).await;
        world.delivers(n + 2).await;
        stranger.abort();
        world.open();
    }
}

#[tokio::test(start_paused = true)]
async fn a_late_event_leaves_the_read_of_the_minute_to_the_next_one() {
    // Past the 3 s an event may wait, at them, and with practically nothing left.
    for late in [4_000, 3_000, 2_990] {
        let world = World::new().await;
        let arrived = Instant::now();
        tokio::time::advance(Duration::from_millis(late)).await;
        soon(world.send("mine", "late", arrived)).await;
        assert_eq!(world.reads(), 0, "{late}");
        assert_eq!(world.untold(), 1, "{late}");
        world.sent("mine", "next").await;
        assert_eq!(world.reads(), 1, "{late}");
        world.delivers(1).await;
        assert_eq!(world.untold(), 1, "{late}");
    }
}

#[tokio::test(start_paused = true)]
async fn of_200_events_among_unknown_ones_none_is_lost() {
    let world = World::new().await;
    world.sent("mine", "0").await;
    tokio::time::advance(Duration::from_secs(61)).await;
    world.shut();
    let mut known = Vec::new();
    let mut strangers = Vec::new();
    let arrived = Instant::now();
    for n in 0..200 {
        strangers.push(world.send(&format!("stranger{n}"), &format!("s{n}"), arrived));
        known.push(world.send("mine", &format!("k{n}"), arrived));
    }
    for event in known {
        soon(event).await;
    }
    world.delivers(201).await;
    until("the read", || world.reads() == 2).await;
    // Every stranger's event runs out of time, and each says so once.
    tokio::time::advance(Duration::from_millis(3_001)).await;
    for event in strangers {
        soon(event).await;
    }
    assert_eq!(world.untold(), 200);
    assert_eq!(world.reads(), 2);
}

#[tokio::test(start_paused = true)]
async fn a_read_its_event_stopped_waiting_for_still_fills_the_list() {
    for hung_up in [false, true] {
        let world = World::new().await;
        world.shut();
        let first = world.send("mine", "1", Instant::now());
        until("the read", || world.reads() == 1).await;
        if hung_up {
            first.abort();
            assert!(first.await.unwrap_err().is_cancelled());
        } else {
            tokio::time::advance(Duration::from_millis(3_001)).await;
            soon(first).await;
            assert_eq!(world.untold(), 1);
        }
        world.open();
        // It waits for the read in progress; no other is made.
        world.sent("mine", "2").await;
        world.delivers(1).await;
        assert_eq!(world.reads(), 1, "{hung_up}");
    }
}

#[tokio::test(start_paused = true)]
async fn an_event_gives_one_warning_when_the_read_failed_or_was_just_made() {
    let world = World::new().await;
    world.status.store(500, Ordering::SeqCst);
    world.sent("mine", "1").await;
    assert_eq!(world.untold(), 1, "the read failed");
    world.status.store(200, Ordering::SeqCst);
    world.sent("mine", "2").await;
    assert_eq!(world.untold(), 2, "the last read was just now");
    assert_eq!(world.reads(), 1);
    tokio::time::advance(Duration::from_secs(60)).await;
    world.sent("mine", "3").await;
    world.delivers(1).await;
    assert_eq!(world.untold(), 2);
    assert_eq!(world.reads(), 2);
    // Within a minute of a read that worked, a new stranger cannot be told either.
    tokio::time::advance(Duration::from_secs(1)).await;
    world.sent("stranger", "4").await;
    world.sent("stranger", "5").await;
    assert_eq!(world.untold(), 4);
    // The next read shows whose it is.
    tokio::time::advance(Duration::from_secs(60)).await;
    world.sent("stranger", "6").await;
    world.sent("stranger", "7").await;
    assert_eq!(world.untold(), 4);
    assert_eq!(world.reads(), 3);
}

#[tokio::test(start_paused = true)]
async fn an_event_a_read_showed_to_be_someone_elses_gives_no_warning() {
    let world = World::new().await;
    for id in ["1", "2"] {
        world.sent("stranger", id).await;
        tokio::time::advance(Duration::from_secs(61)).await;
    }
    // Late too: it is known by then.
    let arrived = Instant::now();
    tokio::time::advance(Duration::from_secs(4)).await;
    soon(world.send("stranger", "3", arrived)).await;
    assert_eq!(world.reads(), 1);
    assert_eq!(world.script.attempts(), 0);
    assert_eq!(world.untold(), 0);
}

#[tokio::test(start_paused = true)]
async fn shutdown_does_not_wait_for_a_read() {
    let world = World::new().await;
    world.shut();
    let event = world.send("mine", "1", Instant::now());
    until("the read", || world.reads() == 1).await;
    let relay = Arc::clone(&world.relay);
    soon(tokio::spawn(async move {
        relay.shutdown(Duration::from_secs(10)).await;
    }))
    .await;
    event.abort();
}

#[tokio::test(start_paused = true)]
async fn an_account_a_later_answer_leaves_out_stays_known() {
    let world = World::new().await;
    world.sent("mine", "1").await;
    world.lists(Listed::accounts(&["mine-too"]));
    tokio::time::advance(Duration::from_secs(61)).await;
    world.sent("mine-too", "2").await;
    assert_eq!(world.reads(), 2);
    world.sent("mine", "3").await;
    world.delivers(3).await;
    assert_eq!(world.untold(), 0);
}

#[tokio::test(start_paused = true)]
async fn an_account_a_later_answer_lists_is_no_longer_someone_elses() {
    let world = World::new().await;
    world.lists(Listed::accounts(&["another"]));
    world.sent("mine", "1").await;
    assert_eq!((world.reads(), world.untold()), (1, 0), "someone else's");
    world.lists(Listed::accounts(&["mine"]));
    tokio::time::advance(Duration::from_secs(61)).await;
    world.sent("stranger", "2").await;
    assert_eq!(world.reads(), 2);
    world.sent("mine", "3").await;
    world.delivers(1).await;
}

#[tokio::test(start_paused = true)]
async fn an_event_nobody_can_tell_while_the_relay_stops_is_not_answered_200() {
    let world = World::new().await;
    world.shut();
    let event = tokio::spawn(world.answer("mine", "1", Instant::now()));
    until("the read", || world.reads() == 1).await;
    world.relay.shutdown(Duration::ZERO).await;
    tokio::time::advance(Duration::from_millis(3_001)).await;
    until("an answer", || event.is_finished()).await;
    assert!(matches!(
        event.await.unwrap(),
        Err(WebhookError::ShuttingDown)
    ));
    assert_eq!(
        world.untold(),
        0,
        "it is not lost: the next process may get it"
    );
}

#[tokio::test(start_paused = true)]
async fn someone_elses_event_while_the_relay_stops_is_answered_200() {
    let world = World::new().await;
    world.sent("stranger", "1").await;
    world.relay.shutdown(Duration::ZERO).await;
    world.sent("stranger", "2").await;
    assert_eq!(world.untold(), 0);
}

#[tokio::test(start_paused = true)]
async fn an_answer_without_accounts_tells_nothing_about_others() {
    for accounts in [None, Some(Value::Null), Some(json!([]))] {
        let world = World::new().await;
        let case = format!("{accounts:?}");
        world.lists(Listed {
            accounts,
            jars: vec!["mine-jar"],
        });
        world.sent("mine", "1").await;
        assert_eq!((world.reads(), world.untold()), (1, 1), "{case}");
        // What it does tell counts.
        world.sent("mine-jar", "2").await;
        world.delivers(1).await;
        assert_eq!(world.client_id().await.as_deref(), Some("c1"));
        assert_eq!((world.reads(), world.untold()), (1, 1), "{case}");
        world.lists(Listed::accounts(&["mine"]));
        tokio::time::advance(Duration::from_secs(61)).await;
        world.sent("mine", "3").await;
        world.delivers(2).await;
        assert_eq!((world.reads(), world.untold()), (2, 1), "{case}");
    }
}

#[tokio::test(start_paused = true)]
async fn a_failed_read_is_one_request() {
    for status in [429, 500, 503] {
        let world = World::new().await;
        world.status.store(status, Ordering::SeqCst);
        world.sent("mine", "1").await;
        assert_eq!((world.reads(), world.untold()), (1, 1), "{status}");
        let lines = world.lines.0.lock().unwrap().join("\n");
        assert!(
            !lines.contains("may have been done"),
            "it only reads: {lines}"
        );
    }
}

#[tokio::test(start_paused = true)]
async fn the_owners_client_id_is_asked_for_once_a_minute() {
    let world = World::new().await;
    world.status.store(500, Ordering::SeqCst);
    for _ in 0..2 {
        assert_eq!(world.client_id().await, None);
        assert_eq!(world.reads(), 1);
    }
    world.status.store(200, Ordering::SeqCst);
    tokio::time::advance(Duration::from_secs(59)).await;
    assert_eq!(world.client_id().await, None);
    tokio::time::advance(Duration::from_secs(1)).await;
    assert_eq!(world.client_id().await.as_deref(), Some("c1"));
    assert_eq!(world.reads(), 2);
}
