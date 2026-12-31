//! Mailboxes of the pull endpoint, `GET /relay/v1/events/next` (#169): one per relay
//! key, holding the events its scope lets through until the device acknowledges them
//! with its next cursor. In memory only. The state machine here takes the time as an
//! input and does no I/O; the waiting is in the API.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use tokio::sync::Notify;
use tokio::time::Instant;

use super::api::KeyId;
use super::notice::{Notice, Notices};
use super::registry::valid_target_id;
use super::{Forward, MAX_QUEUED};

/// The longest long poll a pull may ask for, in seconds.
pub(crate) const MAX_WAIT: u64 = 25;
/// How long a mailbox is kept without a pull.
pub(crate) const MAILBOX_IDLE: Duration = Duration::from_secs(24 * 60 * 60);
/// How many bytes of event bodies all mailboxes hold together by default, each body
/// counted once however many mailboxes hold it.
pub(crate) const DEFAULT_MAILBOX_BYTES: usize = 64 << 20;

/// A position in a mailbox: `<epoch>.<seq>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Cursor {
    epoch: String,
    seq: u64,
}

impl Cursor {
    /// Reads a cursor: 16 characters of `[a-z2-7]`, a dot, a decimal `u64` with no sign
    /// and no leading zeros.
    pub(crate) fn parse(text: &str) -> Option<Self> {
        let (epoch, seq) = text.split_once('.')?;
        if !valid_target_id(epoch)
            || seq.is_empty()
            || !seq.bytes().all(|c| c.is_ascii_digit())
            || (seq.len() > 1 && seq.starts_with('0'))
        {
            return None;
        }
        Some(Self {
            epoch: epoch.to_owned(),
            seq: seq.parse().ok()?,
        })
    }

    #[cfg(test)]
    fn new(epoch: &str, seq: u64) -> Self {
        Self {
            epoch: epoch.to_owned(),
            seq,
        }
    }
}

impl fmt::Display for Cursor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}", self.epoch, self.seq)
    }
}

/// What one look at a mailbox found.
pub(crate) enum Step {
    /// The next event; it stays in the mailbox until a later cursor acknowledges it.
    Event(Cursor, Arc<Forward>),
    /// Nothing to answer: the cursor acknowledges everything issued so far.
    Empty(Cursor),
    /// The cursor's sequence number is above the last one the mailbox issued.
    Ahead,
    /// The mailbox is gone: its key was revoked or expired.
    Gone,
    /// The relay is shutting down.
    Stopped,
}

// No body in `Debug`: it is the account's personal data.
impl fmt::Debug for Step {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Event(cursor, _) => f.debug_tuple("Event").field(cursor).finish_non_exhaustive(),
            Self::Empty(cursor) => f.debug_tuple("Empty").field(cursor).finish(),
            Self::Ahead => f.write_str("Ahead"),
            Self::Gone => f.write_str("Gone"),
            Self::Stopped => f.write_str("Stopped"),
        }
    }
}

struct Mailbox {
    epoch: String,
    /// The last sequence number issued; 0 before the first.
    last: u64,
    events: VecDeque<(u64, Arc<Forward>)>,
    /// The bytes of the bodies in `events`, each counted in full: what the byte cap
    /// compares mailboxes by. Kept as events come and go, so the cap does not add them
    /// up again under the lock.
    bytes: usize,
    last_pull: Instant,
    /// A pull is in progress: another one is refused.
    busy: bool,
    dropped: u64,
    notify: Arc<Notify>,
}

impl Mailbox {
    fn push_back(&mut self, seq: u64, forward: Arc<Forward>) {
        self.bytes += forward.body.len();
        self.events.push_back((seq, forward));
    }

    fn pop_front(&mut self) -> Option<(u64, Arc<Forward>)> {
        let oldest = self.events.pop_front()?;
        self.bytes = self.bytes.saturating_sub(oldest.1.body.len());
        Some(oldest)
    }
}

/// Why a pull could not begin.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum NoTurn {
    /// Another pull of the key is in progress.
    Busy,
    /// The relay is shutting down.
    Stopped,
    /// A new mailbox needed an epoch and none could be made.
    NoEpoch,
}

fn idle_notices(idle: Vec<(KeyId, u64)>) -> impl Iterator<Item = Notice> {
    idle.into_iter()
        .map(|(key, lost)| dropped(key, lost, "the mailbox had no pull for a day"))
}

