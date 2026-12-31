//! The walks over all pages of a paged list, without I/O: which page to ask for next and
//! when the list is over. Both clients run the same steps.

use std::collections::BTreeSet;

use monobank_core::{DecodeError, Error, Method, Result, StatusCode};

use crate::subscription::{
    Pagination, SubscriptionList, SubscriptionListItem, SubscriptionPayment, SubscriptionPayments,
};

/// Empty pages in a row, with more promised, after which the walk gives up.
const EMPTY_PAGES: u8 = 3;
/// The same page this many times in a row means that the page number is not followed.
const SAME_PAGES: u8 = 3;

/// A page of a list.
pub(crate) trait Page {
    type Row: PageRow;

    fn into_parts(self) -> (Vec<Self::Row>, Option<Pagination>);
}

/// A row of a list.
pub(crate) trait PageRow: PartialEq + Clone {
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
    /// The last page with rows, and how many times in a row it came.
    previous: Vec<R>,
    same: u8,
    given: BTreeSet<String>,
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
            given: BTreeSet::new(),
        }
    }

    /// The page to ask for, the same until its answer is taken; `None` at the end.
    pub(crate) fn next_page(&self) -> Option<u32> {
        self.next
    }

    /// The answer to [`next_page`](Self::next_page): its rows not given by an earlier
    /// page. Ignored when no page is waiting for it.
    pub(crate) fn take(&mut self, answer: impl Page<Row = R>) -> Result<Vec<R>> {
        let Some(page) = self.next.take() else {
            return Ok(Vec::new());
        };
        let (rows, pagination) = answer.into_parts();
        if let Some(current) = pagination.and_then(|p| p.current_page) {
            let asked = u64::from(page);
            // Pages are asked for from 1; an answer that counts them from 0 says one less.
            let offset = *self
                .offset
                .get_or_insert_with(|| u64::from(current.checked_add(1) == Some(asked)));
            if current.checked_add(offset) != Some(asked) {
                return Err(self.unexpected("another page than the one asked for"));
            }
        }
        self.total = pagination.and_then(|p| p.total_pages).or(self.total);
        let Some(total) = self.total else {
            if rows.is_empty() {
                return Ok(rows);
            }
            return Err(self.unexpected("no totalPages: whether there are more pages is not known"));
        };
        let more = u64::from(page) < total;
        if rows.is_empty() {
            self.empty += 1;
            if more && self.empty == EMPTY_PAGES {
                return Err(
                    self.unexpected("empty pages in a row while totalPages says there are more")
                );
            }
        } else {
            self.empty = 0;
            if rows == self.previous {
                self.same += 1;
            } else {
                self.same = 1;
                self.previous.clone_from(&rows);
            }
            if more && self.same == SAME_PAGES {
                return Err(self.unexpected("the same page again and again"));
            }
        }
        if more {
            self.next = page.checked_add(1);
        }
        let keys: Vec<Option<String>> = rows.iter().map(PageRow::key).collect();
        let new = rows
            .into_iter()
            .zip(&keys)
            .filter(|(_, key)| key.as_ref().is_none_or(|key| !self.given.contains(key)))
            .map(|(row, _)| row)
            .collect();
        // After the filter: rows alike on one page are the bank's own, and all are given.
        self.given.extend(keys.into_iter().flatten());
        Ok(new)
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
    Fut: Future<Output = Result<P>>,
{
    let state = (walk, fetch, Vec::new().into_iter());
    futures_util::stream::unfold(state, |(mut walk, mut fetch, mut rows)| async move {
        loop {
            if let Some(row) = rows.next() {
                return Some((Ok(row), (walk, fetch, rows)));
            }
            let page = walk.next_page()?;
            match fetch(page).await.and_then(|answer| walk.take(answer)) {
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
    F: FnMut(u32) -> Result<P> + Send + 'static,
{
    let mut rows = Vec::new().into_iter();
    std::iter::from_fn(move || {
        loop {
            if let Some(row) = rows.next() {
                return Some(Ok(row));
            }
            let page = walk.next_page()?;
            match fetch(page).and_then(|answer| walk.take(answer)) {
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
    fn walk(first: u32, pages: Vec<SubscriptionList>) -> (Vec<String>, bool, Vec<u32>) {
        let mut walk = PageWalk::new("/list", first);
        let (mut ids, mut asked) = (Vec::new(), Vec::new());
        let mut pages = pages.into_iter();
        while let Some(number) = walk.next_page() {
            asked.push(number);
            let answer = pages.next().expect("the walk asks for no more pages");
            match walk.take(answer) {
                Ok(rows) => ids.extend(rows.iter().map(|r| r.subscription_id.to_string())),
                Err(e) => {
                    assert!(matches!(e, Error::Decode(_)), "{e:?}");
                    return (ids, true, asked);
                }
            }
        }
        assert_eq!(pages.next(), None, "the walk ended early");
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
        // Past the end, and lists with nothing in them.
        assert_eq!(walk(5, vec![page(&["a"], Some(3))]).0, ids(&["a"]));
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
        for current in [0, 1, 4] {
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
