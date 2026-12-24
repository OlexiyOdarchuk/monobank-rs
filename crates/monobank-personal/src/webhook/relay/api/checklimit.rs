//! Limits on the validation `GET`s sent before a target is registered: each is a
//! request to a host the caller chose. The same limits as go-monobank-sdk.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use tokio::time::Instant;

use super::super::DELIVERY_TIMEOUT;

/// `GET`s in flight in the whole relay.
pub(super) const MAX_CHECKS: usize = 16;
/// `GET`s started for one owner of targets within [`CHECK_WINDOW`].
pub(super) const MAX_CHECKS_PER_WINDOW: usize = 10;
pub(super) const CHECK_WINDOW: Duration = Duration::from_secs(60);

/// Counts validation `GET`s per owner of targets. An owner has at most one in flight;
/// one that is refused is not counted.
#[derive(Debug, Default)]
pub(super) struct CheckLimiter {
    in_flight: usize,
    /// The owners with a `GET` in flight or started within the window.
    owners: HashMap<String, OwnerChecks>,
}

#[derive(Debug, Default)]
struct OwnerChecks {
    busy: bool,
    /// Within the window, oldest first.
    starts: VecDeque<Instant>,
}

impl CheckLimiter {
    /// Starts a `GET` for `owner`, ended with [`end`](Self::end). Over a limit: how long
    /// to wait.
    pub(super) fn begin(&mut self, owner: &str, now: Instant) -> Result<(), Duration> {
        self.owners.retain(|_, checks| {
            while checks
                .starts
                .front()
                .is_some_and(|&start| now.saturating_duration_since(start) >= CHECK_WINDOW)
            {
                checks.starts.pop_front();
            }
            checks.busy || !checks.starts.is_empty()
        });
        let checks = self.owners.get(owner);
        if checks.is_some_and(|c| c.busy) || self.in_flight >= MAX_CHECKS {
            // The longest a `GET` takes.
            return Err(DELIVERY_TIMEOUT);
        }
        if let Some(checks) = checks
            && checks.starts.len() >= MAX_CHECKS_PER_WINDOW
            && let Some(&oldest) = checks.starts.front()
        {
            return Err((oldest + CHECK_WINDOW).saturating_duration_since(now));
        }
        let checks = self.owners.entry(owner.to_owned()).or_default();
        checks.busy = true;
        checks.starts.push_back(now);
        self.in_flight += 1;
        Ok(())
    }

    /// Ends the `GET` [`begin`](Self::begin) started for `owner`.
    pub(super) fn end(&mut self, owner: &str) {
        self.in_flight = self.in_flight.saturating_sub(1);
        if let Some(checks) = self.owners.get_mut(owner) {
            checks.busy = false;
        }
    }

    #[cfg(test)]
    fn owners(&self) -> usize {
        self.owners.len()
    }
}

/// A `GET` started with the limiter: ends it when dropped, also when the request that
/// started it goes away.
pub(super) struct CheckTurn {
    limiter: Arc<Mutex<CheckLimiter>>,
    owner: String,
}

impl CheckTurn {
    pub(super) fn begin(
        limiter: &Arc<Mutex<CheckLimiter>>,
        owner: &str,
        now: Instant,
    ) -> Result<Self, Duration> {
        lock(limiter).begin(owner, now)?;
        Ok(Self {
            limiter: Arc::clone(limiter),
            owner: owner.to_owned(),
        })
    }
}

impl Drop for CheckTurn {
    fn drop(&mut self) {
        lock(&self.limiter).end(&self.owner);
    }
}

fn lock(limiter: &Mutex<CheckLimiter>) -> std::sync::MutexGuard<'_, CheckLimiter> {
    // Nothing panics while it is held; if something did, the counts are still usable.
    limiter.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECOND: Duration = Duration::from_secs(1);

    #[test]
    fn an_owner_has_one_get_in_flight() {
        let mut limiter = CheckLimiter::default();
        let t0 = Instant::now();
        assert_eq!(limiter.begin("a", t0), Ok(()));
        assert_eq!(limiter.begin("a", t0), Err(Duration::from_secs(5)));
        assert_eq!(
            limiter.begin("b", t0),
            Ok(()),
            "another owner is not held up"
        );
        limiter.end("a");
        assert_eq!(limiter.begin("a", t0 + SECOND), Ok(()));
    }

    #[test]
    fn the_relay_has_sixteen_gets_in_flight() {
        let mut limiter = CheckLimiter::default();
        let t0 = Instant::now();
        for n in 0..16 {
            assert_eq!(limiter.begin(&format!("o{n}"), t0), Ok(()), "owner {n}");
        }
        assert_eq!(limiter.begin("o16", t0), Err(Duration::from_secs(5)));
        limiter.end("o3");
        assert_eq!(limiter.begin("o16", t0), Ok(()));
    }

    #[test]
    fn an_owner_starts_ten_gets_a_minute() {
        let mut limiter = CheckLimiter::default();
        let t0 = Instant::now();
        for n in 0..10 {
            let now = t0 + SECOND * n;
            assert_eq!(limiter.begin("a", now), Ok(()), "GET {n}");
            limiter.end("a");
        }
        // The oldest start, at t0, leaves the window at t0 + 60 s.
        assert_eq!(
            limiter.begin("a", t0 + SECOND * 10),
            Err(Duration::from_secs(50))
        );
        assert_eq!(
            limiter.begin("a", t0 + SECOND * 59),
            Err(Duration::from_secs(1))
        );
        assert_eq!(limiter.begin("a", t0 + SECOND * 60), Ok(()));
        limiter.end("a");
        // The start at t0 + 1 s leaves at t0 + 61 s.
        assert_eq!(
            limiter.begin("a", t0 + SECOND * 60),
            Err(Duration::from_secs(1))
        );
    }

    #[test]
    fn a_refused_get_is_not_counted() {
        let mut limiter = CheckLimiter::default();
        let t0 = Instant::now();
        assert_eq!(limiter.begin("a", t0), Ok(()));
        for _ in 0..20 {
            assert!(limiter.begin("a", t0).is_err());
        }
        limiter.end("a");
        for n in 1..10 {
            assert_eq!(limiter.begin("a", t0), Ok(()), "GET {n}");
            limiter.end("a");
        }
        assert!(limiter.begin("a", t0).is_err());
    }

    #[test]
    fn owners_are_forgotten_once_idle_for_the_window() {
        let mut limiter = CheckLimiter::default();
        let t0 = Instant::now();
        assert_eq!(limiter.begin("a", t0), Ok(()));
        limiter.end("a");
        assert_eq!(limiter.begin("b", t0), Ok(()));
        assert_eq!(limiter.begin("c", t0 + SECOND * 60), Ok(()));
        // `a` is idle and out of the window; `b` is still busy.
        assert_eq!(limiter.owners(), 2);
    }

    #[test]
    fn a_turn_ends_its_get_when_dropped() {
        let limiter = Arc::new(Mutex::new(CheckLimiter::default()));
        let t0 = Instant::now();
        let turn = CheckTurn::begin(&limiter, "a", t0);
        assert!(turn.is_ok());
        assert!(CheckTurn::begin(&limiter, "a", t0).is_err());
        drop(turn);
        assert!(CheckTurn::begin(&limiter, "a", t0).is_ok());
    }
}
