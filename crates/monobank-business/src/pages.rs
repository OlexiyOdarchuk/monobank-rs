//! Paginators: the statement by time, salary contacts by offset.
//!
//! The statement endpoint has no cursor: a call returns at most `limit` rows of a
//! period, and the stream narrows the period past the rows it has. What the bank does
//! with the period is not documented, so the pager reads it from the answers:
//!
//! - whether `{from}` and `{to}` are included (the spec's example suggests `{to}` is).
//!   The pager sends one second more on each side and drops the rows there, which is
//!   right either way. A row in such a second shows the bank includes that bound;
//!   from then on the exact bound goes out, so that a neighbouring second cannot take
//!   room in a full answer. The second after the period is left out when it is yet to
//!   come (at the walk's end only), unless one second is asked for: if the bank leaves `{to}` out, the rows of the
//!   walk's last second come only to a later walk that starts there. Equal bounds never go out (go-monobank-sdk's B8: the bank
//!   answers 400): one second goes out with a neighbour, whose rows are dropped.
//! - which end of the period a full answer keeps. The spec says the default
//!   (`direction=DOWN`, deprecated) is oldest first; go-monobank-sdk could not confirm
//!   it. The pager reads the order of each answer from its rows, refuses an answer that
//!   is not sorted by time, and remembers the first order it sees.
//!
//! No call asks for more than 31 days, bounds included: the spec states no limit,
//! and the personal API's is 31 days and 1 hour. The walk ends at `to`, or now, but
//! at most an hour after now ([`statement_walk_end`], #276): no row is later, and
//! oldest first a far `to` would cost one empty call per 31 days. A full answer of
//! one second means
//! that second holds a page of rows or more: no window can split it, so the rest is
//! read on both sides and the stream ends with [`PageOverflow`] for the first such
//! second.
//!
//! After a full answer the second where it was cut is asked again, so the rows given at
//! it come again. Each row given leaves out one row at most ([`not_given`]): an equal row;
//! then, unless the answer has more rows of the id, second and reversal flag than were given
//! (one is new, and which one is not known: all are given), one with an amount of the same
//! sign, or with 0 on one side. An id alone does not say it: nothing says which
//! id a reversal has, and an id may be empty. Neither does the order of the rows, which may
//! differ from answer to answer.
//!
//! A row that cannot be read is given as an error in its place, and it still counts: towards
//! a full answer and, if its time can be read and fits the order of the rows around it, for
//! the second where the answer was cut ([`placed`]). A full answer in which the rows with a
//! time are all of one second, and others may be of another, does not say where to go on, so
//! the walk ends with an error.

#[cfg(any(feature = "tokio", feature = "blocking"))]
use alloc::collections::BTreeSet;
use core::cmp::Ordering;
#[cfg(feature = "tokio")]
use core::future::Future;

#[cfg(feature = "tokio")]
use futures_util::Stream;
use jiff::Timestamp;
use monobank_core::{
    DecodeError, Error, PageOverflow, Result, RowError, Rows, in_place, statement_walk_end,
};
use monobank_core::{Method, StatusCode};

use crate::calls::{self, Call};
#[cfg(any(feature = "tokio", feature = "blocking"))]
use crate::common::Page;
use crate::common::{Iban, invalid, require_iban, second};
use crate::prelude::*;
#[cfg(all(test, any(feature = "tokio", feature = "blocking")))]
use crate::salary::CONTACTS as CONTACTS_ROUTE;
#[cfg(any(feature = "tokio", feature = "blocking"))]
use crate::salary::{SalaryContact, SalaryContactId, SalaryContactPage};
use crate::statement::StatementItem;

/// The path template of the statement, for errors.
pub(crate) const STATEMENT_ROUTE: &str = "/ext/v1/statement/{account}/{from}/{to}";

/// The rows the statement stream asks for per call: the most the spec allows.
pub(crate) const STATEMENT_PAGE_ROWS: u16 = 500;

/// The longest span one call asks for, from `{from}` to `{to}`: 31 days.
pub(crate) const MAX_CALL_SECONDS: i64 = 31 * 24 * 60 * 60;

/// The rows of `[from, to]` (Unix seconds, inclusive; `to = None` is the time of the
/// first poll), fetched with `fetch(wire_from, wire_to)`, which asks for `page_rows`
/// rows. The wire bounds always differ and are at most [`MAX_CALL_SECONDS`] apart.
#[cfg(feature = "tokio")]
pub(crate) fn statement_rows<F, Fut, A>(
    from: i64,
    to: Option<i64>,
    page_rows: usize,
    fetch: F,
) -> impl Stream<Item = Result<StatementItem>>
where
    F: FnMut(i64, i64) -> Fut,
    Fut: Future<Output = Result<A>>,
    A: Into<Rows<Vec<StatementItem>>>,
{
    statement_rows_in_parts(from, to, page_rows, MAX_CALL_SECONDS, fetch)
}

/// [`statement_rows`] with calls at most `max_call` seconds apart (2 or more), so
/// tests can use short parts.
#[cfg(feature = "tokio")]
fn statement_rows_in_parts<F, Fut, A>(
    from: i64,
    to: Option<i64>,
    page_rows: usize,
    max_call: i64,
    fetch: F,
) -> impl Stream<Item = Result<StatementItem>>
where
    F: FnMut(i64, i64) -> Fut,
    Fut: Future<Output = Result<A>>,
    A: Into<Rows<Vec<StatementItem>>>,
{
    let clock = || Timestamp::now().as_second();
    statement_rows_with_clock(from, to, page_rows, max_call, clock, fetch)
}

/// [`statement_rows_in_parts`] with the clock (Unix seconds) as an input, read once at
/// the first poll, so tests can fix "now".
#[cfg(feature = "tokio")]
fn statement_rows_with_clock<F, Fut, A>(
    from: i64,
    to: Option<i64>,
    page_rows: usize,
    max_call: i64,
    clock: fn() -> i64,
    fetch: F,
) -> impl Stream<Item = Result<StatementItem>>
where
    F: FnMut(i64, i64) -> Fut,
    Fut: Future<Output = Result<A>>,
    A: Into<Rows<Vec<StatementItem>>>,
{
    let state = StatementStream {
        fetch,
        clock,
        from,
        to,
        page_rows,
        max_call,
        started: false,
        walk: None,
        rows: Vec::new().into_iter(),
    };
    futures_util::stream::unfold(state, |mut state| async move {
        let row = state.next_row().await?;
        Some((row, state))
    })
}

/// The stream's loop around a [`Walk`]: it fetches the walk's calls and hands out
/// their rows one at a time.
#[cfg(feature = "tokio")]
struct StatementStream<F> {
    fetch: F,
    /// "Now" in Unix seconds, read once at the first poll.
    clock: fn() -> i64,
    from: i64,
    to: Option<i64>,
    page_rows: usize,
    max_call: i64,
    started: bool,
    /// `None` before the first poll and after an error.
    walk: Option<Walk>,
    rows: vec::IntoIter<Result<StatementItem>>,
}

#[cfg(feature = "tokio")]
impl<F> StatementStream<F> {
    async fn next_row<Fut, A>(&mut self) -> Option<Result<StatementItem>>
    where
        F: FnMut(i64, i64) -> Fut,
        Fut: Future<Output = Result<A>>,
        A: Into<Rows<Vec<StatementItem>>>,
    {
        loop {
            if let Some(row) = self.rows.next() {
                return Some(row);
            }
            if !self.started {
                self.started = true;
                let now = (self.clock)();
                match Walk::new(self.from, self.to, now, self.page_rows, self.max_call) {
                    Ok(walk) => self.walk = Some(walk),
                    Err(e) => return Some(Err(e)),
                }
            }
            let walk = self.walk.as_mut()?;
            let (from, to) = match walk.next_call()? {
                Ok(bounds) => bounds,
                Err(e) => return Some(Err(e)),
            };
            match (self.fetch)(from, to).await {
                Ok(answer) => self.rows = walk.take(answer).into_iter(),
                Err(e) => {
                    self.walk = None;
                    return Some(Err(e));
                }
            }
        }
    }
}

/// A statement walk without I/O: which call comes next, and which operations of its
/// answer are new. Both ends of the period are included, in whole seconds; the walk
/// ends at `to`, or `now` for `to = None`, but at most an hour after `now`.
///
/// [`Client::statement_stream`] runs this machine and
/// documents the walk (parts of 31 days, the bank's order read from its answers, a full
/// answer of 500 asked again from the second where it was cut). A front-end of your
/// own (a blocking client, a device) runs it the same way:
///
/// 1. [`next_call`](Self::next_call) gives the [`Call`] to send; `None` at the end of
///    the walk; once, at the very end, [`Error::PageOverflow`] when 500 operations or
///    more share one second, or [`Error::Decode`] when the walk cannot go on.
/// 2. Its answer, read with [`Call::finish`], goes to [`take`](Self::take), which
///    returns the new operations in the bank's order, an [`Error::Row`] in the place of
///    each that cannot be read.
/// 3. Go back to 1. There is no wait of its own: pace the calls as the bank's limits
///    for the company require.
///
/// The pager does not see errors of the calls: [`next_call`](Self::next_call) gives the
/// same call until an answer to it is taken. When a call fails, send it again, or
/// stop: the operations given out so far are correct.
///
/// ```
/// use monobank_business::calls::StatementPager;
/// use monobank_business::{Iban, Timestamp};
///
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let now = Timestamp::from_second(1_767_225_600)?;
/// let from = Timestamp::from_second(1_764_633_600)?;
/// let iban = Iban::new("UA293220010000026000000000001");
/// let mut pager = StatementPager::new(&iban, from, None, now)?;
/// while let Some(call) = pager.next_call() {
///     let call = call?;
///     // Send `call.request()` with the token, read the answer with `call.finish(..)`.
///     # let _ = call;
///     let answer = monobank_business::Rows::default();
///     for row in pager.take(answer) {
///         match row {
///             Ok(row) => println!("{} {:?}", row.time, row.amount()),
///             // One operation is missing, and the walk goes on.
///             Err(error) => eprintln!("{error}"),
///         }
///     }
/// }
/// # Ok(())
/// # }
/// ```
#[cfg_attr(
    any(feature = "tokio", feature = "blocking"),
    doc = "[`Client::statement_stream`]: crate::LinkClient::statement_stream"
)]
#[cfg_attr(
    not(any(feature = "tokio", feature = "blocking")),
    doc = concat!(
        "[`Client::statement_stream`]: https://docs.rs/monobank-business/",
        env!("CARGO_PKG_VERSION"),
        "/monobank_business/struct.Client.html#method.statement_stream"
    )
)]
#[derive(Debug)]
pub struct StatementPager {
    account: Iban,
    walk: Walk,
    resume_from: Timestamp,
}

impl StatementPager {
    /// A walk over the operations of `account` from `from` to `to`, both included
    /// (`to = None`: until `now`). `now` stands for the current time; the walk ends at
    /// most an hour after it.
    ///
    /// To go on later, start the next walk at [`resume_from`](Self::resume_from) and skip
    /// the operations you already have.
    /// If your clock may be ahead of the bank's, start a little earlier: you skip the
    /// rows you already have anyway.
    ///
    /// # Errors
    ///
    /// [`Error::InvalidRequest`]: `account` is not an IBAN; `from` is before 1970; `to` is
    /// before `from`; with `to = None`, `from` is after `now`; or `from` is more than
    /// an hour after `now` (the end of the walk is cut to that hour, so nothing would
    /// be left to read).
    pub fn new(
        account: &Iban,
        from: Timestamp,
        to: Option<Timestamp>,
        now: Timestamp,
    ) -> Result<Self> {
        require_iban(account, "the account")?;
        let walk = Walk::new(
            from.as_second(),
            to.map(Timestamp::as_second),
            now.as_second(),
            usize::from(STATEMENT_PAGE_ROWS),
            MAX_CALL_SECONDS,
        )?;
        Ok(Self {
            account: account.clone(),
            walk,
            resume_from: to.map_or(now, |to| to.min(now)),
        })
    }

    /// Where a later walk goes on once this one is over: its `to`, or its `now` if that is
    /// earlier (later rows were still to come) or `to` was `None`. The next walk reads
    /// that second again, as one may still come in it: skip the operations you already have.
    /// If your clock may be ahead of the bank's, start a little earlier: you skip the
    /// rows you already have anyway.
    #[must_use]
    pub fn resume_from(&self) -> Timestamp {
        self.resume_from
    }

    /// The next call to send: `GET /ext/v1/statement/{account}/{from}/{to}?limit=500`,
    /// at most 31 days, bounds included. The same call until its answer is taken.
    ///
    /// # Errors
    ///
    /// [`Error::PageOverflow`], once, after the last call: 500 operations or more share
    /// one second, so some of them may be missing. [`at`](crate::PageOverflow::at) is
    /// the first such second the walk met; every operation of every other second was
    /// given out.
    ///
    /// [`Error::Decode`], once and as the end too, when the last answer does not say what is
    /// left: it is not sorted by time, has an operation outside the period asked, or is full
    /// and rows in it have no time that can be read.
    pub fn next_call(&mut self) -> Option<Result<Call<Rows<Vec<StatementItem>>>>> {
        Some(
            self.walk
                .next_call()?
                .map(|(from, to)| calls::statement_window(&self.account, from, to)),
        )
    }

    /// The answer to the last call: its operations not given out before, in the bank's
    /// order, and an [`Error::Row`] in the place of each that cannot be read. An answer with
    /// no call waiting for it is ignored, and so is one that the walk cannot use:
    /// [`next_call`](Self::next_call) then says why.
    pub fn take(&mut self, answer: Rows<Vec<StatementItem>>) -> Vec<Result<StatementItem>> {
        self.walk.take(answer)
    }
}

/// The statement walk without I/O, in Unix seconds: [`next_call`](Self::next_call)
/// gives the bounds of the next call, [`take`](Self::take) reads its answer. The
/// stream and the public pager run it.
#[derive(Debug)]
pub(crate) struct Walk {
    page_rows: usize,
    /// The longest span of one call.
    max_call: i64,
    /// The last second of the walk, if the one after it is yet to come.
    open_end: Option<i64>,
    /// The windows still to read; the last one is read next.
    windows: Vec<Window>,
    /// The call handed out by `next_call` and not answered yet: its window and the
    /// bounds sent.
    asked: Option<(Window, i64, i64)>,
    /// Rows given out at a second where a full answer was cut: a window still to read
    /// holds that second, so they may come again. Kept until no window does, even when a
    /// later answer (from a bank whose rows changed) is cut elsewhere.
    given: Vec<StatementItem>,
    /// The same for the rows that could not be read: their second and mark.
    given_lost: Vec<(i64, u128)>,
    /// The first crowded second, reported after every other row.
    overflow: Option<PageOverflow>,
    /// Why the walk cannot go on; no window is left then.
    failure: Option<Error>,
    /// Whether an answer had a row at the `{from}` or `{to}` it was asked for.
    includes_from: bool,
    includes_to: bool,
    /// The bank's order, from the first answer that showed one.
    order: Order,
}

/// A part of the period, both ends inclusive.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Window {
    from: i64,
    to: i64,
    /// For one second sent with a neighbour while the order is unknown: the first
    /// neighbour hid it, so the other one is used.
    other_side: bool,
}

