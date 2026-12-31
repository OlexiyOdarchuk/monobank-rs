//! The process's memory of reports: which were warned about, which were sent, which
//! endpoints were looked at for new fields, and how many sends this hour. One per
//! process, because a warn is given once per process. Every set is bounded: a process
//! that sees more distinct reports than [`MAX_SEEN`] stops looking, as past that point
//! the reports say more about the process than about the API (Go does the same).

use std::collections::{HashMap, HashSet};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use super::payload::Behaviour;
use super::vocab::LOOK_EVERY;

/// The bound of every set.
pub(crate) const MAX_SEEN: usize = 1024;

/// How many sends may start in one hour.
pub(crate) const HOURLY_CAP: usize = 20;

/// How often a body is read for a decode error that no place can be named for: reading a
/// large one for every answer costs more than it tells (Go's `unplacedEvery`).
const UNPLACED_EVERY: Duration = Duration::from_secs(60);

const HOUR: Duration = Duration::from_secs(3600);

/// The message of every warn record.
pub(crate) const WARN_MESSAGE: &str = "monobank: undocumented API behaviour";

/// Set once detection stops for the process: after a panic in report code, or when a
/// set is full. Relaxed: it guards nothing but itself; a report made just after another
/// thread set it does no harm.
static STOPPED: AtomicBool = AtomicBool::new(false);

static STATE: Mutex<State> = Mutex::new(State::new());

/// Every report warned about, for the tests to look at.
#[cfg(test)]
pub(crate) static NOTICED: Mutex<Vec<Behaviour>> = Mutex::new(Vec::new());

pub(crate) struct State {
    warned: Option<HashSet<String>>,
    sent: Option<HashSet<String>>,
    /// The second of the last look for new fields at each place the vocabulary does
    /// not list.
    probed: Option<HashMap<String, u64>>,
    /// When a body was last read to no avail.
    unplaced: Option<HashMap<String, Instant>>,
    window: Window,
}

impl State {
    const fn new() -> Self {
        Self {
            warned: None,
            sent: None,
            probed: None,
            unplaced: None,
            window: Window {
                start: None,
                count: 0,
            },
        }
    }
}

/// The sends started since `start`. A window lasts an hour from its first send; the next
/// send after that opens a new one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Window {
    start: Option<Instant>,
    count: usize,
}

impl Window {
    /// Whether one more send fits the window at `now`; counts it if so.
    pub(crate) fn take(&mut self, now: Instant, limit: usize) -> bool {
        let fresh = match self.start {
            None => true,
            Some(start) => self.count == 0 || now.saturating_duration_since(start) >= HOUR,
        };
        if fresh {
            self.start = Some(now);
            self.count = 0;
        }
        if self.count >= limit {
            return false;
        }
        self.count += 1;
        true
    }
}

/// The state, surviving a panic of another thread that held it.
fn lock() -> MutexGuard<'static, State> {
    STATE.lock().unwrap_or_else(PoisonError::into_inner)
}

pub(crate) fn stopped() -> bool {
    STOPPED.load(Ordering::Relaxed)
}

/// Runs `f`, the report code of one SDK call, so that nothing in it changes what the
/// call returns: a panic stops detection for the process and is logged once.
pub(crate) fn guard(f: impl FnOnce()) {
    if stopped() {
        return;
    }
    if catch_unwind(AssertUnwindSafe(f)).is_err() && !STOPPED.swap(true, Ordering::Relaxed) {
        tracing::warn!(
            target: "monobank::report",
            stopped = "internal error in the report code",
            "{WARN_MESSAGE}"
        );
    }
}

/// Adds `key` to a bounded set; `None` when the set is full (detection stops), else
/// whether it was new.
fn insert(set: &mut Option<HashSet<String>>, key: String) -> Option<bool> {
    let set = set.get_or_insert_with(HashSet::new);
    if set.contains(&key) {
        return Some(false);
    }
    if set.len() >= MAX_SEEN {
        return None;
    }
    set.insert(key);
    Some(true)
}

fn stop_full() {
    if !STOPPED.swap(true, Ordering::Relaxed) {
        tracing::warn!(
            target: "monobank::report",
            stopped = "this process has seen 1024 distinct reports; the SDK stops looking for more until it restarts",
            "{WARN_MESSAGE}"
        );
    }
}

/// What a report is known by: its signature and the shown value.
fn key(report: &Behaviour) -> String {
    format!("{}\0{}", report.signature(), report.value)
}

/// Whether `report` was given already; a draft will do.
pub(crate) fn known(report: &Behaviour) -> bool {
    lock()
        .warned
        .as_ref()
        .is_some_and(|set| set.contains(&key(report)))
}

