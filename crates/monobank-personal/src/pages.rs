//! Walks a statement range of any length in windows the bank accepts, and past its
//! 500-row answers.
//!
//! All arithmetic is in whole Unix seconds; both ends of a window are inclusive, as
//! the bank treats them. Windows go from the newest to the oldest, and each answer is
//! sorted newest first, so the stream is newest first throughout.
//!
//! The pager relies on one observed behaviour, not in the spec: when more rows match
//! than an answer holds, the bank keeps the **newest** 500 and drops the older ones.
//! Everything else (the order of rows inside an answer) is not relied on. If the bank
//! ever cut the newest rows instead, rows would be missed without an error.
//!
//! A full answer is asked again up to the second where it was cut, so the rows given at
//! that second come again. Each row given leaves out one row at most, matched in three
//! passes ([`Alike`]), each over what the pass before left: an equal row; the same id,
//! second and amount; the same id, second and sign of the amount (a hold may close with
//! another amount). An id alone does not say it: the bank calls ids unique, but does not
//! say which id a reversal has, and a row may come without one. Neither does the order of
//! the rows, which may differ from answer to answer.

#[cfg(any(feature = "tokio", feature = "blocking"))]
use core::time::Duration;

use jiff::Timestamp;
use monobank_core::{Call, Error, InvalidRequest, PageOverflow, Result};
// Shared with `monobank-business`, whose stream cuts a future `to` the same way.
use monobank_core::statement_walk_end as walk_end;

use crate::calls;
use crate::client_info::AccountId;
use crate::prelude::*;
use crate::statement::StatementItem;

/// The longest window one call may ask for: 31 days and 1 hour (the spec), exactly, as
/// monobank's support said on 2026-12-23, whatever daylight saving time does.
pub(crate) const MAX_WINDOW_SECONDS: i64 = 2_682_000;

/// Whether one statement call may ask for `[from, to]` (Unix seconds); `to = None` is
/// `now`, which the bank reads in its place. Public (hidden) for `monobank-corporate`.
///
/// # Errors
///
/// [`Error::InvalidRequest`]: the period does not end after it starts, or is longer
/// than 2 682 000 s.
pub fn check_window(from: i64, to: Option<i64>, now: i64) -> Result<()> {
    let to = to.unwrap_or(now);
    let message = if to <= from {
        "the statement period must end after it starts"
    } else if to.saturating_sub(from) > MAX_WINDOW_SECONDS {
        "a statement call covers at most 2682000 s (31 days and 1 hour); \
         use statement_stream for longer periods"
    } else {
        return Ok(());
    };
    Err(Error::InvalidRequest(InvalidRequest::new(message)))
}

/// The longest window the stream asks for: 31 days, an hour under the spec's maximum.
/// The stream was written before monobank's support said on 2026-12-23 that the
/// maximum is exact; the hour costs a few more calls on long periods, nothing else.
const WINDOW_SECONDS: i64 = 31 * 24 * 60 * 60;

/// The personal spec caps an answer at 500 rows. A full answer may have left older
/// rows out. In practice the bank keeps the newest.
pub(crate) const PAGE_ROWS: usize = 500;

/// The path template, for [`PageOverflow`].
pub(crate) const ROUTE: &str = "/personal/statement/{account}/{from}/{to}";

/// The rows of `[from, to]` (Unix seconds, inclusive; `to = None` is the time of the
/// first poll), fetched with `fetch(from, to)` and spaced by `pacing`.
///
/// Public (hidden) for `monobank-corporate`: its statement endpoint is the same one
/// with another authorization, so it walks a range the same way.
#[cfg(feature = "tokio")]
pub fn statement_rows<F, Fut>(
    from: i64,
    to: Option<i64>,
    pacing: Duration,
    fetch: F,
) -> impl futures_util::Stream<Item = Result<StatementItem>>
where
    F: FnMut(i64, i64) -> Fut,
    Fut: Future<Output = Result<Vec<StatementItem>>>,
{
    statement_rows_with_clock(from, to, pacing, || Timestamp::now().as_second(), fetch)
}

/// [`statement_rows`] with the clock as an input, read once at the first poll.
#[cfg(feature = "tokio")]
fn statement_rows_with_clock<F, Fut>(
    from: i64,
    to: Option<i64>,
    pacing: Duration,
    clock: fn() -> i64,
    fetch: F,
) -> impl futures_util::Stream<Item = Result<StatementItem>>
where
    F: FnMut(i64, i64) -> Fut,
    Fut: Future<Output = Result<Vec<StatementItem>>>,
{
    let rows = RowLoop::new(from, to, clock);
    let last_call: Option<tokio::time::Instant> = None;
    futures_util::stream::unfold(
        (rows, last_call, fetch),
        move |(mut rows, mut last_call, mut fetch)| async move {
            loop {
                match rows.step() {
                    Step::Row(row) => return Some((Ok(row), (rows, last_call, fetch))),
                    Step::Fail(error) => return Some((Err(error), (rows, last_call, fetch))),
                    Step::End => return None,
                    Step::Fetch(from, to) => {
                        if let Some(last) = last_call {
                            let left = pacing.saturating_sub(last.elapsed());
                            if !left.is_zero() {
                                tokio::time::sleep(left).await;
                            }
                        }
                        let answer = fetch(from, to).await;
                        last_call = Some(tokio::time::Instant::now());
                        if let Some(error) = rows.answer(answer) {
                            return Some((Err(error), (rows, last_call, fetch)));
                        }
                    }
                }
            }
        },
    )
}

/// The rows of `[from, to]` as [`statement_rows`] gives them, for a blocking front-end:
/// `fetch` runs on the calling thread, which sleeps out `pacing` between calls.
///
/// Public (hidden) for `monobank-corporate`'s blocking client.
#[cfg(feature = "blocking")]
pub fn statement_rows_blocking<F>(
    from: i64,
    to: Option<i64>,
    pacing: Duration,
    fetch: F,
) -> impl Iterator<Item = Result<StatementItem>>
where
    F: FnMut(i64, i64) -> Result<Vec<StatementItem>>,
{
    statement_rows_blocking_with_clock(from, to, pacing, || Timestamp::now().as_second(), fetch)
}

/// [`statement_rows_blocking`] with the clock as an input, read once at the first
/// `next`.
#[cfg(feature = "blocking")]
fn statement_rows_blocking_with_clock<F>(
    from: i64,
    to: Option<i64>,
    pacing: Duration,
    clock: fn() -> i64,
    fetch: F,
) -> impl Iterator<Item = Result<StatementItem>>
where
    F: FnMut(i64, i64) -> Result<Vec<StatementItem>>,
{
    BlockingRows {
        rows: RowLoop::new(from, to, clock),
        fetch,
        pacing,
        last_call: None,
    }
}

/// The blocking loop around a [`RowLoop`]: fetches, sleeps, yields.
#[cfg(feature = "blocking")]
struct BlockingRows<F> {
    rows: RowLoop,
    fetch: F,
    pacing: Duration,
    /// When the last call ended, for pacing.
    last_call: Option<std::time::Instant>,
}

#[cfg(feature = "blocking")]
impl<F> Iterator for BlockingRows<F>
where
    F: FnMut(i64, i64) -> Result<Vec<StatementItem>>,
{
    type Item = Result<StatementItem>;

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            match self.rows.step() {
                Step::Row(row) => return Some(Ok(row)),
                Step::Fail(error) => return Some(Err(error)),
                Step::End => return None,
                Step::Fetch(from, to) => {
                    if let Some(last) = self.last_call {
                        let left = self.pacing.saturating_sub(last.elapsed());
                        if !left.is_zero() {
                            std::thread::sleep(left);
                        }
                    }
                    let answer = (self.fetch)(from, to);
                    self.last_call = Some(std::time::Instant::now());
                    if let Some(error) = self.rows.answer(answer) {
                        return Some(Err(error));
                    }
                }
            }
        }
    }
}

/// What a statement loop does next: give out a row, make a call, or stop.
#[cfg(any(feature = "tokio", feature = "blocking"))]
#[allow(
    clippy::large_enum_variant,
    reason = "one step at a time, matched at once; a Box per row would only add allocations"
)]
enum Step {
    Row(StatementItem),
    /// Send the call for `[from, to]` and give its answer to [`RowLoop::answer`].
    Fetch(i64, i64),
    /// The walk ended with this error; [`step`](RowLoop::step) gives `End` after it.
    Fail(Error),
    End,
}

/// The part of a statement stream without I/O, shared by the async and blocking loops:
/// the [`Walk`], made at the first step from the clock, and the rows of the last answer
/// not given out yet. A loop only sends the calls it is told to and waits between them.
#[cfg(any(feature = "tokio", feature = "blocking"))]
struct RowLoop {
    from: i64,
    /// The `to` asked for; `None` is "now".
    to: Option<i64>,
    clock: fn() -> i64,
    /// `None` until the first step reads the clock.
    walk: Option<Walk>,
    /// Rows of the last answer not given out yet, newest first.
    rows: vec::IntoIter<StatementItem>,
    done: bool,
}

#[cfg(any(feature = "tokio", feature = "blocking"))]
impl RowLoop {
    fn new(from: i64, to: Option<i64>, clock: fn() -> i64) -> Self {
        Self {
            from,
            to,
            clock,
            walk: None,
            rows: Vec::new().into_iter(),
            done: false,
        }
    }