impl Window {
    fn new(from: i64, to: i64) -> Self {
        Self {
            from,
            to,
            other_side: false,
        }
    }
}

/// The order of an answer by time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Order {
    OldestFirst,
    NewestFirst,
    /// Every row in one second (or no rows).
    Unknown,
}

impl Walk {
    /// A walk over `[from, to]` (`to = None` is `now`), cut at an hour after `now`,
    /// asking for `page_rows` rows per call, calls at most `max_call` seconds apart
    /// (2 or more).
    ///
    /// # Errors
    ///
    /// [`Error::InvalidRequest`]: `from` is before 1970, after `to`, more than an hour
    /// after `now` (after `now` with `to = None`), or the walk would end at the last
    /// time there is.
    pub(crate) fn new(
        from: i64,
        to: Option<i64>,
        now: i64,
        page_rows: usize,
        max_call: i64,
    ) -> Result<Self> {
        if from < 0 {
            return Err(invalid("the statement must not start before 1970"));
        }
        // `to`, or now, at most an hour after now (#276): no row is later, and the
        // oldest-first walk would spend a call on every 31 days up to a far `to`.
        let to = statement_walk_end(from, to, now)?;
        // The second after `to` goes out too, and must be a time.
        if to >= Timestamp::MAX.as_second() {
            return Err(invalid(
                "the statement range ends after the last time there is",
            ));
        }
        Ok(Self {
            page_rows,
            max_call,
            open_end: (to >= now).then_some(to),
            windows: vec![Window::new(from, to)],
            asked: None,
            given: Vec::new(),
            given_lost: Vec::new(),
            overflow: None,
            failure: None,
            includes_from: false,
            includes_to: false,
            order: Order::Unknown,
        })
    }

    /// The `{from}` and `{to}` of the next call; the same until its answer is taken.
    /// `Some(Err(..))` once at the end when a second held a page of rows or more, or when
    /// an answer does not say how to go on;
    /// `None` when the walk is over.
    pub(crate) fn next_call(&mut self) -> Option<Result<(i64, i64)>> {
        // Two seconds for the bounds' neighbours. Parts are read oldest first, so the
        // stream is in one order when the bank's is oldest first (the spec's).
        let longest = self.max_call - 2;
        loop {
            let Some(&window) = self.windows.last() else {
                self.asked = None;
                let overflow = self.overflow.take().map(Error::from);
                return self.failure.take().or(overflow).map(Err);
            };
            if window.to - window.from > longest {
                self.windows.pop();
                let last = window.from + longest;
                self.windows.push(Window::new(last + 1, window.to));
                self.windows.push(Window::new(window.from, last));
                continue;
            }
            let (lo, hi) = self.wire(window);
            self.asked = Some((window, lo, hi));
            return Some(Ok((lo, hi)));
        }
    }

    /// The answer to the call [`next_call`](Self::next_call) gave: its rows not given
    /// before, in the bank's order. Without a call waiting for it, the answer is
    /// ignored. After an answer that the walk cannot use, `next_call` gives the error.
    pub(crate) fn take(
        &mut self,
        answer: impl Into<Rows<Vec<StatementItem>>>,
    ) -> Vec<Result<StatementItem>> {
        let Some((window, lo, hi)) = self.asked.take() else {
            return Vec::new();
        };
        let rows = self
            .read(window, answer.into(), (lo, hi))
            .unwrap_or_else(|error| {
                self.fail(error);
                Vec::new()
            });
        rows.into_iter()
            .map(|item| item.row.map_err(Error::from))
            .collect()
    }

    /// Ends the walk with `error`.
    fn fail(&mut self, error: Error) {
        self.windows.clear();
        self.overflow = None;
        self.failure = Some(error);
    }

    fn read(
        &mut self,
        window: Window,
        answer: Rows<Vec<StatementItem>>,
        (lo, hi): (i64, i64),
    ) -> Result<Vec<Item>> {
        let answer = placed(answer, (lo, hi), self.order)?;
        let order = order_of(&answer);
        self.learn(&answer, window, lo, hi, order);
        let full = answer.len() >= self.page_rows;
        if full && self.wire(window) != (lo, hi) {
            // The answer taught something that changes what goes out, so a full answer
            // may have spent room on rows the new bounds leave out. Either it had rows
            // of a neighbouring second, which showed the bank includes that bound and
            // so the exact bound goes out; or, for one second, it showed the bank's
            // order, which picks the other neighbour (`wire`). Ask again; nothing is
            // given. Knowledge only grows, so this happens at most three times per
            // walk.
            return Ok(Vec::new());
        }
        let timeless = |item: Option<&Item>| item.is_none_or(|item| item.time.is_none());
        if full && order == Order::Unknown && (timeless(answer.first()) || timeless(answer.last()))
        {
            // The rows before or after that second may be of others.
            let rows = self.emit(inside(answer, window), None);
            self.fail(unexpected(
                "a whole page has no time that can be read where the next one could start, so \
                 the rest of the statement cannot be asked for",
            ));
            return Ok(rows);
        }
        if window.from == window.to {
            self.one_second(window, answer, full, order, (lo, hi))
        } else {
            self.span(window, answer, full, order)
        }
    }

    /// The bounds to send for `window`. One more second on a side whose inclusion is
    /// not known (none before second 0, and none yet to come); for one second whose both bounds are known
    /// to be included, a neighbour: the one the bank's order puts after it, the
    /// second after while the order is unknown, then the second before.
    fn wire(&self, window: Window) -> (i64, i64) {
        let lo = if self.includes_from || window.from == 0 {
            window.from
        } else {
            window.from - 1
        };
        // Only at the walk's end. A window cut before it may lie after `now` too (the
        // client's clock is behind, `to` is ahead), and nothing would ask for its last
        // second again.
        let yet_to_come = self.open_end == Some(window.to) && window.from < window.to;
        let hi = if self.includes_to || yet_to_come {
            window.to
        } else {
            window.to + 1
        };
        if lo < hi {
            return (lo, hi);
        }
        let s = window.from;
        let newest_first = match self.order {
            Order::NewestFirst => true,
            Order::OldestFirst => false,
            Order::Unknown => window.other_side,
        };
        if newest_first && s > 0 {
            (s - 1, s)
        } else {
            (s, s + 1)
        }
    }

    fn learn(&mut self, answer: &[Item], window: Window, lo: i64, hi: i64, order: Order) {
        let has = |at: i64| answer.iter().any(|item| item.time == Some(at));
        if lo < window.from && has(lo) {
            self.includes_from = true;
        }
        if hi > window.to && has(hi) {
            self.includes_to = true;
        }
        if self.order == Order::Unknown {
            self.order = order;
        }
    }

    /// A window of two seconds or more. A full answer here has no row outside it
    /// (see `read`).
    fn span(
        &mut self,
        window: Window,
        answer: Vec<Item>,
        full: bool,
        order: Order,
    ) -> Result<Vec<Item>> {
        let rows = inside(answer, window);
        if !full {
            // The bank had no more rows in the window than it sent.
            let rows = self.emit(rows, None);
            self.done();
            return Ok(rows);
        }
        // The last row with a time is the newest of an oldest-first answer and the oldest of a
        // newest-first one: the second where the answer was cut. The window keeps it.
        let cut = last_time(&rows).unwrap_or(window.from);
        let rows = match order {
            Order::OldestFirst | Order::NewestFirst => {
                let rows = self.emit(rows, Some(cut));
                if let Some(top) = self.windows.last_mut() {
                    if order == Order::OldestFirst {
                        top.from = cut;
                    } else {
                        top.to = cut;
                    }
                }
                self.forget_read_rows();
                rows
            }
            Order::Unknown => {
                // A full answer within one second: it holds a page of rows or more.
                // The rest of the window is read on both sides of it.
                let rows = self.emit(rows, None);
                self.windows.pop();
                self.crowded(cut)?;
                let older = (window.from < cut).then(|| Window::new(window.from, cut - 1));
                let newer = (cut < window.to).then(|| Window::new(cut + 1, window.to));
                let (first, then) = if self.order == Order::NewestFirst {
                    (newer, older)
                } else {
                    (older, newer)
                };
                self.windows.extend(then);
                self.windows.extend(first);
                self.forget_read_rows();
                rows
            }
        };
        Ok(rows)
    }

    /// A window of one second `s`, sent with a neighbour (`wire`). This relies on
    /// `read` having asked again when the answer first showed the bank's order and
    /// that order picks the other neighbour: so a full answer reaching here was sent
    /// with the neighbour `wire` picks for everything known now.
    fn one_second(
        &mut self,
        window: Window,
        answer: Vec<Item>,
        full: bool,
        order: Order,
        (lo, hi): (i64, i64),
    ) -> Result<Vec<Item>> {
        let s = window.from;
        let last = last_time(&answer);
        let complete = match last {
            _ if !full => true,
            None => true,
            // Both seconds in the answer: complete if it was cut in the neighbour.
            Some(last) if order != Order::Unknown => last != s,
            // Only `s`: it holds a page of rows or more.
            Some(last) if last == s => false,
            // Only the neighbour. If the bank's order puts `s` first, `s` is empty.
            Some(_) if self.puts_first(lo, hi, s) => true,
            Some(_) if self.order == Order::Unknown && !window.other_side && s > 0 => {
                // One of the two neighbours comes after `s` in the bank's order: try
                // the other one. Nothing is given.
                if let Some(top) = self.windows.last_mut() {
                    top.other_side = true;
                }
                return Ok(Vec::new());
            }
            // Both neighbours hid it: neither comes after it, so it has no rows.
            Some(_) if window.other_side => true,
            // Second 0 can only go out with second 1, which hides it.
            Some(_) => false,
        };
        let rows = self.emit(inside(answer, window), None);
        self.done();
        if !complete {
            self.crowded(s)?;
        }
        Ok(rows)
    }

    /// Whether the bank's known order puts second `s` before the neighbour in `lo..=hi`.
    fn puts_first(&self, lo: i64, hi: i64, s: i64) -> bool {
        match self.order {
            Order::OldestFirst => lo == s,
            Order::NewestFirst => hi == s,
            Order::Unknown => false,
        }
    }

    /// `rows` but those already given. `cut` is the second the next answer asks again:
    /// the rows given at it are remembered.
    fn emit(&mut self, rows: Vec<Item>, cut: Option<i64>) -> Vec<Item> {
        let mut rows = not_given(&self.given, rows);
        let mut left = self.given_lost.clone();
        rows.retain(|item| {
            let given = left.iter().position(|given| item.lost() == Some(*given));
            if let Some(at) = given {
                left.swap_remove(at);
            }
            given.is_none()
        });
        for item in rows.iter().filter(|item| cut.is_some() && item.time == cut) {
            self.given.extend(item.row.as_ref().ok().cloned());
            self.given_lost.extend(item.lost());
        }
        rows
    }

    fn done(&mut self) {
        self.windows.pop();
        self.forget_read_rows();
    }

    /// The remembered rows go once no window holds their second.
    fn forget_read_rows(&mut self) {
        let windows = &self.windows;
        let unread = |at: i64| windows.iter().any(|w| (w.from..=w.to).contains(&at));
        self.given.retain(|row| unread(row.time.as_second()));
        self.given_lost.retain(|(at, _)| unread(*at));
    }

    fn crowded(&mut self, at: i64) -> Result<()> {
        if self.overflow.is_none() {
            self.overflow = Some(PageOverflow::new(
                STATEMENT_ROUTE,
                second(at)?,
                self.page_rows,
            ));
        }
        Ok(())
    }
}

/// A row of an answer.
#[derive(Debug)]
struct Item {
    /// Its second; `None` when nothing says where the row is.
    time: Option<i64>,
    row: core::result::Result<StatementItem, RowError>,
}

impl Item {
    /// The second and the mark of a row that cannot be read.
    fn lost(&self) -> Option<(i64, u128)> {
        self.time.zip(self.row.as_ref().err().map(RowError::mark))
    }
}

fn last_time(items: &[Item]) -> Option<i64> {
    items.iter().rev().find_map(|item| item.time)
}

/// The rows of an answer in their places, each with its second. A row that cannot be read
/// has one if it is inside the bounds asked and fits the order of the rows around it: that of
/// the rows that can be read, else the walk's, else the one that gives more rows a place.
/// A wrong time would move the walk past rows that it has not seen.
fn placed(
    answer: Rows<Vec<StatementItem>>,
    (lo, hi): (i64, i64),
    known: Order,
) -> Result<Vec<Item>> {
    let (rows, lost) = answer.into_parts();
    let order = match check_answer(&rows, lo, hi)? {
        Order::Unknown => known,
        order => order,
    };
    let mut items: Vec<Item> = in_place(rows, lost)
        .map(|row| Item {
            time: match &row {
                Ok(row) => Some(row.time.as_second()),
                Err(lost) => lost.time().filter(|at| (lo..=hi).contains(at)),
            },
            row,
        })
        .collect();
    let times = match order {
        Order::OldestFirst => in_order(&items, 1),
        Order::NewestFirst => in_order(&items, -1),
        Order::Unknown => {
            let (up, down) = (in_order(&items, 1), in_order(&items, -1));
            let count = |times: &[Option<i64>]| times.iter().flatten().count();
            match count(&up).cmp(&count(&down)) {
                Ordering::Greater => up,
                Ordering::Less => down,
                Ordering::Equal => {
                    let both = up.into_iter().zip(down);
                    both.map(|(up, down)| up.filter(|_| up == down)).collect()
                }
            }
        }
    };
    for (item, time) in items.iter_mut().zip(times) {
        item.time = time;
    }
    Ok(items)
}

/// The times of the rows that fit an order by time, `sign` 1 for the oldest first and -1 for
/// the newest first. Between two rows that can be read, the ones that cannot must be between
/// them in time too, and in order among themselves; if they are not, none of them has a time.
fn in_order(items: &[Item], sign: i64) -> Vec<Option<i64>> {
    let mut times = Vec::with_capacity(items.len());
    let mut low = i64::MIN;
    for part in items.split_inclusive(|item| item.row.is_ok()) {
        let end = part.last().filter(|item| item.row.is_ok());
        let high = end
            .and_then(|item| item.time)
            .map_or(i64::MAX, |at| at * sign);
        let fits = |at: &i64| (low..=high).contains(&(at * sign));
        let mut part: Vec<_> = part.iter().map(|item| item.time.filter(fits)).collect();
        if !part.iter().flatten().is_sorted_by_key(|at| *at * sign) {
            let lost = part.len() - usize::from(end.is_some());
            part.iter_mut().take(lost).for_each(|at| *at = None);
        }
        times.extend(part);
        low = high;
    }
    times
}

/// The order of the rows of [`placed`].
fn order_of(items: &[Item]) -> Order {
    let mut times = items.iter().filter_map(|item| item.time);
    let first = times.next();
    match times.next_back().cmp(&first) {
        _ if first.is_none() => Order::Unknown,
        Ordering::Greater => Order::OldestFirst,
        Ordering::Less if last_time(items) != first => Order::NewestFirst,
        _ => Order::Unknown,
    }
}

