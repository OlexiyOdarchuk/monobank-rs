//! A program behind NAT (a home server, a Raspberry Pi) that pulls its events from a
//! relay instead of receiving webhooks: the worker loop with a cursor, and one statement
//! call to catch up when events may have been lost.
//!
//! ```sh
//! export MONO_RELAY_API=https://relay.example      # the relay's API, at the root of a host
//! export MONO_RELAY_KEY=mrk_...                    # a relay key issued for this program
//! export MONO_TOKEN=...                            # optional: catch up with statement calls
//! export MONO_ACCOUNTS=<id>,<id>                   # the accounts and jars this program follows
//! cargo run -p monobank --example relay_pull
//! ```
//!
//! The events come exactly as the bank sent them, with the bank's `X-Sign`, so the
//! program checks them with the same `Receiver` as a webhook. The relay key never
//! reaches the bank; the token, if set, is used only for the statement call.
//! `cargo test -p monobank --example relay_pull` runs the tests of the cursor and
//! catch-up rules.

use std::collections::HashSet;
use std::time::Duration;

use monobank::personal::webhook::{HeaderMap, Receiver, WebhookEvent};
use monobank::personal::{AccountId, Client, StatementItem, Timestamp};
use monobank::{IntervalLimiter, Secret};

// region: cursor
/// `X-Mono-Relay-Cursor`: `<epoch>.<seq>`. The epoch is new whenever the relay makes the
/// key's mailbox again (a restart, a day without a pull); `seq` counts its events.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Cursor {
    epoch: String,
    seq: u64,
}

impl Cursor {
    fn parse(text: &str) -> Option<Self> {
        let (epoch, seq) = text.split_once('.')?;
        // `u64::from_str` takes a leading `+`; the relay never sends one.
        if epoch.is_empty() || epoch.contains('.') || !seq.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        Some(Self {
            epoch: epoch.to_owned(),
            seq: seq.parse().ok()?,
        })
    }
}

impl std::fmt::Display for Cursor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}.{}", self.epoch, self.seq)
    }
}

