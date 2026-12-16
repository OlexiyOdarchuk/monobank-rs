//! Paginators: the statement by time, salary contacts by offset.
//!
//! The statement endpoint has no cursor: a call returns at most `limit` rows of
//! `[from, to]` (both ends inclusive, in whole Unix seconds), and the stream narrows
//! the window past the rows it has. Which end the bank keeps when more rows match
//! follows the order of its answer: the spec says the default (`direction=DOWN`,
//! deprecated) is oldest first, and go-monobank-sdk could not confirm it. The pager
//! relies on neither: it reads the order of each full answer from its rows, refuses an
//! answer that is not sorted by time, and an answer that shows no order (one second
//! throughout) is a page of rows in one second, which no window can split.

use std::collections::HashSet;
use std::future::Future;

use futures_util::Stream;
use jiff::Timestamp;
use monobank_core::reqwest::{Method, StatusCode};
use monobank_core::{DecodeError, Error, PageOverflow, Result};

use crate::common::{Page, PaymentId, invalid, second};
use crate::salary::{SalaryContact, SalaryContactPage};
use crate::statement::StatementItem;

/// The path template of the statement, for errors.
pub(crate) const STATEMENT_ROUTE: &str = "/ext/v1/statement/{account}/{from}/{to}";

/// The rows the statement stream asks for per call: the most the spec allows.
pub(crate) const STATEMENT_PAGE_ROWS: u16 = 500;

/// The rows of `[from, to]` (Unix seconds, inclusive; `to = None` is the time of the
/// first poll), fetched with `fetch(from, to)`, which asks for `page_rows` rows.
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
}

