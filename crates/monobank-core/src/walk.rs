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