/// Gives the warn for `report` once per process: once per signature and shown value, so
/// that two unknown values of the same class and length, which share a signature, are
/// each named once. Then, with `autoreport`, the report may be sent. Returns whether it
/// was new.
pub(crate) fn notice(report: &Behaviour) -> bool {
    if stopped() {
        return false;
    }
    let key = key(report);
    let new = insert(&mut lock().warned, key);
    match new {
        None => {
            stop_full();
            false
        }
        Some(false) => false,
        Some(true) => {
            #[cfg(feature = "autoreport")]
            let sending = super::send::held(report, super::send::Build::current())
                .map_or(super::payload::Sending::On, super::payload::Sending::Held);
            #[cfg(not(feature = "autoreport"))]
            let sending = super::payload::Sending::Off;
            tracing::warn!(
                target: "monobank::report",
                kind = report.kind.as_str(),
                r#where = report.place.as_str(),
                "{WARN_MESSAGE}: {}",
                report.warn(sending)
            );
            #[cfg(test)]
            NOTICED
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(report.clone());
            #[cfg(feature = "autoreport")]
            if sending == super::payload::Sending::On {
                super::send::send(report);
            }
            true
        }
    }
}

/// Whether a body of `key` was read at `now` less than a minute ago to no avail.
pub(crate) fn unplaced_lately(key: &str, now: Instant) -> bool {
    lock()
        .unplaced
        .as_ref()
        .and_then(|at| at.get(key))
        .is_some_and(|at| now.saturating_duration_since(*at) < UNPLACED_EVERY)
}

/// Notes that a body of `key`, read at `now`, named no place. When the map is full, the
/// bodies are read each time.
pub(crate) fn unplaced(key: &str, now: Instant) {
    let mut state = lock();
    let at = state.unplaced.get_or_insert_with(HashMap::new);
    if at.len() < MAX_SEEN || at.contains_key(key) {
        at.insert(key.to_owned(), now);
    }
}

/// Whether the endpoint or webhook `place` is looked at for new fields now, `now`
/// seconds into the process: the first time, and again [`LOOK_EVERY`] after the last
/// look, as it costs one more read of the body.
pub(crate) fn first_look(place: &str, now: u64) -> bool {
    if stopped() {
        return false;
    }
    let mut state = lock();
    let probed = state.probed.get_or_insert_with(HashMap::new);
    if let Some(last) = probed.get_mut(place) {
        let due = now.saturating_sub(*last) >= LOOK_EVERY;
        if due {
            *last = now;
        }
        return due;
    }
    if probed.len() >= MAX_SEEN {
        return false;
    }
    probed.insert(place.to_owned(), now);
    true
}

/// Gives a look of [`first_look`] back: the next one is due at once.
pub(crate) fn give_back_look(place: &str) {
    if let Some(probed) = lock().probed.as_mut() {
        probed.remove(place);
    }
}

/// Whether a send of the report with `signature` may start at `now`: not sent before in
/// this process, the set not full, the hourly cap not reached. If so, it is counted.
#[cfg_attr(not(feature = "autoreport"), allow(dead_code, reason = "the sender's"))]
pub(crate) fn start_send(signature: &str, now: Instant) -> bool {
    let mut state = lock();
    let sent = state.sent.get_or_insert_with(HashSet::new);
    if sent.contains(signature) || sent.len() >= MAX_SEEN {
        return false;
    }
    if !state.window.take(now, HOURLY_CAP) {
        return false;
    }
    state
        .sent
        .get_or_insert_with(HashSet::new)
        .insert(signature.to_owned());
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_window_allows_twenty_an_hour() {
        let start = Instant::now();
        let mut window = Window {
            start: None,
            count: 0,
        };
        for _ in 0..HOURLY_CAP {
            assert!(window.take(start, HOURLY_CAP));
        }
        assert!(!window.take(start + Duration::from_secs(3599), HOURLY_CAP));
        assert!(window.take(start + HOUR, HOURLY_CAP));
        assert_eq!(HOURLY_CAP, 20);
    }

    #[test]
    fn a_body_without_a_place_is_read_again_after_a_minute() {
        let start = Instant::now();
        assert!(!unplaced_lately("state:a", start));
        unplaced("state:a", start);
        assert!(unplaced_lately("state:a", start));
        assert!(unplaced_lately("state:a", start + Duration::from_secs(59)));
        assert!(!unplaced_lately("state:a", start + Duration::from_secs(60)));
        assert!(!unplaced_lately("state:b", start));
    }

    #[test]
    fn an_unlisted_place_is_looked_at_again_an_hour_after_the_last_look() {
        let look = |now| first_look("state:unlisted", now);
        assert!(look(5));
        assert!(!look(3604));
        assert!(look(3605));
        assert!(!look(3606));
    }

    #[test]
    fn a_bounded_set_says_when_it_is_full() {
        let mut set = None;
        for at in 0..MAX_SEEN {
            assert_eq!(insert(&mut set, at.to_string()), Some(true));
        }
        assert_eq!(insert(&mut set, "0".to_owned()), Some(false));
        assert_eq!(insert(&mut set, "new".to_owned()), None);
    }
}
