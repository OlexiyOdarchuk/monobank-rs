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

use std::collections::HashSet;
use std::future::Future;
use std::time::Duration;

use futures_util::Stream;
use jiff::Timestamp;
use monobank_core::{Error, InvalidRequest, PageOverflow, Result};
use tokio::time::Instant;

use crate::statement::{StatementItem, StatementItemId};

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

/// Where a statement walk starts (Unix seconds): `to`, or `now` for `to = None`, at
/// most an hour after `now`. The walk starts at that end, and the bank refuses a window
/// that starts in the future (corporate spec, `from-in-future`); the hour covers a client
/// clock that is behind.
///
/// # Errors
///
/// [`Error::InvalidRequest`]: `from` is after that end.
pub(crate) fn walk_end(from: i64, to: Option<i64>, now: i64) -> Result<i64> {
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

/// The longest window the stream asks for: 31 days, an hour under the spec's maximum.
/// The stream was written before monobank's support said on 2026-12-23 that the
/// maximum is exact; the hour costs a few more calls on long periods, nothing else.
const WINDOW_SECONDS: i64 = 31 * 24 * 60 * 60;

/// How far after "now" the walk may start ([`walk_end`]).
const FUTURE_MARGIN_SECONDS: i64 = 60 * 60;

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
pub fn statement_rows<F, Fut>(
    from: i64,
    to: Option<i64>,
    pacing: Duration,
    fetch: F,
) -> impl Stream<Item = Result<StatementItem>>
where
    F: FnMut(i64, i64) -> Fut,
    Fut: Future<Output = Result<Vec<StatementItem>>>,
{
    statement_rows_with_clock(from, to, pacing, || Timestamp::now().as_second(), fetch)
}

/// [`statement_rows`] with the clock as an input, read once at the first poll.
fn statement_rows_with_clock<F, Fut>(
    from: i64,
    to: Option<i64>,
    pacing: Duration,
    clock: fn() -> i64,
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
        range_to: None,
        clock,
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
    /// The `to` asked for; `None` is "now".
    to: Option<i64>,
    /// Where the walk starts, resolved at the first poll.
    range_to: Option<i64>,
    clock: fn() -> i64,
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
        let range_to = match self.range_to {
            Some(range_to) => range_to,
            None => *self
                .range_to
                .insert(walk_end(self.from, self.to, (self.clock)())?),
        };
        let Some((from, upto)) = self.next_bounds(range_to) else {
            return Ok(false);
        };
        self.wait_for_pacing().await;
        // The bank refuses `to == from`, so a lone second is asked together with the
        // second before it, not after: the bank cuts the older rows of a full answer,
        // so the extra second is the one that gets cut, never the one asked for.
        let ask_from = if upto == from {
            from.saturating_sub(1)
        } else {
            from
        };
        let answer = (self.fetch)(ask_from, upto).await;
        self.last_call = Some(Instant::now());
        let answer = answer?;

        let Some(window) = self.window.as_mut() else {
            return Ok(false);
        };
        // The oldest row by time, not by position: the order of an answer is not
        // documented.
        let oldest = answer
            .iter()
            .map(|row| row.time.as_second())
            .min()
            .unwrap_or(from);
        // An answer that reaches below `from` (into the extra second) holds all of
        // `from..=upto`, however long it is.
        let full = answer.len() >= PAGE_ROWS && oldest >= from;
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
                // A full answer with nothing new: all of it is ids seen at the
                // boundary second, so that second holds a page of rows or more, and no
                // `to` can split it.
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
    fn next_bounds(&mut self, range_to: i64) -> Option<(i64, i64)> {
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
        let from = next_to.saturating_sub(WINDOW_SECONDS).max(self.from);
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
        // Built directly, not through serde: the property test makes millions.
        StatementItem {
            id: StatementItemId::new(id),
            time: Timestamp::from_second(time).unwrap(),
            description: String::new(),
            mcc: monobank_types::Mcc::new(0),
            original_mcc: monobank_types::Mcc::new(0),
            hold: false,
            amount: -1,
            operation_amount: -1,
            currency_code: monobank_types::Currency::UAH,
            commission_rate: 0,
            cashback_amount: 0,
            balance: 0,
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

    /// The pager against a fake bank in any answer order, with bursts of rows at the
    /// range ends and the window edges: every row comes once, newest first, or the
    /// stream ends with a `PageOverflow` at a second that really holds a page or more,
    /// after every newer row.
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
                let mut answer: Vec<StatementItem> = rows
                    .iter()
                    .filter(|r| (f..=t).contains(&r.time.as_second()))
                    .cloned()
                    .collect();
                // Newest first, ties by id, cut to a page: the bank keeps the newest.
                answer.sort_by(|a, b| (b.time, b.id.as_str()).cmp(&(a.time, a.id.as_str())));
                answer.truncate(PAGE_ROWS);
                if oldest_first {
                    answer.reverse();
                }
                if let Some(mut seed) = shuffle_seed {
                    // A fixed pseudo-random shuffle, so a failing case repeats.
                    for i in (1..answer.len()).rev() {
                        seed = seed
                            .wrapping_mul(6_364_136_223_846_793_005)
                            .wrapping_add(1_442_695_040_888_963_407);
                        let j = usize::try_from(seed >> 33).unwrap() % (i + 1);
                        answer.swap(i, j);
                    }
                }
                std::future::ready(Ok(answer))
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

        fn check(
            rows: &[StatementItem],
            from: i64,
            to: i64,
            oldest_first: bool,
            shuffle_seed: Option<u64>,
        ) -> std::result::Result<(), TestCaseError> {
            let (got, error, calls) = run(rows.to_vec(), from, to, oldest_first, shuffle_seed);
            let in_range = |r: &&StatementItem| (from..=to).contains(&r.time.as_second());
            let mut per_second: BTreeMap<i64, usize> = BTreeMap::new();
            for r in rows.iter().filter(in_range) {
                *per_second.entry(r.time.as_second()).or_default() += 1;
            }
            let ids: Vec<&str> = got.iter().map(|r| r.id.as_str()).collect();
            let unique: HashSet<&str> = ids.iter().copied().collect();
            prop_assert_eq!(unique.len(), ids.len(), "duplicates; calls {:?}", calls);
            prop_assert!(got.iter().all(|r| in_range(&r)), "a row out of range");
            prop_assert!(
                got.windows(2).all(|w| w[0].time >= w[1].time),
                "not newest first"
            );
            let want: HashSet<&str> = rows
                .iter()
                .filter(in_range)
                .map(|r| r.id.as_str())
                .collect();
            match error {
                None => prop_assert_eq!(unique, want, "missing rows; calls {:?}", calls),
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
                    for r in rows.iter().filter(in_range) {
                        if r.time.as_second() > at {
                            prop_assert!(unique.contains(r.id.as_str()), "a newer row missing");
                        }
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
                proptest::collection::vec((0_u32..6, 0_i64..40, 1_usize..420), 0..8),
                any::<bool>(),
                proptest::option::of(any::<u64>()),
            )
                .prop_map(move |(len, bursts, oldest_first, shuffle)| {
                    let to = from + len;
                    let mut rows = Vec::new();
                    for (anchor, offset, count) in bursts {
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
                            rows.push(row(&format!("id{:06}", rows.len()), time));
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