fn dropped(key: KeyId, dropped: u64, why: &'static str) -> Notice {
    Notice::Mailbox { key, dropped, why }
}

#[derive(Default)]
struct Boxes {
    boxes: HashMap<KeyId, Mailbox>,
    /// How many mailbox entries hold each body (by the address of its `Forward`), and
    /// its length: a body counts once toward `total`.
    bodies: HashMap<usize, (usize, usize)>,
    total: usize,
    stopped: bool,
}

impl Boxes {
    fn hold(&mut self, forward: &Arc<Forward>) {
        let entry = self
            .bodies
            .entry(Arc::as_ptr(forward) as usize)
            .or_insert((0, forward.body.len()));
        if entry.0 == 0 {
            self.total += entry.1;
        }
        entry.0 += 1;
    }

    fn release(&mut self, forward: &Arc<Forward>) {
        let key = Arc::as_ptr(forward) as usize;
        if let Some(entry) = self.bodies.get_mut(&key) {
            entry.0 = entry.0.saturating_sub(1);
            if entry.0 == 0 {
                self.total = self.total.saturating_sub(entry.1);
                self.bodies.remove(&key);
            }
        }
    }

    fn remove_box(&mut self, key: &KeyId) -> Option<Mailbox> {
        let mailbox = self.boxes.remove(key)?;
        for (_, forward) in &mailbox.events {
            self.release(forward);
        }
        Some(mailbox)
    }

    /// Removes the mailboxes not pulled from for [`MAILBOX_IDLE`] and with no pull in
    /// progress. Returns how many events each held, for the `warn` after the lock.
    fn tidy(&mut self, now: Instant) -> Vec<(KeyId, u64)> {
        let idle: Vec<KeyId> = self
            .boxes
            .iter()
            .filter(|(_, m)| !m.busy && now.saturating_duration_since(m.last_pull) >= MAILBOX_IDLE)
            .map(|(key, _)| key.clone())
            .collect();
        let mut lost = Vec::new();
        for key in idle {
            if let Some(mailbox) = self.remove_box(&key) {
                lost.push((key, u64::try_from(mailbox.events.len()).unwrap_or(u64::MAX)));
            }
        }
        lost
    }

    /// Drops the oldest events of the mailbox holding the most bytes (of equal ones, the
    /// first by key id) until all of them hold at most `cap`. Returns how many each
    /// mailbox lost, by key id.
    fn enforce(&mut self, cap: usize) -> BTreeMap<KeyId, u64> {
        let mut lost: BTreeMap<KeyId, u64> = BTreeMap::new();
        while self.total > cap {
            let Some(key) = self
                .boxes
                .iter()
                .filter(|(_, m)| !m.events.is_empty())
                .max_by(|(a_key, a), (b_key, b)| {
                    a.bytes.cmp(&b.bytes).then_with(|| b_key.cmp(a_key))
                })
                .map(|(key, _)| key.clone())
            else {
                break;
            };
            let Some(oldest) = self.boxes.get_mut(&key).and_then(|m| {
                m.dropped += 1;
                m.pop_front()
            }) else {
                break;
            };
            *lost.entry(key).or_default() += 1;
            self.release(&oldest.1);
        }
        lost
    }
}

/// The mailboxes of a relay.
pub(crate) struct Mailboxes {
    state: Arc<Mutex<Boxes>>,
    cap: usize,
    /// Events per mailbox: [`MAX_QUEUED`], smaller only in tests.
    queue: usize,
}

impl fmt::Debug for Mailboxes {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Mailboxes")
            .field("cap", &self.cap)
            .finish_non_exhaustive()
    }
}

fn lock(state: &Mutex<Boxes>) -> MutexGuard<'_, Boxes> {
    state.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Default for Mailboxes {
    fn default() -> Self {
        Self::new(DEFAULT_MAILBOX_BYTES)
    }
}

impl Mailboxes {
    pub(crate) fn new(cap: usize) -> Self {
        Self {
            state: Arc::new(Mutex::new(Boxes::default())),
            cap,
            queue: MAX_QUEUED,
        }
    }

    #[cfg(test)]
    fn with_queue(cap: usize, queue: usize) -> Self {
        Self {
            queue,
            ..Self::new(cap)
        }
    }

    #[cfg(test)]
    fn any(&self) -> bool {
        !lock(&self.state).boxes.is_empty()
    }

    /// The keys that have a mailbox.
    pub(crate) fn keys(&self) -> Vec<KeyId> {
        lock(&self.state).boxes.keys().cloned().collect()
    }

