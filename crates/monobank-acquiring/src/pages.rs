//! The walks over all pages of a paged list, without I/O: which page to ask for next and
//! when the list is over. Both clients run the same steps.

use std::collections::BTreeSet;

use monobank_core::{DecodeError, Error, Method, Result, RowError, Rows, StatusCode, in_place};
use serde::Serialize;

use crate::subscription::{
    Pagination, SubscriptionList, SubscriptionListItem, SubscriptionPayment, SubscriptionPayments,
};

/// Empty pages in a row, with more promised, after which the walk gives up.
const EMPTY_PAGES: u8 = 3;
/// The same page this many times in a row, without its number, means that the page number
/// is not followed.
const SAME_PAGES: u8 = 3;
/// Pages in a row without a row not seen before, with more promised, after which the walk
/// gives up: the caller gets nothing new from them.
const PAGES_WITHOUT_NEW_ROWS: u8 = 10;

/// A page of a list.
pub(crate) trait Page {
    type Row: PageRow;

    fn into_parts(self) -> (Vec<Self::Row>, Option<Pagination>);
}

/// A row of a list.
pub(crate) trait PageRow: PartialEq + Clone + Serialize {
    /// What tells the row from every other one; `None` if nothing does.
    fn key(&self) -> Option<String>;
}

impl Page for SubscriptionList {
    type Row = SubscriptionListItem;

    fn into_parts(self) -> (Vec<Self::Row>, Option<Pagination>) {
        (self.list, self.pagination)
    }
}

impl PageRow for SubscriptionListItem {
    fn key(&self) -> Option<String> {
        Some(self.subscription_id.as_str().to_owned())
    }
}

impl Page for SubscriptionPayments {
    type Row = SubscriptionPayment;

    fn into_parts(self) -> (Vec<Self::Row>, Option<Pagination>) {
        (self.payments, self.pagination)
    }
}

impl PageRow for SubscriptionPayment {
    /// The bank gives a charge no id: the instant of its time names it, with all else
    /// the same. A time that is no instant names nothing.
    fn key(&self) -> Option<String> {
        let at = self.charged_at_timestamp()?;
        Some(format!(
            "{at} {} {} {}",
            self.status,
            self.amount,
            self.ccy.numeric()
        ))
    }
}

/// What says whether a row came before.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Name {
    /// Its key: one that came before is the same row.
    Key(String),
    /// A row without a key, whole: one alike that came before may be another row.
    Whole(String),
    /// The mark of a row that cannot be read, so not known to be the same one either.
    Lost(u128),
}

impl Name {
    fn of<R: PageRow>(row: &core::result::Result<R, RowError>) -> Self {
        match row {
            Ok(row) => row.key().map_or_else(
                || Self::Whole(serde_json::to_string(row).unwrap_or_default()),
                Self::Key,
            ),
            Err(lost) => Self::Lost(lost.mark()),
        }
    }
}

/// A list read page by page.
#[derive(Debug)]
pub(crate) struct PageWalk<R> {
    /// The path the pages come from, for errors.
    route: &'static str,
    /// The page to ask for; `None` once the list is read or stopped.
    next: Option<u32>,
    /// The last `totalPages` the bank gave: a later page may leave it out.
    total: Option<u64>,
    /// How much less than the page asked for `currentPage` is; not known until the bank
    /// first gives one.
    offset: Option<u64>,
    /// Empty pages in a row.
    empty: u8,
    /// The last page with rows, and how many times in a row it came with no number that says
    /// it is another one.
    previous: Vec<core::result::Result<R, u128>>,
    same: u8,
    /// Pages in a row, empty ones too, that had no new row.
    barren: u8,
    /// The rows of the pages read.
    seen: BTreeSet<Name>,
}

impl<R: PageRow> PageWalk<R> {
    pub(crate) fn new(route: &'static str, first: u32) -> Self {
        Self {
            route,
            next: Some(first),
            total: None,
            offset: None,
            empty: 0,
            previous: Vec::new(),
            same: 0,
            barren: 0,
            seen: BTreeSet::new(),
        }
    }

    /// The page to ask for, the same until its answer is taken; `None` at the end.
    pub(crate) fn next_page(&self) -> Option<u32> {
        self.next
    }

