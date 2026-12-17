//! Paginators: the statement by time, salary contacts by offset.
//!
//! The statement endpoint has no cursor: a call returns at most `limit` rows of a
//! period, and the stream narrows the period past the rows it has. Two things about the
//! bank are not documented and are read from its answers instead:
//!
//! - whether `{to}` is included. The spec's example suggests it is; its text does not
//!   say. The pager asks for `to + 1` and drops rows past `to`, which is right either
//!   way, and it never sends `from == to` (go-monobank-sdk's B8: the bank answers 400).
//!   Once a row at `to + 1` shows the bank includes `{to}`, the pager asks for exactly
//!   the window, so the next second cannot take room in a full answer.
//! - which end of the period a full answer keeps. The spec says the default
//!   (`direction=DOWN`, deprecated) is oldest first; go-monobank-sdk could not confirm
//!   it. The pager reads the order of each answer from its rows, refuses an answer that
//!   is not sorted by time, and remembers the first order it sees.
//!
//! An answer of one second throughout that fills the page means that second holds a
//! page of rows or more: no window can split it, so the rest is read on both sides and
//! the stream ends with [`PageOverflow`].

use std::collections::HashSet;
use std::future::Future;

use futures_util::Stream;
use jiff::Timestamp;
use monobank_core::reqwest::{Method, StatusCode};
use monobank_core::{DecodeError, Error, PageOverflow, Result};

use crate::common::{Page, PaymentId, invalid, second};
use crate::salary::{SalaryContact, SalaryContactId, SalaryContactPage};
use crate::statement::StatementItem;

/// The path template of the statement, for errors.
pub(crate) const STATEMENT_ROUTE: &str = "/ext/v1/statement/{account}/{from}/{to}";

/// The rows the statement stream asks for per call: the most the spec allows.
pub(crate) const STATEMENT_PAGE_ROWS: u16 = 500;

/// The rows of `[from, to]` (Unix seconds, inclusive; `to = None` is the time of the
/// first poll), fetched with `fetch(wire_from, wire_to)`, which asks for `page_rows`
/// rows. The wire bounds always differ (`wire_from < wire_to`).
pub(crate) fn statement_rows<F, Fut>(
    from: i64,
    to: Option<i64>,
    page_rows: usize,
    fetch: F,
) -> impl Stream<Item = Result<StatementItem>>
where
    F: FnMut(i64, i64) -> Fut,
    Fut: Future<Output = Result<Vec<StatementItem>>>,
{
    let pager = StatementPager {
        fetch,
        page_rows,
        from,
        to,
        started: false,
        windows: Vec::new(),
        seen: HashSet::new(),
        rows: Vec::new().into_iter(),
        overflow: None,
        includes_to: false,
        order: Order::Unknown,
    };
    futures_util::stream::unfold(pager, |mut pager| async move {
        let row = pager.next_row().await?;
        Some((row, pager))
    })
}

struct StatementPager<F> {
    fetch: F,
    page_rows: usize,
    from: i64,
    /// `None` until the first poll resolves "now".
    to: Option<i64>,
    started: bool,
    /// The windows still to read, both ends inclusive; the last one is read next.
    /// Each is narrowed as its rows come; a crowded second splits one in two.
    windows: Vec<(i64, i64)>,
    /// Ids yielded at the boundary second of the window being read: the window keeps
    /// that second (a full answer may have cut it), so they come again.
    seen: HashSet<PaymentId>,
    rows: std::vec::IntoIter<StatementItem>,
    /// The first crowded second, reported after every other row.
    overflow: Option<PageOverflow>,
    /// Whether an answer had a row at the `{to}` it was asked for.
    includes_to: bool,
    /// The bank's order, from the first answer that showed one.
    order: Order,
}

/// The order of an answer by time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Order {
    OldestFirst,
    NewestFirst,
    /// Every row in one second (or fewer than two rows).
    Unknown,
}