    /// Puts `forward` in the mailboxes of `keys` (those that have one), dropping the
    /// oldest past [`MAX_QUEUED`] and past the byte cap, and wakes their pulls. Returns
    /// whether a mailbox got it; `notices` gets what was dropped.
    pub(crate) fn push(
        &self,
        keys: &[KeyId],
        forward: &Arc<Forward>,
        now: Instant,
        notices: &mut Notices,
    ) -> bool {
        let mut state = lock(&self.state);
        if state.stopped {
            return false;
        }
        let idle = state.tidy(now);
        let mut woken = Vec::new();
        let mut full = Vec::new();
        for key in keys {
            let Some(mailbox) = state.boxes.get_mut(key) else {
                continue;
            };
            mailbox.last += 1;
            mailbox.push_back(mailbox.last, Arc::clone(forward));
            woken.push(Arc::clone(&mailbox.notify));
            let over = (mailbox.events.len() > self.queue)
                .then(|| mailbox.pop_front())
                .flatten();
            if over.is_some() {
                mailbox.dropped += 1;
                full.push(key.clone());
            }
            state.hold(forward);
            if let Some((_, old)) = over {
                state.release(&old);
            }
        }
        let capped = state.enforce(self.cap);
        drop(state);
        notices.add(idle_notices(idle));
        notices.add(
            full.into_iter()
                .map(|key| dropped(key, 1, "the mailbox holds 1024 events")),
        );
        notices.add(
            capped
                .into_iter()
                .map(|(key, lost)| dropped(key, lost, "the mailboxes reached max_pull_bytes")),
        );
        let stored = !woken.is_empty();
        for notify in woken {
            notify.notify_one();
        }
        stored
    }

    /// Starts a pull of `key`, making its mailbox if it has none, with the epoch
    /// `epoch` makes (a new random one; called only then).
    pub(crate) fn begin(
        &self,
        key: &KeyId,
        now: Instant,
        epoch: impl FnOnce() -> Option<String>,
    ) -> Result<PullTurn, NoTurn> {
        let mut state = lock(&self.state);
        if state.stopped {
            return Err(NoTurn::Stopped);
        }
        let idle = state.tidy(now);
        if !idle.is_empty() {
            drop(state);
            idle_notices(idle).for_each(Notice::write);
            state = lock(&self.state);
            if state.stopped {
                return Err(NoTurn::Stopped);
            }
        }
        if !state.boxes.contains_key(key) {
            let epoch = epoch().ok_or(NoTurn::NoEpoch)?;
            state.boxes.insert(
                key.clone(),
                Mailbox {
                    epoch,
                    last: 0,
                    events: VecDeque::new(),
                    bytes: 0,
                    last_pull: now,
                    busy: false,
                    dropped: 0,
                    notify: Arc::new(Notify::new()),
                },
            );
        }
        let Some(mailbox) = state.boxes.get_mut(key) else {
            return Err(NoTurn::NoEpoch);
        };
        if mailbox.busy {
            return Err(NoTurn::Busy);
        }
        mailbox.busy = true;
        mailbox.last_pull = now;
        Ok(PullTurn {
            state: Arc::clone(&self.state),
            key: key.clone(),
            epoch: mailbox.epoch.clone(),
            notify: Arc::clone(&mailbox.notify),
        })
    }

    /// Wakes the pull of `key`, if one waits, so that it looks at the key again.
    pub(crate) fn wake(&self, key: &KeyId) {
        let notify = lock(&self.state)
            .boxes
            .get(key)
            .map(|mailbox| Arc::clone(&mailbox.notify));
        if let Some(notify) = notify {
            notify.notify_one();
        }
    }

    /// Removes the mailbox of a key revoked or expired, waking its pull.
    #[must_use = "the warning is written once the locks of deliveries are free"]
    pub(crate) fn forget(&self, key: &KeyId) -> Option<Notice> {
        let mailbox = lock(&self.state).remove_box(key)?;
        mailbox.notify.notify_one();
        Some(dropped(
            key.clone(),
            u64::try_from(mailbox.events.len()).unwrap_or(u64::MAX),
            "the key was revoked or expired",
        ))
    }

    /// Whether [`stop`](Self::stop) was called.
    pub(crate) fn is_stopped(&self) -> bool {
        lock(&self.state).stopped
    }