/// The rows of an answer without the ones in `given`, of which each leaves out one row at
/// most. An equal row first. What is left may have changed since, as a hold does that
/// closes: with another amount, a receipt number, another text. If the answer has more rows
/// of one operation ([`same_operation`]) than `given` has, one of them is new and nothing
/// says which, so all of them are kept: a row twice rather than a row lost. Otherwise two
/// more passes: the same operation with an amount of the same sign, and then with 0 on one
/// side (a hold may close with nothing to pay). A reversal is no such row: its flag differs,
/// or its amount has the other sign and is not 0.
fn not_given(given: &[StatementItem], mut rows: Vec<Item>) -> Vec<Item> {
    let mut left: Vec<&StatementItem> = given.iter().collect();
    leave_out(&mut left, &mut rows, |a, b| a == b);
    let all = left.clone();
    left.retain(|row| {
        let had = all.iter().filter(|other| same_operation(row, other));
        let read = rows.iter().filter_map(|item| item.row.as_ref().ok());
        let has = read.filter(|other| same_operation(row, other));
        has.count() <= had.count()
    });
    leave_out(&mut left, &mut rows, |a, b| {
        same_operation(a, b) && a.amount.signum() == b.amount.signum()
    });
    leave_out(&mut left, &mut rows, |a, b| {
        same_operation(a, b) && (a.amount == 0 || b.amount == 0)
    });
    rows
}

/// Takes out of `rows` and `left` the pairs that are `alike`.
fn leave_out(
    left: &mut Vec<&StatementItem>,
    rows: &mut Vec<Item>,
    alike: fn(&StatementItem, &StatementItem) -> bool,
) {
    rows.retain(|item| {
        let Ok(row) = &item.row else { return true };
        let at = left.iter().position(|given| alike(given, row));
        if let Some(at) = at {
            left.swap_remove(at);
        }
        at.is_none()
    });
}

/// Whether two rows of the statement, from two answers, may be one operation. Not by every
/// field: some change between the answers (`status`, `completedTime`, the receipt), and
/// one operation would become two. A row without an id has nothing else to go by, so only
/// an equal row is the same.
fn same_operation(a: &StatementItem, b: &StatementItem) -> bool {
    !monobank_core::is_blank(a.id.as_str())
        && a.reverse == b.reverse
        && a.time == b.time
        && a.id == b.id
}

/// The rows of `answer` inside `window`, and those that may be.
fn inside(answer: Vec<Item>, window: Window) -> Vec<Item> {
    let inside = |at: i64| (window.from..=window.to).contains(&at);
    answer
        .into_iter()
        .filter(|item| item.time.is_none_or(inside))
        .collect()
}

/// Checks that every row of an answer is inside `[from, to]` and that the rows are
/// sorted by time one way, and says which way.
fn check_answer(answer: &[StatementItem], from: i64, to: i64) -> Result<Order> {
    if answer
        .iter()
        .any(|row| !(from..=to).contains(&row.time.as_second()))
    {
        return Err(unexpected(
            "a statement row is outside the requested period",
        ));
    }
    let (mut up, mut down) = (false, false);
    for pair in answer.windows(2) {
        if let [a, b] = pair {
            up |= a.time < b.time;
            down |= a.time > b.time;
        }
    }
    match (up, down) {
        (true, true) => Err(unexpected("the statement rows are not sorted by time")),
        (true, false) => Ok(Order::OldestFirst),
        (false, true) => Ok(Order::NewestFirst),
        (false, false) => Ok(Order::Unknown),
    }
}

/// An answer that decoded but breaks what the stream relies on. Nothing of the body is
/// kept: rows hold personal data.
fn unexpected(message: &'static str) -> Error {
    unexpected_at(STATEMENT_ROUTE, message)
}

/// [`unexpected`] for an answer of the `GET` call to `route`.
fn unexpected_at(route: &'static str, message: &'static str) -> Error {
    let source = <serde_json::Error as serde::de::Error>::custom(message);
    Error::Decode(DecodeError::new(
        Method::GET,
        route,
        StatusCode::OK,
        source,
        b"",
    ))
}

/// Every contact, `limit` per call, fetched with `fetch(page)` until [`ContactWalk`]
/// is over. An error ends the stream.
#[cfg(feature = "tokio")]
pub(crate) fn contact_rows<F, Fut, A>(
    limit: u16,
    route: &'static str,
    fetch: F,
) -> impl Stream<Item = Result<SalaryContact>>
where
    F: FnMut(Page) -> Fut,
    Fut: Future<Output = Result<A>>,
    A: Into<Rows<SalaryContactPage>>,
{
    let state = (
        ContactWalk::new(limit, route),
        fetch,
        Vec::new().into_iter(),
    );
    futures_util::stream::unfold(state, |(mut walk, mut fetch, mut rows)| async move {
        loop {
            if let Some(row) = rows.next() {
                return Some((row, (walk, fetch, rows)));
            }
            let page = walk.next_page()?;
            match fetch(page)
                .await
                .and_then(|answer| walk.take(answer.into()))
            {
                Ok(new) => rows = new.into_iter(),
                Err(e) => {
                    walk.stop();
                    return Some((Err(e), (walk, fetch, rows)));
                }
            }
        }
    })
}

/// Pages in a row without a new contact, with more promised, after which the walk gives up.
#[cfg(any(feature = "tokio", feature = "blocking"))]
const PAGES_WITHOUT_NEW: u8 = 10;

/// The salary contact list without I/O: the page to ask for next, and the contacts of
/// its answer not given before. It goes on while the bank says there are more (or,
/// without `hasMore`, while pages are full). A contact that comes twice (the list moved
/// under the offsets) is given once; one without an id is given each time, and is new only if
/// an equal one has not come. While more are promised, an empty page, three equal
/// pages in a row and ten pages without a new contact are an error: what is missing would be
/// lost without a word. A contact that cannot be read is an error in its place each time it
/// comes, takes up its offset, and is new if one of the same text has not come.
#[cfg(any(feature = "tokio", feature = "blocking"))]
#[derive(Debug)]
pub(crate) struct ContactWalk {
    limit: u16,
    /// The path the pages come from, for errors.
    route: &'static str,
    /// The offset of the next call; `None` once the list is read or stopped.
    offset: Option<u32>,
    given: BTreeSet<SalaryContactId>,
    /// The contacts without an id that came, as JSON (a contact has no order of its own).
    nameless: BTreeSet<String>,
    /// The marks of the ones that cannot be read.
    lost: BTreeSet<u128>,
    /// The last page, and how many in a row before it were equal to it.
    previous: Vec<core::result::Result<SalaryContact, u128>>,
    repeats: u8,
    /// Pages in a row that gave no new contact.
    without_new: u8,
}

#[cfg(any(feature = "tokio", feature = "blocking"))]
impl ContactWalk {
    pub(crate) fn new(limit: u16, route: &'static str) -> Self {
        Self {
            limit,
            route,
            offset: Some(0),
            given: BTreeSet::new(),
            nameless: BTreeSet::new(),
            lost: BTreeSet::new(),
            previous: Vec::new(),
            repeats: 0,
            without_new: 0,
        }
    }

    /// The page to ask for, the same until its answer is taken; `None` at the end.
    pub(crate) fn next_page(&self) -> Option<Page> {
        self.offset.map(|offset| Page::new(self.limit, offset))
    }

    /// The answer to [`next_page`](Self::next_page): its contacts not given before.
    /// Ignored when no page is waiting for it.
    pub(crate) fn take(
        &mut self,
        answer: Rows<SalaryContactPage>,
    ) -> Result<Vec<Result<SalaryContact>>> {
        let Some(offset) = self.offset.take() else {
            return Ok(Vec::new());
        };
        let (page, lost) = answer.into_parts();
        let contacts: Vec<_> = in_place(page.contacts, lost).collect();
        let marks = contacts.iter().map(|row| match row {
            Ok(contact) => Ok(contact.clone()),
            Err(lost) => Err(lost.mark()),
        });
        let marks: Vec<_> = marks.collect();
        let count = u32::try_from(contacts.len()).unwrap_or(u32::MAX);
        // One page may come twice (the list moved under the offsets); a third equal one
        // means the offset is not followed, and the walk would never end.
        if count > 0 && marks == self.previous {
            self.repeats += 1;
            if self.repeats == 2 {
                return Err(unexpected_at(
                    self.route,
                    "the contact list gives the same page again and again",
                ));
            }
        } else {
            self.repeats = 0;
            self.previous = marks;
        }
        let more = page
            .has_more
            .unwrap_or_else(|| count >= u32::from(self.limit));
        let mut has_new = false;
        let mut rows = Vec::new();
        for contact in contacts {
            let contact = match contact {
                Ok(contact) => contact,
                Err(lost) => {
                    has_new |= self.lost.insert(lost.mark());
                    rows.push(Err(lost.into()));
                    continue;
                }
            };
            let blank = monobank_core::is_blank(contact.id.as_str());
            let new = if blank {
                let text = serde_json::to_string(&contact)
                    .map_err(|_| unexpected_at(self.route, "a contact cannot be compared"))?;
                self.nameless.insert(text)
            } else {
                self.given.insert(contact.id.clone())
            };
            has_new |= new;
            // A row without an id cannot be told apart from another: all are given.
            if new || blank {
                rows.push(Ok(contact));
            }
        }
        if more {
            if count == 0 {
                return Err(unexpected_at(
                    self.route,
                    "the contact list has an empty page while hasMore says there are more",
                ));
            }
            self.without_new = if has_new { 0 } else { self.without_new + 1 };
            if self.without_new == PAGES_WITHOUT_NEW {
                return Err(unexpected_at(
                    self.route,
                    "ten pages of the contact list in a row have no new contact while there \
                     are more",
                ));
            }
            let Some(next) = offset.checked_add(count) else {
                return Err(unexpected_at(
                    self.route,
                    "the contact list goes on past the last offset there is",
                ));
            };
            self.offset = Some(next);
        }
        Ok(rows)
    }

    /// Ends the walk (the caller met an error).
    pub(crate) fn stop(&mut self) {
        self.offset = None;
    }
}

#[cfg(test)]
mod tests {
    // A test binary links std even when the crate is `no_std`.
    extern crate std;

    use std::collections::BTreeMap;
    use std::sync::{Arc, Mutex};

    use super::*;
    use crate::common::PaymentId;
    use crate::statement::OperationStatus;

    /// The rows of an answer that have no error among them.
    fn good<T>(rows: Vec<Result<T>>) -> Vec<T> {
        rows.into_iter().map(|row| row.unwrap()).collect()
    }

    fn row(id: usize, time: i64) -> StatementItem {
        serde_json::from_value(serde_json::json!({
            "id": format!("p{id}"), "time": time, "amount": -1, "currencyCode": "980",
            "status": "DONE"
        }))
        .unwrap()
    }

    /// A bank with `rows` (time, id), answering at most `limit` of them, oldest first
    /// or newest first. `includes_from`, `includes_to`: whether `{from}` and `{to}` are
    /// part of the period. `shuffle`: rows of one second come in another order on
    /// every call.
    #[derive(Clone)]
    struct Bank {
        rows: Vec<(i64, usize)>,
        oldest_first: bool,
        limit: usize,
        includes_from: bool,
        includes_to: bool,
        shuffle: Option<u64>,
        /// So many ids for all rows, one of them empty; without it each row has its own.
        /// Rows `2k` and `2k + 1` are a payment and its reversal.
        shared_ids: Option<usize>,
        /// Rows this far apart are alike in everything but the time.
        twins: Option<usize>,
        /// Rows with an id have another amount of the same sign in each answer.
        moving: bool,
        calls: Arc<Mutex<Vec<(i64, i64)>>>,
    }

    impl Bank {
        /// Row number `n`.
        fn row(&self, n: usize, time: i64) -> StatementItem {
            let n = self.twins.map_or(n, |twins| n % twins);
            let mut row = row(n, time);
            row.reverse = n % 2 == 1;
            row.amount = i64::try_from(n / 2 + 1).unwrap();
            if !row.reverse {
                row.amount = -row.amount;
            }
            if let Some(ids) = self.shared_ids {
                row.id = match n / 2 % ids {
                    0 => PaymentId::new(""),
                    n => PaymentId::new(format!("shared{n}")),
                };
            }
            row
        }

        fn answer(&self, from: i64, to: i64) -> Vec<StatementItem> {
            let call = {
                let mut calls = self.calls.lock().unwrap();
                calls.push((from, to));
                calls.len() as u64
            };
            let start = if self.includes_from { from } else { from + 1 };
            let end = if self.includes_to { to } else { to - 1 };
            let mut rows: Vec<(i64, usize)> = self
                .rows
                .iter()
                .copied()
                .filter(|(t, _)| (start..=end).contains(t))
                .collect();
            rows.sort_unstable();
            if let Some(seed) = self.shuffle {
                // A small xorshift: a different order inside each second per call.
                let mut state = seed ^ call.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
                let mut next = move || {
                    state ^= state << 13;
                    state ^= state >> 7;
                    state ^= state << 17;
                    state
                };
                let mut start = 0;
                while start < rows.len() {
                    let t = rows[start].0;
                    let len = rows[start..].iter().take_while(|r| r.0 == t).count();
                    for k in (1..len).rev() {
                        let j = usize::try_from(next() % (k as u64 + 1)).unwrap();
                        rows.swap(start + k, start + j);
                    }
                    start += len;
                }
            }
            if !self.oldest_first {
                // Newest first by time; a second's rows keep their (shuffled) order.
                rows.sort_by_key(|r| core::cmp::Reverse(r.0));
            }
            rows.into_iter()
                .take(self.limit)
                .map(|(t, id)| {
                    let mut row = self.row(id, t);
                    if !row.id.as_str().is_empty() {
                        // Another status text in each answer.
                        row.description = format!("answer {from}..{to}");
                        if self.moving {
                            row.amount *= 1 + (from + to) % 3;
                        }
                    }
                    row
                })
                .collect()
        }
    }

    fn bank(rows: Vec<(i64, usize)>, oldest_first: bool, limit: usize) -> Bank {
        Bank {
            rows,
            oldest_first,
            limit,
            includes_from: true,
            includes_to: true,
            shuffle: None,
            shared_ids: None,
            twins: None,
            moving: false,
            calls: Arc::default(),
        }
    }

    fn ids(rows: &[StatementItem]) -> Vec<String> {
        let mut ids: Vec<String> = rows.iter().map(|r| r.id.to_string()).collect();
        ids.sort();
        ids
    }

    #[cfg(feature = "tokio")]
    fn no_equal_bounds(bank: &Bank) {
        for (from, to) in bank.calls.lock().unwrap().iter() {
            assert!(from < to, "sent from {from} to {to}");
        }
    }

    #[cfg(feature = "tokio")]
    fn calls(bank: &Bank) -> Vec<(i64, i64)> {
        bank.calls.lock().unwrap().clone()
    }

    /// Each bound included or not, in all four ways.
    #[cfg(feature = "tokio")]
    fn banks(rows: &[(i64, usize)], oldest_first: bool, limit: usize) -> Vec<Bank> {
        let mut banks = Vec::new();
        for includes_from in [true, false] {
            for includes_to in [true, false] {
                let mut b = bank(rows.to_vec(), oldest_first, limit);
                b.includes_from = includes_from;
                b.includes_to = includes_to;
                banks.push(b);
            }
        }
        banks
    }
    const NOW: i64 = 1_766_000_000;
    const HOUR: i64 = 60 * 60;
    const DAY: i64 = 24 * HOUR;

