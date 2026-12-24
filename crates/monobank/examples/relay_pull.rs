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

use monobank::Secret;
use monobank::personal::webhook::{HeaderMap, Receiver, WebhookEvent};
use monobank::personal::{AccountId, Client, StatementItem, Timestamp};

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

const CURSOR_HEADER: &str = "x-mono-relay-cursor";

async fn run(
    api: &str,
    key: &Secret,
    bank: Option<&Client>,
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
        match (status, cursor) {
            (200, Some(cursor)) => {
                let lost = may_have_lost(state.cursor.as_ref(), &Pulled::Event(&cursor));
                // Before the event is handled: what was missed is older than it.
                let newest = state.store.newest;
                state.catch_up = pending_catch_up(state.catch_up, lost, newest, Timestamp::now());
                let headers: HeaderMap = answer.headers().clone();
                let Ok(body) = answer.bytes().await else {
                    continue; // the connection broke off: the event comes again
                };
                let handled = receiver
                    .handle(&headers, &body, |event: WebhookEvent| {
                        if let Some(event) = event.as_statement_item() {
                            state.store.process(&event.account, &event.statement_item);
                        }
                        async { Ok::<_, std::convert::Infallible>(()) }
                    })
                    .await;
                if let Err(error) = handled {
                    if error.status().is_server_error() {
                        // The bank's key could not be fetched, or your store failed:
                        // the event stays in the mailbox, so pull it again later.
                        tokio::time::sleep(Duration::from_secs(5)).await;
                        continue;
                    }
                    // A 4xx: the event will never pass (not the bank's signature). Skip it.
                    eprintln!("an event was refused: {error}");
                }
                if !finish_catch_up(bank, accounts, state).await {
                    tokio::time::sleep(Duration::from_secs(60)).await;
                    continue; // the start is kept: the next try asks from the same point
                }
                // Only now: the event and anything missed before it are processed.
                state.cursor = Some(cursor);
            }
            (204, Some(cursor)) => {
                let lost = may_have_lost(state.cursor.as_ref(), &Pulled::Nothing(&cursor));
                let newest = state.store.newest;
                state.catch_up = pending_catch_up(state.catch_up, lost, newest, Timestamp::now());
                if !finish_catch_up(bank, accounts, state).await {
                    tokio::time::sleep(Duration::from_secs(60)).await;
                    continue;
                }
                state.cursor = Some(cursor);
            }
            // "the cursor is ahead of the relay": it no longer knows this cursor (a
            // stored one from before a restore, say). Start again from its oldest event,
            // and catch up from the newest event processed.
            (400, _) => {
                state.cursor = None;
                let newest = state.store.newest;
                state.catch_up = pending_catch_up(state.catch_up, true, newest, Timestamp::now());
            }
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
            }
        }
    }
}
// endregion

// region: catch_up
/// Where a catch-up starts: a little before the newest event processed before the loss
/// was seen, and no further back than one statement call reaches (31 days and 1 hour).
fn catch_up_start(newest: Option<Timestamp>, now: Timestamp) -> Timestamp {
    // 31 days, an hour inside the bank's limit, so the clocks may differ a little.
    let reach = now - jiff::SignedDuration::from_hours(31 * 24);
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
async fn finish_catch_up(bank: Option<&Client>, accounts: &[AccountId], state: &mut State) -> bool {
    let Some(from) = state.catch_up else {
        return true;
    };
    let Some(bank) = bank else {
        eprintln!("events may have been lost; set MONO_TOKEN to catch up");
        state.catch_up = None;
        return true;
    };
    // One statement call per followed account, under its real id: the store's key is
    // `(account, id)`, the same as for the account's events. The relay key cannot read
    // a statement: this needs the account's token. One call returns at most 500 rows;
    // past 500 rows use `statement_stream`.
    for account in accounts {
        match bank.statement(account, from, None).await {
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
    let bank = std::env::var("MONO_TOKEN").ok().map(Client::new);
    // The ids of the accounts and jars this program follows, from client-info: the ones
    // the key's scope lets through.
    let accounts: Vec<AccountId> = std::env::var("MONO_ACCOUNTS")
        .unwrap_or_default()
        .split(',')
        .filter(|id| !id.is_empty())
        .map(AccountId::new)
        .collect();
    run(
        &api,
        &Secret::new(key),
        bank.as_ref(),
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