    /// Stops every mailbox for good, waking their pulls. Returns how many events they
    /// held, all lost.
    pub(crate) fn stop(&self) -> usize {
        let mut state = lock(&self.state);
        state.stopped = true;
        let keys: Vec<KeyId> = state.boxes.keys().cloned().collect();
        let mut lost = 0;
        let mut woken = Vec::new();
        for key in keys {
            if let Some(mailbox) = state.remove_box(&key) {
                lost += mailbox.events.len();
                woken.push(mailbox.notify);
            }
        }
        drop(state);
        for notify in woken {
            notify.notify_one();
        }
        lost
    }

    #[cfg(test)]
    fn total(&self) -> usize {
        lock(&self.state).total
    }

    /// Whether a pull of `key` is in progress.
    #[cfg(test)]
    pub(crate) fn is_pulling(&self, key: &KeyId) -> bool {
        lock(&self.state).boxes.get(key).is_some_and(|m| m.busy)
    }

    #[cfg(test)]
    fn dropped(&self, key: &KeyId) -> u64 {
        lock(&self.state).boxes.get(key).map_or(0, |m| m.dropped)
    }
}

/// A pull in progress: the key's place, given back when it is dropped.
pub(crate) struct PullTurn {
    state: Arc<Mutex<Boxes>>,
    key: KeyId,
    /// The mailbox this pull began on: another one of the same key (after a removal)
    /// is not this pull's.
    epoch: String,
    notify: Arc<Notify>,
}

impl fmt::Debug for PullTurn {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PullTurn")
            .field("key", &self.key)
            .finish_non_exhaustive()
    }
}

impl PullTurn {
    /// Acknowledges what `after` covers, then finds the next event `passes` lets
    /// through; the others are dropped, as the key's scope no longer lets them pass.
    /// The same cursor may be given again.
    pub(crate) fn step(
        &self,
        after: Option<&Cursor>,
        now: Instant,
        passes: impl Fn(&Forward) -> bool,
    ) -> Step {
        let mut state = lock(&self.state);
        if state.stopped {
            return Step::Stopped;
        }
        let Boxes { boxes, .. } = &mut *state;
        let Some(mailbox) = boxes.get_mut(&self.key).filter(|m| m.epoch == self.epoch) else {
            return Step::Gone;
        };
        mailbox.last_pull = now;
        let mut released = Vec::new();
        if let Some(after) = after.filter(|after| after.epoch == mailbox.epoch) {
            if after.seq > mailbox.last {
                return Step::Ahead;
            }
            while mailbox
                .events
                .front()
                .is_some_and(|(seq, _)| *seq <= after.seq)
            {
                if let Some((_, forward)) = mailbox.pop_front() {
                    released.push(forward);
                }
            }
        }
        let mut found = None;
        let mut skipped = 0;
        while let Some((seq, forward)) = mailbox.events.front() {
            if passes(forward) {
                found = Some((*seq, Arc::clone(forward)));
                break;
            }
            mailbox.dropped += 1;
            skipped += 1;
            if let Some((_, forward)) = mailbox.pop_front() {
                released.push(forward);
            }
        }
        let epoch = mailbox.epoch.clone();
        let last = mailbox.last;
        for forward in &released {
            state.release(forward);
        }
        drop(state);
        dropped(
            self.key.clone(),
            skipped,
            "the key's scope no longer lets them through",
        )
        .write();
        match found {
            Some((seq, forward)) => Step::Event(Cursor { epoch, seq }, forward),
            None => Step::Empty(Cursor { epoch, seq: last }),
        }
    }

    /// Woken by a new event, the mailbox's removal or the relay's stop.
    pub(crate) fn notify(&self) -> Arc<Notify> {
        Arc::clone(&self.notify)
    }
}