    /// Runs a [`Walk`] against `bank`: rows, the error, and the calls.
    fn drive(bank: &Bank, mut walk: Walk) -> (Vec<StatementItem>, Option<Error>) {
        let mut rows = Vec::new();
        while let Some(next) = walk.next_call() {
            let (from, to) = match next {
                Ok(bounds) => bounds,
                Err(e) => return (rows, Some(e)),
            };
            assert!(bank.calls.lock().unwrap().len() < 10_000, "runaway");
            rows.extend(good(walk.take(bank.answer(from, to))));
        }
        (rows, None)
    }

    fn walk(from: i64, to: Option<i64>, page_rows: usize, max_call: i64) -> Walk {
        Walk::new(from, to, NOW, page_rows, max_call).unwrap()
    }

    #[test]
    fn the_walk_refuses_a_range_it_cannot_read() {
        for (from, to) in [
            // Before 1970.
            (-1, Some(10)),
            // Ends before it starts.
            (101, Some(100)),
            // No `to` is now.
            (NOW + 1, None),
            // More than an hour ahead.
            (NOW + HOUR + 1, Some(NOW + DAY)),
        ] {
            let refused = Walk::new(from, to, NOW, 500, MAX_CALL_SECONDS);
            assert!(
                matches!(refused, Err(Error::InvalidRequest(_))),
                "{from} {to:?}"
            );
        }
        // The second after the end goes out too, and must be a time.
        let last = Timestamp::MAX.as_second();
        assert!(matches!(
            Walk::new(last - 10, None, last, 500, MAX_CALL_SECONDS),
            Err(Error::InvalidRequest(_))
        ));
    }

    #[test]
    fn the_first_call_asks_a_second_more_on_each_side() {
        let mut w = walk(100, Some(200), 500, MAX_CALL_SECONDS);
        assert_eq!(w.next_call().unwrap().unwrap(), (99, 201));
        // Second 0 has no second before it.
        let mut w = walk(0, Some(200), 500, MAX_CALL_SECONDS);
        assert_eq!(w.next_call().unwrap().unwrap(), (0, 201));
        // `to = None` is now; a far `to` is cut at an hour after now. The second after
        // the end is yet to come, so it is not asked for.
        let mut w = walk(NOW - DAY, None, 500, MAX_CALL_SECONDS);
        assert_eq!(w.next_call().unwrap().unwrap(), (NOW - DAY - 1, NOW));
        let mut w = walk(NOW - DAY, Some(NOW + 400 * DAY), 500, MAX_CALL_SECONDS);
        assert_eq!(w.next_call().unwrap().unwrap(), (NOW - DAY - 1, NOW + HOUR));
    }

    #[test]
    fn a_later_walk_goes_on_from_to_or_from_an_earlier_now() {
        let at = |second| Timestamp::from_second(second).unwrap();
        for (to, want) in [
            (None, NOW),
            (Some(NOW), NOW),
            (Some(NOW - 5), NOW - 5),
            (Some(NOW + 5), NOW),
            (Some(NOW + 40 * DAY), NOW),
        ] {
            let iban = Iban::new("UA293220010000026000000000001");
            let pager = StatementPager::new(&iban, at(100), to.map(at), at(NOW)).unwrap();
            assert_eq!(pager.resume_from(), at(want), "{to:?}");
        }
    }

    #[test]
    fn the_same_call_comes_until_its_answer_is_taken() {
        let mut w = walk(100, Some(200), 500, MAX_CALL_SECONDS);
        let first = w.next_call().unwrap().unwrap();
        assert_eq!(w.next_call().unwrap().unwrap(), first);
        assert_eq!(w.next_call().unwrap().unwrap(), first);
        // An empty answer reads the window: the walk is over.
        assert!(w.take(Vec::new()).is_empty());
        assert!(w.next_call().is_none());
        // An answer with no call waiting for it is ignored.
        assert!(w.take(vec![row(1, 150)]).is_empty());
        assert!(w.next_call().is_none());
    }

    #[test]
    fn a_long_period_goes_out_in_parts_oldest_first() {
        let max_call = 10;
        let mut w = walk(100, Some(130), 500, max_call);
        let mut calls = Vec::new();
        while let Some(next) = w.next_call() {
            let (from, to) = next.unwrap();
            assert!(from < to && to - from <= max_call, "{from} {to}");
            calls.push((from, to));
            assert!(w.take(Vec::new()).is_empty());
        }
        // Every second of [100, 130] in some call, the parts in order.
        assert_eq!(calls.first().map(|c| c.0), Some(99));
        assert_eq!(calls.last().map(|c| c.1), Some(131));
        assert!(calls.windows(2).all(|p| p[0].1 <= p[1].0 + 2), "{calls:?}");
    }

    #[test]
    fn take_gives_the_rows_inside_in_the_banks_order() {
        let mut w = walk(100, Some(200), 500, MAX_CALL_SECONDS);
        let (from, to) = w.next_call().unwrap().unwrap();
        // The neighbouring seconds' rows are dropped; the order is the bank's.
        let answer = vec![row(1, from), row(2, 150), row(3, 120), row(4, to)];
        let answer: Vec<StatementItem> = {
            let mut a = answer;
            a.sort_by_key(|r| core::cmp::Reverse(r.time));
            a
        };
        let got = good(w.take(answer));
        assert_eq!(
            got.iter().map(|r| r.id.to_string()).collect::<Vec<_>>(),
            ["p2", "p3"]
        );
        assert!(w.next_call().is_none());
    }

    #[test]
    fn a_row_in_a_neighbouring_second_makes_that_bound_exact() {
        // A full answer (page of 2) with a row at `{to}`'s neighbour: the bank includes
        // `{to}`, so the call goes again with the exact bound and nothing is given.
        let mut w = walk(100, Some(200), 2, MAX_CALL_SECONDS);
        assert_eq!(w.next_call().unwrap().unwrap(), (99, 201));
        assert!(w.take(vec![row(1, 201), row(2, 200)]).is_empty());
        assert_eq!(w.next_call().unwrap().unwrap(), (99, 200));
    }

    #[test]
    fn a_crowded_second_ends_the_walk_with_an_overflow_after_every_row() {
        // A page of 3 rows in second 150, and one row on each side of it.
        let mut rows: Vec<(i64, usize)> = vec![(120, 0), (180, 1)];
        rows.extend((2..5).map(|id| (150, id)));
        for oldest_first in [true, false] {
            let b = bank(rows.clone(), oldest_first, 3);
            let (got, error) = drive(&b, walk(100, Some(200), 3, MAX_CALL_SECONDS));
            let got = ids(&got);
            assert!(got.contains(&"p0".to_owned()) && got.contains(&"p1".to_owned()));
            match error {
                Some(Error::PageOverflow(o)) => assert_eq!(o.at().as_second(), 150),
                other => panic!("{other:?}"),
            }
        }
        // After the overflow, nothing more.
        let b = bank(rows, true, 3);
        let mut w = walk(100, Some(200), 3, MAX_CALL_SECONDS);
        loop {
            match w.next_call() {
                Some(Ok((from, to))) => {
                    w.take(b.answer(from, to));
                }
                Some(Err(_)) => break,
                None => panic!("no overflow"),
            }
        }
        assert!(w.next_call().is_none());
    }

    /// Pages of 3 over rows that share an id (or have none), the cut between a payment and
    /// its reversal: given as often as the bank has them, at the cut second and at others.
    #[test]
    fn rows_with_one_id_are_told_apart_by_second_and_count() {
        for shared_ids in [Some(1), Some(2), None] {
            for oldest_first in [true, false] {
                let rows = vec![(10, 1), (20, 2), (20, 3), (30, 7), (40, 9)];
                let mut b = bank(rows, oldest_first, 3);
                b.shared_ids = shared_ids;
                let (got, error) = drive(&b, walk(0, Some(50), 3, MAX_CALL_SECONDS));
                assert!(error.is_none(), "{error:?}");
                let mut amounts: Vec<i64> = got.iter().map(|r| r.amount).collect();
                amounts.sort_unstable();
                assert_eq!(amounts, [-2, 1, 2, 4, 5], "{shared_ids:?} {oldest_first}");
            }
        }
    }

    #[test]
    fn rows_alike_in_everything_are_counted_at_the_cut_second() {
        let twin = || row(1, 20);
        let mut w = walk(10, Some(50), 3, MAX_CALL_SECONDS);
        assert_eq!(w.next_call().unwrap().unwrap(), (9, 51));
        let given = w.take(vec![row(0, 11), twin(), twin()]);
        assert_eq!(given.len(), 3);
        assert_eq!(w.next_call().unwrap().unwrap(), (19, 51));
        // Asked with the second before; four of them now, so two are new.
        let given = w.take(vec![twin(), twin(), twin(), twin()]);
        assert_eq!(given.len(), 2);
    }

    /// An equal row, then the same sign, then a 0: each given row leaves out one row at
    /// most, and none when it is not certain which.
    #[test]
    fn a_hold_that_closes_with_another_amount_is_given_once() {
        let x = |amount: i64| {
            let mut x = row(1, 20);
            x.amount = amount;
            x
        };
        let changed = |amount| {
            let mut x = x(amount);
            x.description = "settled".to_owned();
            x
        };
        let reversed = |amount| {
            let mut x = x(amount);
            x.reverse = true;
            x
        };
        let nameless = |amount| {
            let mut x = x(amount);
            x.id = PaymentId::new(" ");
            x
        };
        for (given, second, want) in [
            (x(-5), vec![x(-7)], vec![]),
            (x(-5), vec![x(-7), x(-5)], vec![x(-7)]),
            // More rows of the id, second and flag than were given: one is new, and which one
            // is not known, so none is dropped.
            (x(-5), vec![x(-7), changed(-5)], vec![x(-7), changed(-5)]),
            (x(-5), vec![changed(-5), x(-5)], vec![changed(-5)]),
            (x(-5), vec![x(7), x(-6)], vec![x(7), x(-6)]),
            (x(-5), vec![x(7)], vec![x(7)]),
            (x(-5), vec![reversed(5), x(-6)], vec![reversed(5)]),
            (x(-5), vec![reversed(-6)], vec![reversed(-6)]),
            (nameless(-5), vec![nameless(-6)], vec![nameless(-6)]),
            // A hold that closed with nothing to pay, and one that got its amount late.
            (x(-5), vec![x(0)], vec![]),
            (x(0), vec![x(-5)], vec![]),
            (x(-5), vec![x(0), x(-7)], vec![x(0), x(-7)]),
            (x(-5), vec![x(7), x(0)], vec![x(7), x(0)]),
            (x(-5), vec![reversed(0)], vec![reversed(0)]),
            (nameless(-5), vec![nameless(0)], vec![nameless(0)]),
        ] {
            let read = placed(Rows::from(second), (0, 50), Order::Unknown).unwrap();
            let left = not_given(&[given], read);
            let left: Vec<_> = left.into_iter().map(|item| item.row.unwrap()).collect();
            assert_eq!(left, want);
        }
    }

    /// A charge at the cut second comes without its receipt number. By the next answer it is
    /// closed, with the number and another amount, and a new charge with the same id and
    /// second is beside it, with the amount the first one had.
    #[test]
    fn a_new_row_beside_a_changed_one_is_not_lost() {
        let charge = |amount: i64, receipt: Option<&str>, purpose: &str| {
            let mut x = row(1, 20);
            x.amount = amount;
            x.receipt_id = receipt.map(ToOwned::to_owned);
            x.description = purpose.to_owned();
            x
        };
        let open = charge(-5, None, "first");
        let closed = charge(-7, Some("R-1"), "first");
        let new = charge(-5, None, "second");
        for answer in [vec![closed.clone(), new.clone()], vec![new, closed]] {
            let mut w = walk(10, Some(50), 3, MAX_CALL_SECONDS);
            w.next_call().unwrap().unwrap();
            let first = w.take(vec![row(0, 11), row(2, 12), open.clone()]);
            assert_eq!(first.len(), 3);
            w.next_call().unwrap().unwrap();
            assert_eq!(good(w.take(answer.clone())), answer);
        }
    }

    /// A reversal shares the id and the second: which of the two was given is read from
    /// the row, whatever order the bank sends them in.
    #[test]
    fn a_changed_row_is_the_one_given_and_a_reversal_is_not() {
        let reversal = |at| {
            let mut r = row(1, at);
            r.reverse = true;
            r.amount = 1;
            r
        };
        let mut w = walk(10, Some(50), 2, MAX_CALL_SECONDS);
        w.next_call().unwrap().unwrap();
        w.take(vec![row(0, 11), row(1, 20)]);
        w.next_call().unwrap().unwrap();
        // Two rows with a neighbour's bound asked: full, all in one second.
        let given = good(w.take(vec![reversal(20), row(1, 20)]));
        assert_eq!(given, [reversal(20)]);

        let mut w = walk(10, Some(50), 2, MAX_CALL_SECONDS);
        w.next_call().unwrap().unwrap();
        w.take(vec![row(0, 11), row(1, 20)]);
        w.next_call().unwrap().unwrap();
        let mut settled = row(1, 20);
        settled.description = "settled".into();
        assert!(w.take(vec![settled]).is_empty());
    }

    /// corp-api gives a reversal as an operation of its own, with `reverse: true` and the id
    /// of the first one plus `-R`, and an operation may be done between two pages. Each comes
    /// once, as it was in the first answer that was used. A page of 3 or fewer can't hold more than the second
    /// of the three: they are at most once then, and the walk says that some may be missing.
    #[test]
    fn a_reversal_with_an_id_of_its_own_and_a_status_that_changes() {
        let operation = |id: &str, time, amount: i64| {
            let mut row = row(0, time);
            row.id = PaymentId::new(id);
            row.amount = amount;
            row.reverse = id.ends_with("-R");
            row
        };
        let bank = [
            operation("first", 18, -1),
            operation("before", 19, -1),
            operation("op1", 20, -5),
            operation("op1-R", 20, 5),
            operation("op2", 20, -5),
            operation("after", 21, -1),
            operation("last", 22, -1),
        ];
        for limit in 1..=6 {
            for oldest_first in [true, false] {
                // Before which call `op1` is done, and how far the second's rows move by call.
                for (done_at, shift) in (0..6).flat_map(|at| (0..3).map(move |by| (at, by))) {
                    let how = format!("{limit} {oldest_first} {done_at} {shift}");
                    let mut walk = walk(10, Some(50), limit, MAX_CALL_SECONDS);
                    let (mut got, mut error, mut first_read) = (Vec::new(), None, None);
                    let mut call = 0;
                    while let Some(next) = walk.next_call() {
                        let (from, to) = match next {
                            Ok(bounds) => bounds,
                            Err(e) => {
                                error = Some(e);
                                break;
                            }
                        };
                        let mut rows = bank.to_vec();
                        rows[2..5].rotate_left(shift * call % 3);
                        for row in rows.iter_mut().filter(|row| row.id.as_str() == "op1") {
                            row.status = Some(if call < done_at {
                                OperationStatus::Pending
                            } else {
                                OperationStatus::Done
                            });
                        }
                        rows.retain(|row| (from..=to).contains(&row.time.as_second()));
                        if !oldest_first {
                            rows.reverse();
                        }
                        rows.truncate(limit);
                        let read = rows.iter().find(|row| row.id.as_str() == "op1").cloned();
                        let given = good(walk.take(rows));
                        // An answer that only shows which bounds the bank includes is asked
                        // again, and gives nothing.
                        if !given.is_empty() && first_read.is_none() {
                            first_read = read.map(|row| row.status);
                        }
                        got.extend(given);
                        call += 1;
                        assert!(call < 100, "{how}");
                    }
                    let came = |id: &str| got.iter().filter(|row| row.id.as_str() == id).count();
                    for row in &bank {
                        let count = came(row.id.as_str());
                        assert!(count == 1 || (count == 0 && limit < 3), "{how}: {}", row.id);
                    }
                    let overflow = matches!(error, Some(Error::PageOverflow(_)));
                    assert_eq!(overflow, limit <= 3, "{how}: {error:?}");
                    assert!(overflow || error.is_none(), "{how}: {error:?}");
                    let op1 = got.iter().find(|row| row.id.as_str() == "op1");
                    assert_eq!(op1.map(|row| row.status.clone()), first_read, "{how}");
                }
            }
        }
    }

