//! Where a statement walk ends, shared by the personal (and corporate) and corp-api
//! statement streams. Pure: `now` is an input.

use crate::{Error, InvalidRequest, Result};

/// How far after "now" a statement walk may reach ([`statement_walk_end`]).
const FUTURE_MARGIN_SECONDS: i64 = 60 * 60;

/// Where a statement walk ends (Unix seconds): `to`, or `now` for `to = None`, at most
/// an hour after `now`. No row can be later, and asking past it only spends calls; the
/// personal and corporate APIs also refuse a window that starts in the future
/// (corporate spec, `from-in-future`). The hour covers a client clock that is behind.
///
/// Hidden: used by `monobank-personal` and `monobank-business`, not part of the API.
///
/// # Errors
///
/// [`Error::InvalidRequest`]: `from` is after that end.
#[doc(hidden)]
pub fn statement_walk_end(from: i64, to: Option<i64>, now: i64) -> Result<i64> {
    let end = to
        .unwrap_or(now)
        .min(now.saturating_add(FUTURE_MARGIN_SECONDS));
    if from <= end {
        return Ok(end);
    }
    let message = match to {
        Some(to) if to < from => "the statement range ends before it starts",
        Some(_) => "the statement range starts more than an hour in the future",
        None => "the statement range starts in the future (no `to` means now)",
    };
    Err(Error::InvalidRequest(InvalidRequest::new(message)))
}

#[cfg(test)]
mod tests {
    use super::statement_walk_end;
    use crate::Error;

    const NOW: i64 = 1_766_000_000;
    const HOUR: i64 = 60 * 60;
    const DAY: i64 = 24 * HOUR;

    // The same cases as personal's `the_walk_ends_at_to_or_now_at_most_an_hour_ahead`,
    // next to the function since #276.
    #[test]
    fn the_walk_ends_at_to_or_now_at_most_an_hour_ahead() {
        for (from, to, end) in [
            (NOW - DAY, Some(NOW - HOUR), NOW - HOUR),
            (NOW - DAY, None, NOW),
            (NOW, None, NOW),
            (NOW - DAY, Some(NOW + HOUR), NOW + HOUR),
            (NOW - DAY, Some(NOW + HOUR + 1), NOW + HOUR),
            (NOW - DAY, Some(NOW + 40 * DAY), NOW + HOUR),
            (NOW + HOUR, Some(NOW + 40 * DAY), NOW + HOUR),
            (100, Some(100), 100),
            // The hour after a clock at the end of `i64` saturates instead of wrapping.
            (0, Some(i64::MAX), i64::MAX),
        ] {
            let now = if to == Some(i64::MAX) {
                i64::MAX - 1
            } else {
                NOW
            };
            assert_eq!(
                statement_walk_end(from, to, now).ok(),
                Some(end),
                "{from} {to:?}"
            );
        }
        for (from, to, says) in [
            (101, Some(100), "ends before it starts"),
            (NOW + 1, None, "starts in the future"),
            (NOW + HOUR + 1, Some(NOW + 40 * DAY), "more than an hour"),
        ] {
            let Err(Error::InvalidRequest(e)) = statement_walk_end(from, to, NOW) else {
                panic!("{from} {to:?}");
            };
            assert!(e.message().contains(says), "{from} {to:?}: {}", e.message());
        }
    }
}