/// What a pull answered.
enum Pulled<'a> {
    /// `200`: an event with its own cursor.
    Event(&'a Cursor),
    /// `204`: nothing within `wait`, with the cursor for the next pull.
    Nothing(&'a Cursor),
}

/// Whether events may have been lost between the cursor sent as `after` and the
/// answer. `None` is the first pull of a new program: it has nothing to miss. Only a
/// possible loss: a gap or a `204` ahead can also be events the key's scope no longer
/// lets through. The statement call tells.
fn may_have_lost(after: Option<&Cursor>, pulled: &Pulled<'_>) -> bool {
    let Some(after) = after else {
        return false;
    };
    match pulled {
        // The relay made the mailbox again: what the old one held is gone.
        Pulled::Event(now) | Pulled::Nothing(now) if now.epoch != after.epoch => true,
        // The next event is `after + 1`; anything above skipped some.
        Pulled::Event(event) => event.seq > after.seq.saturating_add(1),
        // Nothing to answer, yet events were issued after `after`.
        Pulled::Nothing(last) => last.seq > after.seq,
    }
}
// endregion

// region: worker
/// Your store of processed events: a database table with a unique key in a real program.
/// Delivery is at least once, and the catch-up overlaps the events, so it drops repeats.
#[derive(Default)]
struct Store {
    seen: HashSet<(String, String)>,
    /// The time of the newest event processed: where a catch-up starts.
    newest: Option<Timestamp>,
}

impl Store {
    fn process(&mut self, account: &AccountId, item: &StatementItem) {
        if !self
            .seen
            .insert((account.as_str().to_owned(), item.id.as_str().to_owned()))
        {
            return; // a repeat
        }
        self.newest = self.newest.max(Some(item.time));
        // Amounts only: descriptions and comments often hold a person's name.
        println!("{} kopiyky", item.amount);
    }

    /// The rows of one account's statement call, oldest first, under the same key as
    /// the account's events, so the overlap counts once. Returns how many were new.
    fn process_rows(&mut self, account: &AccountId, rows: &[StatementItem]) -> usize {
        let before = self.seen.len();
        // The bank answers the newest first.
        for row in rows.iter().rev() {
            self.process(account, row);
        }
        self.seen.len() - before
    }
}

/// What the program keeps between runs: write it to a file or a database after every
/// step, and read it at the start.
#[derive(Default)]
struct State {
    cursor: Option<Cursor>,
    /// Where a catch-up still to do starts: kept until it succeeds.
    catch_up: Option<Timestamp>,
    store: Store,
}

/// A pull's answer once the network part is done.
enum Answer {
    /// `200`: the event's cursor, and its transaction if the `Receiver` accepted it and
    /// it is one (`None` for a refused event or another kind).
    Event {
        cursor: Cursor,
        item: Option<Box<(AccountId, StatementItem)>>,
    },
    /// `204`: nothing within `wait`, with the cursor for the next pull.
    Nothing(Cursor),
    /// `400` "the cursor is ahead of the relay": it no longer knows the stored cursor (one
    /// restored from an old backup, say).
    CursorUnknown,
}

/// What the loop does after an answer.
#[derive(Debug, PartialEq, Eq)]
enum Step {
    /// Pull again at once.
    Pull,
    /// The catch-up failed: wait, then pull with the same cursor; its start is kept.
    Wait,
}

/// The step after an answer, apart from the network: process the event, decide whether
/// to catch up, catch up, and only then move the cursor.
async fn on_answer(
    state: &mut State,
    answer: Answer,
    now: Timestamp,
    accounts: &[AccountId],
    bank: &impl Statements,
) -> Step {
    // The newest event processed before this answer: what was lost is older than the
    // event that showed the gap, so a catch-up starts from here.
    let newest = state.store.newest;
    let (lost, next) = match answer {
        Answer::Event { cursor, item } => {
            let lost = may_have_lost(state.cursor.as_ref(), &Pulled::Event(&cursor));
            if let Some(event) = item {
                let (account, item) = *event;
                state.store.process(&account, &item);
            }
            (lost, Some(cursor))
        }
        Answer::Nothing(cursor) => {
            let lost = may_have_lost(state.cursor.as_ref(), &Pulled::Nothing(&cursor));
            (lost, Some(cursor))
        }
        // Start again from the relay's oldest event, and catch up.
        Answer::CursorUnknown => {
            state.cursor = None;
            (true, None)
        }
    };
    state.catch_up = pending_catch_up(state.catch_up, lost, newest, now);
    if !catch_up(state, now, accounts, bank).await {
        return Step::Wait; // the cursor stays, so the event comes again
    }
    // Only now: the event and anything missed before it are processed.
    if next.is_some() {
        state.cursor = next;
    }
    Step::Pull
}

const CURSOR_HEADER: &str = "x-mono-relay-cursor";

async fn run(
    api: &str,
    key: &Secret,
    bank: &impl Statements,
    accounts: &[AccountId],
    state: &mut State,
) -> Result<(), Box<dyn std::error::Error>> {
    // A pull waits up to 25 s: the HTTP timeout must be longer.
    let http = reqwest::Client::builder()
        .timeout(Duration::from_secs(35))
        .build()?;
    // Checks the bank's signature with the bank's key, as for a webhook.
    let receiver = Receiver::new();
    let url = format!("{}/relay/v1/events/next", api.trim_end_matches('/'));
    loop {
        // A cursor has only letters, digits and a dot: nothing to escape.
        let request = match &state.cursor {
            Some(after) => format!("{url}?wait=25&after={after}"),
            None => format!("{url}?wait=25"),
        };
        let sent = http
            .get(&request)
            .header("X-Token", key.expose_secret())
            .send()
            .await;
        let Ok(answer) = sent else {
            // The network is down or the relay is restarting: try again soon.
            tokio::time::sleep(Duration::from_secs(5)).await;
            continue;
        };
        let status = answer.status().as_u16();
        let cursor = answer
            .headers()
            .get(CURSOR_HEADER)
            .and_then(|value| value.to_str().ok())
            .and_then(Cursor::parse);
        let answer = match (status, cursor) {
            (200, Some(cursor)) => {
                let headers: HeaderMap = answer.headers().clone();
                let Ok(body) = answer.bytes().await else {
                    continue; // the connection broke off: the event comes again
                };
                let mut item = None;
                let handled = receiver
                    .handle(&headers, &body, |event: WebhookEvent| {
                        if let Some(event) = event.as_statement_item() {
                            item = Some(Box::new((
                                event.account.clone(),
                                event.statement_item.clone(),
                            )));
                        }
                        async { Ok::<_, std::convert::Infallible>(()) }
                    })
                    .await;
                if let Err(error) = handled {
                    if error.status().is_server_error() {
                        // The bank's key could not be fetched: the event stays in the
                        // mailbox, so pull it again later.
                        tokio::time::sleep(Duration::from_secs(5)).await;
                        continue;
                    }
                    // A 4xx: the event will never pass (not the bank's signature). Skip it.
                    eprintln!("an event was refused: {error}");
                }
                Answer::Event { cursor, item }
            }
            (204, Some(cursor)) => Answer::Nothing(cursor),
            (400, _) => Answer::CursorUnknown,
            // The key was revoked or has expired: ask for a new one.
            (401 | 403, _) => return Err("the relay key is not accepted".into()),
            // 409: another pull with this key is waiting. 429, 503: later.
            _ => {
                let seconds = answer
                    .headers()
                    .get("retry-after")
                    .and_then(|value| value.to_str().ok())
                    .and_then(|value| value.parse().ok())
                    .unwrap_or(5);
                tokio::time::sleep(Duration::from_secs(seconds)).await;
                continue;
            }
        };
        if on_answer(state, answer, Timestamp::now(), accounts, bank).await == Step::Wait {
            tokio::time::sleep(Duration::from_secs(60)).await;
        }
    }
}
// endregion

// region: catch_up
/// One account's statement from a time: `Client::statement` in the program, a fake in
/// the tests.
trait Statements {
    async fn rows_since(
        &self,
        account: &AccountId,
        from: Timestamp,
    ) -> Result<Vec<StatementItem>, String>;
}

/// `None`: no `MONO_TOKEN`, so nothing to catch up with (`main` then follows no account).
impl Statements for Option<Client> {
    async fn rows_since(
        &self,
        account: &AccountId,
        from: Timestamp,
    ) -> Result<Vec<StatementItem>, String> {
        let Some(client) = self else {
            return Err("no MONO_TOKEN".to_owned());
        };
        client
            .statement(account, from, None)
            .await
            .map_err(|error| error.to_string())
    }
}

/// How far back one statement call reaches: 31 days, an hour inside the bank's limit of
/// 31 days and 1 hour, so the clocks may differ a little.
fn reach(now: Timestamp) -> Timestamp {
    now - jiff::SignedDuration::from_hours(31 * 24)
}

/// Where a catch-up starts: a little before the newest event processed before the loss
/// was seen, and no further back than one statement call reaches.
fn catch_up_start(newest: Option<Timestamp>, now: Timestamp) -> Timestamp {
    let reach = reach(now);
    newest.map_or(reach, |newest| {
        (newest - jiff::SignedDuration::from_mins(5)).max(reach)
    })
}

/// The catch-up still to do after an answer. One already pending keeps its start, so a
/// failed catch-up tries again from the same point; a new possible loss starts one from
/// the newest event processed before this answer.
fn pending_catch_up(
    pending: Option<Timestamp>,
    lost: bool,
    newest_before: Option<Timestamp>,
    now: Timestamp,
) -> Option<Timestamp> {
    pending.or_else(|| lost.then(|| catch_up_start(newest_before, now)))
}

/// Runs the pending catch-up, if any. `false` if it failed: the start stays.
async fn catch_up(
    state: &mut State,
    now: Timestamp,
    accounts: &[AccountId],
    bank: &impl Statements,
) -> bool {
    let Some(start) = state.catch_up else {
        return true;
    };
    if accounts.is_empty() {
        eprintln!("events may have been lost; set MONO_TOKEN and MONO_ACCOUNTS to catch up");
        state.catch_up = None;
        return true;
    }
    // A catch-up that kept failing for over an hour has a start older than one call
    // reaches, and the bank would refuse every call: ask from as far back as it allows.
    // The events before that are lost.
    let from = start.max(reach(now));
    if from > start {
        eprintln!("events older than 31 days cannot be caught up");
    }
    // One statement call per followed account, under its real id: the store's key is
    // `(account, id)`, the same as for the account's events. The relay key cannot read
    // a statement: this needs the account's token. One call returns at most 500 rows;
    // past 500 rows use `statement_stream`.
    for account in accounts {
        match bank.rows_since(account, from).await {
            Ok(rows) => {
                state.store.process_rows(account, &rows);
            }
            Err(error) => {
                // The rows of the accounts before this one are kept: the store drops
                // them when the catch-up runs again.
                eprintln!("the catch-up failed: {error}");
                return false;
            }
        }
    }
    state.catch_up = None;
    true
}
// endregion

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let (Ok(api), Ok(key)) = (
        std::env::var("MONO_RELAY_API"),
        std::env::var("MONO_RELAY_KEY"),
    ) else {
        println!("set MONO_RELAY_API and MONO_RELAY_KEY (and MONO_TOKEN to catch up)");
        return Ok(());
    };
    // The spec allows one statement call a minute per token: with several accounts the
    // client waits its turn instead of failing with HTTP 429.
    let bank = match std::env::var("MONO_TOKEN") {
        Ok(token) => Some(
            Client::builder(token)
                .rate_limiter(IntervalLimiter::new(Duration::from_secs(60)))
                .build()?,
        ),
        Err(_) => None,
    };
    // The ids of the accounts and jars this program follows, from client-info: the ones
    // the key's scope lets through.
    let mut accounts: Vec<AccountId> = std::env::var("MONO_ACCOUNTS")
        .unwrap_or_default()
        .split(',')
        .filter(|id| !id.is_empty())
        .map(AccountId::new)
        .collect();
    match (&bank, accounts.is_empty()) {
        (None, _) => {
            eprintln!("without MONO_TOKEN, events that may have been lost are not caught up");
            accounts.clear();
        }
        (Some(_), true) => {
            eprintln!("MONO_TOKEN is set but MONO_ACCOUNTS is empty: a catch-up reads nothing");
        }
        (Some(_), false) => {}
    }
    run(
        &api,
        &Secret::new(key),
        &bank,
        &accounts,
        &mut State::default(),
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    const EPOCH: &str = "abcdefghijklmn23";
    const OTHER: &str = "zyxwvutsrqpo7654";

    fn cursor(epoch: &str, seq: u64) -> Cursor {
        Cursor {
            epoch: epoch.to_owned(),
            seq,
        }
    }

    fn at(seconds: i64) -> Timestamp {
        Timestamp::from_second(seconds).unwrap()
    }

    fn row(id: &str, time: i64) -> StatementItem {
        let json = monobank_testkit::fixtures::statement_item(id, time, -4200);
        serde_json::from_value(json).unwrap()
    }

    const NOW: i64 = 1_800_000_000;
    const MINUTE: i64 = 60;
    const MONTH: i64 = 31 * 24 * 3600;

    /// A bank that answers each account with its own rows and remembers what it was
    /// asked.
    #[derive(Default)]
    struct FakeBank {
        rows: Vec<(&'static str, Vec<StatementItem>)>,
        fails: bool,
        calls: std::cell::RefCell<Vec<(String, Timestamp)>>,
    }

    impl Statements for FakeBank {
        async fn rows_since(
            &self,
            account: &AccountId,
            from: Timestamp,
        ) -> Result<Vec<StatementItem>, String> {
            self.calls
                .borrow_mut()
                .push((account.as_str().to_owned(), from));
            if self.fails {
                return Err("HTTP 500".to_owned());
            }
            Ok(self
                .rows
                .iter()
                .find(|(id, _)| *id == account.as_str())
                .map(|(_, rows)| rows.clone())
                .unwrap_or_default())
        }
    }

    fn keys(store: &Store) -> Vec<(String, String)> {
        let mut keys: Vec<_> = store.seen.iter().cloned().collect();
        keys.sort();
        keys
    }

    fn key(account: &str, id: &str) -> (String, String) {
        (account.to_owned(), id.to_owned())
    }

    /// Event 4 at an hour ago was processed; the next pull answers event 7.
    fn after_four() -> State {
        let mut state = State {
            cursor: Some(cursor(EPOCH, 4)),
            ..State::default()
        };
        state
            .store
            .process(&AccountId::new("acc"), &row("four", NOW - 3600));
        state
    }

    fn seven() -> Answer {
        Answer::Event {
            cursor: cursor(EPOCH, 7),
            item: Some(Box::new((AccountId::new("acc"), row("seven", NOW - 60)))),
        }
    }

    #[tokio::test]
    async fn a_gap_is_caught_up_from_before_the_event_that_showed_it() {
        let mut state = after_four();
        let bank = FakeBank {
            // The bank answers the newest first; 5 and 6 are the lost ones.
            rows: vec![(
                "acc",
                vec![
                    row("seven", NOW - 60),
                    row("six", NOW - 600),
                    row("five", NOW - 1200),
                    row("four", NOW - 3600),
                ],
            )],
            ..FakeBank::default()
        };
        let accounts = [AccountId::new("acc")];
        let step = on_answer(&mut state, seven(), at(NOW), &accounts, &bank).await;
        assert_eq!(step, Step::Pull);
        // From 5 minutes before event 4, not before event 7 (the lost ones are older).
        assert_eq!(
            bank.calls.into_inner(),
            vec![("acc".to_owned(), at(NOW - 3600 - 5 * MINUTE))]
        );
        // Under the account's real id: the overlap with the events counts once.
        assert_eq!(
            keys(&state.store),
            vec![
                key("acc", "five"),
                key("acc", "four"),
                key("acc", "seven"),
                key("acc", "six")
            ]
        );
        assert_eq!(state.cursor, Some(cursor(EPOCH, 7)));
        assert_eq!(state.catch_up, None);
    }

    #[tokio::test]
    async fn each_followed_account_is_caught_up_under_its_own_id() {
        let mut state = after_four();
        let bank = FakeBank {
            rows: vec![
                ("acc", vec![row("five", NOW - 1200)]),
                ("jar", vec![row("five", NOW - 1100)]),
            ],
            ..FakeBank::default()
        };
        let accounts = [AccountId::new("acc"), AccountId::new("jar")];
        on_answer(&mut state, seven(), at(NOW), &accounts, &bank).await;
        let asked: Vec<String> = bank
            .calls
            .into_inner()
            .into_iter()
            .map(|(a, _)| a)
            .collect();
        assert_eq!(asked, vec!["acc".to_owned(), "jar".to_owned()]);
        assert!(state.store.seen.contains(&key("acc", "five")));
        assert!(state.store.seen.contains(&key("jar", "five")));
    }

    #[tokio::test]
    async fn a_failed_catch_up_keeps_the_cursor_and_tries_from_the_same_start() {
        let mut state = after_four();
        let failing = FakeBank {
            fails: true,
            ..FakeBank::default()
        };
        let accounts = [AccountId::new("acc")];
        let step = on_answer(&mut state, seven(), at(NOW), &accounts, &failing).await;
        assert_eq!(step, Step::Wait);
        assert_eq!(state.cursor, Some(cursor(EPOCH, 4)));
        // Event 7 comes again a minute later; event 7 is now the newest processed.
        let bank = FakeBank::default();
        let step = on_answer(&mut state, seven(), at(NOW + MINUTE), &accounts, &bank).await;
        assert_eq!(step, Step::Pull);
        assert_eq!(
            bank.calls.into_inner(),
            vec![("acc".to_owned(), at(NOW - 3600 - 5 * MINUTE))]
        );
        assert_eq!(state.cursor, Some(cursor(EPOCH, 7)));
    }

    #[tokio::test]
    async fn a_catch_up_failing_for_long_asks_from_as_far_back_as_one_call_reaches() {
        let mut state = after_four();
        state.catch_up = Some(at(NOW - MONTH - 3600));
        let bank = FakeBank::default();
        let accounts = [AccountId::new("acc")];
        let answer = Answer::Nothing(cursor(EPOCH, 4));
        assert_eq!(
            on_answer(&mut state, answer, at(NOW), &accounts, &bank).await,
            Step::Pull
        );
        assert_eq!(
            bank.calls.into_inner(),
            vec![("acc".to_owned(), at(NOW - MONTH))]
        );
        assert_eq!(state.catch_up, None);
    }

    #[tokio::test]
    async fn without_a_loss_nothing_is_asked_and_the_cursor_moves() {
        let mut state = after_four();
        let bank = FakeBank::default();
        let accounts = [AccountId::new("acc")];
        let answer = Answer::Event {
            cursor: cursor(EPOCH, 5),
            item: Some(Box::new((AccountId::new("acc"), row("five", NOW - 60)))),
        };
        assert_eq!(
            on_answer(&mut state, answer, at(NOW), &accounts, &bank).await,
            Step::Pull
        );
        assert!(bank.calls.into_inner().is_empty());
        assert_eq!(state.cursor, Some(cursor(EPOCH, 5)));
        assert!(state.store.seen.contains(&key("acc", "five")));
        // A 204 at the same point moves nothing and asks nothing.
        let bank = FakeBank::default();
        let answer = Answer::Nothing(cursor(EPOCH, 5));
        assert_eq!(
            on_answer(&mut state, answer, at(NOW), &accounts, &bank).await,
            Step::Pull
        );
        assert!(bank.calls.into_inner().is_empty());
    }

    #[tokio::test]
    async fn an_unknown_cursor_starts_again_and_catches_up() {
        let mut state = after_four();
        let bank = FakeBank::default();
        let accounts = [AccountId::new("acc")];
        let step = on_answer(&mut state, Answer::CursorUnknown, at(NOW), &accounts, &bank).await;
        assert_eq!(step, Step::Pull);
        assert_eq!(state.cursor, None);
        assert_eq!(
            bank.calls.into_inner(),
            vec![("acc".to_owned(), at(NOW - 3600 - 5 * MINUTE))]
        );
    }

    #[test]
    fn a_catch_up_starts_five_minutes_before_the_newest_event() {
        assert_eq!(
            catch_up_start(Some(at(NOW - 3600)), at(NOW)),
            at(NOW - 3600 - 5 * MINUTE)
        );
    }

    #[test]
    fn a_catch_up_reaches_back_at_most_one_call() {
        // Nothing processed yet, or the newest event is older than one call reaches.
        assert_eq!(catch_up_start(None, at(NOW)), at(NOW - MONTH));
        assert_eq!(
            catch_up_start(Some(at(NOW - 40 * 24 * 3600)), at(NOW)),
            at(NOW - MONTH)
        );
    }

    #[test]
    fn a_possible_loss_starts_a_catch_up_from_before_the_answer() {
        assert_eq!(
            pending_catch_up(None, false, Some(at(NOW - 3600)), at(NOW)),
            None
        );
        assert_eq!(
            pending_catch_up(None, true, Some(at(NOW - 3600)), at(NOW)),
            Some(at(NOW - 3600 - 5 * MINUTE))
        );
    }

    #[test]
    fn the_start_comes_from_before_the_event_that_showed_the_gap() {
        // Event 4 at t0 was processed; event 7 at t1 shows that 5 and 6 are missing.
        let mut store = Store::default();
        let account = AccountId::new("acc");
        store.process(&account, &row("four", NOW - 3600));
        let start = pending_catch_up(None, true, store.newest, at(NOW));
        store.process(&account, &row("seven", NOW - 60));
        // 5 and 6 lie between t0 and t1: the catch-up must start before t0.
        assert_eq!(start, Some(at(NOW - 3600 - 5 * MINUTE)));
    }

    #[test]
    fn a_failed_catch_up_tries_again_from_the_same_start() {
        let pending = Some(at(NOW - 3600));
        // The same event comes again (now processed, so newer), or the next is in order.
        assert_eq!(
            pending_catch_up(pending, true, Some(at(NOW - 60)), at(NOW)),
            pending
        );
        assert_eq!(
            pending_catch_up(pending, false, Some(at(NOW - 60)), at(NOW)),
            pending
        );
    }

    #[test]
    fn the_catch_up_counts_an_event_already_processed_once() {
        let mut store = Store::default();
        let account = AccountId::new("acc");
        store.process(&account, &row("seen", NOW - 3600));
        // The bank answers the newest first.
        let rows = [row("missed", NOW - 1800), row("seen", NOW - 3600)];
        assert_eq!(store.process_rows(&account, &rows), 1);
        assert_eq!(store.seen.len(), 2);
        assert_eq!(store.newest, Some(at(NOW - 1800)));
    }

    #[test]
    fn a_cursor_is_an_epoch_and_a_number() {
        assert_eq!(Cursor::parse("abcdefghijklmn23.7"), Some(cursor(EPOCH, 7)));
        assert_eq!(Cursor::parse("abcdefghijklmn23.0"), Some(cursor(EPOCH, 0)));
        let max = format!("{EPOCH}.{}", u64::MAX);
        assert_eq!(Cursor::parse(&max), Some(cursor(EPOCH, u64::MAX)));
        assert_eq!(cursor(EPOCH, 7).to_string(), "abcdefghijklmn23.7");
    }

    #[test]
    fn anything_else_is_not_a_cursor() {
        for text in [
            "",
            "abcdefghijklmn23",
            ".7",
            "abcdefghijklmn23.",
            "abcdefghijklmn23.+7",
            "abcdefghijklmn23.-1",
            "abcdefghijklmn23.7x",
            "abcdefghijklmn23.18446744073709551616", // u64::MAX + 1
            "abc.def.7",
        ] {
            assert_eq!(Cursor::parse(text), None, "{text:?}");
        }
    }

    #[test]
    fn the_next_event_or_an_empty_wait_loses_nothing() {
        let after = cursor(EPOCH, 4);
        assert!(!may_have_lost(None, &Pulled::Event(&cursor(EPOCH, 1))));
        assert!(!may_have_lost(None, &Pulled::Nothing(&cursor(EPOCH, 0))));
        assert!(!may_have_lost(
            Some(&after),
            &Pulled::Event(&cursor(EPOCH, 5))
        ));
        assert!(!may_have_lost(
            Some(&after),
            &Pulled::Nothing(&cursor(EPOCH, 4))
        ));
    }

    #[test]
    fn a_gap_a_new_epoch_or_a_204_ahead_may_be_a_loss() {
        let after = cursor(EPOCH, 4);
        // Events 5 and 6 were dropped (the mailbox overflowed).
        assert!(may_have_lost(
            Some(&after),
            &Pulled::Event(&cursor(EPOCH, 7))
        ));
        // The relay made the mailbox again: a restart, or a day without a pull.
        assert!(may_have_lost(
            Some(&after),
            &Pulled::Event(&cursor(OTHER, 1))
        ));
        assert!(may_have_lost(
            Some(&after),
            &Pulled::Nothing(&cursor(OTHER, 0))
        ));
        // Nothing to answer, yet events were issued after 4.
        assert!(may_have_lost(
            Some(&after),
            &Pulled::Nothing(&cursor(EPOCH, 6))
        ));
    }
}