    #[test]
    fn an_answer_it_cannot_trust_ends_the_walk() {
        for answer in [
            // Not sorted by time.
            vec![row(1, 150), row(2, 120), row(3, 160)],
            // A row outside the call's bounds.
            vec![row(1, 50)],
        ] {
            let mut w = walk(100, Some(200), 500, MAX_CALL_SECONDS);
            w.next_call().unwrap().unwrap();
            assert!(w.take(answer).is_empty());
            assert!(matches!(w.next_call(), Some(Err(Error::Decode(_)))));
            assert!(w.next_call().is_none());
        }
    }

    /// Rows that cannot be read, in walks over a bank that sends them.
    mod lost {
        use std::collections::BTreeSet;

        use proptest::prelude::*;

        use super::*;

        /// A row of the bank: when it happened, what it says of that, and its id.
        #[derive(Debug, Clone, Copy, PartialEq)]
        struct Sent {
            at: i64,
            kind: Kind,
            id: usize,
        }

        #[derive(Debug, Clone, Copy, PartialEq)]
        enum Kind {
            Good,
            /// Only its time can be read; it says this one.
            Says(i64),
            Untimed,
        }

        fn sent(kind: Kind, id: usize, at: i64) -> Sent {
            Sent { at, kind, id }
        }

        /// One that cannot be read and says its time.
        fn timed(id: usize, at: i64) -> Sent {
            sent(Kind::Says(at), id, at)
        }

        impl Sent {
            fn text(&self) -> String {
                let id = self.id;
                match self.kind {
                    Kind::Good => serde_json::to_string(&row(id, self.at)).unwrap(),
                    Kind::Says(at) => format!(r#"{{"id":"p{id}","time":{at},"amount":"x"}}"#),
                    Kind::Untimed => format!(r#"{{"id":"p{id}","time":"x"}}"#),
                }
            }
        }

        struct Asked {
            oldest_first: bool,
            includes: (bool, bool),
            limit: usize,
        }

        const ORDERS: [Asked; 2] = [
            Asked {
                oldest_first: true,
                includes: (true, true),
                limit: 500,
            },
            Asked {
                oldest_first: false,
                includes: (false, true),
                limit: 500,
            },
        ];

        fn answer(rows: &[Sent], from: i64, to: i64, how: &Asked) -> Vec<Sent> {
            let start = if how.includes.0 { from } else { from + 1 };
            let end = if how.includes.1 { to } else { to - 1 };
            let asked = rows.iter().filter(|r| (start..=end).contains(&r.at));
            let mut rows: Vec<Sent> = asked.copied().collect();
            rows.sort_by_key(|r| r.at);
            if !how.oldest_first {
                rows.reverse();
            }
            rows.truncate(how.limit);
            rows
        }

        fn read(rows: &[Sent]) -> Rows<Vec<StatementItem>> {
            let texts: Vec<_> = rows.iter().map(Sent::text).collect();
            let body = format!("[{}]", texts.join(","));
            let headers = monobank_core::Headers::new();
            let answer = monobank_core::Answer::new(StatusCode::OK, &headers, body.as_bytes());
            calls::statement_window(&Iban::new("UA293220010000026000000000001"), 1, 2)
                .finish(&answer, None)
                .unwrap()
        }

        /// What a walk gave: the ids of the rows, and for a lost one its place in the answers.
        #[derive(Debug, Default)]
        struct Given {
            good: Vec<usize>,
            lost: Vec<usize>,
            end: Option<Error>,
            calls: Vec<(i64, i64)>,
        }

        fn run(from: i64, to: i64, bank: &[Sent], how: &Asked) -> Given {
            run_in_parts(from, to, bank, how, MAX_CALL_SECONDS)
        }

        fn run_in_parts(from: i64, to: i64, bank: &[Sent], how: &Asked, max: i64) -> Given {
            let mut walk = walk(from, Some(to), how.limit, max);
            let mut given = Given::default();
            while let Some(call) = walk.next_call() {
                assert!(given.end.is_none(), "a call after the end");
                let (from, to) = match call {
                    Ok(call) => call,
                    Err(error) => {
                        given.end = Some(error);
                        continue;
                    }
                };
                given.calls.push((from, to));
                assert!(given.calls.len() < 300, "the walk does not end");
                let sent = answer(bank, from, to, how);
                for row in walk.take(read(&sent)) {
                    match row {
                        Ok(row) => given.good.push(row.id.as_str()[1..].parse().unwrap()),
                        Err(Error::Row(row)) => given.lost.push(sent[row.number() - 1].id),
                        Err(error) => panic!("{error:?}"),
                    }
                }
            }
            given
        }

        fn ids(bank: &[Sent], what: impl Fn(&Sent) -> bool) -> Vec<usize> {
            let mut ids: Vec<_> = bank.iter().filter(|r| what(r)).map(|r| r.id).collect();
            ids.sort_unstable();
            ids
        }

        fn sorted(mut ids: Vec<usize>) -> Vec<usize> {
            ids.sort_unstable();
            ids
        }

        fn is_good(row: &Sent) -> bool {
            row.kind == Kind::Good
        }

        #[test]
        fn whole_pages_of_rows_with_a_time() {
            for count in [1_usize, 499, 500, 501, 1000, 1700] {
                for how in &ORDERS {
                    let mut bank: Vec<_> = (0..count)
                        .map(|i| timed(i, 1000 + i64::try_from(i).unwrap()))
                        .collect();
                    bank.push(sent(Kind::Good, 5000, 10));
                    bank.push(sent(Kind::Good, 5001, 4000));
                    let given = run(1, 5000, &bank, how);
                    assert!(given.end.is_none(), "{count}: {:?}", given.end);
                    assert_eq!(sorted(given.good), [5000, 5001], "{count}");
                    assert_eq!(sorted(given.lost), ids(&bank, |r| !is_good(r)), "{count}");
                }
            }
        }

        /// Without any time nothing tells what is left: first the rows, then the reason.
        #[test]
        fn a_whole_page_of_rows_without_a_time() {
            for how in &ORDERS {
                let bank: Vec<_> = (0..700)
                    .map(|i| sent(Kind::Untimed, i, 1000 + i64::try_from(i).unwrap()))
                    .collect();
                let given = run(1, 5000, &bank, how);
                assert_eq!((given.lost.len(), given.calls.len()), (500, 1));
                assert!(
                    matches!(given.end, Some(Error::Decode(_))),
                    "{:?}",
                    given.end
                );
                // One row less is all the bank has.
                let given = run(1, 5000, &bank[..499], how);
                assert_eq!((given.lost.len(), given.calls.len()), (499, 1));
                assert!(given.end.is_none(), "{:?}", given.end);
            }
        }

        /// A wrong time does not move the walk past rows it has not seen.
        #[test]
        fn a_time_that_does_not_fit_the_order_is_no_time() {
            let good = |id, at| sent(Kind::Good, id, at);
            for says in [1, 20, 400, 900, -5, i64::MAX] {
                let lie = |id, at| sent(Kind::Says(says), id, at);
                for bank in [
                    vec![
                        good(0, 100),
                        lie(1, 105),
                        good(2, 110),
                        good(3, 120),
                        good(4, 130),
                    ],
                    // At the ends of the page.
                    vec![
                        good(0, 100),
                        good(1, 110),
                        good(2, 120),
                        lie(3, 125),
                        good(4, 130),
                    ],
                    vec![
                        lie(0, 100),
                        good(1, 110),
                        good(2, 120),
                        good(3, 125),
                        good(4, 130),
                    ],
                    // Two that do not fit each other.
                    vec![
                        good(0, 100),
                        good(1, 110),
                        timed(2, 125),
                        sent(Kind::Says(115), 3, 126),
                        good(4, 130),
                    ],
                ] {
                    for oldest_first in [true, false] {
                        let how = Asked {
                            oldest_first,
                            includes: (true, true),
                            limit: 4,
                        };
                        let given = run(50, 500, &bank, &how);
                        let what = format!("{says} {bank:?} {oldest_first} {given:?}");
                        if !(50..=500).contains(&says) {
                            assert!(given.end.is_none(), "{what}");
                            assert_eq!(sorted(given.good), ids(&bank, is_good), "{what}");
                        }
                        let lost: BTreeSet<_> = given.lost.into_iter().collect();
                        let bad: BTreeSet<_> = ids(&bank, |r| !is_good(r)).into_iter().collect();
                        assert_eq!(lost, bad, "{what}");
                    }
                }
            }
        }

        /// A full answer of one second: rows without a time between its own are of that
        /// second too, and at the ends they may be of another.
        #[test]
        fn a_page_of_one_second_and_rows_without_a_time() {
            let good = |id| sent(Kind::Good, id, 100);
            let none = |id| sent(Kind::Untimed, id, 100);
            let how = Asked {
                oldest_first: true,
                includes: (true, true),
                limit: 3,
            };
            let given = run(50, 500, &[good(0), none(1), good(2)], &how);
            assert!(
                matches!(given.end, Some(Error::PageOverflow(_))),
                "{given:?}"
            );
            for bank in [[none(0), good(1), good(2)], [good(0), good(1), none(2)]] {
                let given = run(50, 500, &bank, &how);
                assert!(matches!(given.end, Some(Error::Decode(_))), "{given:?}");
                assert_eq!((given.good.len(), given.lost.len()), (2, 1));
            }
        }

        /// Alike at the second where the answer was cut: one for each given is left out.
        #[test]
        fn rows_alike_at_the_cut() {
            let mut w = walk(10, Some(50), 3, MAX_CALL_SECONDS);
            w.next_call().unwrap().unwrap();
            let (good, bad) = (sent(Kind::Good, 0, 11), timed(1, 20));
            assert_eq!(w.take(read(&[good, bad, bad])).len(), 3);
            assert_eq!(w.next_call().unwrap().unwrap(), (19, 51));
            assert_eq!(w.take(read(&[bad, bad, bad, bad])).len(), 2);
        }

        proptest! {
            #![proptest_config(ProptestConfig::default())]

            /// Every row that can be read once, and each of the others with its time once, or
            /// else at least once, unless the walk says that it could not go on.
            #[test]
            fn a_statement_with_rows_that_cannot_be_read(
                rows in proptest::collection::vec((0i64..30, 0u8..6), 0..40),
                limit in 2usize..9,
                oldest_first in any::<bool>(),
                includes in any::<(bool, bool)>(),
                max_call in 5i64..60,
            ) {
                let bank: Vec<_> = rows.iter().enumerate().map(|(id, (at, kind))| {
                    let kind = match kind {
                        0 => Kind::Says(*at),
                        1 => Kind::Untimed,
                        _ => Kind::Good,
                    };
                    sent(kind, id, *at)
                }).collect();
                let how = Asked { oldest_first, includes, limit };
                let given = run_in_parts(1, 28, &bank, &how, max_call);
                let inside = |r: &Sent| (1..=28).contains(&r.at);
                let good = sorted(given.good.clone());
                match &given.end {
                    None => {
                        prop_assert_eq!(&good, &ids(&bank, |r| inside(r) && is_good(r)));
                        let timed = |id: &usize| bank[*id].kind != Kind::Untimed;
                        let lost: Vec<_> = given.lost.iter().copied().filter(timed).collect();
                        prop_assert_eq!(
                            sorted(lost),
                            ids(&bank, |r| inside(r) && matches!(r.kind, Kind::Says(_)))
                        );
                        for id in ids(&bank, |r| inside(r) && r.kind == Kind::Untimed) {
                            prop_assert!(given.lost.contains(&id), "{} {:?}", id, given);
                        }
                    }
                    Some(Error::PageOverflow(_)) => {
                        let mut crowds: BTreeMap<i64, usize> = BTreeMap::default();
                        for row in &bank {
                            *crowds.entry(row.at).or_default() += 1;
                        }
                        prop_assert!(crowds.values().any(|n| *n >= limit));
                        for id in ids(&bank, |r| inside(r) && is_good(r) && crowds[&r.at] < limit) {
                            prop_assert!(good.contains(&id), "{} {:?}", id, given);
                        }
                    }
                    Some(Error::Decode(_)) => {
                        prop_assert!(bank.iter().any(|r| r.kind == Kind::Untimed));
                    }
                    Some(error) => panic!("{error:?}"),
                }
                let distinct: BTreeSet<_> = good.iter().collect();
                prop_assert_eq!(distinct.len(), good.len(), "a row twice");
            }
        }
    }

    #[cfg(any(feature = "tokio", feature = "blocking"))]
    mod contacts {
        use super::*;

        fn contact_page(json: &str) -> Rows<SalaryContactPage> {
            let headers = monobank_core::Headers::new();
            let answer = monobank_core::Answer::new(StatusCode::OK, &headers, json.as_bytes());
            let call = crate::salary::contacts_page(Page::new(2, 0)).unwrap();
            call.finish(&answer, None).unwrap()
        }

        /// The contacts' ids; `!` stands for one that cannot be read.
        fn contact_ids(rows: &[Result<SalaryContact>]) -> Vec<String> {
            let id = |row: &Result<SalaryContact>| match row {
                Ok(contact) => contact.id.to_string(),
                Err(Error::Row(_)) => "!".to_owned(),
                Err(error) => panic!("{error:?}"),
            };
            rows.iter().map(id).collect()
        }

        /// Takes the pages one after another; the last result.
        fn take_pages(pages: &[&str]) -> Result<Vec<Result<SalaryContact>>> {
            let mut walk = ContactWalk::new(2, CONTACTS_ROUTE);
            let mut last = Ok(Vec::new());
            for page in pages {
                assert!(walk.next_page().is_some(), "the walk ended early");
                last = walk.take(contact_page(page));
            }
            if last.is_err() {
                assert_eq!(walk.next_page(), None);
            }
            last
        }