    /// The answer to [`next_page`](Self::next_page): its rows not given by an earlier
    /// page, those with nothing to tell by and those that cannot be read each time.
    /// Ignored when no page is waiting for it.
    pub(crate) fn take<P: Page<Row = R>>(
        &mut self,
        answer: impl Into<Rows<P>>,
    ) -> Result<Vec<Result<R>>> {
        let Some(page) = self.next.take() else {
            return Ok(Vec::new());
        };
        let (answer, lost) = answer.into().into_parts();
        let (rows, pagination) = answer.into_parts();
        let rows: Vec<_> = in_place(rows, lost).collect();
        let reported = pagination.and_then(|p| p.total_pages);
        if rows.is_empty() && reported == Some(0) {
            // Nothing on the list, or nothing any more, whatever the page's number is.
            return Ok(Vec::new());
        }
        // Beside rows, 0 pages say nothing.
        self.total = reported.filter(|&total| total > 0).or(self.total);
        let current = pagination.and_then(|p| p.current_page);
        if let Some(current) = current
            && !self.is_answer_to(page, current, rows.is_empty())
        {
            return Err(self.unexpected("currentPage and totalPages do not fit the page asked for"));
        }
        let Some(total) = self.total else {
            if rows.is_empty() {
                return Ok(Vec::new());
            }
            return Err(self.unexpected("no totalPages: whether there are more pages is not known"));
        };
        let more = u64::from(page) < total;
        let marks = rows.iter().map(|row| match row {
            Ok(row) => Ok(row.clone()),
            Err(lost) => Err(lost.mark()),
        });
        let marks: Vec<_> = marks.collect();
        if rows.is_empty() {
            self.empty += 1;
            if more && self.empty == EMPTY_PAGES {
                return Err(
                    self.unexpected("empty pages in a row while totalPages says there are more")
                );
            }
        } else {
            self.empty = 0;
            if current.is_some() {
                // The page asked for by its number: equal rows are other rows.
                self.same = 0;
            } else if marks == self.previous {
                self.same += 1;
            } else {
                self.same = 1;
            }
            self.previous = marks;
            if more && self.same == SAME_PAGES {
                return Err(self.unexpected("the same page again and again"));
            }
        }
        let names: Vec<Name> = rows.iter().map(Name::of).collect();
        let has_new = names.iter().any(|name| !self.seen.contains(name));
        let mut new: Vec<Result<R>> = rows
            .into_iter()
            .zip(&names)
            .filter(|(_, name)| !matches!(name, Name::Key(_)) || !self.seen.contains(name))
            .map(|(row, _)| row.map_err(Error::from))
            .collect();
        if current.is_none() && u64::from(page) > total {
            // Past the end the bank may give its last page again.
            if has_new {
                return Err(self.unexpected("new rows on a page past the last one by totalPages"));
            }
            new.clear();
        }
        // After the filter: rows alike on one page are the bank's own, and all are given.
        self.seen.extend(names);
        self.barren = if has_new { 0 } else { self.barren + 1 };
        if more {
            if self.barren == PAGES_WITHOUT_NEW_ROWS {
                return Err(self.unexpected(
                    "pages in a row without a new row while totalPages says there are more",
                ));
            }
            let next = page.checked_add(1);
            if next.is_none() {
                return Err(
                    self.unexpected("no page number is left while totalPages says there are more")
                );
            }
            self.next = next;
        }
        Ok(new)
    }

    /// Whether `current`, the number the bank gives its answer, is the page `asked` for, or
    /// the last page of a list that ends before it (it got shorter, or the walk started
    /// beyond it). Rows on any other page past the end contradict `totalPages`: pages after
    /// them would be lost silently.
    fn is_answer_to(&mut self, asked: u32, current: u64, empty: bool) -> bool {
        let asked = u64::from(asked);
        let is_last = |total: u64, offset: u64| current.checked_add(offset) == Some(total);
        if let Some(total) = self.total.filter(|&total| total < asked) {
            let last = match self.offset {
                Some(offset) => is_last(total, offset),
                // How the bank counts is not known yet.
                None => is_last(total, 0) || is_last(total, 1),
            };
            if last || !empty {
                return last;
            }
        }
        // Pages are asked for from 1; an answer that counts them from 0 says one less.
        let offset = *self
            .offset
            .get_or_insert_with(|| u64::from(current.checked_add(1) == Some(asked)));
        current.checked_add(offset) == Some(asked)
    }

    /// Ends the walk (the caller met an error).
    pub(crate) fn stop(&mut self) {
        self.next = None;
    }

    /// The bank's answer is not what the walk can go on with. No body is kept.
    fn unexpected(&self, message: &'static str) -> Error {
        let source = <serde_json::Error as serde::de::Error>::custom(message);
        Error::Decode(DecodeError::new(
            Method::GET,
            self.route,
            StatusCode::OK,
            source,
            b"",
        ))
    }
}

/// Every row of the pages `fetch` reads, as a [`PageWalk`] says. An error ends the stream.
#[cfg(feature = "tokio")]
pub(crate) fn stream<P, F, Fut>(
    walk: PageWalk<P::Row>,
    fetch: F,
) -> impl futures_util::Stream<Item = Result<P::Row>>
where
    P: Page,
    F: FnMut(u32) -> Fut,
    Fut: Future<Output = Result<Rows<P>>>,
{
    let state = (walk, fetch, Vec::new().into_iter());
    futures_util::stream::unfold(state, |(mut walk, mut fetch, mut rows)| async move {
        loop {
            if let Some(row) = rows.next() {
                return Some((row, (walk, fetch, rows)));
            }
            let page = walk.next_page()?;
            match fetch(page).await.and_then(|answer| walk.take::<P>(answer)) {
                Ok(new) => rows = new.into_iter(),
                Err(e) => {
                    walk.stop();
                    return Some((Err(e), (walk, fetch, rows)));
                }
            }
        }
    })
}