impl<F, Fut> StatementPager<F>
where
    F: FnMut(i64, i64) -> Fut,
    Fut: Future<Output = Result<Vec<StatementItem>>>,
{
    async fn next_row(&mut self) -> Option<Result<StatementItem>> {
        loop {
            if let Some(row) = self.rows.next() {
                return Some(Ok(row));
            }
            if !self.started {
                self.started = true;
                let to = *self.to.get_or_insert_with(|| Timestamp::now().as_second());
                if to < self.from {
                    return Some(Err(invalid(
                        "the statement range ends before it starts (or starts in the future)",
                    )));
                }
                self.windows.push((self.from, to));
            }
            let Some(&(from, to)) = self.windows.last() else {
                return self.overflow.take().map(|o| Err(Error::from(o)));
            };
            if let Err(e) = self.read(from, to).await {
                self.windows.clear();
                self.overflow = None;
                return Some(Err(e));
            }
        }
    }

    /// The bounds to send for the window `[from, to]`. They never meet: a period of
    /// one second is sent as two seconds, the window's and a neighbour, whose rows are
    /// dropped. The neighbour is the second after, unless the bank is known to include
    /// `{to}` and may answer newest first: then the second before, so that rows of the
    /// window come first.
    fn wire(&self, from: i64, to: i64) -> (i64, i64) {
        if from < to {
            if self.includes_to {
                (from, to)
            } else {
                (from, to.saturating_add(1))
            }
        } else if self.includes_to && self.order != Order::OldestFirst && from > 0 {
            (from - 1, to)
        } else {
            (from, to.saturating_add(1))
        }
    }

    /// Reads the window `[from, to]` (the last of `windows`) once: its rows go to
    /// `rows`, and the window is narrowed, split or done.
    async fn read(&mut self, from: i64, to: i64) -> Result<()> {
        let (wire_from, wire_to) = self.wire(from, to);
        let answer = (self.fetch)(wire_from, wire_to).await?;
        let order = check_answer(&answer, wire_from, wire_to)?;
        let full = answer.len() >= self.page_rows;
        if to < wire_to && answer.iter().any(|row| row.time.as_second() == wire_to) {
            self.includes_to = true;
        }
        if self.order == Order::Unknown {
            self.order = order;
        }
        if full && self.wire(from, to) != (wire_from, wire_to) {
            // Rows outside the window took room in a full answer, and what this answer
            // showed about the bank gives better bounds: ask again. Nothing was
            // yielded, and the bounds change at most twice per stream.
            return Ok(());
        }
        let last_time = answer.last().map(|row| row.time.as_second());
        let kept: Vec<StatementItem> = answer
            .into_iter()
            .filter(|row| (from..=to).contains(&row.time.as_second()))
            .collect();
        // The last row is the newest of an oldest-first answer and the oldest of a
        // newest-first one: the second where a full answer was cut.
        let boundary = kept.last().map_or(from, |row| row.time.as_second());
        let at_boundary: HashSet<PaymentId> = kept
            .iter()
            .filter(|row| row.time.as_second() == boundary)
            .map(|row| row.id.clone())
            .collect();
        let seen = std::mem::replace(&mut self.seen, at_boundary);
        self.rows = kept
            .into_iter()
            .filter(|row| !seen.contains(&row.id))
            .collect::<Vec<_>>()
            .into_iter();

        if !full {
            // The bank had no more rows in the window than it sent.
            self.done();
            return Ok(());
        }
        if from == to {
            // One second, sent with a neighbour. The answer has all of it if the bank
            // cut the answer in the neighbour.
            let complete = match (order, last_time) {
                (Order::OldestFirst, Some(last)) => last > to,
                (Order::NewestFirst, Some(last)) => last < from,
                // All in one second: the window's (crowded), or the neighbour's, which
                // hides the window unless the bank keeps the window's side.
                (_, Some(last)) => {
                    (last > to && self.order == Order::OldestFirst)
                        || (last < from && self.order == Order::NewestFirst)
                }
                (_, None) => true,
            };
            self.done();
            if !complete {
                self.crowded(to);
            }
            return Ok(());
        }
        // Here the answer is all inside the window: bounds that include a second past
        // it are asked again above once a full answer shows rows there.
        match order {
            Order::OldestFirst => {
                if let Some(window) = self.windows.last_mut() {
                    window.0 = boundary;
                }
            }
            Order::NewestFirst => {
                if let Some(window) = self.windows.last_mut() {
                    window.1 = boundary;
                }
            }
            Order::Unknown => {
                // A full answer within one second: that second holds a page of rows or
                // more. The rest of the window is read on both sides of it, in the
                // bank's order (oldest side first while it is not known).
                self.done();
                self.crowded(boundary);
                let older = (from < boundary).then(|| (from, boundary - 1));
                let newer = (boundary < to).then(|| (boundary + 1, to));
                let (first, then) = if self.order == Order::NewestFirst {
                    (newer, older)
                } else {
                    (older, newer)
                };
                // The stack reads its last window next.
                self.windows.extend(then);
                self.windows.extend(first);
            }
        }
        Ok(())
    }

    fn done(&mut self) {
        self.windows.pop();
        self.seen.clear();
    }

    fn crowded(&mut self, at: i64) {
        if self.overflow.is_none() {
            self.overflow = Some(PageOverflow::new(
                STATEMENT_ROUTE,
                second(at),
                self.page_rows,
            ));
        }
    }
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
    let source = <serde_json::Error as serde::de::Error>::custom(message);
    Error::Decode(DecodeError::new(
        Method::GET,
        STATEMENT_ROUTE,
        StatusCode::OK,
        source,
        b"",
    ))
}