    fn step(&mut self) -> Step {
        if let Some(row) = self.rows.next() {
            return Step::Row(row);
        }
        if self.done {
            return Step::End;
        }
        let walk = match &mut self.walk {
            Some(walk) => walk,
            None => match Walk::new(self.from, self.to, (self.clock)()) {
                Ok(walk) => self.walk.insert(walk),
                Err(error) => {
                    self.done = true;
                    return Step::Fail(error);
                }
            },
        };
        match walk.next_call() {
            Some(Ok((from, to))) => Step::Fetch(from, to),
            Some(Err(overflow)) => {
                self.done = true;
                Step::Fail(overflow)
            }
            None => {
                self.done = true;
                Step::End
            }
        }
    }

    /// The answer to the last [`Step::Fetch`]; the error that ends the walk, if any.
    fn answer(&mut self, answer: Result<Vec<StatementItem>>) -> Option<Error> {
        match answer {
            Ok(answer) => {
                // Without a walk no call was asked for: nothing to take.
                if let Some(walk) = self.walk.as_mut() {
                    self.rows = walk.take(answer).into_iter();
                }
                None
            }
            Err(error) => {
                self.done = true;
                Some(error)
            }
        }
    }
}

/// A statement walk without I/O: which call comes next, and which rows of its answer are
/// new. Both ends of the range are included, in whole seconds; windows of at most 31
/// days go from `to` back to `from`, and a full answer (500 rows) is asked again up to
/// its oldest second, where the rows already given are dropped.
///
/// The async [`Client::statement_stream`](crate::Client::statement_stream) runs this
/// machine; a front-end of your own (a blocking client, a device) runs it the same way:
///
/// 1. [`next_call`](Self::next_call) gives the [`Call`] to send; `None` at the end of
///    the range; once, before that `None`, [`Error::PageOverflow`] when 500 rows or more
///    share one second.
/// 2. Its answer goes to [`take`](Self::take), which returns the new rows, newest first;
///    or, to hold one row at a time, each row of the answer goes to
///    [`row`](Self::row) (`true`: a new row, in the answer's order) and then
///    [`end_answer`](Self::end_answer), which may return a few more new rows.
/// 3. Wait 60 s (the bank's limit) and go back to 1.
///
/// The pager does not see errors: [`next_call`](Self::next_call) gives the same call
/// until an answer to it is taken. When a call fails (the bank refuses it, or the
/// connection breaks, also halfway through the rows), send it again after the wait,
/// or stop: the rows given out so far are correct, so a new walk can go on from the
/// time of the last row. Asking for the call again forgets the rows of the broken
/// answer that went to [`row`](Self::row), so they are given out again when the
/// answer comes again: put the rows of an answer away for good only after
/// [`end_answer`](Self::end_answer).
///
/// A 400 `Value field 'to' out of bounds` to a later call means that the walk reached the
/// time before the account was opened: there are no older rows, so stop.
///
/// ```
/// use monobank_personal::{AccountId, Timestamp, calls::StatementPager};
///
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let now = Timestamp::from_second(1_767_225_600)?;
/// let from = Timestamp::from_second(1_764_633_600)?;
/// let mut pager = StatementPager::new(&AccountId::default_account(), from, None, now)?;
/// while let Some(call) = pager.next_call() {
///     let call = call?;
///     // Send `call.request()` with the token, read the answer with `call.finish(..)`.
///     # let _ = call;
///     let answer = Vec::new();
///     for row in pager.take(answer) {
///         println!("{} {}", row.time, row.amount);
///     }
/// }
/// # Ok(())
/// # }
/// ```
#[derive(Debug)]
pub struct StatementPager {
    account: AccountId,
    walk: Walk,
    resume_from: Timestamp,
}

impl StatementPager {
    /// A walk over the statement of `account` from `from` to `to`; `to = None` is `now`,
    /// and a `to` more than an hour after `now` is cut to that hour (the bank refuses a
    /// window that starts in the future). `now` is the caller's clock.
    ///
    /// To go on later, start the next walk at [`resume_from`](Self::resume_from) and skip
    /// the rows you already have.
    /// If your clock may be ahead of the bank's, start a little earlier: you skip the
    /// rows you already have anyway.
    ///
    /// # Errors
    ///
    /// [`Error::InvalidRequest`] when `from` is at or before 1970-01-01T00:00:00Z; when
    /// `to` is before `from`; when `to = None` and `from` is after `now`; or when `from`
    /// is more than an hour after `now` (the end of the walk is cut to that hour, so
    /// nothing would be left to read).
    pub fn new(
        account: &AccountId,
        from: Timestamp,
        to: Option<Timestamp>,
        now: Timestamp,
    ) -> Result<Self> {
        Ok(Self {
            account: account.clone(),
            walk: Walk::new(
                from.as_second(),
                to.map(Timestamp::as_second),
                now.as_second(),
            )?,
            resume_from: to.map_or(now, |to| to.min(now)),
        })
    }

    /// Where a later walk goes on once this one is over: its `to`, or its `now` if that is
    /// earlier (later rows were still to come) or `to` was `None`. The next walk reads
    /// that second again, as a row may still come in it: skip the rows you already have.
    /// If your clock may be ahead of the bank's, start a little earlier: you skip the
    /// rows you already have anyway.
    #[must_use]
    pub fn resume_from(&self) -> Timestamp {
        self.resume_from
    }

    /// The next call to send, or `None` when the range is read. The same call until its
    /// answer is taken; asking again forgets the rows of an answer fed to
    /// [`row`](Self::row) without [`end_answer`](Self::end_answer).
    ///
    /// # Errors
    ///
    /// [`Error::PageOverflow`], once, as the end of the walk: 500 rows or more share one
    /// second, so some rows of it may be missing. Rows older than that second can be read
    /// by a new walk that ends a second before [`at`](crate::PageOverflow::at).
    pub fn next_call(&mut self) -> Option<Result<Call<Vec<StatementItem>>>> {
        Some(
            self.walk
                .next_call()?
                .map(|(from, to)| calls::statement_window(&self.account, from, to)),
        )
    }

    /// One row of the answer to the last call: `true` if it is new, so give it out.
    /// Ignored (`false`) when no call is waiting for its answer.
    ///
    /// A row that may be one given out before, changed since (the same id, second and
    /// direction of the money), is held back (`false`), since a later row may be more
    /// alike: [`end_answer`](Self::end_answer) returns it if it is new after all. A
    /// payment and its reversal both come, whatever their ids and order.
    pub fn row(&mut self, row: &StatementItem) -> bool {
        self.walk.row(row)
    }

    /// The end of the answer whose rows went to [`row`](Self::row): the new rows among
    /// those it held back, to give out too. Almost always none.
    pub fn end_answer(&mut self) -> Vec<StatementItem> {
        self.walk.end_answer()
    }

    /// The answer to the last call, whole: its new rows, newest first.
    pub fn take(&mut self, answer: Vec<StatementItem>) -> Vec<StatementItem> {
        self.walk.take(answer)
    }
}

/// The walk in Unix seconds, without the account: the personal and corporate streams
/// share it. Public (hidden) for `monobank-corporate`, whose `StatementPager` runs it
/// with calls that carry `X-Request-Id`; the methods are those of [`StatementPager`],
/// with the window as `(from, to)` in place of the call.
#[derive(Debug)]
pub struct Walk {
    from: i64,
    /// Where the walk starts: `to`, or now, at most an hour after now.
    range_to: i64,
    window: Option<Window>,
    /// The window's `from` and `upto` of the call asked for and not answered yet.
    pending: Option<(i64, i64)>,
    tally: Tally,
    /// The error that ends the walk, given after the rows of the last answer.
    overflow: Option<PageOverflow>,
    done: bool,
}

/// One window `[from, to]` and how far down it has been read.
#[derive(Debug)]
struct Window {
    from: i64,
    /// Rows newer than this are given out already; `None` once the window is read.
    upto: Option<i64>,
    /// Rows given out at second `boundary`: a full answer is asked again up to and
    /// including that second, so they come again.
    boundary: i64,
    given: Vec<StatementItem>,
    /// The last answer was a full one of `boundary` alone, which is asked once more.
    crowded: bool,
}

/// How alike a row given out and a row of its second (the boundary) asked again are.
///
/// Not every field has to be the same, since some change between two answers (`hold`, the
/// balance, the receipt number, the amount of a hold that closed), and one row would
/// become two. The sign of the amount is there for a reversal, which may come under the
/// payment's id: this API has no field that marks one (corp-api has `reverse`), but the
/// money goes the other way.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Alike {
    /// The same id and the same sign of the amount.
    Sign,
    /// The same id and amount.
    Amount,
    /// Every field: the only way to know a row without an id.
    Whole,
}

impl Alike {
    fn of(a: &StatementItem, b: &StatementItem) -> Option<Self> {
        if a == b {
            Some(Self::Whole)
        } else if monobank_core::is_blank(a.id.as_str()) || a.id != b.id || a.time != b.time {
            None
        } else if a.amount == b.amount {
            Some(Self::Amount)
        } else {
            (a.amount.signum() == b.amount.signum()).then_some(Self::Sign)
        }
    }
}

/// Takes one row at least so `alike` to `row` out of `left`; whether there was one.
fn take_alike(left: &mut Vec<StatementItem>, row: &StatementItem, alike: Alike) -> bool {
    let at = left
        .iter()
        .position(|given| Alike::of(given, row) >= Some(alike));
    if let Some(at) = at {
        left.swap_remove(at);
    }
    at.is_some()
}

/// What the rows of the current answer showed so far.
#[derive(Debug, Default)]
struct Tally {
    rows: usize,
    /// The oldest second of any row, and the rows given out at it: by time, not by
    /// position, as the order of an answer is not documented.
    oldest: Option<i64>,
    at_oldest: Vec<StatementItem>,
    /// The rows given out at the window's boundary that this answer has not repeated
    /// yet.
    left: Vec<StatementItem>,
    /// Rows of the boundary that may be ones given out before, changed since: a later row
    /// of the answer may be more alike, so they wait for its end.
    held: Vec<StatementItem>,
    /// Rows given out.
    new: usize,
}

