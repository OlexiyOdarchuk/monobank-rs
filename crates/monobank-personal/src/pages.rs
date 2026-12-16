//! Walks a statement range of any length in windows the bank accepts, and past its
//! 500-row answers.
//!
//! All arithmetic is in whole Unix seconds; both ends of a window are inclusive, as
//! the bank treats them. Windows go from the newest to the oldest, and each answer is
//! sorted newest first, so the stream is newest first throughout.

use std::collections::HashSet;
use std::future::Future;
use std::time::Duration;

use futures_util::Stream;
use jiff::Timestamp;
use monobank_core::{Error, InvalidRequest, PageOverflow, Result};
use tokio::time::Instant;

use crate::statement::{StatementItem, StatementItemId};

/// The longest window one call may ask for: 31 days and 1 hour (the spec).
pub(crate) const MAX_WINDOW_SECONDS: i64 = 2_682_000;

/// The window the stream asks for: 31 days. Only the oldest window of a range may be
/// longer, up to [`MAX_WINDOW_SECONDS`], so that a range never ends in a sliver.
const WINDOW_SECONDS: i64 = 31 * 24 * 60 * 60;

/// The most rows one answer holds (observed: not in the spec). A full answer may have
/// left older rows out.
pub(crate) const PAGE_ROWS: usize = 500;

/// The path template, for [`PageOverflow`].
pub(crate) const ROUTE: &str = "/personal/statement/{account}/{from}/{to}";

/// The rows of `[from, to]` (Unix seconds, inclusive; `to = None` is the time of the
/// first poll), fetched with `fetch(from, to)` and spaced by `pacing`.
pub(crate) fn statement_rows<F, Fut>(
    from: i64,
    to: Option<i64>,
    pacing: Duration,
    fetch: F,
) -> impl Stream<Item = Result<StatementItem>>
where
    F: FnMut(i64, i64) -> Fut,
    Fut: Future<Output = Result<Vec<StatementItem>>>,
{
    let pager = Pager {
        fetch,
        from,
        to,
        pacing,
        window: None,
        rows: Vec::new().into_iter(),
        last_call: None,
        done: false,
    };
    futures_util::stream::unfold(pager, |mut pager| async move {
        let row = pager.next_row().await?;
        Some((row, pager))
    })
}

struct Pager<F> {
    fetch: F,
    from: i64,
    /// `None` until the first poll resolves "now".
    to: Option<i64>,
    pacing: Duration,
    window: Option<Window>,
    /// Rows of the last answer not yielded yet, newest first.
    rows: std::vec::IntoIter<StatementItem>,
    /// When the last call ended, for pacing.
    last_call: Option<Instant>,
    done: bool,
}

/// One window `[from, to]` and how far down it has been read.
struct Window {
    from: i64,
    /// Rows newer than this are yielded already; `None` once the window is read.
    upto: Option<i64>,
    /// Ids yielded at second `boundary`: a full answer is asked again up to and
    /// including that second, so they come again.
    boundary: i64,
    seen: HashSet<StatementItemId>,
}