/// Every contact, `limit` per call, fetched with `fetch(page)` until the bank says
/// there are no more (or, without `hasMore`, sends a page that is not full). A contact
/// that comes twice (the list moved under the offsets) is yielded once.
pub(crate) fn contact_rows<F, Fut>(
    limit: u16,
    fetch: F,
) -> impl Stream<Item = Result<SalaryContact>>
where
    F: FnMut(Page) -> Fut,
    Fut: Future<Output = Result<SalaryContactPage>>,
{
    let pager = ContactPager {
        fetch,
        limit,
        offset: Some(0),
        rows: Vec::new().into_iter(),
        yielded: HashSet::new(),
    };
    futures_util::stream::unfold(pager, |mut pager| async move {
        loop {
            if let Some(row) = pager.rows.next() {
                if pager.yielded.insert(row.id.clone()) {
                    return Some((Ok(row), pager));
                }
                continue;
            }
            let offset = pager.offset.take()?;
            match (pager.fetch)(Page::new(pager.limit, offset)).await {
                Ok(page) => {
                    let count = u32::try_from(page.contacts.len()).unwrap_or(u32::MAX);
                    let more = page
                        .has_more
                        .unwrap_or_else(|| count >= u32::from(pager.limit));
                    // An empty page that claims more would loop for ever.
                    if more && count > 0 {
                        pager.offset = offset.checked_add(count);
                    }
                    pager.rows = page.contacts.into_iter();
                }
                Err(e) => return Some((Err(e), pager)),
            }
        }
    })
}

struct ContactPager<F> {
    fetch: F,
    limit: u16,
    /// The offset of the next call; `None` once the list is read or failed.
    offset: Option<u32>,
    rows: std::vec::IntoIter<SalaryContact>,
    yielded: HashSet<SalaryContactId>,
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use futures_util::StreamExt;
    use proptest::prelude::*;

    use super::*;

    fn row(id: usize, time: i64) -> StatementItem {
        serde_json::from_value(serde_json::json!({
            "id": format!("p{id}"), "time": time, "amount": -1, "currencyCode": "980",
            "status": "DONE"
        }))
        .unwrap()
    }

    /// A bank with `rows` (time, id), answering at most `limit` of them, oldest first
    /// or newest first. `includes_to`: whether `{to}` is part of the period. `shuffle`:
    /// rows of one second come in another order on every call.
    #[derive(Clone)]
    struct Bank {
        rows: Vec<(i64, usize)>,
        oldest_first: bool,
        limit: usize,
        includes_to: bool,
        shuffle: Option<u64>,
        calls: Arc<Mutex<Vec<(i64, i64)>>>,
    }