impl Drop for PullTurn {
    fn drop(&mut self) {
        let mut state = lock(&self.state);
        if let Some(mailbox) = state
            .boxes
            .get_mut(&self.key)
            .filter(|m| m.epoch == self.epoch)
        {
            mailbox.busy = false;
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

    use http::HeaderValue;

    use super::*;

    const E1: &str = "aaaaaaaaaaaaaaaa";
    const E2: &str = "bbbbbbbbbbbbbbbb";

    fn key(n: u8) -> KeyId {
        KeyId::parse(&format!(
            "abcdefgh{}{}",
            char::from(b'a' + n / 26),
            char::from(b'a' + n % 26)
        ))
        .unwrap()
    }

    fn event(body: &str) -> Arc<Forward> {
        Arc::new(Forward {
            body: body.as_bytes().to_vec(),
            x_sign: HeaderValue::from_static("c2lnbg=="),
            x_key_id: None,
            hops: 1,
        })
    }

    fn body(step: &Step) -> String {
        match step {
            Step::Event(_, forward) => String::from_utf8(forward.body.clone()).unwrap(),
            other => panic!("not an event: {other:?}"),
        }
    }

    fn cursor(step: &Step) -> String {
        match step {
            Step::Event(cursor, _) | Step::Empty(cursor) => cursor.to_string(),
            other => panic!("no cursor: {other:?}"),
        }
    }

    fn all(_: &Forward) -> bool {
        true
    }

    #[test]
    fn cursors_have_the_wire_grammar() {
        assert_eq!(
            Cursor::parse("aaaaaaaaaaaaaaaa.0"),
            Some(Cursor::new(E1, 0))
        );
        assert_eq!(
            Cursor::parse("abcdefgh23456723.18446744073709551615"),
            Some(Cursor::new("abcdefgh23456723", u64::MAX))
        );
        for bad in [
            "",
            ".",
            "aaaaaaaaaaaaaaaa",
            "aaaaaaaaaaaaaaaa.",
            "aaaaaaaaaaaaaaaa.01",
            "aaaaaaaaaaaaaaaa.+1",
            "aaaaaaaaaaaaaaaa.-1",
            "aaaaaaaaaaaaaaaa.1.2",
            "aaaaaaaaaaaaaaaa.18446744073709551616",
            "AAAAAAAAAAAAAAAA.1",
            "aaaaaaaaaaaaaaa1.1",
            "aaaaaaaaaaaaaaa.1",
            "aaaaaaaaaaaaaaaaa.1",
            "aaaaaaaaaaaaaaaa. 1",
        ] {
            assert_eq!(Cursor::parse(bad), None, "{bad:?}");
        }
        assert_eq!(Cursor::new(E1, 7).to_string(), "aaaaaaaaaaaaaaaa.7");
    }

    #[test]
    fn a_mailbox_starts_at_the_first_pull_and_keeps_an_event_until_a_later_cursor() {
        let boxes = Mailboxes::new(DEFAULT_MAILBOX_BYTES);
        let now = Instant::now();
        boxes.push(&[key(1)], &event("before"), now, &mut Notices::default());
        let turn = boxes.begin(&key(1), now, || Some(E1.to_owned())).unwrap();
        let step = turn.step(None, now, all);
        assert_eq!(
            cursor(&step),
            "aaaaaaaaaaaaaaaa.0",
            "nothing from before the first pull"
        );
        drop(turn);
        boxes.push(&[key(1)], &event("one"), now, &mut Notices::default());
        boxes.push(&[key(1)], &event("two"), now, &mut Notices::default());
        let turn = boxes.begin(&key(1), now, || unreachable!()).unwrap();
        let first = turn.step(None, now, all);
        assert_eq!(
            (body(&first), cursor(&first)),
            ("one".into(), format!("{E1}.1"))
        );
        // At least once: the same event until a cursor acknowledges it.
        assert_eq!(body(&turn.step(None, now, all)), "one");
        assert_eq!(body(&turn.step(Some(&Cursor::new(E1, 0)), now, all)), "one");
        let second = turn.step(Some(&Cursor::new(E1, 1)), now, all);
        assert_eq!(
            (body(&second), cursor(&second)),
            ("two".into(), format!("{E1}.2"))
        );
        let empty = turn.step(Some(&Cursor::new(E1, 2)), now, all);
        assert!(matches!(empty, Step::Empty(_)));
        assert_eq!(cursor(&empty), format!("{E1}.2"), "acknowledges all issued");
        assert!(matches!(
            turn.step(Some(&Cursor::new(E1, 3)), now, all),
            Step::Ahead
        ));
        assert_eq!(boxes.total(), 0, "acknowledged bodies are let go");
    }

    #[test]
    fn another_epoch_acknowledges_nothing_and_starts_at_the_oldest() {
        let boxes = Mailboxes::new(DEFAULT_MAILBOX_BYTES);
        let now = Instant::now();
        drop(boxes.begin(&key(1), now, || Some(E1.to_owned())));
        boxes.push(&[key(1)], &event("one"), now, &mut Notices::default());
        let turn = boxes.begin(&key(1), now, || unreachable!()).unwrap();
        let step = turn.step(Some(&Cursor::new(E2, 99)), now, all);
        assert_eq!(
            (body(&step), cursor(&step)),
            ("one".into(), format!("{E1}.1"))
        );
    }

    #[test]
    fn one_pull_at_a_time_per_key() {
        let boxes = Mailboxes::new(DEFAULT_MAILBOX_BYTES);
        let now = Instant::now();
        let turn = boxes.begin(&key(1), now, || Some(E1.to_owned())).unwrap();
        assert_eq!(
            boxes.begin(&key(1), now, || Some(E2.to_owned())).err(),
            Some(NoTurn::Busy)
        );
        assert_eq!(
            boxes.begin(&key(3), now, || None).err(),
            Some(NoTurn::NoEpoch),
            "a new mailbox needs an epoch"
        );
        assert!(
            boxes.begin(&key(2), now, || Some(E2.to_owned())).is_ok(),
            "another key"
        );
        drop(turn);
        assert!(boxes.begin(&key(1), now, || Some(E2.to_owned())).is_ok());
    }

    #[test]
    fn past_1024_the_oldest_is_dropped_and_the_gap_shows_it() {
        let boxes = Mailboxes::new(DEFAULT_MAILBOX_BYTES);
        let now = Instant::now();
        drop(boxes.begin(&key(1), now, || Some(E1.to_owned())));
        for n in 1..=MAX_QUEUED + 2 {
            boxes.push(
                &[key(1)],
                &event(&n.to_string()),
                now,
                &mut Notices::default(),
            );
        }
        assert_eq!(boxes.dropped(&key(1)), 2);
        let turn = boxes.begin(&key(1), now, || unreachable!()).unwrap();
        let step = turn.step(Some(&Cursor::new(E1, 0)), now, all);
        assert_eq!(
            (body(&step), cursor(&step)),
            ("3".into(), format!("{E1}.3"))
        );
    }

    #[test]
    fn a_body_counts_once_and_the_largest_mailbox_loses_its_oldest_at_the_cap() {
        let boxes = Mailboxes::new(10);
        let now = Instant::now();
        for n in 1..=2 {
            drop(boxes.begin(&key(n), now, || {
                Some(if n == 1 { E1 } else { E2 }.to_owned())
            }));
        }
        let shared = event("abcd");
        boxes.push(&[key(1), key(2)], &shared, now, &mut Notices::default());
        assert_eq!(boxes.total(), 4, "one body in two mailboxes counts once");
        boxes.push(&[key(1)], &event("efgh"), now, &mut Notices::default());
        assert_eq!(boxes.total(), 8);
        // 11 bytes: key 1 holds 8, the most, and loses the shared body, which frees
        // nothing as key 2 holds it too; then key 2 holds the most (7) and loses it.
        boxes.push(&[key(2)], &event("ijk"), now, &mut Notices::default());
        assert_eq!(boxes.dropped(&key(1)), 1);
        assert_eq!(boxes.dropped(&key(2)), 1);
        assert_eq!(boxes.total(), 7, "efgh and ijk");
        let turn = boxes.begin(&key(1), now, || unreachable!()).unwrap();
        assert_eq!(body(&turn.step(None, now, all)), "efgh");
    }

    /// A map's own order would pick at random; many runs, as each map has its own seed.
    #[test]
    fn of_equally_large_mailboxes_the_first_key_loses_first() {
        for _ in 0..32 {
            let boxes = Mailboxes::new(12);
            let now = Instant::now();
            for n in [3, 1, 2] {
                drop(boxes.begin(&key(n), now, || Some(E1.to_owned())));
                boxes.push(&[key(n)], &event("abcd"), now, &mut Notices::default());
            }
            drop(boxes.begin(&key(0), now, || Some(E2.to_owned())));
            // One byte over the cap: one of the three large mailboxes makes room.
            boxes.push(&[key(0)], &event("x"), now, &mut Notices::default());
            assert_eq!([0, 1, 2, 3].map(|n| boxes.dropped(&key(n))), [0, 1, 0, 0]);
            // Four bytes more: the next in order.
            boxes.push(&[key(0)], &event("yzw"), now, &mut Notices::default());
            boxes.push(&[key(1)], &event("v"), now, &mut Notices::default());
            assert_eq!([0, 1, 2, 3].map(|n| boxes.dropped(&key(n))), [1, 1, 0, 0]);
        }
    }

    #[test]
    fn events_the_scope_no_longer_passes_are_dropped_at_the_pull() {
        let boxes = Mailboxes::new(DEFAULT_MAILBOX_BYTES);
        let now = Instant::now();
        drop(boxes.begin(&key(1), now, || Some(E1.to_owned())));
        boxes.push(&[key(1)], &event("no"), now, &mut Notices::default());
        boxes.push(&[key(1)], &event("yes"), now, &mut Notices::default());
        let turn = boxes.begin(&key(1), now, || unreachable!()).unwrap();
        let step = turn.step(None, now, |forward| forward.body == b"yes");
        assert_eq!(
            (body(&step), cursor(&step)),
            ("yes".into(), format!("{E1}.2"))
        );
        assert_eq!(boxes.dropped(&key(1)), 1);
    }

    #[test]
    fn a_mailbox_not_pulled_for_a_day_is_removed_and_made_again_with_a_new_epoch() {
        let boxes = Mailboxes::new(DEFAULT_MAILBOX_BYTES);
        let now = Instant::now();
        drop(boxes.begin(&key(1), now, || Some(E1.to_owned())));
        boxes.push(&[key(1)], &event("one"), now, &mut Notices::default());
        let later = now + MAILBOX_IDLE - Duration::from_secs(1);
        drop(boxes.begin(&key(1), later, || unreachable!()));
        let much_later = later + MAILBOX_IDLE;
        boxes.push(
            &[key(1)],
            &event("lost"),
            much_later,
            &mut Notices::default(),
        );
        assert!(!boxes.any());
        assert_eq!(boxes.total(), 0);
        let turn = boxes
            .begin(&key(1), much_later, || Some(E2.to_owned()))
            .unwrap();
        let step = turn.step(Some(&Cursor::new(E1, 1)), much_later, all);
        assert_eq!(
            cursor(&step),
            format!("{E2}.0"),
            "a new epoch tells the device"
        );
    }

    #[test]
    fn revocation_and_stop_end_a_pull() {
        let boxes = Mailboxes::new(DEFAULT_MAILBOX_BYTES);
        let now = Instant::now();
        let turn = boxes.begin(&key(1), now, || Some(E1.to_owned())).unwrap();
        let _ = boxes.forget(&key(1));
        assert!(matches!(turn.step(None, now, all), Step::Gone));
        // A new mailbox of the key is not the old pull's, nor freed by it.
        let again = boxes.begin(&key(1), now, || Some(E2.to_owned())).unwrap();
        drop(turn);
        assert!(boxes.begin(&key(1), now, || unreachable!()).is_err());
        boxes.push(&[key(1)], &event("one"), now, &mut Notices::default());
        assert_eq!(boxes.stop(), 1);
        assert!(matches!(again.step(None, now, all), Step::Stopped));
        boxes.push(&[key(1)], &event("late"), now, &mut Notices::default());
        assert_eq!(boxes.total(), 0);
        assert_eq!(
            boxes.begin(&key(2), now, || Some(E1.to_owned())).err(),
            Some(NoTurn::Stopped),
            "no pull begins, and no mailbox is made, once the relay stops"
        );
        assert!(!boxes.any());
    }

    /// The invariants of the mailboxes, from their definitions: `total` is the sum of
    /// the distinct bodies held, `bodies` counts how many entries hold each body (as
    /// rebuilt from the mailboxes), each mailbox's `bytes` is the sum of its bodies, and
    /// its sequence numbers strictly increase, ending at most at `last`.
    fn check(boxes: &Mailboxes) -> usize {
        let state = lock(&boxes.state);
        let mut reference: HashMap<usize, (usize, usize)> = HashMap::new();
        for mailbox in state.boxes.values() {
            let mut previous = 0;
            let mut sum = 0;
            for (seq, forward) in &mailbox.events {
                assert!(*seq > previous, "strictly increasing");
                previous = *seq;
                sum += forward.body.len();
                reference
                    .entry(Arc::as_ptr(forward) as usize)
                    .or_insert((0, forward.body.len()))
                    .0 += 1;
            }
            assert!(previous <= mailbox.last);
            assert_eq!(mailbox.bytes, sum);
            assert!(mailbox.events.len() <= boxes.queue);
        }
        assert_eq!(state.bodies, reference, "the counts of the bodies");
        assert_eq!(
            state.total,
            reference.values().map(|(_, len)| len).sum::<usize>()
        );
        state.total
    }

    #[derive(Debug, Clone)]
    enum Op {
        Pull(u8),
        /// A pull whose scope lets through only bodies of an even length.
        PullEven(u8),
        Push(Vec<u8>, usize),
        /// An ack with the mailbox's epoch (`true`) or another one.
        Ack(u8, bool, u64),
        Forget(u8),
        /// Time passes beyond [`MAILBOX_IDLE`].
        Idle,
        Stop,
    }

    fn op() -> impl proptest::strategy::Strategy<Value = Op> {
        use proptest::prelude::*;
        prop_oneof![
            4 => (0u8..3).prop_map(Op::Pull),
            2 => (0u8..3).prop_map(Op::PullEven),
            8 => (proptest::collection::vec(0u8..3, 0..4), 0usize..30)
                .prop_map(|(keys, len)| Op::Push(keys, len)),
            4 => (0u8..3, any::<bool>(), 0u64..40).prop_map(|(key, same, seq)| Op::Ack(key, same, seq)),
            1 => (0u8..3).prop_map(Op::Forget),
            1 => Just(Op::Idle),
            1 => Just(Op::Stop),
        ]
    }

    fn even(forward: &Forward) -> bool {
        forward.body.len().is_multiple_of(2)
    }

    proptest::proptest! {
        #[test]
        fn a_cursor_reads_back_what_it_writes(
            epoch in "[a-z2-7]{16}",
            seq in proptest::num::u64::ANY,
        ) {
            let cursor = Cursor::new(&epoch, seq);
            let text = cursor.to_string();
            proptest::prop_assert_eq!(Cursor::parse(&text), Some(cursor));
            proptest::prop_assert_eq!(Cursor::parse(&text).map(|c| c.to_string()), Some(text));
        }

        #[test]
        fn the_mailboxes_keep_their_invariants(
            cap in 1usize..80,
            queue in 1usize..6,
            ops in proptest::collection::vec(op(), 0..80),
        ) {
            let boxes = Mailboxes::with_queue(cap, queue);
            let mut now = Instant::now();
            let mut stopped = false;
            // The last cursor each key was answered, by epoch: it never goes back.
            let mut seen: HashMap<u8, Cursor> = HashMap::new();
            for op in ops {
                match op {
                    Op::Pull(k) | Op::PullEven(k) => {
                        let even_only = matches!(op, Op::PullEven(_));
                        match boxes.begin(&key(k), now, || Some(E1.to_owned())) {
                            Ok(turn) => {
                                proptest::prop_assert!(!stopped);
                                let step = if even_only {
                                    turn.step(None, now, even)
                                } else {
                                    turn.step(None, now, all)
                                };
                                if let Step::Event(_, forward) = &step {
                                    proptest::prop_assert!(!even_only || even(forward));
                                }
                            }
                            Err(NoTurn::Stopped) => proptest::prop_assert!(stopped),
                            Err(other) => proptest::prop_assert!(false, "{other:?}"),
                        }
                    }
                    Op::Push(keys, len) => {
                        let keys: Vec<KeyId> = keys.into_iter().map(key).collect();
                        boxes.push(&keys, &event(&"x".repeat(len)), now, &mut Notices::default());
                        let total = check(&boxes);
                        proptest::prop_assert!(total <= cap, "{total} > {cap}");
                    }
                    Op::Ack(k, same, seq) => {
                        let epoch = if same { E1 } else { E2 };
                        if let Ok(turn) = boxes.begin(&key(k), now, || Some(E1.to_owned()))
                            && let Step::Event(cursor, _) | Step::Empty(cursor) =
                                turn.step(Some(&Cursor::new(epoch, seq)), now, all)
                        {
                            if let Some(before) = seen.get(&k)
                                && before.epoch == cursor.epoch
                            {
                                proptest::prop_assert!(cursor.seq >= before.seq);
                            }
                            seen.insert(k, cursor);
                        }
                    }
                    Op::Forget(k) => {
                        let _ = boxes.forget(&key(k));
                        seen.remove(&k);
                    }
                    Op::Idle => {
                        now += MAILBOX_IDLE;
                        // A mailbox made again after it was tidied starts over.
                        seen.clear();
                    }
                    Op::Stop => {
                        boxes.stop();
                        stopped = true;
                    }
                }
                let total = check(&boxes);
                if stopped {
                    proptest::prop_assert_eq!(total, 0);
                    proptest::prop_assert!(!boxes.any());
                }
            }
        }
    }
}