impl<F, Fut> Pager<F>
where
    F: FnMut(i64, i64) -> Fut,
    Fut: Future<Output = Result<Vec<StatementItem>>>,
{
    async fn next_row(&mut self) -> Option<Result<StatementItem>> {
        loop {
            if let Some(row) = self.rows.next() {
                return Some(Ok(row));
            }
            if self.done {
                return None;
            }
            match self.read_more().await {
                Ok(true) => {}
                Ok(false) => self.done = true,
                Err(e) => {
                    self.done = true;
                    return Some(Err(e));
                }
            }
        }
    }

    /// Fetches the next answer into `rows`; `false` when the range is read.
    async fn read_more(&mut self) -> Result<bool> {
        if self.window.is_none() && self.to.is_some_and(|to| to < self.from) {
            return Err(Error::InvalidRequest(InvalidRequest::new(
                "the statement range ends before it starts",
            )));
        }
        let Some((from, upto)) = self.next_bounds() else {
            return Ok(false);
        };
        self.wait_for_pacing().await;
        // The bank refuses `to == from`; one more second is asked for and dropped.
        let answer = (self.fetch)(from, upto.max(from.saturating_add(1))).await;
        self.last_call = Some(Instant::now());
        let answer = answer?;

        let Some(window) = self.window.as_mut() else {
            return Ok(false);
        };
        let full = answer.len() >= PAGE_ROWS;
        // The oldest row by time, not by position: the order of an answer is not
        // documented.
        let oldest = answer
            .iter()
            .map(|row| row.time.as_second())
            .min()
            .unwrap_or(from)
            .max(from);
        let at_oldest: Vec<StatementItemId> = if full {
            answer
                .iter()
                .filter(|row| row.time.as_second() == oldest)
                .map(|row| row.id.clone())
                .collect()
        } else {
            Vec::new()
        };
        let mut rows: Vec<StatementItem> = answer
            .into_iter()
            .filter(|row| {
                let second = row.time.as_second();
                (from..=upto).contains(&second) && !window.seen.contains(&row.id)
            })
            .collect();
        rows.sort_by_key(|row| std::cmp::Reverse(row.time));

        if full {
            if rows.is_empty() {
                // A full answer with nothing new: more than a page of rows in one
                // second, which no `to` can split.
                let at = Timestamp::from_second(oldest).unwrap_or(Timestamp::UNIX_EPOCH);
                return Err(Error::from(PageOverflow::new(ROUTE, at, PAGE_ROWS)));
            }
            if oldest != window.boundary {
                window.seen.clear();
                window.boundary = oldest;
            }
            window.seen.extend(at_oldest);
            window.upto = Some(oldest);
        } else {
            window.upto = None;
        }
        self.rows = rows.into_iter();
        Ok(true)
    }

    /// The `from` and the inclusive `to` of the next call, moving to the next window
    /// when the current one is read; `None` at the end of the range.
    fn next_bounds(&mut self) -> Option<(i64, i64)> {
        let range_to = *self.to.get_or_insert_with(|| Timestamp::now().as_second());
        let next_to = match &self.window {
            Some(window) => match window.upto {
                Some(upto) => return Some((window.from, upto)),
                None => window.from.checked_sub(1)?,
            },
            None => range_to,
        };
        if next_to < self.from {
            return None;
        }
        // The rest of the range in one call if it fits, else 31 days: the rest is then
        // longer than an hour, so no window is a lone second.
        let from = if next_to.saturating_sub(self.from) <= MAX_WINDOW_SECONDS {
            self.from
        } else {
            next_to.saturating_sub(WINDOW_SECONDS)
        };
        self.window = Some(Window {
            from,
            upto: Some(next_to),
            boundary: next_to,
            seen: HashSet::new(),
        });
        Some((from, next_to))
    }

    async fn wait_for_pacing(&self) {
        if let Some(last) = self.last_call {
            let left = self.pacing.saturating_sub(last.elapsed());
            if !left.is_zero() {
                tokio::time::sleep(left).await;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use futures_util::StreamExt;

    use super::*;

    const DAY: i64 = 24 * 60 * 60;

    fn row(id: &str, time: i64) -> StatementItem {
        serde_json::from_value(serde_json::json!({
            "id": id, "time": time, "description": "", "mcc": 0, "originalMcc": 0,
            "hold": false, "amount": -1, "operationAmount": -1, "currencyCode": 980,
            "commissionRate": 0, "cashbackAmount": 0, "balance": 0,
        }))
        .unwrap()
    }

    /// A bank with `rows`, answering at most `PAGE_ROWS` of them, newest first (or
    /// oldest first), and recording every `(from, to)` asked.
    #[derive(Clone)]
    struct Bank {
        rows: Arc<Vec<StatementItem>>,
        oldest_first: bool,
        calls: Arc<Mutex<Vec<(i64, i64)>>>,
    }

    impl Bank {
        fn new(rows: Vec<StatementItem>, oldest_first: bool) -> Self {
            Self {
                rows: Arc::new(rows),
                oldest_first,
                calls: Arc::default(),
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
                assert!(to - from <= MAX_WINDOW_SECONDS, "window too long");
                bank.calls.lock().unwrap().push((from, to));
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
    async fn long_ranges_go_in_31_day_windows_newest_first_with_no_lone_second() {
        // 31 days + 1 second: Go's helpers ended this with a from == to call.
        let from = 1_700_000_000;
        let to = from + WINDOW_SECONDS + 1;
        let bank = Bank::new(vec![row("old", from), row("new", to)], false);
        let got = collect(&bank, from, to).await;
        assert_eq!(ids(&got), ["new", "old"]);
        assert_eq!(bank.calls(), [(from, to)]);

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
    async fn a_single_second_is_asked_as_two_and_the_extra_one_dropped() {
        let bank = Bank::new(vec![row("in", 100), row("after", 101)], false);
        let got = collect(&bank, 100, 100).await;
        assert_eq!(ids(&got), ["in"]);
        assert_eq!(bank.calls(), [(100, 101)]);
    }

    #[tokio::test]
    async fn from_after_to_is_an_error_without_a_call() {
        let bank = Bank::new(vec![row("x", 100)], false);
        let got = collect(&bank, 101, 100).await;
        assert!(matches!(got.as_slice(), [Err(Error::InvalidRequest(_))]));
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
        let got: Vec<_> = statement_rows(0, Some(1000), Duration::ZERO, fetch)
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
}
