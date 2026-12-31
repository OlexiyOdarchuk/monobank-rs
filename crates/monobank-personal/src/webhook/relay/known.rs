//! What this process did with the events that came to its relay, so that a repeat of one
//! that is done needs no answer of the record's store.

use std::collections::{HashMap, VecDeque};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use tokio::time::Instant;

/// The most events remembered; past it the oldest go first.
const MAX_EVENTS: usize = 10_000;

/// How long one is remembered: older events are not processed, unless `max_event_age` is
/// longer, and then the record still knows them.
const MAX_AGE: Duration = Duration::from_secs(24 * 60 * 60);

/// What became of an event.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum State {
    /// Not passed on because of its hop count: it is when it comes with fewer hops.
    Waiting,
    /// Queued for the targets, here or by another process, as the record said.
    Done,
}

/// The events by their key, bounded in number and time.
#[derive(Default)]
pub(super) struct Known(Mutex<Events>);

#[derive(Default)]
struct Events {
    states: HashMap<String, State>,
    /// Each key of `states` once, the oldest first.
    order: VecDeque<(Instant, String)>,
}

impl Known {
    pub(super) fn get(&self, key: &str, now: Instant) -> Option<State> {
        let mut events = self.lock();
        events.drop_old(now);
        events.states.get(key).copied()
    }

    /// Remembers `key` with `state`; whether it was not known. One that was keeps its place
    /// in the order.
    pub(super) fn set(&self, key: String, state: State, now: Instant) -> bool {
        let mut events = self.lock();
        events.drop_old(now);
        if let Some(known) = events.states.get_mut(&key) {
            *known = state;
            return false;
        }
        if events.order.len() >= MAX_EVENTS {
            events.drop_oldest();
        }
        events.order.push_back((now, key.clone()));
        events.states.insert(key, state);
        true
    }

    fn lock(&self) -> MutexGuard<'_, Events> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Events {
    fn drop_old(&mut self, now: Instant) {
        while self
            .order
            .front()
            .is_some_and(|(since, _)| now.duration_since(*since) >= MAX_AGE)
        {
            self.drop_oldest();
        }
    }

    fn drop_oldest(&mut self) {
        if let Some((_, key)) = self.order.pop_front() {
            self.states.remove(&key);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn events_are_bounded_in_number_and_time() {
        let known = Known::default();
        let start = Instant::now();
        for n in 0..=MAX_EVENTS {
            assert!(known.set(n.to_string(), State::Waiting, start));
        }
        assert_eq!(known.get("0", start), None, "the oldest went");
        assert_eq!(known.get("1", start), Some(State::Waiting));
        // A change of state takes no second place.
        assert!(!known.set("1".into(), State::Done, start + Duration::from_secs(1)));
        assert_eq!(known.get("1", start), Some(State::Done));
        assert_eq!(known.get("2", start), Some(State::Waiting));

        let last = start + MAX_AGE - Duration::from_secs(1);
        assert_eq!(known.get("1", last), Some(State::Done));
        assert_eq!(known.get("1", start + MAX_AGE), None);
        let events = known.lock();
        assert!(events.states.is_empty() && events.order.is_empty());
    }
}