        const SAME: &str = r#"{"hasMore":true,"contacts":[{"id":"a"},{"id":"b"}]}"#;
        const LAST: &str = r#"{"hasMore":false,"contacts":[{"id":"a"},{"id":"b"}]}"#;
        const OTHER: &str = r#"{"hasMore":true,"contacts":[{"id":"b"},{"id":"a"}]}"#;

        #[test]
        fn one_repeated_page_is_allowed_by_the_contact_walk() {
            assert!(take_pages(&[SAME, SAME]).unwrap().is_empty());
            // Not in a row: the count starts over.
            assert!(take_pages(&[SAME, SAME, OTHER, OTHER, SAME, SAME]).is_ok());
        }

        #[test]
        fn a_third_equal_page_in_a_row_is_an_error_whatever_has_more_says() {
            for third in [SAME, LAST] {
                let error = take_pages(&[SAME, SAME, third]).unwrap_err();
                assert!(matches!(error, Error::Decode(_)), "{error:?}");
            }
        }

        #[test]
        fn rows_without_an_id_are_all_given() {
            let mut walk = ContactWalk::new(5, CONTACTS_ROUTE);
            let rows = walk
                .take(contact_page(
                    r#"{"hasMore":false,"contacts":[{"id":""},{"id":""},{"id":" "},
                        {"id":"a"},{"id":"a"}]}"#,
                ))
                .unwrap();
            assert_eq!(contact_ids(&rows), ["", "", " ", "a"]);
        }