impl Walk {
    /// As [`StatementPager::new`], in Unix seconds.
    ///
    /// # Errors
    ///
    /// As [`StatementPager::new`].
    pub fn new(from: i64, to: Option<i64>, now: i64) -> Result<Self> {
        // A time nobody set: the walk would make a call for each month since 1970.
        if from <= 0 {
            return Err(Error::InvalidRequest(InvalidRequest::new(
                "the statement range must start after 1970-01-01T00:00:00Z",
            )));
        }
        Ok(Self {
            from,
            range_to: walk_end(from, to, now)?,
            window: None,
            pending: None,
            tally: Tally::default(),
            overflow: None,
            done: false,
        })
    }

    /// The `{from}` and `{to}` of the next call.
    ///
    /// # Errors
    ///
    /// As [`StatementPager::next_call`].
    pub fn next_call(&mut self) -> Option<Result<(i64, i64)>> {
        if self.done {
            return self.overflow.take().map(|at| Err(Error::from(at)));
        }
        let (from, upto) = match self.pending {
            // Asked again: the answer to it broke off, and comes again whole.
            Some(pending) => pending,
            None => {
                let Some(bounds) = self.next_bounds() else {
                    self.done = true;
                    return None;
                };
                self.pending = Some(bounds);
                bounds
            }
        };
        self.tally = Tally {
            left: self
                .window
                .as_ref()
                .map(|window| window.given.clone())
                .unwrap_or_default(),
            ..Tally::default()
        };
        // The bank refuses `to == from`, so a lone second is asked together with the
        // second before it, not after: the bank cuts the older rows of a full answer,
        // so the extra second is the one that gets cut, never the one asked for.
        let ask_from = if upto == from {
            from.saturating_sub(1)
        } else {
            from
        };
        Some(Ok((ask_from, upto)))
    }

    /// As [`StatementPager::row`].
    pub fn row(&mut self, row: &StatementItem) -> bool {
        let (Some((from, upto)), Some(window)) = (self.pending, self.window.as_ref()) else {
            return false;
        };
        let second = row.time.as_second();
        let tally = &mut self.tally;
        let at_boundary = second == window.boundary;
        let repeated = at_boundary && take_alike(&mut tally.left, row, Alike::Whole);
        let held = at_boundary
            && !repeated
            && tally
                .left
                .iter()
                .any(|given| Alike::of(given, row).is_some());
        if held {
            tally.held.push(row.clone());
        }
        let new = (from..=upto).contains(&second) && !repeated && !held;
        tally.rows += 1;
        if tally.oldest.is_none_or(|oldest| second < oldest) {
            tally.oldest = Some(second);
            tally.at_oldest.clear();
        }
        if new {
            tally.new += 1;
            if tally.oldest == Some(second) {
                tally.at_oldest.push(row.clone());
            }
        }
        new
    }

    /// As [`StatementPager::end_answer`].
    pub fn end_answer(&mut self) -> Vec<StatementItem> {
        let (Some((from, upto)), Some(window)) = (self.pending, self.window.as_mut()) else {
            return Vec::new();
        };
        self.pending = None;
        let mut tally = core::mem::take(&mut self.tally);
        let mut held = core::mem::take(&mut tally.held);
        for alike in [Alike::Amount, Alike::Sign] {
            held.retain(|row| !take_alike(&mut tally.left, row, alike));
        }
        // The held rows are all of the boundary.
        tally.new += held.len();
        if tally.oldest == Some(window.boundary) {
            tally.at_oldest.extend(held.iter().cloned());
        }
        let oldest = tally.oldest.unwrap_or(from);
        // An answer that reaches below `from` (into the extra second) holds all of
        // `from..=upto`, however long it is.
        let full = tally.rows >= PAGE_ROWS && oldest >= from;
        if !full {
            window.upto = None;
            return held;
        }
        // A full answer of one second, the newest asked for: that second holds a page of
        // rows or more, and no `to` can split it.
        let crowded = oldest == upto;
        if tally.new == 0 || (crowded && window.crowded) {
            // Nothing new; or something new again, which would go on for ever if the
            // bank changed rows without an id in every answer.
            self.done = true;
            let at = Timestamp::from_second(oldest).unwrap_or(Timestamp::UNIX_EPOCH);
            self.overflow = Some(PageOverflow::new(ROUTE, at, PAGE_ROWS));
            return held;
        }
        if oldest != window.boundary {
            window.given.clear();
            window.boundary = oldest;
        }
        window.crowded = crowded;
        window.given.extend(tally.at_oldest);
        window.upto = Some(oldest);
        held
    }

    /// As [`StatementPager::take`].
    pub fn take(&mut self, answer: Vec<StatementItem>) -> Vec<StatementItem> {
        let mut rows = Vec::new();
        for row in answer {
            if self.row(&row) {
                rows.push(row);
            }
        }
        rows.extend(self.end_answer());
        rows.sort_by_key(|row| core::cmp::Reverse(row.time));
        rows
    }