/// [`stream`] for the blocking client.
#[cfg(feature = "blocking")]
pub(crate) fn iter<P, F>(
    mut walk: PageWalk<P::Row>,
    mut fetch: F,
) -> impl Iterator<Item = Result<P::Row>> + Send + 'static
where
    P: Page,
    P::Row: Send + 'static,
    F: FnMut(u32) -> Result<Rows<P>> + Send + 'static,
{
    let mut rows = Vec::new().into_iter();
    std::iter::from_fn(move || {
        loop {
            if let Some(row) = rows.next() {
                return Some(row);
            }
            let page = walk.next_page()?;
            match fetch(page).and_then(|answer| walk.take::<P>(answer)) {
                Ok(new) => rows = new.into_iter(),
                Err(e) => {
                    walk.stop();
                    return Some(Err(e));
                }
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    /// A page of subscriptions with these ids; `total` as the bank writes `pagination`.
    fn page(ids: &[&str], total: Option<u64>) -> SubscriptionList {
        let list: Vec<_> = ids
            .iter()
            .map(|id| serde_json::json!({"subscriptionId": id, "amount": 1, "status": "active"}))
            .collect();
        let pagination = total.map(|total| serde_json::json!({"totalPages": total}));
        serde_json::from_value(serde_json::json!({"list": list, "pagination": pagination})).unwrap()
    }

    /// The ids a walk over `pages` gives, whether it ended with an error, and the pages it
    /// asked for.
    fn walk<P>(first: u32, pages: Vec<P>) -> (Vec<String>, bool, Vec<u32>)
    where
        P: Into<Rows<SubscriptionList>>,
    {
        let mut walk = PageWalk::new("/list", first);
        let (mut ids, mut asked) = (Vec::new(), Vec::new());
        let mut pages = pages.into_iter();
        while let Some(number) = walk.next_page() {
            asked.push(number);
            let answer = pages.next().expect("the walk asks for no more pages");
            match walk.take::<SubscriptionList>(answer) {
                Ok(rows) => ids.extend(rows.iter().map(|row| match row {
                    Ok(row) => row.subscription_id.to_string(),
                    Err(Error::Row(_)) => "!".to_owned(),
                    Err(error) => panic!("{error:?}"),
                })),
                Err(e) => {
                    assert!(matches!(e, Error::Decode(_)), "{e:?}");
                    return (ids, true, asked);
                }
            }
        }
        assert!(pages.next().is_none(), "the walk ended early");
        (ids, false, asked)
    }

    fn ids(ids: &[&str]) -> Vec<String> {
        ids.iter().map(|&id| id.to_owned()).collect()
    }

    #[test]
    fn until_the_last_page_from_the_first_asked_for() {
        let pages = || vec![page(&["a", "b"], Some(3)), page(&["c"], Some(3))];
        let mut three = pages();
        three.push(page(&["d"], Some(3)));
        assert_eq!(
            walk(1, three),
            (ids(&["a", "b", "c", "d"]), false, vec![1, 2, 3])
        );
        assert_eq!(walk(2, pages()), (ids(&["a", "b", "c"]), false, vec![2, 3]));
        // Lists with nothing in them.
        for total in [None, Some(0), Some(1)] {
            assert_eq!(walk(1, vec![page(&[], total)]), (vec![], false, vec![1]));
        }
    }

    #[test]
    fn an_empty_page_in_the_middle_is_not_the_end() {
        let pages = vec![
            page(&["a"], Some(6)),
            page(&[], Some(6)),
            page(&[], Some(6)),
            page(&["b"], Some(6)),
            page(&[], Some(6)),
            page(&["c"], Some(6)),
        ];
        assert_eq!(
            walk(1, pages),
            (ids(&["a", "b", "c"]), false, vec![1, 2, 3, 4, 5, 6])
        );
    }

    #[test]
    fn three_empty_pages_in_a_row_are_an_error() {
        let mut pages = vec![page(&["a"], Some(9))];
        pages.extend((0..3).map(|_| page(&[], Some(9))));
        assert_eq!(walk(1, pages), (ids(&["a"]), true, vec![1, 2, 3, 4]));
        // The third is the last page: the list is read.
        let mut pages = vec![page(&["a"], Some(4))];
        pages.extend((0..3).map(|_| page(&[], Some(4))));
        assert_eq!(walk(1, pages), (ids(&["a"]), false, vec![1, 2, 3, 4]));
    }

    #[test]
    fn total_pages_is_needed_once_and_the_last_one_counts() {
        assert_eq!(walk(1, vec![page(&["a"], None)]), (vec![], true, vec![1]));
        let pages = vec![
            page(&["a"], Some(2)),
            page(&["b"], Some(3)),
            page(&["c"], None),
        ];
        assert_eq!(
            walk(1, pages),
            (ids(&["a", "b", "c"]), false, vec![1, 2, 3])
        );
    }

    #[test]
    fn a_row_that_comes_twice_is_given_once() {
        let pages = vec![page(&["a", "b"], Some(2)), page(&["b", "c"], Some(2))];
        assert_eq!(walk(1, pages).0, ids(&["a", "b", "c"]));
        // The page number is not followed.
        let pages = (0..3).map(|_| page(&["a"], Some(1000))).collect();
        assert_eq!(walk(1, pages), (ids(&["a"]), true, vec![1, 2, 3]));
    }

    #[test]
    fn another_page_than_the_one_asked_for_is_an_error() {
        let page = |id: &str, current: Option<u64>, total: u64| -> SubscriptionList {
            serde_json::from_value(serde_json::json!({
                "list": [{"subscriptionId": id, "amount": 1, "status": "active"}],
                "pagination": {"totalPages": total, "currentPage": current},
            }))
            .unwrap()
        };
        let good = vec![page("a", Some(1), 2), page("b", Some(2), 2)];
        assert_eq!(walk(1, good), (ids(&["a", "b"]), false, vec![1, 2]));
        // The bank gives the first page again: not the end of the list.
        let same = vec![page("a", Some(1), 2), page("a", Some(1), 2)];
        assert_eq!(walk(1, same), (ids(&["a"]), true, vec![1, 2]));
        for current in [0, 4] {
            let other = vec![page("a", Some(current), 2)];
            assert_eq!(walk(3, other), (vec![], true, vec![3]), "{current}");
        }
        // Not given: nothing to compare.
        let silent = vec![page("a", None, 2), page("b", None, 2)];
        assert_eq!(walk(1, silent), (ids(&["a", "b"]), false, vec![1, 2]));
    }

    #[test]
    fn pages_the_bank_counts_from_0_are_the_ones_asked_for() {
        let page = |id: Option<&str>, current: u64, total: u64| -> SubscriptionList {
            let rows: Vec<_> = id
                .iter()
                .map(
                    |id| serde_json::json!({"subscriptionId": id, "amount": 1, "status": "active"}),
                )
                .collect();
            let paging = serde_json::json!({
                "totalItems": rows.len(), "itemsPerPage": 20,
                "currentPage": current, "totalPages": total,
            });
            serde_json::from_value(serde_json::json!({"list": rows, "pagination": paging})).unwrap()
        };
        assert_eq!(walk(1, vec![page(None, 0, 0)]), (vec![], false, vec![1]));
        assert_eq!(
            walk(1, vec![page(Some("a"), 0, 1)]),
            (ids(&["a"]), false, vec![1])
        );
        let three = |last| {
            vec![
                page(Some("a"), 0, 3),
                page(Some("b"), 1, 3),
                page(Some("c"), last, 3),
            ]
        };
        assert_eq!(
            walk(1, three(2)),
            (ids(&["a", "b", "c"]), false, vec![1, 2, 3])
        );
        // The first page settles how the walk counts.
        assert_eq!(walk(1, three(3)), (ids(&["a", "b"]), true, vec![1, 2, 3]));
        let mixed = vec![page(Some("a"), 1, 3), page(Some("b"), 1, 3)];
        assert_eq!(walk(1, mixed), (ids(&["a"]), true, vec![1, 2]));
        // The first page again and again.
        let same = vec![page(Some("a"), 0, 3), page(Some("a"), 0, 3)];
        assert_eq!(walk(1, same), (ids(&["a"]), true, vec![1, 2]));
    }

    /// A page with `currentPage`, `None` for one left out.
    fn numbered(rows: &[&str], current: Option<u64>, total: u64) -> SubscriptionList {
        let mut page = page(rows, Some(total));
        if let Some(pagination) = &mut page.pagination {
            pagination.current_page = current;
        }
        page
    }

    #[test]
    fn a_list_that_shrank_ends_with_its_last_page() {
        // From 1 and from 0; the last page is given again, with a row that moved to it.
        for base in [1, 0] {
            let pages = vec![
                numbered(&["a", "b"], Some(base), 3),
                numbered(&["c", "d"], Some(base + 1), 3),
                numbered(&["d", "e"], Some(base + 1), 2),
            ];
            let all = ids(&["a", "b", "c", "d", "e"]);
            assert_eq!(walk(1, pages), (all, false, vec![1, 2, 3]), "{base}");
            // Not the last page, now that the count is known.
            for other in [base, base + 3] {
                let pages = vec![
                    numbered(&["a", "b"], Some(base), 3),
                    numbered(&["c", "d"], Some(base + 1), 3),
                    numbered(&["x"], Some(other), 2),
                ];
                assert!(walk(1, pages).1, "{base} {other}");
            }
        }
        // A walk that starts beyond the list: how the bank counts is not known.
        for current in [1, 2] {
            let last = vec![numbered(&["a"], Some(current), 2)];
            assert_eq!(walk(5, last), (ids(&["a"]), false, vec![5]), "{current}");
        }
        for current in [0, 3] {
            let other = vec![numbered(&["a"], Some(current), 2)];
            assert_eq!(walk(5, other), (vec![], true, vec![5]), "{current}");
        }
        // The page asked for is on the list: another one is an error.
        let other = vec![numbered(&["a"], Some(1), 3)];
        assert_eq!(walk(3, other), (vec![], true, vec![3]));
    }

    /// The page asked for is past the end by `totalPages`, and its rows say it is not: what
    /// comes after it is not known.
    #[test]
    fn rows_past_the_last_page_are_an_error() {
        for base in [1, 0] {
            let after_first = |second| walk(1, vec![numbered(&["a"], Some(base), 5), second]);
            let rows = numbered(&["b"], Some(base + 1), 1);
            assert_eq!(after_first(rows), (ids(&["a"]), true, vec![1, 2]), "{base}");
            // An empty one is past the end.
            let empty = numbered(&[], Some(base + 1), 1);
            assert_eq!(
                after_first(empty),
                (ids(&["a"]), false, vec![1, 2]),
                "{base}"
            );
        }
        // The first answer, too.
        let rows = vec![numbered(&["a"], Some(5), 2)];
        assert_eq!(walk(5, rows), (vec![], true, vec![5]));
        let empty = vec![numbered(&[], Some(5), 2)];
        assert_eq!(walk(5, empty), (vec![], false, vec![5]));
    }

    /// Without a number nothing says that the page is the last one, but the rows do: when
    /// each was given before it is, and a new one may have others after it.
    #[test]
    fn new_rows_past_the_last_page_without_a_number_are_an_error() {
        let shrank = |last: &[&str]| {
            let pages = vec![
                page(&["a", "b"], Some(3)),
                page(&["c", "d"], Some(3)),
                page(last, Some(2)),
            ];
            walk(1, pages)
        };
        let all = ids(&["a", "b", "c", "d"]);
        for last in [&["c", "d"][..], &["d"], &["b", "c"], &[]] {
            assert_eq!(
                shrank(last),
                (all.clone(), false, vec![1, 2, 3]),
                "{last:?}"
            );
        }
        for last in [&["e"][..], &["d", "e"]] {
            assert_eq!(shrank(last), (all.clone(), true, vec![1, 2, 3]), "{last:?}");
        }
        // The walk started past the end: all of it is new.
        let first = vec![page(&["a"], Some(3))];
        assert_eq!(walk(5, first), (vec![], true, vec![5]));
        assert_eq!(walk(5, vec![page(&[], Some(3))]), (vec![], false, vec![5]));
    }

    /// Charges without a time have no key, so each counts as new, but the page before given
    /// again is no news.
    #[test]
    fn the_last_page_again_is_the_end_also_when_its_rows_have_no_key() {
        let page = |amounts: &[i64], current: Option<u64>, total: u64| -> SubscriptionPayments {
            let rows: Vec<_> = amounts
                .iter()
                .map(|n| serde_json::json!({"amount": n, "ccy": 980, "status": "success"}))
                .collect();
            serde_json::from_value(serde_json::json!({
                "payments": rows,
                "pagination": {"totalPages": total, "currentPage": current},
            }))
            .unwrap()
        };
        // The page before may have had its number.
        for current in [None, Some(2)] {
            let shrank = |last: &[i64]| {
                let mut walk = PageWalk::new("/payments", 1);
                let first = current.map(|n| n - 1);
                assert_eq!(walk.take(page(&[1, 2], first, 3)).unwrap().len(), 2);
                assert_eq!(walk.take(page(&[3, 3], current, 3)).unwrap().len(), 2);
                let last = walk.take(page(last, None, 2));
                assert_eq!(walk.next_page(), None);
                last.map(|rows| rows.len()).ok()
            };
            assert_eq!(shrank(&[3, 3]), Some(0), "{current:?}");
            assert_eq!(shrank(&[]), Some(0), "{current:?}");
            assert_eq!(shrank(&[4]), None, "{current:?}");
        }
    }

    #[test]
    fn no_page_number_is_left_after_the_largest() {
        let first = u32::MAX;
        let more = vec![page(&["a"], Some(u64::from(first) + 1))];
        assert_eq!(walk(first, more), (vec![], true, vec![first]));
        let last = vec![page(&["a"], Some(u64::from(first)))];
        assert_eq!(walk(first, last), (ids(&["a"]), false, vec![first]));
    }

    #[test]
    fn the_same_page_counts_past_an_empty_one_and_not_at_the_end() {
        let last = (0..3).map(|_| page(&["a"], Some(3))).collect();
        assert_eq!(walk(1, last), (ids(&["a"]), false, vec![1, 2, 3]));
        let a = || page(&["a"], Some(100));
        let pages = vec![a(), a(), page(&[], Some(100)), a()];
        assert_eq!(walk(1, pages), (ids(&["a"]), true, vec![1, 2, 3, 4]));
    }

    #[test]
    fn an_empty_page_of_an_empty_list_ends_the_walk() {
        for current in [None, Some(0), Some(1), Some(7)] {
            assert_eq!(
                walk(1, vec![numbered(&[], current, 0)]),
                (vec![], false, vec![1]),
                "{current:?}"
            );
            let emptied = vec![numbered(&["a"], Some(1), 3), numbered(&[], current, 0)];
            assert_eq!(
                walk(1, emptied),
                (ids(&["a"]), false, vec![1, 2]),
                "{current:?}"
            );
        }
    }

    #[test]
    fn a_total_of_0_beside_rows_says_nothing() {
        for current in [None, Some(1)] {
            let first = vec![numbered(&["a"], current, 0)];
            assert_eq!(walk(1, first), (vec![], true, vec![1]), "{current:?}");
        }
        // The last known one holds.
        let pages = vec![
            numbered(&["a"], Some(1), 3),
            numbered(&["b"], Some(2), 0),
            numbered(&["c"], Some(3), 0),
        ];
        assert_eq!(
            walk(1, pages),
            (ids(&["a", "b", "c"]), false, vec![1, 2, 3])
        );
    }

    #[test]
    fn ten_pages_without_a_new_row_are_an_error() {
        // `page` is not followed and two pages take turns.
        let turns = |n: usize| -> Vec<_> {
            (0..n)
                .map(|i| page(&[if i % 2 == 0 { "a" } else { "b" }], Some(1000)))
                .collect()
        };
        let asked = (1..=12).collect();
        assert_eq!(walk(1, turns(12)), (ids(&["a", "b"]), true, asked));
        // A total that keeps growing, with the right page number.
        let grows = (1..=11).map(|n| numbered(&["a"], Some(n), n + 1)).collect();
        assert_eq!(walk(1, grows), (ids(&["a"]), true, (1..=11).collect()));
        // Empty pages count too.
        let mixed = (1..=11)
            .map(|n| numbered(if n % 2 == 1 { &["a"] } else { &[] }, Some(n), 1000))
            .collect();
        assert_eq!(walk(1, mixed), (ids(&["a"]), true, (1..=11).collect()));
        // A new row starts the count again, and the tenth may be the last page.
        let mut pages = turns(11);
        pages.push(page(&["c"], Some(1000)));
        pages.extend(turns(9));
        pages.push(page(&["a"], Some(22)));
        assert_eq!(
            walk(1, pages),
            (ids(&["a", "b", "c"]), false, (1..=22).collect())
        );
    }

    #[test]
    fn equal_pages_the_bank_numbers_are_not_a_repeat() {
        // Charges without a time: nothing tells them apart.
        let page = |current: Option<u64>| -> SubscriptionPayments {
            let charge = serde_json::json!({"amount": 1, "ccy": 980, "status": "success"});
            serde_json::from_value(serde_json::json!({
                "payments": [charge, charge],
                "pagination": {"totalPages": 5, "currentPage": current},
            }))
            .unwrap()
        };
        let mut walk = PageWalk::new("/payments", 1);
        for n in 1..=5 {
            assert_eq!(walk.next_page(), Some(n));
            assert_eq!(walk.take(page(Some(n.into()))).unwrap().len(), 2);
        }
        assert_eq!(walk.next_page(), None);
        // Without a number the third is an error, and a numbered one starts the count again.
        let mut walk = PageWalk::new("/payments", 1);
        for current in [None, None, Some(3), None] {
            assert_eq!(walk.take(page(current)).unwrap().len(), 2);
        }
        let mut walk = PageWalk::new("/payments", 1);
        for _ in 0..2 {
            assert_eq!(walk.take(page(None)).unwrap().len(), 2);
        }
        walk.take(page(None)).unwrap_err();
    }

    #[test]
    fn a_number_that_comes_late_settles_how_the_bank_counts() {
        let pages = vec![
            numbered(&["a"], None, 3),
            numbered(&["b"], Some(1), 3),
            numbered(&["c"], Some(2), 3),
        ];
        assert_eq!(
            walk(1, pages),
            (ids(&["a", "b", "c"]), false, vec![1, 2, 3])
        );
        // An answer without a total of its own goes by the last known one: 3 is on the list.
        let mut silent = numbered(&["b"], Some(2), 0);
        if let Some(pagination) = &mut silent.pagination {
            pagination.total_pages = None;
        }
        let pages = vec![
            numbered(&["a"], Some(1), 2),
            numbered(&["b"], Some(2), 3),
            silent,
        ];
        assert_eq!(walk(1, pages), (ids(&["a", "b"]), true, vec![1, 2, 3]));
    }

    /// A known limit, the same in go-monobank-sdk: without `currentPage`, a list that grows by
    /// a whole page before each of two requests looks like a `page` that is not followed.
    #[test]
    fn without_a_number_two_pages_of_new_rows_look_like_the_same_page() {
        let mut bank = Bank {
            list: ids(&["a", "b", "c", "d"]),
            size: 2,
            base: 1,
            clamps: false,
            made: 0,
        };
        let mut walk = PageWalk::new("/list", 1);
        let mut results = Vec::new();
        while let Some(asked) = walk.next_page() {
            let (_, mut answer) = bank.page(asked);
            if let Some(pagination) = &mut answer.pagination {
                pagination.current_page = None;
            }
            results.push(walk.take(answer).map(|new| new.len()).ok());
            bank.edit(&Edit::Add(0, 2));
        }
        assert_eq!(results, [Some(2), Some(0), None]);
    }

    /// What happens to the list between two pages: rows come or go at a place.
    #[derive(Debug, Clone)]
    enum Edit {
        Add(usize, usize),
        Remove(usize, usize),
    }

    /// A bank that follows `page` and says where it is.
    #[derive(Debug)]
    struct Bank {
        list: Vec<String>,
        size: usize,
        /// The number of its first page.
        base: usize,
        /// Whether a page past the end is the last page, or an empty one with the number
        /// asked for.
        clamps: bool,
        made: usize,
    }

    impl Bank {
        fn edit(&mut self, edit: &Edit) {
            match *edit {
                Edit::Add(at, count) => {
                    let at = at % (self.list.len() + 1);
                    for _ in 0..count {
                        self.list.insert(at, format!("new-{}", self.made));
                        self.made += 1;
                    }
                }
                Edit::Remove(at, count) => {
                    let at = at % (self.list.len() + 1);
                    let end = (at + count).min(self.list.len());
                    self.list.drain(at..end);
                }
            }
        }

        fn page(&self, asked: u32) -> (Vec<String>, SubscriptionList) {
            let total = self.list.len().div_ceil(self.size);
            let mut index = asked as usize - 1;
            if self.clamps && index >= total {
                index = total.saturating_sub(1);
            }
            let rows: Vec<String> = self
                .list
                .iter()
                .skip(index * self.size)
                .take(self.size)
                .cloned()
                .collect();
            let shown: Vec<&str> = rows.iter().map(String::as_str).collect();
            let answer = numbered(&shown, Some((index + self.base) as u64), total as u64);
            (rows, answer)
        }
    }

    fn edits() -> impl Strategy<Value = Vec<(bool, usize, usize)>> {
        proptest::collection::vec((any::<bool>(), 0_usize..60, 0_usize..6), 0..8)
    }

    proptest! {
        /// Eight changes of at most a page each move the list by fewer pages than the walk
        /// bears without a new row.
        #[test]
        fn a_good_bank_is_read_whatever_happens_to_the_list(
            rows in 0_usize..40,
            size in 1_usize..6,
            base in 0_usize..2,
            clamps in any::<bool>(),
            first in 1_u32..5,
            edits in edits(),
        ) {
            let start: Vec<String> = (0..rows).map(|n| format!("row-{n}")).collect();
            let mut bank = Bank { list: start.clone(), size, base, clamps, made: 0 };
            let mut edits = edits.into_iter().map(|(add, at, count)| {
                if add { Edit::Add(at, count.min(size)) } else { Edit::Remove(at, count) }
            });
            let mut only_added = true;
            let mut walk = PageWalk::new("/list", first);
            let (mut given, mut read) = (Vec::new(), BTreeSet::new());
            let mut pages = 0;
            while let Some(asked) = walk.next_page() {
                pages += 1;
                prop_assert!(pages <= 100, "the walk does not end");
                let (rows, answer) = bank.page(asked);
                read.extend(rows);
                let new = walk.take(answer);
                prop_assert!(new.is_ok(), "{new:?}");
                given.extend(new.unwrap().into_iter().map(|r| r.unwrap().subscription_id.to_string()));
                if let Some(edit) = edits.next() {
                    only_added &= matches!(edit, Edit::Add(..));
                    bank.edit(&edit);
                }
            }
            let unique: BTreeSet<String> = given.iter().cloned().collect();
            prop_assert_eq!(unique.len(), given.len(), "a row given twice");
            prop_assert_eq!(&unique, &read, "every row of every page read");
            // Rows that only came cannot push another past the walk.
            if first == 1 && only_added {
                prop_assert!(start.iter().all(|row| unique.contains(row)));
            }
        }

        /// The same bank without `currentPage`, while rows only go (rows that come are the
        /// known limit above): an error exactly for a page past the end with a row not given
        /// before, and else every row of every page read.
        #[test]
        fn a_bank_without_page_numbers_is_read_or_refused(
            rows in 0_usize..40,
            size in 1_usize..6,
            clamps in any::<bool>(),
            first in 1_u32..5,
            edits in proptest::collection::vec((0_usize..60, 0_usize..12), 0..8),
        ) {
            let list: Vec<String> = (0..rows).map(|n| format!("row-{n}")).collect();
            let mut bank = Bank { list, size, base: 1, clamps, made: 0 };
            let mut edits = edits.into_iter();
            let mut walk = PageWalk::new("/list", first);
            let (mut given, mut read) = (BTreeSet::new(), BTreeSet::new());
            while let Some(asked) = walk.next_page() {
                let past = asked as usize > bank.list.len().div_ceil(size);
                let (rows, mut answer) = bank.page(asked);
                if let Some(pagination) = &mut answer.pagination {
                    pagination.current_page = None;
                }
                let news = rows.iter().any(|row| !given.contains(row));
                let new = walk.take(answer);
                prop_assert_eq!(new.is_err(), past && news, "{:?}", new);
                let Ok(new) = new else { break };
                read.extend(rows);
                given.extend(new.into_iter().map(|r| r.unwrap().subscription_id.to_string()));
                prop_assert_eq!(&given, &read);
                if let Some((at, count)) = edits.next() {
                    bank.edit(&Edit::Remove(at, count));
                }
            }
            prop_assert_eq!(walk.next_page(), None);
        }

        /// Pages of any rows, some unreadable: the walk ends, no row that can be read is lost
        /// or doubled, and each time an unreadable one comes there is an error.
        #[test]
        fn a_list_with_rows_that_cannot_be_read(
            rows in proptest::collection::vec((0_u8..3, 0_u8..40), 0..40),
            size in 1_usize..6,
            numbered in any::<bool>(),
            follows in any::<bool>(),
        ) {
            let texts: Vec<String> = rows.iter().map(|(kind, n)| match kind {
                0 => format!(r#"{{"subscriptionId":"{n}","amount":"?"}}"#),
                _ => format!(r#"{{"subscriptionId":"r{n}","amount":1,"status":"active"}}"#),
            }).collect();
            let total = rows.len().div_ceil(size);
            let mut walk = PageWalk::<SubscriptionListItem>::new("/list", 1);
            let (mut good, mut lost, mut sent) = (Vec::new(), 0, Vec::new());
            let mut end = Ok(());
            while let Some(page) = walk.next_page() {
                prop_assert!(page <= 40, "the walk does not end");
                let skip = if follows { (page as usize - 1) * size } else { 0 };
                let of_page: Vec<&str> =
                    texts.iter().skip(skip).take(size).map(String::as_str).collect();
                let total = if follows { total } else { 3000 };
                let current = if numbered { page.to_string() } else { "null".to_owned() };
                let paging = format!(r#"{{"totalPages":{total},"currentPage":{current}}}"#);
                match walk.take::<SubscriptionList>(subscriptions(&of_page, &paging)) {
                    Ok(new) => for row in new {
                        match row {
                            Ok(row) => good.push(row.subscription_id.to_string()),
                            Err(Error::Row(_)) => lost += 1,
                            Err(error) => panic!("{error:?}"),
                        }
                    }
                    Err(error) => { end = Err(error); break }
                }
                sent.extend(of_page.into_iter().map(str::to_owned));
            }
            let is_lost = |row: &&String| row.contains('?');
            prop_assert_eq!(lost, sent.iter().filter(is_lost).count());
            let sent: BTreeSet<&String> = sent.iter().filter(|row| !is_lost(row)).collect();
            let given: BTreeSet<&String> = good.iter().collect();
            prop_assert_eq!(given.len(), sent.len());
            if follows && end.is_ok() {
                let all: BTreeSet<&String> = texts.iter().filter(|row| !is_lost(row)).collect();
                prop_assert_eq!(sent, all);
            }
            prop_assert!(follows || end.is_err(), "a page number that is not followed");
        }

        /// Any answers at all: never more than ten pages in a row that give nothing.
        #[test]
        fn no_answers_keep_the_walk_going_for_nothing(
            first in 1_u32..4,
            answers in proptest::collection::vec(
                (
                    proptest::collection::vec(0_u8..3, 0..3),
                    proptest::option::of(0_i64..3),
                    prop_oneof![
                        6 => Just(Some(1_000_u64)),
                        2 => Just(None),
                        1 => proptest::option::of(0_u64..40),
                    ],
                ),
                0..60,
            ),
        ) {
            let mut walk = PageWalk::new("/list", first);
            let mut barren = 0;
            for (rows, off, total) in answers {
                let Some(asked) = walk.next_page() else { break };
                let names: Vec<String> = rows.iter().map(u8::to_string).collect();
                let shown: Vec<&str> = names.iter().map(String::as_str).collect();
                let mut answer = page(&shown, Some(0));
                if let Some(pagination) = &mut answer.pagination {
                    pagination.total_pages = total;
                    // Mostly the page asked for, sometimes counted from 0 or another one.
                    pagination.current_page = off
                        .and_then(|off| u64::try_from(i64::from(asked) - off / 2).ok());
                }
                match walk.take(answer) {
                    Ok(new) if new.is_empty() => barren += 1,
                    Ok(_) => barren = 0,
                    Err(_) => {
                        prop_assert_eq!(walk.next_page(), None);
                        break;
                    }
                }
                // The tenth ends the list or is an error.
                prop_assert!(barren < 10 || walk.next_page().is_none());
            }
        }
    }

    /// A page read from its text, so that rows of it may be unreadable.
    fn read<P: Page + serde::de::DeserializeOwned + 'static>(
        field: &'static str,
        rows: &[&str],
        paging: &str,
    ) -> Rows<P>
    where
        P::Row: serde::de::DeserializeOwned,
    {
        let body = format!(
            r#"{{"{field}":[{}],"pagination":{paging}}}"#,
            rows.join(",")
        );
        let headers = monobank_core::Headers::new();
        let answer = monobank_core::Answer::new(StatusCode::OK, &headers, body.as_bytes());
        crate::answer::with_rows::<P, P::Row>(monobank_core::ApiRequest::get("/list"), field)
            .finish(&answer, None)
            .unwrap()
    }

    fn subscriptions(rows: &[&str], paging: &str) -> Rows<SubscriptionList> {
        read("list", rows, paging)
    }

    const A: &str = r#"{"subscriptionId":"a","amount":1,"status":"active"}"#;
    const B: &str = r#"{"subscriptionId":"b","amount":1,"status":"active"}"#;

    #[test]
    fn a_row_that_cannot_be_read_does_not_cost_the_others() {
        for (bad, id) in [
            ("null", None),
            ("[]", None),
            (
                r#"{"subscriptionId":"x1","amount":"?","status":"active"}"#,
                Some("x1"),
            ),
            (
                r#"{"subscriptionId":"x1","amount":1,"amount":2,"status":"active"}"#,
                Some("x1"),
            ),
            (r#"{"subscriptionId":"x1","subscriptionId":"x1"}"#, None),
        ] {
            for rows in [[bad, A, B], [A, bad, B], [A, B, bad]] {
                let at = rows.iter().position(|row| *row == bad).unwrap();
                let mut walk = PageWalk::<SubscriptionListItem>::new("/list", 1);
                let paging = r#"{"totalPages":2,"currentPage":1}"#;
                let given = walk
                    .take::<SubscriptionList>(subscriptions(&rows, paging))
                    .unwrap();
                assert_eq!(given.len(), 3, "{bad}");
                let Err(Error::Row(row)) = &given[at] else {
                    panic!("{given:?}");
                };
                assert_eq!((row.number(), row.id()), (at + 1, id), "{bad}");
                assert_eq!(walk.next_page(), Some(2));
            }
        }
    }

    /// The bank gives the same rows for ever, one of them unreadable.
    #[test]
    fn a_repeated_page_with_a_lost_row_ends_the_walk() {
        for rows in [&[A, "null"][..], &["null"], &["null", "null"]] {
            let given = |pages: usize| {
                (0..pages).flat_map(|n| match (rows[0], n) {
                    (A, 0) => vec!["a", "!"],
                    (A, _) => vec!["!"],
                    _ => vec!["!"; rows.len()],
                })
            };
            // Without a number: the third is the same page.
            let same = (0..3)
                .map(|_| subscriptions(rows, r#"{"totalPages":3000}"#))
                .collect();
            let (got, error, asked) = walk(1, same);
            assert_eq!((error, asked), (true, vec![1, 2, 3]));
            assert_eq!(got, given(2).collect::<Vec<_>>());
            // With the right one: ten pages without a new row.
            let same = (1..=11).map(|n| {
                subscriptions(rows, &format!(r#"{{"totalPages":3000,"currentPage":{n}}}"#))
            });
            let (got, error, asked) = walk(1, same.collect());
            assert_eq!((error, asked), (true, (1..=11).collect()));
            assert_eq!(got, given(10).collect::<Vec<_>>());
        }
    }

    /// Past the end without a number: the last page again is the end, and a row that cannot
    /// be read and is new may have others after it.
    #[test]
    fn a_lost_row_past_the_last_page() {
        for (last, ends_well) in [("null", true), ("5", false)] {
            let pages = vec![
                subscriptions(&[A], r#"{"totalPages":3}"#),
                subscriptions(&[B, "null"], r#"{"totalPages":3}"#),
                subscriptions(&[last], r#"{"totalPages":2}"#),
            ];
            let all = ids(&["a", "b", "!"]);
            assert_eq!(walk(1, pages), (all, !ends_well, vec![1, 2, 3]), "{last}");
        }
        // A page of nothing else is not an empty one.
        let only = vec![subscriptions(&["null"], r#"{"totalPages":0}"#)];
        assert_eq!(walk(1, only), (vec![], true, vec![1]));
    }

    /// Charges without a date tell nothing apart, but a bank that has no others to give is
    /// not asked for thousands of pages.
    #[test]
    fn a_page_of_charges_without_a_date_that_repeats_ends_the_walk() {
        let charge = |amount: u32| format!(r#"{{"amount":{amount},"ccy":980,"status":"success"}}"#);
        let pages = |amount: fn(u32) -> u32| {
            let mut walk = PageWalk::<SubscriptionPayment>::new("/payments", 1);
            let mut given = 0;
            while let Some(page) = walk.next_page() {
                assert!(page <= 40, "the walk does not end");
                let paging = format!(r#"{{"totalPages":40,"currentPage":{page}}}"#);
                let row = charge(amount(page));
                match walk.take::<SubscriptionPayments>(read("payments", &[&row], &paging)) {
                    Ok(rows) => given += rows.len(),
                    Err(error) => return (page, given, matches!(error, Error::Decode(_))),
                }
            }
            (40, given, false)
        };
        assert_eq!(pages(|_| 5), (11, 10, true));
        assert_eq!(pages(|page| page), (40, 40, false));
    }

    #[test]
    fn charges_are_told_apart_by_their_time() {
        let charge = |at: Option<&str>, status: &str| serde_json::json!({"amount": 1, "ccy": 980, "status": status, "chargedAt": at});
        let page = |rows: Vec<serde_json::Value>| -> SubscriptionPayments {
            let body = serde_json::json!({"payments": rows, "pagination": {"totalPages": 2}});
            serde_json::from_value(body).unwrap()
        };
        let mut walk = PageWalk::new("/payments", 1);
        // Two alike on one page are two; without a time nothing tells a charge apart.
        let first = page(vec![
            charge(Some("2026-01-01T00:00:00Z"), "failed"),
            charge(Some("2026-01-01T00:00:00Z"), "failed"),
            charge(None, "success"),
        ]);
        assert_eq!(walk.take(first).unwrap().len(), 3);
        let second = page(vec![
            charge(Some("2026-01-01T00:00:00Z"), "failed"),
            charge(Some("2026-01-01T00:00:00Z"), "success"),
            charge(None, "success"),
        ]);
        assert_eq!(walk.take(second).unwrap().len(), 2);
        assert_eq!(walk.next_page(), None);
    }
}