    impl Bank {
        fn answer(&self, from: i64, to: i64) -> Vec<StatementItem> {
            let call = {
                let mut calls = self.calls.lock().unwrap();
                calls.push((from, to));
                calls.len() as u64
            };
            let end = if self.includes_to { to } else { to - 1 };
            let mut rows: Vec<(i64, usize)> = self
                .rows
                .iter()
                .copied()
                .filter(|(t, _)| (from..=end).contains(t))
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
                rows.sort_by_key(|r| std::cmp::Reverse(r.0));
            }
            rows.into_iter()
                .take(self.limit)
                .map(|(t, id)| row(id, t))
                .collect()
        }
    }

    async fn collect(bank: &Bank, from: i64, to: i64) -> (Vec<StatementItem>, Option<Error>) {
        let stream = statement_rows(from, Some(to), bank.limit, |f, t| {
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

    fn bank(rows: Vec<(i64, usize)>, oldest_first: bool, limit: usize) -> Bank {
        Bank {
            rows,
            oldest_first,
            limit,
            includes_to: true,
            shuffle: None,
            calls: Arc::default(),
        }
    }

    fn ids(rows: &[StatementItem]) -> Vec<String> {
        let mut ids: Vec<String> = rows.iter().map(|r| r.id.to_string()).collect();
        ids.sort();
        ids
    }

    fn no_equal_bounds(bank: &Bank) {
        for (from, to) in bank.calls.lock().unwrap().iter() {
            assert!(from < to, "sent from {from} to {to}");
        }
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
            for includes_to in [true, false] {
                let mut b = bank(rows.clone(), oldest_first, 1);
                b.includes_to = includes_to;
                let (got, error) = collect(&b, 1000, 2000).await;
                assert!(matches!(error, Some(Error::PageOverflow(_))), "{error:?}");
                assert_eq!(ids(&got).len(), 25);
                assert_eq!(got.len(), 25);
                no_equal_bounds(&b);
            }
        }
        // Two rows a page show the order: no error.
        for oldest_first in [true, false] {
            for includes_to in [true, false] {
                let mut b = bank(rows.clone(), oldest_first, 2);
                b.includes_to = includes_to;
                let (got, error) = collect(&b, 1000, 2000).await;
                assert!(error.is_none(), "{oldest_first} {includes_to}: {error:?}");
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
            assert_eq!(overflow.at(), second(1000));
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

    #[tokio::test]
    async fn unsorted_or_outside_answers_are_errors() {
        let stream = statement_rows(10, Some(20), 3, |_, _| async {
            Ok(vec![row(1, 12), row(2, 11), row(3, 13)])
        });
        let items: Vec<_> = stream.collect().await;
        assert!(matches!(items.as_slice(), [Err(Error::Decode(_))]));

        // 21 is the `to + 1` asked for; 22 is outside.
        let stream = statement_rows(10, Some(20), 3, |_, _| async { Ok(vec![row(1, 22)]) });
        let items: Vec<_> = stream.collect().await;
        assert!(matches!(items.as_slice(), [Err(Error::Decode(_))]));
    }

    #[tokio::test]
    async fn a_range_that_ends_before_it_starts_is_refused() {
        let stream = statement_rows(20, Some(10), 3, |_, _| async { Ok(Vec::new()) });
        let items: Vec<_> = stream.collect().await;
        assert!(matches!(items.as_slice(), [Err(Error::InvalidRequest(_))]));
    }

    /// B8: a period of one second is never sent with equal bounds.
    #[tokio::test]
    async fn one_second_goes_out_as_two() {
        let b = bank(vec![(1000, 0), (1000, 1)], true, 500);
        let (got, error) = collect(&b, 1000, 1000).await;
        assert!(error.is_none(), "{error:?}");
        assert_eq!(ids(&got), ["p0", "p1"]);
        assert_eq!(*b.calls.lock().unwrap(), [(1000, 1001)]);
    }

    /// A bank that leaves `{to}` out loses nothing: the stream asks for `to + 1`.
    #[tokio::test]
    async fn an_exclusive_to_loses_no_rows() {
        let rows: Vec<(i64, usize)> = (0..6)
            .map(|i| (1000 + i64::try_from(i).unwrap(), i))
            .collect();
        for oldest_first in [true, false] {
            let mut b = bank(rows.clone(), oldest_first, 3);
            b.includes_to = false;
            let (got, error) = collect(&b, 1000, 1005).await;
            assert!(error.is_none(), "{error:?}");
            assert_eq!(ids(&got), ["p0", "p1", "p2", "p3", "p4", "p5"]);
            no_equal_bounds(&b);
        }
    }

    /// Rows of `to + 1` never come out, and once they show up in a full answer the
    /// stream asks for exactly the window.
    #[tokio::test]
    async fn rows_past_the_end_are_dropped() {
        let rows = vec![(1006, 9), (1006, 8), (1006, 7), (1005, 5), (1004, 4)];
        let b = bank(rows, false, 3);
        let (got, error) = collect(&b, 1000, 1005).await;
        assert!(error.is_none(), "{error:?}");
        assert_eq!(ids(&got), ["p4", "p5"]);
        assert_eq!(*b.calls.lock().unwrap(), [(1000, 1006), (1000, 1005)]);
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
        assert_eq!(
            *b.calls.lock().unwrap(),
            [(1000, 1006), (1001, 1006), (1002, 1006)]
        );
        // Newest first, the same rows: [1003, 1002, 1001] is cut inside 1001.
        let b = bank(b.rows.clone(), false, 3);
        let (got, error) = collect(&b, 1000, 1005).await;
        assert!(error.is_none(), "{error:?}");
        assert_eq!(ids(&got), ["p0", "p1", "p2", "p3", "p4"]);
        // The second call shows that the bank includes `{to}`; the window is asked
        // again with exact bounds, then its last second with the one before it.
        assert_eq!(
            *b.calls.lock().unwrap(),
            [(1000, 1006), (1000, 1002), (1000, 1001), (999, 1000)]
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

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(512))]

        /// Every row once, whatever the order, whether `{to}` is included and how
        /// rows of one second are shuffled; or an overflow error at a crowded second.
        /// While the bank's order is unknown a crowded second can also hide the
        /// second next to it.
        #[test]
        fn every_row_once(
            // From second 1: at second 0 there is no second before to send with it.
            times in proptest::collection::vec(1i64..41, 0..60),
            oldest_first in any::<bool>(),
            includes_to in any::<bool>(),
            shuffle in proptest::option::of(any::<u64>()),
            limit in 1usize..8,
            from in 1i64..6,
            span in 0i64..40,
        ) {
            let to = from + span;
            let rows: Vec<(i64, usize)> = times.iter().copied().zip(0..).collect();
            let mut b = bank(rows.clone(), oldest_first, limit);
            b.includes_to = includes_to;
            b.shuffle = shuffle;
            let runtime = tokio::runtime::Builder::new_current_thread().build().unwrap();
            let (got, error) = runtime.block_on(collect(&b, from, to));
            let got_ids = ids(&got);
            let mut unique = got_ids.clone();
            unique.dedup();
            prop_assert_eq!(unique.len(), got_ids.len(), "a row came twice");
            for (f, t) in b.calls.lock().unwrap().iter() {
                prop_assert!(f < t, "sent from {} to {}", f, t);
            }
            let in_second = |at: i64| rows.iter().filter(|(t, _)| *t == at).count();
            let crowded = |at: i64| in_second(at) >= limit;
            let near_crowded = |at: i64| crowded(at - 1) || crowded(at) || crowded(at + 1);
            let wanted: Vec<&(i64, usize)> =
                rows.iter().filter(|(t, _)| (from..=to).contains(t)).collect();
            for r in &got {
                prop_assert!((from..=to).contains(&r.time.as_second()), "row outside");
            }
            match error {
                None => prop_assert_eq!(got_ids.len(), wanted.len()),
                Some(Error::PageOverflow(overflow)) => {
                    prop_assert!(near_crowded(overflow.at().as_second()));
                }
                Some(other) => prop_assert!(false, "unexpected error {other:?}"),
            }
            for (t, id) in wanted {
                if !near_crowded(*t) {
                    prop_assert!(got_ids.contains(&format!("p{id}")), "p{} at {} missing", id, t);
                }
            }
            prop_assert!(b.calls.lock().unwrap().len() <= 3 * rows.len() + 4);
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
        let got: Vec<_> = contact_rows(2, pages).collect().await;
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
        let got: Vec<_> = contact_rows(2, pages).collect().await;
        let ids: Vec<String> = got.into_iter().map(|c| c.unwrap().id.to_string()).collect();
        assert_eq!(ids, ["a", "b", "c", "d"]);
        assert_eq!(*calls.lock().unwrap(), [0, 2, 4]);
    }

    #[tokio::test]
    async fn an_empty_page_that_claims_more_ends_the_list() {
        let got: Vec<_> = contact_rows(5, |_| async {
            Ok(
                serde_json::from_str::<SalaryContactPage>(r#"{"hasMore":true,"contacts":[]}"#)
                    .unwrap(),
            )
        })
        .collect()
        .await;
        assert!(got.is_empty());
    }
}