    /// The window's `from` and the inclusive `to` of the next call, moving to the next
    /// window when the current one is read; `None` at the end of the range.
    fn next_bounds(&mut self) -> Option<(i64, i64)> {
        let next_to = match &self.window {
            Some(window) => match window.upto {
                Some(upto) => return Some((window.from, upto)),
                None => window.from.checked_sub(1)?,
            },
            None => self.range_to,
        };
        if next_to < self.from {
            return None;
        }
        let from = next_to.saturating_sub(WINDOW_SECONDS).max(self.from);
        self.window = Some(Window {
            from,
            upto: Some(next_to),
            boundary: next_to,
            given: Vec::new(),
            crowded: false,
        });
        Some((from, next_to))
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;
    use std::sync::{Arc, Mutex};

    use futures_util::StreamExt;

    use tokio::time::Instant;

    use super::*;
    use crate::statement::StatementItemId;

    const DAY: i64 = 24 * 60 * 60;

    fn row(id: &str, time: i64) -> StatementItem {
        // Built directly, not through serde: the property test makes millions.
        StatementItem {
            id: StatementItemId::new(id),
            time: Timestamp::from_second(time).unwrap(),
            description: String::new(),
            mcc: None,
            original_mcc: None,
            hold: None,
            amount: -1,
            operation_amount: Some(-1),
            currency_code: monobank_types::Currency::UAH,
            commission_rate: None,
            cashback_amount: None,
            balance: None,
            comment: None,
            receipt_id: None,
            invoice_id: None,
            counter_edrpou: None,
            counter_iban: None,
            counter_name: None,
        }
    }

    /// A bank with `rows`, answering at most `PAGE_ROWS` of them, newest first (or
    /// oldest first), and recording every `(from, to)` asked.
    #[derive(Clone)]
    struct Bank {
        rows: Arc<Vec<StatementItem>>,
        oldest_first: bool,
        calls: Arc<Mutex<Vec<(i64, i64)>>>,
        /// The bank's "now": a `from` after it is answered 400, as the spec says.
        now: Option<i64>,
    }

    impl Bank {
        fn new(rows: Vec<StatementItem>, oldest_first: bool) -> Self {
            Self {
                rows: Arc::new(rows),
                oldest_first,
                calls: Arc::default(),
                now: None,
            }
        }

        /// A bank whose clock reads `now`.
        fn at(rows: Vec<StatementItem>, now: i64) -> Self {
            Self {
                now: Some(now),
                ..Self::new(rows, false)
            }
        }

        fn calls(&self) -> Vec<(i64, i64)> {
            self.calls.lock().unwrap().clone()
        }

        fn fetch(
            &self,
        ) -> impl FnMut(i64, i64) -> std::future::Ready<Result<Vec<StatementItem>>> + use<>
        {
            let bank = self.clone();
            move |from, to| {
                assert!(from < to, "the bank refuses from >= to: {from}..{to}");
                assert!(to - from <= WINDOW_SECONDS, "window longer than 31 days");
                bank.calls.lock().unwrap().push((from, to));
                if bank.now.is_some_and(|now| from >= now) {
                    return std::future::ready(Err(from_in_the_future()));
                }
                let mut answer: Vec<StatementItem> = bank
                    .rows
                    .iter()
                    .filter(|r| (from..=to).contains(&r.time.as_second()))
                    .cloned()
                    .collect();
                // Newest first, cut to a page, as observed.
                answer.sort_by_key(|r| std::cmp::Reverse(r.time));
                answer.truncate(PAGE_ROWS);
                if bank.oldest_first {
                    answer.reverse();
                }
                std::future::ready(Ok(answer))
            }
        }
    }

    /// The corporate spec's 400 for a `from` in the future (`from-in-future`).
    fn from_in_the_future() -> Error {
        monobank_core::ApiError::from_response(
            monobank_core::Method::GET,
            ROUTE,
            "/personal/statement/0/1/2",
            http::StatusCode::BAD_REQUEST,
            &http::HeaderMap::new(),
            br#"{"errorDescription":"Value 'from' must be before current time"}"#,
        )
        .into()
    }

    /// Fixed "now" of the clock-aware tests.
    const NOW: i64 = 1_800_000_000;
    const HOUR: i64 = 60 * 60;

    async fn collect_at(bank: &Bank, from: i64, to: Option<i64>) -> Vec<Result<StatementItem>> {
        statement_rows_with_clock(from, to, Duration::ZERO, || NOW, bank.fetch())
            .collect()
            .await
    }

    async fn collect(bank: &Bank, from: i64, to: i64) -> Vec<Result<StatementItem>> {
        statement_rows(from, Some(to), Duration::ZERO, bank.fetch())
            .collect()
            .await
    }

    fn ids(rows: &[Result<StatementItem>]) -> Vec<String> {
        rows.iter()
            .map(|r| r.as_ref().unwrap().id.to_string())
            .collect()
    }

    /// 1200 rows, three per second, newest first: needs re-anchoring twice, and the
    /// boundary seconds hold rows on both sides of a page.
    fn many_rows() -> Vec<StatementItem> {
        (0..1200)
            .map(|i| row(&format!("r{i}"), 1_000_000 + i / 3))
            .collect()
    }

    fn newest_first_ids(rows: &[StatementItem]) -> Vec<String> {
        let mut sorted = rows.to_vec();
        sorted.sort_by_key(|r| std::cmp::Reverse((r.time, r.id.to_string())));
        sorted.iter().map(|r| r.id.to_string()).collect()
    }

    #[tokio::test]
    async fn full_answers_are_re_anchored_without_duplicates_in_either_order() {
        for oldest_first in [false, true] {
            let rows = many_rows();
            let bank = Bank::new(rows.clone(), oldest_first);
            let got = collect(&bank, 1_000_000, 1_000_399).await;
            let mut got_ids = ids(&got);
            let unique: HashSet<_> = got_ids.iter().cloned().collect();
            assert_eq!(unique.len(), got_ids.len(), "duplicates");
            assert_eq!(got_ids.len(), 1200, "missing rows");
            // Newest first by time; ties in any order.
            let times: Vec<_> = got.iter().map(|r| r.as_ref().unwrap().time).collect();
            assert!(times.windows(2).all(|w| w[0] >= w[1]));
            got_ids.sort();
            let mut want = newest_first_ids(&rows);
            want.sort();
            assert_eq!(got_ids, want);
            // 500 + 500 + 200 rows, each re-anchored at the oldest second of the last
            // answer: the second holding rows 499..501 is asked again.
            let calls = bank.calls();
            assert_eq!(calls.len(), 3, "{calls:?}");
            assert_eq!(calls[0], (1_000_000, 1_000_399));
            assert_eq!(calls[1], (1_000_000, 1_000_000 + (1200 - 500) / 3));
        }
    }

    #[tokio::test]
    async fn long_ranges_go_in_31_day_windows_newest_first() {
        // 31 days + 1 second: Go's helpers ended this with a from == to call. Here the
        // lone second is asked with the second before it.
        let from = 1_700_000_000;
        let to = from + WINDOW_SECONDS + 1;
        let bank = Bank::new(
            vec![row("before", from - 1), row("old", from), row("new", to)],
            false,
        );
        let got = collect(&bank, from, to).await;
        assert_eq!(ids(&got), ["new", "old"]);
        assert_eq!(bank.calls(), [(from + 1, to), (from - 1, from)]);

        // 70 days: two 31-day windows and the rest, newest first, without gaps or
        // overlaps.
        let to = from + 70 * DAY;
        let bank = Bank::new(
            vec![row("a", from), row("b", from + 39 * DAY), row("c", to)],
            false,
        );
        let got = collect(&bank, from, to).await;
        assert_eq!(ids(&got), ["c", "b", "a"]);
        let calls = bank.calls();
        assert_eq!(
            calls,
            [
                (to - WINDOW_SECONDS, to),
                (to - 2 * WINDOW_SECONDS - 1, to - WINDOW_SECONDS - 1),
                (from, to - 2 * WINDOW_SECONDS - 2),
            ]
        );
    }

    #[tokio::test]
    async fn a_single_second_is_asked_with_the_second_before_it() {
        // The bank keeps the newest rows of a full answer, so with the second after
        // (as `[100, 101]`) 500 rows at 101 would push the one at 100 out.
        let mut rows = vec![row("in", 100), row("before", 99)];
        rows.extend((0..500).map(|i| row(&format!("after{i}"), 101)));
        let bank = Bank::new(rows, false);
        let got = collect(&bank, 100, 100).await;
        assert_eq!(ids(&got), ["in"]);
        assert_eq!(bank.calls(), [(99, 100)]);
    }

    #[tokio::test]
    async fn a_full_answer_that_reaches_the_extra_second_is_complete() {
        // Range [100, 200] with 300 rows at 100, 400 at 101, 100 at 102 (the review's
        // case) and 400 at 99: re-anchored down to the lone second 100, whose answer
        // reaches 99, so no false PageOverflow.
        let mut rows: Vec<_> = (0..300).map(|i| row(&format!("a{i}"), 100)).collect();
        rows.extend((0..400).map(|i| row(&format!("b{i}"), 101)));
        rows.extend((0..100).map(|i| row(&format!("c{i}"), 102)));
        rows.extend((0..400).map(|i| row(&format!("d{i}"), 99)));
        let bank = Bank::new(rows, false);
        let got = collect(&bank, 100, 200).await;
        assert_eq!(got.len(), 800);
        assert!(got.iter().all(Result::is_ok));
    }

    #[test]
    fn a_window_may_last_exactly_the_maximum_and_no_longer() {
        for (from, to) in [(100, Some(100 + 2_682_000)), (NOW - 2_682_000, None)] {
            assert!(check_window(from, to, NOW).is_ok(), "{from} {to:?}");
        }
        for (from, to) in [(100, Some(100 + 2_682_001)), (NOW - 2_682_001, None)] {
            let result = check_window(from, to, NOW);
            assert!(
                matches!(result, Err(Error::InvalidRequest(_))),
                "{from} {to:?}"
            );
        }
    }

    #[test]
    fn a_window_must_end_after_it_starts() {
        // `from == now`: the bank wants `from` before the current time.
        for (from, to) in [
            (NOW, None),
            (NOW + 1, None),
            (100, Some(100)),
            (100, Some(99)),
        ] {
            let result = check_window(from, to, NOW);
            assert!(
                matches!(result, Err(Error::InvalidRequest(_))),
                "{from} {to:?}"
            );
        }
        assert!(check_window(NOW - 1, None, NOW).is_ok());
        assert!(check_window(100, Some(101), NOW).is_ok());
    }

    #[tokio::test]
    async fn from_after_to_is_an_error_without_a_call() {
        let bank = Bank::new(vec![row("x", 100)], false);
        let got = collect(&bank, 101, 100).await;
        assert!(matches!(got.as_slice(), [Err(Error::InvalidRequest(_))]));
        // `to = None` is now, so a `from` in the future is the same mistake.
        let tomorrow = Timestamp::now().as_second() + DAY;
        let got: Vec<_> = statement_rows(tomorrow, None, Duration::ZERO, bank.fetch())
            .collect()
            .await;
        assert!(matches!(got.as_slice(), [Err(Error::InvalidRequest(_))]));
        assert!(bank.calls().is_empty());
    }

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
        ] {
            assert_eq!(walk_end(from, to, NOW).unwrap(), end, "{from} {to:?}");
        }
        for (from, to, says) in [
            (101, Some(100), "ends before it starts"),
            (NOW + 1, None, "starts in the future"),
            (NOW + HOUR + 1, Some(NOW + 40 * DAY), "more than an hour"),
        ] {
            let Err(Error::InvalidRequest(e)) = walk_end(from, to, NOW) else {
                panic!("{from} {to:?}");
            };
            assert!(e.message().contains(says), "{from} {to:?}: {}", e.message());
        }
    }

    /// #233: the walk starts at `to`, and a window that starts in the future is
    /// refused, so a `to` far ahead is cut to an hour after now.
    #[tokio::test]
    async fn a_to_far_in_the_future_reads_every_row_without_an_error() {
        let rows = vec![
            row("now", NOW),
            row("hour-ago", NOW - HOUR),
            row("month-ago", NOW - 35 * DAY),
        ];
        let bank = Bank::at(rows, NOW);
        let got = collect_at(&bank, NOW - 60 * DAY, Some(NOW + 40 * DAY)).await;
        assert!(got.iter().all(Result::is_ok), "{got:?}");
        assert_eq!(ids(&got), ["now", "hour-ago", "month-ago"]);
        let calls = bank.calls();
        assert_eq!(calls[0].1, NOW + HOUR);
        assert!(calls.iter().all(|&(from, _)| from <= NOW), "{calls:?}");
    }

    #[tokio::test]
    async fn a_to_in_the_past_or_within_an_hour_is_kept() {
        for (to, first_to) in [
            (NOW - DAY, NOW - DAY),
            (NOW, NOW),
            (NOW + HOUR - 1, NOW + HOUR - 1),
            (NOW + HOUR, NOW + HOUR),
            (NOW + HOUR + 1, NOW + HOUR),
        ] {
            let bank = Bank::at(vec![row("x", NOW - 2 * DAY)], NOW);
            let got = collect_at(&bank, NOW - 3 * DAY, Some(to)).await;
            assert_eq!(ids(&got), ["x"], "to = now + {}", to - NOW);
            assert_eq!(bank.calls()[0].1, first_to, "to = now + {}", to - NOW);
        }
        // No `to` is now, as before.
        let bank = Bank::at(vec![row("x", NOW - 2 * DAY)], NOW);
        let got = collect_at(&bank, NOW - 3 * DAY, None).await;
        assert_eq!(ids(&got), ["x"]);
        assert_eq!(bank.calls()[0].1, NOW);
        // Nor does a single second, the current one, ask for a second yet to come.
        let bank = Bank::at(vec![row("x", NOW)], NOW);
        let got = collect_at(&bank, NOW, None).await;
        assert_eq!(ids(&got), ["x"]);
        assert_eq!(bank.calls(), [(NOW - 1, NOW)]);
    }

    /// The client's clock is behind the bank's: pages cut after the client's "now".
    #[tokio::test]
    async fn a_page_cut_after_the_clients_now_loses_no_row() {
        let rows: Vec<_> = (0..1300)
            .map(|i| row(&format!("r{i}"), NOW - 100 + i / 2))
            .collect();
        for oldest_first in [false, true] {
            let bank = Bank::new(rows.clone(), oldest_first);
            let got = collect_at(&bank, NOW - DAY, Some(NOW + HOUR)).await;
            // Rows of one second come in no promised order.
            let (mut got, mut want) = (ids(&got), newest_first_ids(&rows));
            got.sort();
            want.sort();
            assert_eq!(got, want);
        }
    }

    /// The bank changes the rows of a crowded second in every answer: what came is given
    /// before the error.
    #[tokio::test]
    async fn the_new_rows_of_the_last_answer_come_before_the_overflow() {
        let answers = Arc::new(Mutex::new(0));
        let fetch = |_, _| {
            let mut answers = answers.lock().unwrap();
            *answers += 1;
            let rows = (0..500).map(|_| StatementItem {
                description: format!("answer {answers}"),
                ..row("", 500)
            });
            let rows: Vec<_> = rows.collect();
            async move { Ok(rows) }
        };
        let got: Vec<Result<StatementItem>> =
            statement_rows_with_clock(400, Some(500), Duration::ZERO, || NOW, fetch)
                .collect()
                .await;
        let (last, rows) = got.split_last().unwrap();
        assert!(matches!(last, Err(Error::PageOverflow(_))), "{last:?}");
        assert_eq!(*answers.lock().unwrap(), 2);
        assert_eq!(rows.len(), 1000);
        assert!(rows.iter().all(Result::is_ok));
    }

    #[tokio::test]
    async fn a_from_after_the_cut_is_an_error_without_a_call() {
        let bank = Bank::at(vec![row("x", NOW)], NOW);
        let got = collect_at(&bank, NOW + HOUR + 1, Some(NOW + 40 * DAY)).await;
        assert!(
            matches!(got.as_slice(), [Err(Error::InvalidRequest(_))]),
            "{got:?}"
        );
        assert!(bank.calls().is_empty());
    }

    #[tokio::test]
    async fn more_than_a_page_in_one_second_is_an_error_not_a_loop() {
        let mut rows: Vec<_> = (0..600).map(|i| row(&format!("s{i}"), 500)).collect();
        rows.push(row("newer", 501));
        let bank = Bank::new(rows, false);
        let got = collect(&bank, 400, 600).await;
        let (last, ok) = got.split_last().unwrap();
        // The bank's 500 rows of second 500 differ by one between the answers (the
        // first held the newer row too), then no answer has anything new.
        assert_eq!(ok.len(), 501);
        let Err(Error::PageOverflow(overflow)) = last else {
            panic!("expected PageOverflow, got {last:?}");
        };
        assert_eq!(overflow.at().as_second(), 500);
        assert_eq!(overflow.page_rows(), PAGE_ROWS);
        assert_eq!(bank.calls().len(), 3);
    }

    #[tokio::test]
    async fn an_error_ends_the_stream_after_the_rows_before_it() {
        let mut answers = vec![
            Ok((0..500).map(|i| row(&format!("r{i}"), 1000 - i)).collect()),
            Err(Error::InvalidRequest(InvalidRequest::new("boom"))),
        ]
        .into_iter();
        let fetch = move |_, _| std::future::ready(answers.next().unwrap());
        let got: Vec<_> = statement_rows(1, Some(1000), Duration::ZERO, fetch)
            .collect()
            .await;
        assert_eq!(got.len(), 501);
        assert!(got[500].is_err());
    }

    #[tokio::test(start_paused = true)]
    async fn calls_are_paced_and_the_first_is_not() {
        let rows: Vec<_> = (0..1100)
            .map(|i| row(&format!("r{i}"), 10_000 + i))
            .collect();
        let bank = Bank::new(rows, false);
        let times = Arc::new(Mutex::new(Vec::new()));
        let mut fetch = bank.fetch();
        let start = Instant::now();
        let record = Arc::clone(&times);
        let paced = move |from, to| {
            record.lock().unwrap().push(start.elapsed());
            fetch(from, to)
        };
        let got: Vec<_> = statement_rows(10_000, Some(20_000), Duration::from_secs(60), paced)
            .collect()
            .await;
        assert_eq!(got.len(), 1100);
        assert_eq!(
            *times.lock().unwrap(),
            [
                Duration::ZERO,
                Duration::from_secs(60),
                Duration::from_secs(120)
            ]
        );
    }

    /// The stream's own wait and a limiter of the same interval, asked before every
    /// attempt (#437): the pages stay one interval apart, also after a repeated call.
    #[tokio::test(start_paused = true)]
    async fn the_pacing_and_a_rate_limiter_do_not_add_up() {
        use monobank_core::{IntervalLimiter, Method, RateLimitContext, RateLimiter};
        let rows: Vec<_> = (0..1100)
            .map(|i| row(&format!("r{i}"), 10_000 + i))
            .collect();
        let bank = Bank::new(rows, false);
        let mut fetch = bank.fetch();
        let minute = Duration::from_secs(60);
        let limiter = Arc::new(IntervalLimiter::new(minute));
        let times = Arc::new(Mutex::new(Vec::new()));
        let record = Arc::clone(&times);
        let start = Instant::now();
        let mut attempts = [1, 2, 1].into_iter();
        // What the client does for a call: the limiter, then the attempt. The second
        // call needs two.
        let paced = move |from, to| {
            let (limiter, record) = (Arc::clone(&limiter), Arc::clone(&record));
            let attempts = attempts.next().unwrap();
            let answer = fetch(from, to);
            async move {
                for _ in 0..attempts {
                    let slot = RateLimitContext::new(&Method::GET, ROUTE, None);
                    limiter.acquire(slot).await?;
                    record.lock().unwrap().push(start.elapsed().as_secs());
                }
                answer.await
            }
        };
        let got: Vec<_> = statement_rows(10_000, Some(20_000), minute, paced)
            .collect()
            .await;
        assert_eq!(got.len(), 1100);
        assert_eq!(*times.lock().unwrap(), [0, 60, 120, 180]);
    }

    #[tokio::test(start_paused = true)]
    async fn dropping_the_stream_stops_the_calls() {
        let rows: Vec<_> = (0..1100)
            .map(|i| row(&format!("r{i}"), 10_000 + i))
            .collect();
        let bank = Bank::new(rows, false);
        let stream = statement_rows(10_000, Some(20_000), Duration::from_secs(60), bank.fetch());
        let first: Vec<_> = stream.take(501).collect().await;
        assert_eq!(first.len(), 501);
        tokio::time::sleep(Duration::from_secs(3600)).await;
        assert_eq!(bank.calls().len(), 2, "no call after the drop");
    }

    /// The pager against a fake bank in any answer order, with bursts of rows at the
    /// range ends and the window edges: every row comes once, newest first, or the
    /// stream ends with a `PageOverflow` at a second that really holds a page or more,
    /// after every newer row.
    /// The pure machine, driven without a runtime.
    mod machine {
        use super::*;

        fn account() -> AccountId {
            AccountId::new("acc")
        }

        fn pager(from: i64, to: Option<i64>, now: i64) -> Result<StatementPager> {
            StatementPager::new(
                &account(),
                Timestamp::from_second(from).unwrap(),
                to.map(|to| Timestamp::from_second(to).unwrap()),
                Timestamp::from_second(now).unwrap(),
            )
        }

        /// The `{from}` and `{to}` of the next call, read from its path.
        fn bounds(pager: &mut StatementPager) -> Option<Result<(i64, i64)>> {
            let call = match pager.next_call()? {
                Ok(call) => call,
                Err(e) => return Some(Err(e)),
            };
            let path = call.request().path().unwrap();
            let mut parts = path.rsplit('/');
            let to = parts.next().unwrap().parse().unwrap();
            let from = parts.next().unwrap().parse().unwrap();
            assert_eq!(parts.next(), Some("acc"), "{path}");
            assert_eq!(
                call.request().limiter_key_str(),
                Some("/personal/statement")
            );
            Some(Ok((from, to)))
        }

        /// [`bounds`] of a walk without an overflow.
        fn asked(pager: &mut StatementPager) -> Option<(i64, i64)> {
            bounds(pager).map(Result::unwrap)
        }

        /// Runs `pager` against `bank`, handing whole answers to `take`, or one row at a
        /// time to `row` and then `end_answer`.
        fn drive(
            mut pager: StatementPager,
            bank: &Bank,
            one_by_one: bool,
        ) -> (Vec<StatementItem>, Option<Error>) {
            let mut fetch = bank.fetch();
            let mut rows = Vec::new();
            while let Some(next) = bounds(&mut pager) {
                let (from, to) = match next {
                    Ok(bounds) => bounds,
                    Err(e) => return (rows, Some(e)),
                };
                let answer = match futures_util::FutureExt::now_or_never(fetch(from, to)) {
                    Some(Ok(answer)) => answer,
                    Some(Err(e)) => return (rows, Some(e)),
                    None => unreachable!("the bank answers at once"),
                };
                if one_by_one {
                    let mut kept = Vec::new();
                    for row in answer {
                        if pager.row(&row) {
                            kept.push(row);
                        }
                    }
                    rows.extend(kept);
                    rows.extend(pager.end_answer());
                } else {
                    rows.extend(pager.take(answer));
                }
            }
            (rows, None)
        }

        #[test]
        fn a_range_that_ends_before_it_starts_is_refused() {
            for (from, to) in [
                (101, Some(100)),
                // `to = None` is now.
                (NOW + DAY, None),
                // `to` is cut to an hour after now.
                (NOW + HOUR + 1, Some(NOW + 40 * DAY)),
            ] {
                let refused = pager(from, to, NOW);
                assert!(
                    matches!(refused, Err(Error::InvalidRequest(_))),
                    "{from} {to:?}"
                );
            }
        }

        #[test]
        fn a_call_asked_again_forgets_the_rows_of_its_broken_answer() {
            // 400 rows, four a second, from 100 to 199: one answer under a page.
            let answer: Vec<StatementItem> = (0..400)
                .map(|i| row(&format!("r{i}"), 199 - i / 4))
                .collect();
            let mut p = pager(100, Some(200), NOW).unwrap();
            assert_eq!(asked(&mut p), Some((100, 200)));
            // The connection breaks after 300 rows.
            let mut given: HashSet<String> = HashSet::new();
            for r in &answer[..300] {
                assert!(p.row(r));
                given.insert(r.id.to_string());
            }
            // The same call again, and its whole answer.
            assert_eq!(asked(&mut p), Some((100, 200)));
            let again = p.take(answer.clone());
            // Every row of it comes again; the caller drops what it has by id.
            assert_eq!(again.len(), 400);
            let new: Vec<_> = again
                .iter()
                .filter(|r| given.insert(r.id.to_string()))
                .collect();
            assert_eq!(new.len(), 100);
            // 400 rows are not a full page: the range is read, no further call.
            assert_eq!(asked(&mut p), None);
        }

        #[test]
        fn the_walk_starts_at_to_cut_to_an_hour_after_now() {
            let mut p = pager(NOW - 60 * DAY, Some(NOW + 40 * DAY), NOW).unwrap();
            assert_eq!(
                asked(&mut p),
                Some((NOW + HOUR - WINDOW_SECONDS, NOW + HOUR))
            );
            let mut p = pager(NOW - 60 * DAY, None, NOW).unwrap();
            assert_eq!(asked(&mut p), Some((NOW - WINDOW_SECONDS, NOW)));
        }

        #[test]
        fn a_later_walk_goes_on_from_to_or_from_an_earlier_now() {
            for (to, want) in [
                (None, NOW),
                (Some(NOW), NOW),
                (Some(NOW - 5), NOW - 5),
                (Some(NOW + 5), NOW),
                (Some(NOW + 40 * DAY), NOW),
            ] {
                let p = pager(100, to, NOW).unwrap();
                assert_eq!(p.resume_from().as_second(), want, "{to:?}");
            }
        }

        #[test]
        fn the_next_call_repeats_until_it_is_answered() {
            let mut p = pager(1, Some(2 * WINDOW_SECONDS + 5), NOW).unwrap();
            let first = asked(&mut p);
            assert_eq!(asked(&mut p), first);
            assert_eq!(p.take(Vec::new()), Vec::<StatementItem>::new());
            assert_ne!(asked(&mut p), first);
        }

        #[test]
        fn windows_go_newest_first_to_the_start() {
            let mut p = pager(1, Some(2 * WINDOW_SECONDS + 5), NOW).unwrap();
            let mut calls = Vec::new();
            while let Some(call) = asked(&mut p) {
                calls.push(call);
                p.take(Vec::new());
            }
            assert_eq!(
                calls,
                [
                    (WINDOW_SECONDS + 5, 2 * WINDOW_SECONDS + 5),
                    (4, WINDOW_SECONDS + 4),
                    (1, 3),
                ]
            );
            assert!(p.next_call().is_none());
        }

        #[test]
        fn a_lone_second_is_asked_with_the_second_before() {
            let mut p = pager(100, Some(100), NOW).unwrap();
            assert_eq!(asked(&mut p), Some((99, 100)));
        }

        #[test]
        fn the_machine_gives_the_rows_of_the_stream() {
            for oldest_first in [false, true] {
                let bank = Bank::new(many_rows(), oldest_first);
                let (rows, error) = drive(
                    pager(1_000_000, Some(1_000_399), NOW).unwrap(),
                    &bank,
                    false,
                );
                assert!(error.is_none(), "{error:?}");
                // Newest first by time, ties in any order, every row once; the calls
                // the stream makes (`full_answers_are_re_anchored_...`).
                assert!(rows.windows(2).all(|w| w[0].time >= w[1].time));
                let mut ids: Vec<String> = rows.iter().map(|r| r.id.to_string()).collect();
                ids.sort();
                let mut want = newest_first_ids(&many_rows());
                want.sort();
                assert_eq!(ids, want);
                let calls = bank.calls();
                assert_eq!(calls.len(), 3, "{calls:?}");
                assert_eq!(calls[0], (1_000_000, 1_000_399));
                assert_eq!(calls[1], (1_000_000, 1_000_000 + (1200 - 500) / 3));
            }
        }

        #[test]
        fn rows_fed_one_at_a_time_come_in_the_answers_order() {
            for oldest_first in [false, true] {
                let bank = Bank::new(many_rows(), oldest_first);
                let (rows, error) =
                    drive(pager(1_000_000, Some(1_000_399), NOW).unwrap(), &bank, true);
                assert!(error.is_none(), "{error:?}");
                let mut ids: Vec<String> = rows.iter().map(|r| r.id.to_string()).collect();
                let unique: HashSet<&String> = ids.iter().collect();
                assert_eq!(unique.len(), ids.len(), "duplicates");
                ids.sort();
                let mut want = newest_first_ids(&many_rows());
                want.sort();
                assert_eq!(ids, want);
            }
        }

        #[test]
        fn a_crowded_second_ends_the_walk_with_page_overflow() {
            let mut rows: Vec<_> = (0..600).map(|i| row(&format!("s{i}"), 500)).collect();
            rows.push(row("newer", 501));
            let bank = Bank::new(rows, false);
            let mut p = pager(400, Some(600), NOW).unwrap();
            let mut got = 0;
            let error = loop {
                let (from, to) = match bounds(&mut p) {
                    Some(Ok(bounds)) => bounds,
                    Some(Err(e)) => break Some(e),
                    None => break None,
                };
                let answer = futures_util::FutureExt::now_or_never(bank.fetch()(from, to))
                    .unwrap()
                    .unwrap();
                got += p.take(answer).len();
            };
            assert_eq!(got, 501);
            assert!(matches!(error, Some(Error::PageOverflow(_))), "{error:?}");
            assert!(
                p.next_call().is_none(),
                "the walk is over after the overflow"
            );
        }

        #[test]
        fn rows_without_a_call_are_ignored() {
            let mut p = pager(100, Some(200), NOW).unwrap();
            assert!(!p.row(&row("x", 150)));
            assert!(p.end_answer().is_empty());
            assert!(p.take(vec![row("x", 150)]).is_empty());
            assert_eq!(asked(&mut p), Some((100, 200)));
        }
    }

    /// Rows that share an id, told apart by their amount.
    mod repeated_ids {
        use super::*;

        fn with_amount(id: &str, time: i64, amount: i64) -> StatementItem {
            StatementItem {
                amount,
                ..row(id, time)
            }
        }

        /// `count` rows with ids of their own, one per second, the oldest at `oldest`.
        fn newer(count: i64, oldest: i64) -> Vec<StatementItem> {
            (0..count)
                .map(|i| row(&format!("n{i}"), oldest + i))
                .collect()
        }

        /// The amounts of the rows with this id, sorted.
        fn amounts(rows: &[StatementItem], id: &str) -> Vec<i64> {
            let mut amounts: Vec<i64> = rows
                .iter()
                .filter(|r| r.id.as_str() == id)
                .map(|r| r.amount)
                .collect();
            amounts.sort_unstable();
            amounts
        }

        /// The rows of `[0, 2000]`, whole answers and row by row, checked to be the same.
        async fn walk(rows: Vec<StatementItem>, oldest_first: bool) -> Vec<StatementItem> {
            let bank = Bank::new(rows, oldest_first);
            let whole: Vec<StatementItem> = collect(&bank, 1, 2000)
                .await
                .into_iter()
                .map(Result::unwrap)
                .collect();
            let mut machine = Walk::new(1, Some(2000), NOW).unwrap();
            let mut single = Vec::new();
            while let Some((from, to)) = machine.next_call().map(Result::unwrap) {
                let answer = bank.fetch()(from, to).await.unwrap();
                single.extend(answer.into_iter().filter(|r| machine.row(r)));
                single.extend(machine.end_answer());
            }
            let sorted = |rows: &[StatementItem]| {
                let mut keys: Vec<_> = rows
                    .iter()
                    .map(|r| (r.time, r.id.to_string(), r.amount))
                    .collect();
                keys.sort();
                keys
            };
            assert_eq!(sorted(&single), sorted(&whole));
            whole
        }

        #[tokio::test]
        async fn the_same_id_at_another_second_is_another_row() {
            for oldest_first in [false, true] {
                // The answer is cut right after X at 900; the older X comes next.
                let mut rows = newer(499, 901);
                rows.extend([with_amount("X", 900, -5), with_amount("X", 890, 5)]);
                rows.push(row("last", 880));
                let got = walk(rows, oldest_first).await;
                assert_eq!(got.len(), 502);
                assert_eq!(amounts(&got, "X"), [-5, 5]);
            }
        }

        #[tokio::test]
        async fn rows_with_one_id_in_the_cut_second_come_as_often_as_the_bank_has_them() {
            for id in ["X", ""] {
                for oldest_first in [false, true] {
                    // The page takes two of the five.
                    let mut rows = newer(498, 901);
                    rows.extend((1..=5).map(|n| with_amount(id, 900, n)));
                    let got = walk(rows, oldest_first).await;
                    assert_eq!(got.len(), 503);
                    assert_eq!(amounts(&got, id), [1, 2, 3, 4, 5]);
                    // Rows alike in everything are counted too.
                    let mut rows = newer(498, 901);
                    rows.extend((1..=5).map(|_| with_amount(id, 900, 7)));
                    let got = walk(rows, oldest_first).await;
                    assert_eq!(amounts(&got, id), [7; 5]);
                }
            }
        }

        /// A payment and its reversal under one id, and the second asked again in another
        /// order, with the payment's hold settled meanwhile.
        #[test]
        fn a_reversal_is_not_the_payment_and_a_changed_payment_still_is() {
            let mut first = newer(499, 901);
            first.push(StatementItem {
                hold: Some(true),
                balance: Some(100),
                ..with_amount("X", 900, -5)
            });
            let next = [with_amount("X", 900, 5), with_amount("X", 900, -5)];
            let mut walk = Walk::new(1, Some(2000), NOW).unwrap();
            assert_eq!(walk.next_call().unwrap().unwrap(), (1, 2000));
            assert_eq!(walk.take(first).len(), 500);
            assert_eq!(walk.next_call().unwrap().unwrap(), (1, 900));
            let given = walk.take(next.to_vec());
            assert_eq!(given, [with_amount("X", 900, 5)]);
        }

        /// A hold that closed with another amount is still the row given; a row that has
        /// the amount given is matched first, whichever comes first, so the other one is
        /// new. The rows go whole and one at a time.
        #[test]
        fn a_hold_that_closes_with_another_amount_is_given_once() {
            let x = |amount| with_amount("X", 900, amount);
            let changed = |amount| StatementItem {
                balance: Some(7),
                ..x(amount)
            };
            let cases = [
                (vec![x(-5)], vec![x(-7)], vec![]),
                (vec![x(-5)], vec![x(-7), x(-5)], vec![x(-7)]),
                (vec![x(-5)], vec![x(-7), changed(-5)], vec![x(-7)]),
                (vec![x(-5)], vec![changed(-5), x(-5)], vec![changed(-5)]),
                // The sign: a reversal of another amount is not the payment.
                (vec![x(-5)], vec![x(7), x(-6)], vec![x(7)]),
                (vec![x(-5)], vec![x(5)], vec![x(5)]),
                (vec![x(-5), x(-5)], vec![x(-1), x(-2), x(-3)], vec![x(-3)]),
                (vec![x(0)], vec![x(1)], vec![x(1)]),
                // Another id, or none.
                (
                    vec![x(-5)],
                    vec![with_amount("Y", 900, -5)],
                    vec![with_amount("Y", 900, -5)],
                ),
                (
                    vec![with_amount("", 900, -5)],
                    vec![with_amount("", 900, -6)],
                    vec![with_amount("", 900, -6)],
                ),
            ];
            for (given, second, want) in cases {
                for one_by_one in [false, true] {
                    let mut first = newer(500 - i64::try_from(given.len()).unwrap(), 901);
                    first.extend(given.clone());
                    let mut walk = Walk::new(1, Some(2000), NOW).unwrap();
                    walk.next_call();
                    walk.take(first);
                    assert_eq!(walk.next_call().unwrap().unwrap(), (1, 900));
                    let got = if one_by_one {
                        let mut got: Vec<_> =
                            second.iter().filter(|r| walk.row(r)).cloned().collect();
                        got.extend(walk.end_answer());
                        got
                    } else {
                        walk.take(second.clone())
                    };
                    assert_eq!(got, want, "{given:?} then {second:?}");
                }
            }
        }

        /// Without an id every field counts.
        #[test]
        fn rows_without_an_id_are_compared_whole() {
            let named = |name: &str| StatementItem {
                description: name.to_owned(),
                ..with_amount("", 900, -5)
            };
            let mut first = newer(499, 901);
            first.push(named("a"));
            let mut walk = Walk::new(1, Some(2000), NOW).unwrap();
            walk.next_call();
            walk.take(first);
            walk.next_call();
            let given = walk.take(vec![named("b"), named("a"), named("a")]);
            assert_eq!(given, [named("b"), named("a")]);
        }

        /// A page of rows without an id, changed in every answer: the walk still ends.
        #[test]
        fn a_crowded_second_that_changes_all_the_time_ends_the_walk() {
            let mut walk = Walk::new(1, Some(2000), NOW).unwrap();
            let mut calls = 0;
            let error = loop {
                if let Err(error) = walk.next_call().unwrap() {
                    break error;
                }
                calls += 1;
                assert!(calls < 10, "runaway");
                let answer = (0..500).map(|i| with_amount("", 900, calls * 1000 + i));
                assert_eq!(walk.take(answer.collect()).len(), 500);
            };
            assert!(matches!(error, Error::PageOverflow(_)), "{error:?}");
            assert!(walk.next_call().is_none());
        }

        #[test]
        fn an_answer_that_broke_off_does_not_use_up_the_rows_given() {
            let mut first = newer(499, 901);
            first.push(with_amount("X", 900, 1));
            let mut walk = Walk::new(1, Some(2000), NOW).unwrap();
            walk.next_call();
            walk.take(first);
            for _ in 0..2 {
                assert_eq!(walk.next_call().unwrap().unwrap(), (1, 900));
                assert!(!walk.row(&with_amount("X", 900, 1)));
                assert!(walk.row(&with_amount("X", 900, 1)));
            }
        }
    }

    mod properties {
        use std::collections::BTreeMap;

        use proptest::prelude::*;

        use super::*;

        /// The rows yielded, the error that ended the stream, and the calls made.
        fn run(
            rows: Vec<StatementItem>,
            from: i64,
            to: i64,
            oldest_first: bool,
            shuffle_seed: Option<u64>,
        ) -> (Vec<StatementItem>, Option<Error>, Vec<(i64, i64)>) {
            let rows = Arc::new(rows);
            let calls = Arc::new(Mutex::new(Vec::new()));
            let record = Arc::clone(&calls);
            let fetch = move |f: i64, t: i64| {
                assert!(f < t, "from >= to: {f}..{t}");
                assert!(t - f <= WINDOW_SECONDS, "window longer than 31 days");
                let mut calls = record.lock().unwrap();
                calls.push((f, t));
                assert!(calls.len() < 10_000, "runaway");
                drop(calls);
                std::future::ready(Ok(answer(&rows, f, t, oldest_first, shuffle_seed)))
            };
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_time()
                .build()
                .unwrap();
            let got: Vec<Result<StatementItem>> =
                runtime.block_on(statement_rows(from, Some(to), Duration::ZERO, fetch).collect());
            let mut yielded = Vec::new();
            let mut error = None;
            for item in got {
                assert!(error.is_none(), "an item after the error");
                match item {
                    Ok(row) => yielded.push(row),
                    Err(e) => error = Some(e),
                }
            }
            let calls = calls.lock().unwrap().clone();
            (yielded, error, calls)
        }

        /// [`run`] through the blocking iterator.
        fn run_blocking(
            rows: &[StatementItem],
            from: i64,
            to: i64,
            oldest_first: bool,
            shuffle_seed: Option<u64>,
        ) -> (Vec<StatementItem>, Option<Error>, Vec<(i64, i64)>) {
            let mut calls = Vec::new();
            let mut yielded = Vec::new();
            let mut error = None;
            let fetch = |f: i64, t: i64| {
                assert!(f < t, "from >= to: {f}..{t}");
                assert!(t - f <= WINDOW_SECONDS, "window longer than 31 days");
                calls.push((f, t));
                assert!(calls.len() < 10_000, "runaway");
                Ok(answer(rows, f, t, oldest_first, shuffle_seed))
            };
            for item in statement_rows_blocking(from, Some(to), Duration::ZERO, fetch) {
                assert!(error.is_none(), "an item after the error");
                match item {
                    Ok(row) => yielded.push(row),
                    Err(e) => error = Some(e),
                }
            }
            (yielded, error, calls)
        }

        /// What tells the rows apart: some share an id, so the amount too. Not the
        /// fields `answer` changes.
        fn marks(rows: &[StatementItem]) -> Vec<(String, i64)> {
            rows.iter().map(|r| (r.id.to_string(), r.amount)).collect()
        }

        /// Whether the bank changes the row's amount from answer to answer, but not its
        /// sign: a hold that closes with another amount.
        fn moves(row: &StatementItem) -> bool {
            row.id.as_str().starts_with("moving")
        }

        /// How often each row is there. Of an amount that changes only the sign is known.
        fn counted<'a>(
            rows: impl IntoIterator<Item = &'a StatementItem>,
        ) -> BTreeMap<(i64, String, i64), usize> {
            let mut counts = BTreeMap::new();
            for r in rows {
                let amount = if moves(r) {
                    r.amount.signum()
                } else {
                    r.amount
                };
                let key = (r.time.as_second(), r.id.to_string(), amount);
                *counts.entry(key).or_default() += 1;
            }
            counts
        }

        /// The bank's answer to `f..=t`: newest first, the order inside a second another
        /// one for each `t`, cut to a page (the bank keeps the newest), then reversed or
        /// shuffled as the case says. Rows with an id have another balance and hold in
        /// each answer.
        fn answer(
            rows: &[StatementItem],
            f: i64,
            t: i64,
            oldest_first: bool,
            shuffle_seed: Option<u64>,
        ) -> Vec<StatementItem> {
            let mut answer: Vec<StatementItem> = rows
                .iter()
                .filter(|r| (f..=t).contains(&r.time.as_second()))
                .cloned()
                .collect();
            // Rows alike in everything stay side by side, which changes nothing.
            let tie = |r: &StatementItem| {
                (r.amount ^ t)
                    .wrapping_mul(0x5851_F42D_4C95_7F2D)
                    .rotate_left(29)
            };
            answer.sort_by_key(|r| (std::cmp::Reverse(r.time), tie(r)));
            answer.truncate(PAGE_ROWS);
            for r in answer.iter_mut().filter(|r| !r.id.as_str().is_empty()) {
                r.balance = Some(t);
                r.hold = Some(t % 2 == 0);
                if moves(r) {
                    r.amount *= 1 + t % 3;
                }
            }
            if oldest_first {
                answer.reverse();
            }
            if let Some(seed) = shuffle_seed {
                // Another order for each `t`.
                let mut seed = seed ^ t.unsigned_abs();
                // A fixed pseudo-random shuffle, so a failing case repeats.
                for i in (1..answer.len()).rev() {
                    seed = seed
                        .wrapping_mul(6_364_136_223_846_793_005)
                        .wrapping_add(1_442_695_040_888_963_407);
                    let j = usize::try_from(seed >> 33).unwrap() % (i + 1);
                    answer.swap(i, j);
                }
            }
            answer
        }

        /// [`run`] on the pure machine: whole answers through `take`, or rows one at a
        /// time.
        fn run_machine(
            rows: &[StatementItem],
            from: i64,
            to: i64,
            oldest_first: bool,
            shuffle_seed: Option<u64>,
            one_by_one: bool,
        ) -> (Vec<StatementItem>, Option<Error>, Vec<(i64, i64)>) {
            let mut pager = StatementPager::new(
                &AccountId::new("acc"),
                Timestamp::from_second(from).unwrap(),
                Some(Timestamp::from_second(to).unwrap()),
                // Far after the rows, so nothing is cut.
                Timestamp::from_second(to + 10 * WINDOW_SECONDS).unwrap(),
            )
            .unwrap();
            let (mut yielded, mut calls) = (Vec::new(), Vec::new());
            while let Some(call) = pager.next_call() {
                let call = match call {
                    Ok(call) => call,
                    Err(e) => return (yielded, Some(e), calls),
                };
                let path = call.request().path().unwrap();
                let mut parts = path.rsplit('/');
                let t: i64 = parts.next().unwrap().parse().unwrap();
                let f: i64 = parts.next().unwrap().parse().unwrap();
                calls.push((f, t));
                assert!(calls.len() < 10_000, "runaway");
                let answer = answer(rows, f, t, oldest_first, shuffle_seed);
                if one_by_one {
                    let mut kept = Vec::new();
                    for row in answer {
                        if pager.row(&row) {
                            kept.push(row);
                        }
                    }
                    yielded.extend(kept);
                    yielded.extend(pager.end_answer());
                } else {
                    yielded.extend(pager.take(answer));
                }
            }
            (yielded, None, calls)
        }

        fn check(
            rows: &[StatementItem],
            from: i64,
            to: i64,
            oldest_first: bool,
            shuffle_seed: Option<u64>,
        ) -> std::result::Result<(), TestCaseError> {
            let (got, error, calls) = run(rows.to_vec(), from, to, oldest_first, shuffle_seed);
            // The machine, which the stream runs, gives the same rows and calls; fed one row
            // at a time, the same rows in the answers' order.
            let (whole, whole_error, whole_calls) =
                run_machine(rows, from, to, oldest_first, shuffle_seed, false);
            prop_assert_eq!(marks(&whole), marks(&got));
            prop_assert_eq!(&whole_calls, &calls);
            // The same error: none, or an overflow at the same second.
            let overflow_at = |e: &Option<Error>| match e {
                None => Ok(None),
                Some(Error::PageOverflow(o)) => Ok(Some(o.at())),
                Some(other) => Err(other.to_string()),
            };
            prop_assert_eq!(overflow_at(&whole_error), overflow_at(&error));
            // The blocking iterator, the same step machine on the calling thread: the same
            // rows in the same order, the same calls, the same end.
            let (blocking, blocking_error, blocking_calls) =
                run_blocking(rows, from, to, oldest_first, shuffle_seed);
            prop_assert_eq!(marks(&blocking), marks(&got));
            prop_assert_eq!(&blocking_calls, &calls);
            prop_assert_eq!(overflow_at(&blocking_error), overflow_at(&error));
            let (single, single_error, single_calls) =
                run_machine(rows, from, to, oldest_first, shuffle_seed, true);
            let mut single_rows = marks(&single);
            let mut got_rows = marks(&got);
            single_rows.sort();
            got_rows.sort();
            prop_assert_eq!(single_rows, got_rows);
            prop_assert_eq!(&single_calls, &calls);
            prop_assert_eq!(overflow_at(&single_error), overflow_at(&error));
            let in_range = |r: &&StatementItem| (from..=to).contains(&r.time.as_second());
            let mut per_second: BTreeMap<i64, usize> = BTreeMap::new();
            for r in rows.iter().filter(in_range) {
                *per_second.entry(r.time.as_second()).or_default() += 1;
            }
            let want = counted(rows.iter().filter(in_range));
            let yielded = counted(&got);
            for (key, count) in &yielded {
                prop_assert!(
                    want.get(key).is_some_and(|held| count <= held),
                    "{:?} given {} times; calls {:?}",
                    key,
                    count,
                    calls
                );
            }
            prop_assert!(got.iter().all(|r| in_range(&r)), "a row out of range");
            prop_assert!(
                got.windows(2).all(|w| w[0].time >= w[1].time),
                "not newest first"
            );
            match error {
                None => prop_assert_eq!(yielded, want, "missing rows; calls {:?}", calls),
                Some(Error::PageOverflow(overflow)) => {
                    let at = overflow.at().as_second();
                    let held = per_second.get(&at).copied().unwrap_or(0);
                    prop_assert!(
                        held >= PAGE_ROWS,
                        "false PageOverflow at {} holding {} rows; calls {:?}",
                        at,
                        held,
                        calls
                    );
                    for (key, held) in want.iter().filter(|(key, _)| key.0 > at) {
                        prop_assert_eq!(yielded.get(key), Some(held), "a newer row missing");
                    }
                }
                Some(e) => prop_assert!(false, "unexpected error {e:?}"),
            }
            Ok(())
        }

        type Case = (Vec<StatementItem>, i64, i64, bool, Option<u64>);

        fn case() -> impl Strategy<Value = Case> {
            let from = 1_700_000_000_i64;
            (
                prop_oneof![
                    0_i64..30,
                    (0_i64..120).prop_map(|days| days * DAY + 7),
                    Just(WINDOW_SECONDS + 1),
                    Just(2 * WINDOW_SECONDS + 3600),
                ],
                proptest::collection::vec((0_u32..6, 0_i64..40, 1_usize..420, 0_i64..11), 0..8),
                any::<bool>(),
                proptest::option::of(any::<u64>()),
            )
                .prop_map(move |(len, bursts, oldest_first, shuffle)| {
                    let to = from + len;
                    let mut rows = Vec::new();
                    for (anchor, offset, count, naming) in bursts {
                        // Bursts near the range ends and the window edges.
                        let base = match anchor {
                            0 => from,
                            1 => to,
                            2 => to - WINDOW_SECONDS,
                            3 => to - WINDOW_SECONDS - 1,
                            4 => to - 2 * WINDOW_SECONDS - 1,
                            _ => from + len / 2,
                        };
                        let time = (base + offset - 20).clamp(from - 2, to + 2);
                        for _ in 0..count {
                            let n = i64::try_from(rows.len()).unwrap();
                            let (id, amount) = match naming {
                                // Some without an id, some alike in everything.
                                0 => (String::new(), n),
                                1 => (String::new(), n % 3),
                                // A few ids, shared with other seconds too.
                                2 => (format!("shared{}", n % 5), n),
                                3 => (format!("shared{}", n % 5), n % 2),
                                // A payment and its reversal under one id.
                                4 | 5 => {
                                    let sign = if n % 2 == 0 { -1 } else { 1 };
                                    (format!("pay{}", n / 2), sign * (n / 2 + 1))
                                }
                                // The same with an amount that changes.
                                6 => (format!("moving{}", n % 5), n),
                                7 => {
                                    let sign = if n % 2 == 0 { -1 } else { 1 };
                                    (format!("moving-pay{}", n / 2), sign * (n / 2 + 1))
                                }
                                8 => (format!("moving-id{n}"), -n),
                                _ => (format!("id{n:06}"), n),
                            };
                            rows.push(StatementItem {
                                amount,
                                ..row(&id, time)
                            });
                        }
                    }
                    (rows, from, to, oldest_first, shuffle)
                })
        }

        proptest! {
            #![proptest_config(ProptestConfig { cases: 3000, ..ProptestConfig::default() })]
            #[test]
            fn every_row_once_or_a_true_overflow((rows, from, to, oldest_first, shuffle) in case()) {
                check(&rows, from, to, oldest_first, shuffle)?;
            }
        }

        #[test]
        fn rows_split_over_two_seconds_are_not_an_overflow() {
            // Found by the property: 229 + 271 rows, re-anchored to a lone second.
            let mut rows: Vec<_> = (0..229).map(|i| row(&format!("a{i}"), 100)).collect();
            rows.extend((0..271).map(|i| row(&format!("b{i}"), 101)));
            check(&rows, 100, 101, false, None).unwrap();
            check(&rows, 100, 200, true, Some(7)).unwrap();
        }
    }
}