/// The order of an answer by time.
#[derive(Debug, PartialEq, Eq)]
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

    /// Reads the window `[from, to]` (the last of `windows`) once: its rows go to
    /// `rows`, and the window is narrowed, split or done.
    async fn read(&mut self, from: i64, to: i64) -> Result<()> {
        let answer = (self.fetch)(from, to).await?;
        let order = check_answer(&answer, from, to)?;
        let full = answer.len() >= self.page_rows;
        // The last row is the newest of an oldest-first answer and the oldest of a
        // newest-first one: the second where a full answer was cut.
        let boundary = answer.last().map_or(from, |row| row.time.as_second());
        let at_boundary: HashSet<PaymentId> = answer
            .iter()
            .filter(|row| row.time.as_second() == boundary)
            .map(|row| row.id.clone())
            .collect();
        let seen = std::mem::replace(&mut self.seen, at_boundary);
        self.rows = answer
            .into_iter()
            .filter(|row| !seen.contains(&row.id))
            .collect::<Vec<_>>()
            .into_iter();

        if !full {
            // The bank had no more rows in the window than it sent.
            self.windows.pop();
            self.seen.clear();
            return Ok(());
        }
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
                // more, and no window can split it. The rest of the window is read on
                // both sides of it.
                self.windows.pop();
                self.seen.clear();
                if self.overflow.is_none() {
                    self.overflow = Some(PageOverflow::new(
                        STATEMENT_ROUTE,
                        second(boundary),
                        self.page_rows,
                    ));
                }
                if boundary < to {
                    self.windows.push((boundary + 1, to));
                }
                if from < boundary {
                    self.windows.push((from, boundary - 1));
                }
            }
        }
        Ok(())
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
/// there are no more.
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
    };
    futures_util::stream::unfold(pager, |mut pager| async move {
        loop {
            if let Some(row) = pager.rows.next() {
                return Some((Ok(row), pager));
            }
            let offset = pager.offset.take()?;
            match (pager.fetch)(Page::new(pager.limit, offset)).await {
                Ok(page) => {
                    let count = u32::try_from(page.contacts.len()).unwrap_or(u32::MAX);
                    // An empty page that claims more would loop for ever.
                    if page.has_more && count > 0 {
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

    /// A bank with `rows` (time, id), answering at most `limit` of them in
    /// `[from, to]`, oldest first or newest first, rows of one second in a fixed order.
    #[derive(Clone)]
    struct Bank {
        rows: Vec<(i64, usize)>,
        oldest_first: bool,
        limit: usize,
        calls: Arc<Mutex<Vec<(i64, i64)>>>,
    }

    impl Bank {
        fn answer(&self, from: i64, to: i64) -> Vec<StatementItem> {
            self.calls.lock().unwrap().push((from, to));
            let mut rows: Vec<(i64, usize)> = self
                .rows
                .iter()
                .copied()
                .filter(|(t, _)| (from..=to).contains(t))
                .collect();
            rows.sort_unstable();
            if !self.oldest_first {
                rows.reverse();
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
            calls: Arc::default(),
        }
    }

    fn ids(rows: &[StatementItem]) -> Vec<String> {
        let mut ids: Vec<String> = rows.iter().map(|r| r.id.to_string()).collect();
        ids.sort();
        ids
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
            let (got, error) = collect(&bank(rows.clone(), oldest_first, 1), 1000, 2000).await;
            assert!(matches!(error, Some(Error::PageOverflow(_))), "{error:?}");
            assert_eq!(got.len(), 25);
            assert_eq!(ids(&got).len(), 25);
        }
        // Two rows a page show the order: no error.
        for oldest_first in [true, false] {
            let (got, error) = collect(&bank(rows.clone(), oldest_first, 2), 1000, 2000).await;
            assert!(error.is_none(), "{error:?}");
            assert_eq!(ids(&got).len(), 25);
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

        let stream = statement_rows(10, Some(20), 3, |_, _| async { Ok(vec![row(1, 21)]) });
        let items: Vec<_> = stream.collect().await;
        assert!(matches!(items.as_slice(), [Err(Error::Decode(_))]));
    }

    #[tokio::test]
    async fn a_range_that_ends_before_it_starts_is_refused() {
        let stream = statement_rows(20, Some(10), 3, |_, _| async { Ok(Vec::new()) });
        let items: Vec<_> = stream.collect().await;
        assert!(matches!(items.as_slice(), [Err(Error::InvalidRequest(_))]));
    }

    #[tokio::test]
    async fn the_window_keeps_its_boundary_second() {
        // Oldest first, page of 3: [1000,1001,1001] cut inside 1001.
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
            [(1000, 1005), (1001, 1005), (1002, 1005)]
        );
        // Newest first, the same rows.
        let b = bank(b.rows.clone(), false, 3);
        let (got, error) = collect(&b, 1000, 1005).await;
        assert!(error.is_none(), "{error:?}");
        assert_eq!(ids(&got), ["p0", "p1", "p2", "p3", "p4"]);
        assert_eq!(
            *b.calls.lock().unwrap(),
            [(1000, 1005), (1000, 1001), (1000, 1000)]
        );
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(256))]

        /// Every row once, in either order, or an overflow error at a second that
        /// really holds a page of rows or more.
        #[test]
        fn every_row_once(
            times in proptest::collection::vec(0i64..40, 0..60),
            oldest_first in any::<bool>(),
            limit in 1usize..8,
        ) {
            let rows: Vec<(i64, usize)> = times.iter().copied().zip(0..).collect();
            let b = bank(rows.clone(), oldest_first, limit);
            let runtime = tokio::runtime::Builder::new_current_thread().build().unwrap();
            let (got, error) = runtime.block_on(collect(&b, 0, 39));
            let got_ids = ids(&got);
            let mut unique = got_ids.clone();
            unique.dedup();
            prop_assert_eq!(unique.len(), got_ids.len(), "a row came twice");
            let in_second = |at: i64| rows.iter().filter(|(t, _)| *t == at).count();
            match error {
                None => prop_assert_eq!(got_ids.len(), rows.len()),
                Some(Error::PageOverflow(overflow)) => {
                    prop_assert!(in_second(overflow.at().as_second()) >= limit);
                }
                Some(other) => prop_assert!(false, "unexpected error {other:?}"),
            }
            // A row is missing only if its second is crowded.
            for (t, id) in &rows {
                if in_second(*t) < limit {
                    prop_assert!(got_ids.contains(&format!("p{id}")), "p{id} at {t} missing");
                }
            }
            prop_assert!(b.calls.lock().unwrap().len() <= 2 * rows.len() + 1);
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