        #[test]
        fn the_contact_walk_follows_has_more() {
            let mut walk = ContactWalk::new(2, CONTACTS_ROUTE);
            assert_eq!(walk.next_page(), Some(Page::new(2, 0)));
            // The same page until its answer is taken.
            assert_eq!(walk.next_page(), Some(Page::new(2, 0)));
            let rows = walk
                .take(contact_page(
                    r#"{"hasMore":true,"contacts":[{"id":"a"},{"id":"b"}]}"#,
                ))
                .unwrap();
            assert_eq!(contact_ids(&rows), ["a", "b"]);
            assert_eq!(walk.next_page(), Some(Page::new(2, 2)));
            // `hasMore` wins over a page that is not full.
            let rows = walk
                .take(contact_page(r#"{"hasMore":true,"contacts":[{"id":"c"}]}"#))
                .unwrap();
            assert_eq!(contact_ids(&rows), ["c"]);
            assert_eq!(walk.next_page(), Some(Page::new(2, 3)));
            assert!(
                walk.take(contact_page(r#"{"hasMore":false,"contacts":[]}"#))
                    .unwrap()
                    .is_empty()
            );
            assert_eq!(walk.next_page(), None);
            // An answer with no page waiting for it is ignored.
            assert!(
                walk.take(contact_page(r#"{"contacts":[{"id":"z"}]}"#))
                    .unwrap()
                    .is_empty()
            );
        }

        #[test]
        fn without_has_more_the_contact_walk_goes_on_while_pages_are_full() {
            let mut walk = ContactWalk::new(2, CONTACTS_ROUTE);
            walk.take(contact_page(r#"{"contacts":[{"id":"a"},{"id":"b"}]}"#))
                .unwrap();
            assert_eq!(walk.next_page(), Some(Page::new(2, 2)));
            // "b" again: the list moved under the offsets.
            let rows = walk
                .take(contact_page(r#"{"contacts":[{"id":"b"},{"id":"c"}]}"#))
                .unwrap();
            assert_eq!(contact_ids(&rows), ["c"]);
            assert_eq!(walk.next_page(), Some(Page::new(2, 4)));
            let rows = walk
                .take(contact_page(r#"{"contacts":[{"id":"d"}]}"#))
                .unwrap();
            assert_eq!(contact_ids(&rows), ["d"]);
            assert_eq!(walk.next_page(), None);
        }

        #[test]
        fn an_empty_page_that_claims_more_is_an_error() {
            let error = take_pages(&[r#"{"hasMore":true,"contacts":[]}"#]).unwrap_err();
            assert!(matches!(error, Error::Decode(_)), "{error:?}");
            let error = take_pages(&[SAME, r#"{"hasMore":true,"contacts":[]}"#]).unwrap_err();
            assert!(matches!(error, Error::Decode(_)), "{error:?}");
            // Without `hasMore` nothing more is promised.
            assert!(take_pages(&[r#"{"contacts":[]}"#]).unwrap().is_empty());
        }

        #[test]
        fn a_stopped_contact_walk_is_over() {
            let mut walk = ContactWalk::new(2, CONTACTS_ROUTE);
            walk.stop();
            assert_eq!(walk.next_page(), None);
        }

        /// Two pages by turns are never equal in a row: only what is new counts.
        #[test]
        fn ten_pages_without_a_new_contact_are_an_error_while_more_are_promised() {
            let turns = |n: usize| -> Vec<&str> {
                core::iter::once(SAME)
                    .chain([OTHER, SAME].into_iter().cycle().take(n))
                    .collect()
            };
            assert!(take_pages(&turns(9)).unwrap().is_empty());
            let error = take_pages(&turns(10)).unwrap_err();
            assert!(matches!(error, Error::Decode(_)), "{error:?}");
            // The tenth is the last page: nothing is missing.
            let mut ends = turns(9);
            ends.push(r#"{"hasMore":false,"contacts":[{"id":"a"}]}"#);
            assert!(take_pages(&ends).is_ok());
            // A new contact starts the count over.
            let mut goes_on = turns(9);
            goes_on.push(r#"{"hasMore":true,"contacts":[{"id":"a"},{"id":"new"}]}"#);
            goes_on.extend(turns(8));
            assert!(take_pages(&goes_on).is_ok());
        }

        /// A contact without an id is new only if an equal one has not come: two such pages
        /// by turns end the walk, and a long list of different ones does not.
        #[test]
        fn contacts_without_an_id_are_new_once() {
            let page = |names: [&str; 2]| {
                format!(
                    r#"{{"hasMore":true,"contacts":[{{"id":"","fullName":"{}"}},{{"id":" ","fullName":"{}"}}]}}"#,
                    names[0], names[1]
                )
            };
            let (one, two) = (page(["A", "B"]), page(["C", "D"]));
            // Two pages with new contacts, then the same two by turns.
            let turns = |n: usize| -> Vec<&str> {
                [one.as_str(), two.as_str()]
                    .into_iter()
                    .cycle()
                    .take(n)
                    .collect()
            };
            assert!(take_pages(&turns(11)).is_ok());
            let error = take_pages(&turns(12)).unwrap_err();
            assert!(matches!(error, Error::Decode(_)), "{error:?}");

            let long: Vec<String> = (0..40)
                .map(|n| page([format!("A{n}").as_str(), format!("B{n}").as_str()]))
                .collect();
            let long: Vec<&str> = long.iter().map(String::as_str).collect();
            assert_eq!(take_pages(&long).unwrap().len(), 2);
        }

        /// One that cannot be read is an error in its place and takes up its offset; the
        /// others and the next pages come.
        #[test]
        fn a_contact_that_cannot_be_read_does_not_cost_the_others() {
            for bad in [
                "null",
                "[]",
                r#""a""#,
                r#"{"id":"a","fullName":"A","fullName":"B"}"#,
                r#"{"id":"\ud800","id":"a"}"#,
            ] {
                let mut walk = ContactWalk::new(3, CONTACTS_ROUTE);
                let page = format!(r#"{{"contacts":[{{"id":"a"}},{bad},{{"id":"c"}}]}}"#);
                let rows = walk.take(contact_page(&page)).unwrap();
                assert_eq!(contact_ids(&rows), ["a", "!", "c"], "{bad}");
                let Err(Error::Row(row)) = &rows[1] else {
                    unreachable!()
                };
                assert_eq!((row.number(), row.list()), (2, Some("contacts")));
                // A full page, as the row counts.
                assert_eq!(walk.next_page(), Some(Page::new(3, 3)));
                let page = format!(r#"{{"contacts":[{bad},{{"id":"d"}}]}}"#);
                let rows = walk.take(contact_page(&page)).unwrap();
                assert_eq!(contact_ids(&rows), ["!", "d"], "{bad}");
                assert_eq!(walk.next_page(), None);
            }
        }

        /// The same rows for ever, with one that cannot be read among them or nothing else.
        #[test]
        fn repeated_pages_with_a_lost_contact_end_the_walk() {
            for same in [
                r#"{"hasMore":true,"contacts":[{"id":"a"},null]}"#,
                r#"{"hasMore":true,"contacts":[null,null]}"#,
            ] {
                assert!(take_pages(&[same, same]).is_ok());
                let error = take_pages(&[same, same, same]).unwrap_err();
                assert!(matches!(error, Error::Decode(_)), "{error:?}");
            }
            // Another text in the row's place is another page.
            let page = |n| format!(r#"{{"hasMore":true,"contacts":[{{"id":"a"}},{n}]}}"#);
            let long: Vec<String> = (0..40).map(page).collect();
            let long: Vec<&str> = long.iter().map(String::as_str).collect();
            assert!(take_pages(&long).is_ok());
            // By turns they are never equal in a row; the tenth without anything new ends it.
            let (one, two) = (page(1), page(2));
            let turns =
                |n| -> Vec<&str> { [one.as_str(), &two].into_iter().cycle().take(n).collect() };
            assert!(take_pages(&turns(11)).is_ok());
            assert!(matches!(take_pages(&turns(12)), Err(Error::Decode(_))));
        }

        proptest::proptest! {
            /// Pages of any rows, their offsets followed or not: the walk ends, gives every
            /// row it was sent that is new, and nothing out of its place.
            #[test]
            fn the_contact_walk_ends_and_loses_nothing(
                rows in proptest::collection::vec((0u8..4, 0u8..30), 0..40),
                limit in 1u16..6,
                follows in proptest::prelude::any::<bool>(),
                promises in proptest::option::of(proptest::prelude::any::<bool>()),
            ) {
                let text = |(kind, n): &(u8, u8)| match kind {
                    0 => format!("[{n}]"),
                    1 => format!(r#"{{"id":"","fullName":"{n}"}}"#),
                    _ => format!(r#"{{"id":"c{n}"}}"#),
                };
                let mut walk = ContactWalk::new(limit, CONTACTS_ROUTE);
                let (mut given, mut sent, mut calls) = (Vec::new(), Vec::new(), 0);
                let mut end = Ok(());
                while let Some(page) = walk.next_page() {
                    calls += 1;
                    assert!(calls < 60, "the walk does not end");
                    let skip = if follows { usize::try_from(page.offset).unwrap() } else { 0 };
                    let of_page: Vec<_> = rows.iter().skip(skip).take(usize::from(limit)).collect();
                    let left = rows.len().saturating_sub(skip) > of_page.len();
                    let more = match promises {
                        Some(always) => format!(r#""hasMore":{},"#, left || always),
                        None => String::new(),
                    };
                    let list = of_page.iter().map(|row| text(row)).collect::<Vec<_>>().join(",");
                    let page = contact_page(&format!(r#"{{{more}"contacts":[{list}]}}"#));
                    match walk.take(page) {
                        Ok(new) => given.extend(new),
                        Err(error) => end = Err(error),
                    }
                    sent.extend(of_page);
                }
                let ids = contact_ids(&given);
                let count = |rows: &[&(u8, u8)], kind| rows.iter().filter(|r| r.0 == kind).count();
                let distinct = |rows: &[&(u8, u8)]| {
                    let ids = rows.iter().filter(|r| r.0 > 1).map(|r| r.1);
                    ids.collect::<BTreeSet<_>>().len()
                };
                let named = |id: &&String| id.starts_with('c');
                proptest::prop_assert_eq!(ids.iter().filter(named).count(), {
                    let all: Vec<_> = rows.iter().collect();
                    if follows && end.is_ok() { distinct(&all) } else { distinct(&sent) }
                });
                if end.is_ok() {
                    let lost = ids.iter().filter(|id| *id == "!").count();
                    proptest::prop_assert_eq!(lost, count(&sent, 0));
                    proptest::prop_assert_eq!(ids.iter().filter(|id| id.is_empty()).count(), count(&sent, 1));
                }
            }
        }

        /// The offset has no next value, and the bank says there are more.
        #[test]
        fn an_offset_past_the_last_one_is_an_error() {
            let mut walk = ContactWalk::new(2, CONTACTS_ROUTE);
            walk.offset = Some(u32::MAX);
            assert!(matches!(
                walk.take(contact_page(SAME)),
                Err(Error::Decode(_))
            ));
            assert_eq!(walk.next_page(), None);
        }
    }

    /// The async stream over the same machines, against the same fake banks.
    #[cfg(feature = "tokio")]
    mod stream {
        use futures_util::StreamExt;
        use proptest::prelude::*;

        use super::*;

        async fn collect(bank: &Bank, from: i64, to: i64) -> (Vec<StatementItem>, Option<Error>) {
            collect_in_parts(bank, from, to, MAX_CALL_SECONDS).await
        }

        async fn collect_in_parts(
            bank: &Bank,
            from: i64,
            to: i64,
            max_call: i64,
        ) -> (Vec<StatementItem>, Option<Error>) {
            let stream = statement_rows_in_parts(from, Some(to), bank.limit, max_call, |f, t| {
                let answer = bank.answer(f, t);
                async move { Ok(answer) }
            });
            let items: Vec<Result<StatementItem>> = stream.collect().await;
            let mut rows = Vec::new();
            let mut error = None;
            for item in items {
                match item {
                    Ok(row) => rows.push(row),
                    Err(e) => error = Some(e),
                }
            }
            (rows, error)
        }

        /// go-monobank-sdk's B1 case: 25 rows, oldest-first bank, page of 1 gave 1/25. A
        /// page of one row shows no order, so each second counts as crowded, but every
        /// row comes.
        #[tokio::test]
        async fn page_of_one_in_either_order() {
            let rows: Vec<(i64, usize)> = (0..25)
                .map(|i| (1000 + i64::try_from(i).unwrap(), i))
                .collect();
            for oldest_first in [true, false] {
                for b in banks(&rows, oldest_first, 1) {
                    let (got, error) = collect(&b, 1000, 2000).await;
                    assert!(matches!(error, Some(Error::PageOverflow(_))), "{error:?}");
                    assert_eq!(ids(&got).len(), 25);
                    assert_eq!(got.len(), 25);
                    no_equal_bounds(&b);
                }
            }
            // Two rows a page show the order: no error.
            for oldest_first in [true, false] {
                for b in banks(&rows, oldest_first, 2) {
                    let (got, error) = collect(&b, 1000, 2000).await;
                    assert!(error.is_none(), "{oldest_first}: {error:?}");
                    assert_eq!(ids(&got).len(), 25);
                    no_equal_bounds(&b);
                }
            }
        }

        /// B1/B2: 12 rows in the window's first second, page of 10. Go yielded 10/25
        /// (oldest first) or 23/25 without an error (newest first).
        #[tokio::test]
        async fn burst_in_one_second_is_reported_last() {
            let mut rows: Vec<(i64, usize)> = (0..12).map(|i| (1000, i)).collect();
            rows.extend((12..25).map(|i| (1000 + i64::try_from(i).unwrap(), i)));
            for oldest_first in [true, false] {
                let b = bank(rows.clone(), oldest_first, 10);
                let stream = statement_rows(1000, Some(2000), 10, |f, t| {
                    let answer = b.answer(f, t);
                    async move { Ok(answer) }
                });
                let items: Vec<Result<StatementItem>> = stream.collect().await;
                let (last, before) = items.split_last().unwrap();
                let Err(Error::PageOverflow(overflow)) = last else {
                    panic!("expected PageOverflow last, got {last:?}");
                };
                assert_eq!(overflow.at(), second(1000).unwrap());
                assert_eq!(overflow.page_rows(), 10);
                let got: Vec<StatementItem> =
                    before.iter().map(|r| r.as_ref().unwrap().clone()).collect();
                // Every row outside the crowded second, and a page of it.
                assert_eq!(got.iter().filter(|r| r.time.as_second() > 1000).count(), 13);
                assert_eq!(ids(&got).len(), got.len());
                assert!(got.len() >= 23, "{oldest_first}: {}", got.len());
                no_equal_bounds(&b);
            }
            // A page larger than the burst reads everything.
            for oldest_first in [true, false] {
                let (got, error) = collect(&bank(rows.clone(), oldest_first, 13), 1000, 2000).await;
                assert!(error.is_none(), "{error:?}");
                assert_eq!(ids(&got).len(), 25);
            }
        }

        /// The re-review's case: two crowded seconds (5 and 7) and the end second 8. Every
        /// row comes, and the error names a second that holds a page.
        #[tokio::test]
        async fn two_crowded_seconds_lose_nothing_else() {
            let rows = vec![(7, 0), (5, 1), (8, 2), (5, 3), (7, 4)];
            for oldest_first in [true, false] {
                for b in banks(&rows, oldest_first, 2) {
                    let (got, error) = collect(&b, 2, 8).await;
                    assert_eq!(ids(&got), ["p0", "p1", "p2", "p3", "p4"]);
                    let Some(Error::PageOverflow(overflow)) = error else {
                        panic!("expected PageOverflow, got {error:?}");
                    };
                    let at = overflow.at().as_second();
                    assert!(at == 5 || at == 7, "{at}");
                    no_equal_bounds(&b);
                }
            }
        }

        /// One second whose neighbours each fill an answer: the bank's order is not known,
        /// so both neighbours are tried, and the second turns out empty.
        #[tokio::test]
        async fn a_lone_second_between_full_ones_is_empty() {
            let rows = vec![(9, 0), (9, 1), (11, 2), (11, 3)];
            for oldest_first in [true, false] {
                let b = bank(rows.clone(), oldest_first, 2);
                // Learn that both bounds are included, with no order shown.
                let (got, error) = collect(&b, 10, 10).await;
                assert!(error.is_none(), "{oldest_first}: {error:?}");
                assert!(got.is_empty());
                no_equal_bounds(&b);
            }
            // With a row at 10 one of the two calls shows it.
            let mut rows = rows;
            rows.push((10, 4));
            for oldest_first in [true, false] {
                for b in banks(&rows, oldest_first, 2) {
                    let (got, error) = collect(&b, 10, 10).await;
                    assert_eq!(ids(&got), ["p4"], "{oldest_first}: {error:?}");
                    assert!(error.is_none(), "{oldest_first}: {error:?}");
                    no_equal_bounds(&b);
                }
            }
        }

        /// The stream with the clock fixed at [`NOW`]: rows, the error, and the calls.
        async fn collect_at_now(
            bank: &Bank,
            from: i64,
            to: Option<i64>,
        ) -> (Vec<StatementItem>, Option<Error>, Vec<(i64, i64)>) {
            let stream = statement_rows_with_clock(
                from,
                to,
                bank.limit,
                MAX_CALL_SECONDS,
                || NOW,
                |f, t| {
                    let answer = bank.answer(f, t);
                    async move { Ok(answer) }
                },
            );
            let items: Vec<Result<StatementItem>> = stream.collect().await;
            let mut rows = Vec::new();
            let mut error = None;
            for item in items {
                match item {
                    Ok(row) => rows.push(row),
                    Err(e) => error = Some(e),
                }
            }
            (rows, error, bank.calls.lock().unwrap().clone())
        }

        /// #276: oldest first, a `to` ten years ahead would walk about 118 empty 31-day
        /// windows into the future. The walk ends an hour after now instead.
        #[tokio::test]
        async fn a_far_future_to_makes_no_call_past_an_hour_after_now() {
            let rows = vec![(NOW - 35 * DAY, 0), (NOW - HOUR, 1), (NOW, 2)];
            for oldest_first in [true, false] {
                let b = bank(rows.clone(), oldest_first, 500);
                let (got, error, calls) =
                    collect_at_now(&b, NOW - 40 * DAY, Some(NOW + 10 * 365 * DAY)).await;
                assert!(error.is_none(), "{error:?}");
                assert_eq!(got.len(), 3);
                // 40 days and an hour: two calls of at most 31 days.
                assert_eq!(calls.len(), 2, "{calls:?}");
                for (from, to) in calls {
                    assert!(from < to && to <= NOW + HOUR, "{from} {to}");
                }
            }
        }

        #[tokio::test]
        async fn no_to_ends_at_the_clock_s_now() {
            let b = bank(vec![(NOW - HOUR, 0), (NOW, 1)], true, 500);
            let (got, error, calls) = collect_at_now(&b, NOW - DAY, None).await;
            assert!(error.is_none(), "{error:?}");
            assert_eq!(got.len(), 2);
            assert_eq!(calls, [(NOW - DAY - 1, NOW)]);
        }

        /// The neighbour of the walk's end is a second yet to come, so it is not asked
        /// for; but one second must go out with a neighbour, and only the one after it
        /// shows it if the bank leaves `{to}` out.
        #[tokio::test]
        async fn a_second_yet_to_come_is_asked_for_only_with_a_single_second() {
            for to in [None, Some(NOW)] {
                for b in banks(&[(NOW - 1, 0), (NOW, 1)], true, 500) {
                    let (got, error, calls) = collect_at_now(&b, NOW - 1, to).await;
                    assert!(error.is_none(), "{error:?}");
                    assert_eq!(calls, [(NOW - 2, NOW)]);
                    // A bank that leaves `{to}` out gives the last second to a later walk.
                    assert_eq!(got.len(), if b.includes_to { 2 } else { 1 });

                    let b = Bank {
                        calls: Arc::default(),
                        ..b
                    };
                    let (got, error, calls) = collect_at_now(&b, NOW, to).await;
                    assert!(error.is_none(), "{error:?}");
                    assert_eq!(calls, [(NOW - 1, NOW + 1)]);
                    assert_eq!(ids(&got), ["p1"]);
                }
            }
            // The end is in the past: its neighbour is asked for, and nothing is lost.
            for b in banks(&[(NOW - 2, 0), (NOW - 1, 1)], true, 500) {
                let (got, _, calls) = collect_at_now(&b, NOW - 2, Some(NOW - 1)).await;
                assert_eq!(calls, [(NOW - 3, NOW)]);
                assert_eq!(got.len(), 2);
            }
        }

        /// The client's clock is behind, so the walk reads seconds after its "now". Only
        /// the second after the walk's end is left out: a page cut at 1008 asks for the
        /// rest of 1008 with 1009, or a bank that leaves `{to}` out would not give it.
        #[test]
        fn a_page_cut_after_the_clients_now_loses_no_row() {
            let rows = [
                (1012, 0),
                (1011, 1),
                (1010, 2),
                (1008, 3),
                (1008, 4),
                (1003, 5),
            ];
            for oldest_first in [true, false] {
                for b in banks(&rows, oldest_first, 4) {
                    let walk = Walk::new(1000, Some(1015), 1007, 4, MAX_CALL_SECONDS).unwrap();
                    let (got, error) = drive(&b, walk);
                    assert!(error.is_none(), "{error:?}");
                    assert_eq!(got.len(), rows.len(), "{:?}", calls(&b));
                    // In parts: they end after the client's now too.
                    let b = Bank {
                        calls: Arc::default(),
                        ..b
                    };
                    let walk = Walk::new(1000, Some(1015), 1007, 4, 5).unwrap();
                    let (got, error) = drive(&b, walk);
                    assert!(error.is_none(), "{error:?}");
                    assert_eq!(got.len(), rows.len(), "{:?}", calls(&b));
                }
            }
        }

        #[tokio::test]
        async fn a_from_more_than_an_hour_ahead_is_refused_without_a_call() {
            let b = bank(Vec::new(), true, 500);
            let (_, error, calls) =
                collect_at_now(&b, NOW + HOUR + 1, Some(NOW + 10 * 365 * DAY)).await;
            assert!(matches!(error, Some(Error::InvalidRequest(_))), "{error:?}");
            assert!(calls.is_empty());
            // An hour ahead is the last second the walk reaches.
            let (got, error, calls) = collect_at_now(&b, NOW + HOUR, Some(NOW + DAY)).await;
            assert!(got.is_empty() && error.is_none(), "{error:?}");
            assert_eq!(calls.len(), 1);
        }

        #[tokio::test]
        async fn unsorted_or_outside_answers_are_errors() {
            let stream = statement_rows(10, Some(20), 3, |_, _| async {
                Ok(vec![row(1, 12), row(2, 11), row(3, 13)])
            });
            let items: Vec<_> = stream.collect().await;
            assert!(matches!(items.as_slice(), [Err(Error::Decode(_))]));

            // 9 and 21 are the seconds asked for around the period; 22 is outside.
            let stream = statement_rows(10, Some(20), 3, |_, _| async { Ok(vec![row(1, 22)]) });
            let items: Vec<_> = stream.collect().await;
            assert!(matches!(items.as_slice(), [Err(Error::Decode(_))]));
        }

        #[tokio::test]
        async fn bounds_that_are_not_times_are_refused() {
            // Since #276 a `to` past an hour after now is cut there, so a `to` at the last
            // second a `Timestamp` holds is no longer refused for itself; a `from` there is,
            // as more than an hour in the future.
            let last = Timestamp::MAX.as_second();
            for (from, to) in [(20, 10), (-1, 10), (last - 1, last - 1)] {
                let stream = statement_rows(from, Some(to), 3, |_, _| async { Ok(Vec::new()) });
                let items: Vec<_> = stream.collect().await;
                assert!(
                    matches!(items.as_slice(), [Err(Error::InvalidRequest(_))]),
                    "{from} {to}: {items:?}"
                );
            }
            // The second after `to` goes out too, so with a clock at the last second there
            // is, the end is refused; a second earlier it is accepted.
            let clocks: [(fn() -> i64, bool); 2] = [
                (|| Timestamp::MAX.as_second(), true),
                (|| Timestamp::MAX.as_second() - 1, false),
            ];
            for (clock, refused) in clocks {
                let from = Timestamp::MAX.as_second() - 1;
                let stream = statement_rows_with_clock(
                    from,
                    None,
                    3,
                    MAX_CALL_SECONDS,
                    clock,
                    |_, _| async { Ok(Vec::new()) },
                );
                let items: Vec<_> = stream.collect().await;
                assert_eq!(
                    matches!(items.as_slice(), [Err(Error::InvalidRequest(_))]),
                    refused,
                    "{items:?}"
                );
                assert!(refused || items.is_empty(), "{items:?}");
            }
            // `to = Some(MAX)` with the clock a few seconds before it: the cut leaves `to`
            // at MAX (now + 1 h is past it), and MAX is refused: the second after it, which
            // the pager sends, is no time.
            let last = Timestamp::MAX.as_second();
            let stream = statement_rows_with_clock(
                last - 10,
                Some(last),
                3,
                MAX_CALL_SECONDS,
                || Timestamp::MAX.as_second() - 5,
                |_, _| async { Ok(Vec::new()) },
            );
            let items: Vec<_> = stream.collect().await;
            assert!(
                matches!(items.as_slice(), [Err(Error::InvalidRequest(_))]),
                "{items:?}"
            );
        }

        /// B8: a period of one second is never sent with equal bounds.
        #[tokio::test]
        async fn one_second_goes_out_with_its_neighbours() {
            let b = bank(vec![(1000, 0), (1000, 1)], true, 500);
            let (got, error) = collect(&b, 1000, 1000).await;
            assert!(error.is_none(), "{error:?}");
            assert_eq!(ids(&got), ["p0", "p1"]);
            assert_eq!(calls(&b), [(999, 1001)]);
            // Second 0 has no second before it.
            let b = bank(vec![(0, 0), (1, 1)], true, 500);
            let (got, error) = collect(&b, 0, 0).await;
            assert!(error.is_none(), "{error:?}");
            assert_eq!(ids(&got), ["p0"]);
            assert_eq!(calls(&b), [(0, 1)]);
        }

        /// A bank that leaves out `{from}` or `{to}` loses nothing: the stream asks for a
        /// second more on each side.
        #[tokio::test]
        async fn exclusive_bounds_lose_no_rows() {
            let rows: Vec<(i64, usize)> = (0..6)
                .map(|i| (1000 + i64::try_from(i).unwrap(), i))
                .collect();
            for oldest_first in [true, false] {
                for b in banks(&rows, oldest_first, 3) {
                    let (got, error) = collect(&b, 1000, 1005).await;
                    assert!(error.is_none(), "{error:?}");
                    assert_eq!(ids(&got), ["p0", "p1", "p2", "p3", "p4", "p5"]);
                    no_equal_bounds(&b);
                }
            }
        }

        /// Rows of the seconds around the period never come out, and once they show up in
        /// a full answer the stream asks for exactly the period.
        #[tokio::test]
        async fn rows_around_the_period_are_dropped() {
            let rows = vec![(1006, 9), (1006, 8), (1006, 7), (1005, 5), (1004, 4)];
            let b = bank(rows, false, 3);
            let (got, error) = collect(&b, 1000, 1005).await;
            assert!(error.is_none(), "{error:?}");
            assert_eq!(ids(&got), ["p4", "p5"]);
            assert_eq!(calls(&b), [(999, 1006), (999, 1005)]);

            let rows = vec![(999, 9), (999, 8), (999, 7), (1000, 0), (1001, 1)];
            let b = bank(rows, true, 3);
            let (got, error) = collect(&b, 1000, 1005).await;
            assert!(error.is_none(), "{error:?}");
            assert_eq!(ids(&got), ["p0", "p1"]);
            assert_eq!(calls(&b), [(999, 1006), (1000, 1006)]);
        }

        #[tokio::test]
        async fn the_window_keeps_its_boundary_second() {
            // Oldest first, page of 3: [1000, 1001, 1001] is cut inside 1001.
            let b = bank(
                vec![(1000, 0), (1001, 1), (1001, 2), (1002, 3), (1003, 4)],
                true,
                3,
            );
            let (got, error) = collect(&b, 1000, 1005).await;
            assert!(error.is_none(), "{error:?}");
            assert_eq!(ids(&got), ["p0", "p1", "p2", "p3", "p4"]);
            // The second call shows that the bank includes `{from}`: asked again exactly.
            assert_eq!(
                calls(&b),
                [(999, 1006), (1000, 1006), (1001, 1006), (1002, 1006)]
            );
            // Newest first, the same rows: [1003, 1002, 1001] is cut inside 1001.
            let b = bank(b.rows.clone(), false, 3);
            let (got, error) = collect(&b, 1000, 1005).await;
            assert!(error.is_none(), "{error:?}");
            assert_eq!(ids(&got), ["p0", "p1", "p2", "p3", "p4"]);
            assert_eq!(
                calls(&b),
                [(999, 1006), (999, 1002), (999, 1001), (999, 1000)]
            );
        }

        #[tokio::test]
        async fn rows_come_in_the_banks_order() {
            let mut rows: Vec<(i64, usize)> = (0..5).map(|i| (1010, i)).collect();
            rows.extend((5..15).map(|i| (1000 + i64::try_from(i).unwrap(), i)));
            for oldest_first in [true, false] {
                let (got, _) = collect(&bank(rows.clone(), oldest_first, 4), 1000, 1030).await;
                let times: Vec<i64> = got.iter().map(|r| r.time.as_second()).collect();
                let mut sorted = times.clone();
                sorted.sort_unstable();
                if !oldest_first {
                    sorted.reverse();
                }
                assert_eq!(times, sorted, "{oldest_first}");
            }
        }

        /// A long period goes out in parts of at most 31 days, bounds included, oldest
        /// part first.
        #[tokio::test]
        async fn a_long_period_is_read_in_parts() {
            const { assert!(MAX_CALL_SECONDS <= 2_682_000) };
            let day = 86_400;
            let rows: Vec<(i64, usize)> = (0..20)
                .map(|i| ((i64::try_from(i).unwrap() + 1) * 5 * day, i))
                .collect();
            for oldest_first in [true, false] {
                for b in banks(&rows, oldest_first, 3) {
                    let (got, error) = collect(&b, 0, 100 * day).await;
                    assert!(error.is_none(), "{error:?}");
                    assert_eq!(ids(&got).len(), 20);
                    for (f, t) in calls(&b) {
                        assert!(f < t && t - f <= MAX_CALL_SECONDS, "{f} {t}");
                    }
                    if oldest_first {
                        let times: Vec<i64> = got.iter().map(|r| r.time.as_second()).collect();
                        assert!(times.is_sorted(), "{times:?}");
                    }
                }
            }
        }

        /// The re-review's trace: a bank whose rows change between calls. The row at the
        /// cut second must not come twice after a crowded answer in between.
        #[tokio::test]
        async fn a_row_at_the_cut_second_comes_once_when_the_bank_changes() {
            let calls = Arc::new(Mutex::new(Vec::new()));
            let fetch = |f: i64, t: i64| {
                let answer = {
                    let mut calls = calls.lock().unwrap();
                    calls.push((f, t));
                    match calls.len() {
                        1 => vec![row(99, 9), row(25, 8)],
                        2 => vec![row(9, 5), row(8, 5)],
                        _ => [row(25, 8)]
                            .into_iter()
                            .filter(|r| (f..=t).contains(&r.time.as_second()))
                            .collect(),
                    }
                };
                async move { Ok(answer) }
            };
            let items: Vec<_> = statement_rows(3, Some(9), 2, fetch).collect().await;
            let mut got: Vec<String> = items
                .iter()
                .filter_map(|r| r.as_ref().ok())
                .map(|r| r.id.to_string())
                .collect();
            assert!(matches!(items.last(), Some(Err(Error::PageOverflow(_)))));
            got.sort();
            assert_eq!(got, ["p25", "p8", "p9", "p99"]);
            assert_eq!(calls.lock().unwrap()[..2], [(2, 10), (2, 9)]);
        }

        proptest! {
            // `PROPTEST_CASES` sets the number of cases (256 by default).
            #![proptest_config(ProptestConfig::default())]

            /// Every row once (a changed one twice if another has its id, second and flag:
            /// which of them is new is not known), whatever the order, whether `{from}` and `{to}` are
            /// included and how rows of one second are shuffled. Rows may be missing only
            /// at seconds no call can split, and then the stream ends with an overflow
            /// that names one of them.
            #[test]
            fn every_row_once(
                times in proptest::collection::vec(0i64..41, 0..60),
                oldest_first in any::<bool>(),
                includes_from in any::<bool>(),
                includes_to in any::<bool>(),
                shuffle in proptest::option::of(any::<u64>()),
                shared_ids in proptest::option::of(1usize..5),
                twins in proptest::option::of(1usize..9),
                moving in any::<bool>(),
                limit in 1usize..8,
                from in 0i64..6,
                span in 0i64..40,
                max_call in 2i64..17,
                bursts in proptest::collection::vec((0i64..8, any::<bool>()), 0..3),
            ) {
                let to = from + span;
                let part_len = max_call - 1;
                let mut times = times;
                // A page of rows at a part's first or last second.
                for (part, last) in bursts {
                    let at = from + part * part_len + if last { part_len - 1 } else { 0 };
                    times.extend(core::iter::repeat_n(at, limit));
                }
                let rows: Vec<(i64, usize)> = times.iter().copied().zip(0..).collect();
                let mut b = bank(rows.clone(), oldest_first, limit);
                b.includes_from = includes_from;
                b.includes_to = includes_to;
                b.shuffle = shuffle;
                b.shared_ids = shared_ids;
                b.twins = twins;
                b.moving = moving;
                let runtime = tokio::runtime::Builder::new_current_thread().build().unwrap();
                let (got, error) = runtime.block_on(collect_in_parts(&b, from, to, max_call));
                // The machine alone, against the same bank: the same rows in the same
                // order, the same calls, the same error.
                let machine_bank = Bank { calls: Arc::default(), ..b.clone() };
                let (machine_rows, machine_error) = drive(
                    &machine_bank,
                    Walk::new(from, Some(to), NOW, limit, max_call).unwrap(),
                );
                let in_order = |rows: &[StatementItem]| -> Vec<i64> {
                    rows.iter().map(|r| r.amount).collect()
                };
                prop_assert_eq!(in_order(&machine_rows), in_order(&got));
                prop_assert_eq!(calls(&machine_bank), calls(&b));
                let kind = |e: &Option<Error>| match e {
                    None => "none".to_owned(),
                    Some(Error::PageOverflow(o)) => format!("overflow {}", o.at()),
                    Some(other) => format!("{other}"),
                };
                prop_assert_eq!(kind(&machine_error), kind(&error));
                // Rows may share an id, and twins are alike in everything: counted by the
                // second and what tells operations apart. Of an amount that changes only
                // the sign is known.
                let mark = |r: &StatementItem| {
                    let moves = moving && !r.id.as_str().is_empty();
                    let amount = if moves { r.amount.signum() } else { r.amount };
                    (r.time.as_second(), r.id.to_string(), amount, r.reverse)
                };
                let mut given = BTreeMap::new();
                for r in &got {
                    *given.entry(mark(r)).or_insert(0_usize) += 1;
                }
                let mut held = BTreeMap::new();
                for (t, n) in rows.iter().filter(|(t, _)| (from..=to).contains(t)) {
                    *held.entry(mark(&b.row(*n, *t))).or_insert(0_usize) += 1;
                }
                // How many rows have the id, second and flag of this one. In each answer
                // the text of a row with an id is another, so all of them have changed.
                let alike = |(time, id, _, reverse): &(i64, String, i64, bool)| -> usize {
                    held.iter()
                        .filter(|((t, i, _, r), _)| (t, i, r) == (time, id, reverse))
                        .map(|(_, count)| count)
                        .sum()
                };
                for (row, count) in &given {
                    let most = held.get(row).copied().unwrap_or(0);
                    let unsure = most > 0 && !row.1.is_empty() && alike(row) > 1;
                    prop_assert!(*count <= most || unsure, "{:?} given {} times", row, count);
                }
                for (f, t) in calls(&b) {
                    prop_assert!(f < t && t - f <= max_call, "sent from {} to {}", f, t);
                }
                for r in &got {
                    prop_assert!((from..=to).contains(&r.time.as_second()), "row outside");
                }
                // Parts oldest first, the bank's order inside a part.
                let part = |at: i64| (at - from) / part_len;
                for pair in got.windows(2) {
                    let (a, z) = (pair[0].time.as_second(), pair[1].time.as_second());
                    prop_assert!(part(a) <= part(z), "part of {} after part of {}", a, z);
                    if part(a) == part(z) {
                        prop_assert!(if oldest_first { a <= z } else { a >= z }, "{} then {}", a, z);
                    }
                }
                let in_second = |at: i64| rows.iter().filter(|(t, _)| *t == at).count();
                // A page or more in one second. Second 0 can only go out with second 1,
                // so there it is the two together.
                let crowded = |at: i64| {
                    in_second(at) >= limit || (at == 0 && in_second(0) + in_second(1) >= limit)
                };
                let overflow = match error {
                    None => None,
                    Some(Error::PageOverflow(overflow)) => Some(overflow.at().as_second()),
                    Some(other) => return Err(TestCaseError::fail(format!("error {other:?}"))),
                };
                if let Some(at) = overflow {
                    prop_assert!(crowded(at), "overflow at {} which is not crowded", at);
                }
                for (row, count) in &held {
                    let t = row.0;
                    if given.get(row) >= Some(count) {
                        continue;
                    }
                    // Documented: a bank that leaves out `{from}` never returns second 0.
                    if t == 0 && !includes_from {
                        continue;
                    }
                    prop_assert!(crowded(t), "{:?} missing", row);
                    prop_assert!(overflow.is_some(), "{:?} missing without an error", row);
                }
                let parts = usize::try_from(span / part_len + 1).unwrap();
                let bound = 4 * rows.len() + 4 * parts + 8;
                prop_assert!(calls(&b).len() <= bound, "{} calls", calls(&b).len());
            }
        }

        proptest! {
            #![proptest_config(ProptestConfig::default())]

            /// A walk without `to` or with one ahead of the client's clock, which may be
            /// behind the bank's; and later another walk from its `to`, or from its "now"
            /// if that is earlier. The first gives every row the bank has, but for those of
            /// its last second when the bank leaves `{to}` out; the two together give
            /// also the rows that came after the first. Without `to` no second yet to
            /// come is asked for but with a single second.
            #[test]
            fn a_walk_goes_on_from_the_second_where_one_ended(
                times in proptest::collection::vec(1i64..41, 0..40),
                late in proptest::collection::vec(0i64..8, 0..4),
                ahead in proptest::option::of(0i64..9),
                clock_behind in 0i64..9,
                oldest_first in any::<bool>(),
                includes_from in any::<bool>(),
                includes_to in any::<bool>(),
                limit in 1usize..8,
                from in 1i64..6,
                span in 0i64..34,
                max_call in 2i64..17,
            ) {
                let now = from + span;
                let to = ahead.map(|ahead| now + ahead);
                let end = to.unwrap_or(now);
                let bank_now = now + clock_behind;
                let known: Vec<(i64, usize)> = times.iter().copied().zip(0..)
                    .filter(|&(t, _)| (from..=bank_now).contains(&t)).collect();
                let mut all = known.clone();
                all.extend(late.iter().zip(100..).map(|(after, n)| (now + after, n)));
                // A second no call can split is another test's matter.
                for second in 0..=60 {
                    prop_assume!(all.iter().filter(|(t, _)| *t == second).count() < limit);
                }
                let read = |rows: &[(i64, usize)], from, to, now| {
                    let mut b = bank(rows.to_vec(), oldest_first, limit);
                    b.includes_from = includes_from;
                    b.includes_to = includes_to;
                    let walk = Walk::new(from, to, now, limit, max_call).unwrap();
                    let (rows, error) = drive(&b, walk);
                    let ids: BTreeSet<String> = rows.iter().map(|r| r.id.to_string()).collect();
                    (ids, error.map(|e| e.to_string()), calls(&b))
                };
                let names = |rows: &[(i64, usize)], keep: &dyn Fn(i64) -> bool| {
                    rows.iter().filter(|(t, _)| keep(*t)).map(|(_, n)| format!("p{n}"))
                        .collect::<BTreeSet<String>>()
                };
                let (mut got, error, sent) = read(&known, from, to, now);
                prop_assert_eq!(error, None);
                let sure = names(&known, &|t| t < end || (t == end && includes_to));
                prop_assert!(sure.is_subset(&got), "{:?} of {:?}", got, sure);
                if to.is_none() {
                    for (f, t) in sent {
                        prop_assert!(t <= now || (t == now + 1 && f >= now - 1), "{} {}", f, t);
                    }
                }
                let (later, error, _) = read(&all, end.min(now), None, now + 20);
                prop_assert_eq!(error, None);
                got.extend(later);
                prop_assert_eq!(got, names(&all, &|_| true));
            }
        }

        #[tokio::test]
        async fn contacts_follow_offsets_and_stop() {
            let calls = Arc::new(Mutex::new(Vec::new()));
            let pages = |page: Page| {
                calls.lock().unwrap().push((page.limit, page.offset));
                let body = match page.offset {
                    0 => r#"{"hasMore":true,"contacts":[{"id":"a"},{"id":"b"}]}"#,
                    2 => r#"{"hasMore":true,"contacts":[{"id":"c"}]}"#,
                    _ => r#"{"hasMore":false,"contacts":[]}"#,
                };
                let page: SalaryContactPage = serde_json::from_str(body).unwrap();
                async move { Ok(page) }
            };
            let got: Vec<_> = contact_rows(2, CONTACTS_ROUTE, pages).collect().await;
            let ids: Vec<String> = got.into_iter().map(|c| c.unwrap().id.to_string()).collect();
            assert_eq!(ids, ["a", "b", "c"]);
            assert_eq!(*calls.lock().unwrap(), [(2, 0), (2, 2), (2, 3)]);
        }

        #[tokio::test]
        async fn without_has_more_a_full_page_asks_for_the_next() {
            let calls = Arc::new(Mutex::new(Vec::new()));
            let pages = |page: Page| {
                calls.lock().unwrap().push(page.offset);
                // The list moved: "b" comes again on the second page.
                let body = match page.offset {
                    0 => r#"{"contacts":[{"id":"a"},{"id":"b"}]}"#,
                    2 => r#"{"contacts":[{"id":"b"},{"id":"c"}]}"#,
                    _ => r#"{"contacts":[{"id":"d"}]}"#,
                };
                let page: SalaryContactPage = serde_json::from_str(body).unwrap();
                async move { Ok(page) }
            };
            let got: Vec<_> = contact_rows(2, CONTACTS_ROUTE, pages).collect().await;
            let ids: Vec<String> = got.into_iter().map(|c| c.unwrap().id.to_string()).collect();
            assert_eq!(ids, ["a", "b", "c", "d"]);
            assert_eq!(*calls.lock().unwrap(), [0, 2, 4]);
        }

        #[tokio::test]
        async fn an_empty_page_that_claims_more_ends_the_stream_with_an_error() {
            let got: Vec<_> = contact_rows(5, CONTACTS_ROUTE, |_| async {
                Ok(
                    serde_json::from_str::<SalaryContactPage>(r#"{"hasMore":true,"contacts":[]}"#)
                        .unwrap(),
                )
            })
            .collect()
            .await;
            assert!(matches!(got.as_slice(), [Err(Error::Decode(_))]), "{got:?}");
        }
    }
}
