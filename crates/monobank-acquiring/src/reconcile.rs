//! Comparing the bank's statement with your own records of payments.

use std::cmp::Reverse;
use std::collections::HashMap;

use monobank_types::{Currency, Money};

use crate::common::InvoiceId;
use crate::invoice::InvoiceStatus;
use crate::merchant::{StatementItem, StatementRefund};

/// What your system knows about one invoice, to compare with the statement.
///
/// ```
/// use monobank_acquiring::invoice::InvoiceStatus;
/// use monobank_acquiring::reconcile::LocalPayment;
/// use monobank_acquiring::{Currency, Money};
///
/// let paid = LocalPayment::new(Money::new(42_00, Currency::UAH), InvoiceStatus::Success);
/// let refunded = LocalPayment::new(Money::new(42_00, Currency::UAH), InvoiceStatus::Success)
///     .refunded(Money::new(10_00, Currency::UAH));
/// # let _ = (paid, refunded);
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
#[must_use]
pub struct LocalPayment {
    amount: Money,
    status: InvoiceStatus,
    refunded: Option<Money>,
}

impl LocalPayment {
    /// A payment of `amount` (amount and currency are both compared) in the `status` you
    /// hold, with no refunds.
    ///
    /// The statement has the statuses `hold`, `processing`, `success` and `failure`; your
    /// `reversed` matches its `success` whose refunds cover the whole amount. A record
    /// without a status of its own is best given the one it needs to be right: `success`
    /// for an order you treat as paid.
    pub fn new(amount: Money, status: InvoiceStatus) -> Self {
        Self {
            amount,
            status,
            refunded: None,
        }
    }

    /// How much you know was refunded. Without it, you know of no refunds, and every
    /// refund in the statement is a mismatch: one made in the web cabinet or by the
    /// bank is exactly what reconciliation is for.
    pub fn refunded(mut self, refunded: Money) -> Self {
        self.refunded = Some(refunded);
        self
    }
}

/// How the statement and your records differ; see [`reconcile`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
#[must_use]
pub struct Reconciliation {
    /// Operations in the statement that you have no record of: a missed webhook, a lost
    /// write. Every row of such an invoice, in the statement's order, exact copies once.
    pub only_remote: Vec<StatementItem>,
    /// Invoices you have that are not in the statement: another period, or never paid.
    /// Sorted.
    pub only_local: Vec<InvoiceId>,
    /// Invoices on both sides that disagree, one entry per difference: the invoices in
    /// the statement's order.
    pub mismatches: Vec<Mismatch>,
}

impl Reconciliation {
    /// Whether the two sides agree.
    #[must_use]
    pub fn is_clean(&self) -> bool {
        self.only_remote.is_empty() && self.only_local.is_empty() && self.mismatches.is_empty()
    }
}

/// One difference between the statement and your record of an invoice.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Mismatch {
    /// The invoice (`invoiceId`).
    pub invoice_id: InvoiceId,
    /// What differs.
    pub kind: MismatchKind,
}

/// What differs; see [`Mismatch`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum MismatchKind {
    /// The amount or its currency.
    Amount {
        /// Yours.
        local: Money,
        /// The statement's (`amount`, `ccy`).
        remote: Money,
    },
    /// The status.
    Status {
        /// Yours.
        local: InvoiceStatus,
        /// The statement's (`status`).
        remote: InvoiceStatus,
    },
    /// What was refunded. The two sums may be equal: then a refund stands only on a row
    /// that a paid one explains (see [`reconcile`]), and a person looks at it.
    Refunded {
        /// Yours (zero if you gave none).
        local: Money,
        /// The sum of the statement's `cancelList`; `None` if its refunds are in
        /// another currency than the payment, or do not fit in an `i64`.
        remote: Option<Money>,
    },
    /// Another paid row (`success`) of the same invoice, beside the one compared with
    /// your record: the buyer may have paid twice.
    Extra {
        /// Its amount (`amount`, `ccy`).
        remote: Money,
    },
}

/// Compares the merchant's statement ([`Client::statement`](crate::Client::statement))
/// with your records, keyed by invoice: what only the bank has, what only you have, and
/// where amounts, statuses or refunds differ.
///
/// A pure function: no I/O, so it runs over a statement you already fetched, and in
/// tests. Run it over the same period on both sides; an invoice paid just outside the
/// statement's period shows up as `only_local`.
///
/// Compared for each invoice on both sides:
///
/// - the amount with its currency;
/// - the status (see [`LocalPayment::new`]);
/// - the refunds: the statement's `cancelList` summed, against
///   [`LocalPayment::refunded`] (zero if not given).
///
/// If the statement has several rows of one invoice (a failed attempt and then a paid
/// one), their order does not matter:
///
/// - rows equal in every field count once, if they have a readable `date`; rows without
///   one are never merged. Two real payments equal in every field, the second of the
///   `date` included, cannot be told apart from a repeated row;
/// - a paid row (`success`) explains every `failure`, and a `hold` or `processing` with an
///   earlier `date`: those are not compared. One that cannot be shown to be earlier (the
///   same `date`, or none) is, so that a person sees it;
/// - every other row is compared, and a difference that several rows have is reported
///   once. A `failure` without a paid row is one of them: it gives way to nothing else;
/// - of several paid rows the one that fits your record best is compared (of two that fit
///   alike, the newer), and each other one is a [`MismatchKind::Extra`];
/// - the refunds of all compared rows are summed. A refund that stands only on an
///   explained row is a [`MismatchKind::Refunded`] whatever the sum: the docs do not
///   describe such rows.
///
/// One thing passes as a match, so look at it yourself if it matters to you: two
/// different `hold` rows that both agree with your record (it may be two holds).
///
/// The bank settles invoices made in EUR or USD in UAH (see
/// [`Client::create_invoice`](crate::Client::create_invoice)): record what the bank
/// reports for them, or they show up as amount mismatches.
///
/// ```
/// use std::collections::HashMap;
///
/// use monobank_acquiring::invoice::InvoiceStatus;
/// use monobank_acquiring::reconcile::{LocalPayment, reconcile};
/// use monobank_acquiring::{Currency, InvoiceId, Money};
///
/// # fn run(statement: Vec<monobank_acquiring::merchant::StatementItem>) {
/// // `statement` is what `Client::statement` returned for the period.
/// let mut local = HashMap::new();
/// let paid = LocalPayment::new(Money::new(42_00, Currency::UAH), InvoiceStatus::Success);
/// local.insert(InvoiceId::new("p2_9ZgpZVsl3"), paid);
/// let report = reconcile(&statement, &local);
/// if !report.is_clean() {
///     println!("{} unknown to us, {} missing", report.only_remote.len(), report.only_local.len());
/// }
/// # }
/// ```
pub fn reconcile(
    statement: &[StatementItem],
    local: &HashMap<InvoiceId, LocalPayment>,
) -> Reconciliation {
    let mut report = Reconciliation::default();
    // The rows of each invoice that both sides have, the invoices as the statement has
    // them.
    let mut invoices: Vec<(&LocalPayment, Vec<&StatementItem>)> = Vec::new();
    let mut place: HashMap<&InvoiceId, usize> = HashMap::new();
    let mut unknown: HashMap<&InvoiceId, Vec<&StatementItem>> = HashMap::new();
    for row in statement {
        let Some(mine) = local.get(&row.invoice_id) else {
            let seen = unknown.entry(&row.invoice_id).or_default();
            if row.date.is_none() || !seen.contains(&row) {
                seen.push(row);
                report.only_remote.push(row.clone());
            }
            continue;
        };
        let at = *place.entry(&row.invoice_id).or_insert(invoices.len());
        match invoices.get_mut(at) {
            Some((_, rows)) if row.date.is_some() && rows.contains(&row) => {}
            Some((_, rows)) => rows.push(row),
            None => invoices.push((mine, vec![row])),
        }
    }
    for (mine, rows) in invoices {
        compare(rows, mine, &mut report.mismatches);
    }
    report.only_local = local
        .keys()
        .filter(|id| !place.contains_key(id))
        .cloned()
        .collect();
    report.only_local.sort();
    report
}

/// The differences between the rows of one invoice (no copies among them) and `mine`.
fn compare(mut rows: Vec<&StatementItem>, mine: &LocalPayment, out: &mut Vec<Mismatch>) {
    // An order that only the rows themselves decide: the newest first, then by all that
    // is compared. What the statement's order was does not show in the result.
    rows.sort_by_cached_key(|row| {
        let mut refunds: Vec<_> = row
            .cancel_list
            .iter()
            .map(|refund| (refund.amount, refund.ccy.numeric(), refund.date))
            .collect();
        refunds.sort_unstable();
        (
            Reverse(row.date),
            row.status.as_str().to_owned(),
            row.amount,
            row.ccy.numeric(),
            refunds,
        )
    });
    let paid: Vec<&StatementItem> = rows.iter().copied().filter(|row| is_paid(row)).collect();
    let (explained, compared): (Vec<&StatementItem>, Vec<&StatementItem>) =
        rows.into_iter().partition(|row| is_explained(row, &paid));
    // The first of those that fit best, so the newest.
    let main = paid
        .iter()
        .copied()
        .min_by_key(|row| differences(row, mine).len());

    let mut kinds: Vec<MismatchKind> = Vec::new();
    let mut extra: Vec<MismatchKind> = Vec::new();
    for row in &compared {
        if is_paid(row) && !main.is_some_and(|main| core::ptr::eq(main, *row)) {
            extra.push(MismatchKind::Extra {
                remote: row.amount(),
            });
            continue;
        }
        for kind in differences(row, mine) {
            if !kinds.contains(&kind) {
                kinds.push(kind);
            }
        }
    }
    kinds.extend(refund_difference(&compared, &explained, mine));
    kinds.append(&mut extra);
    let Some(row) = compared.first() else {
        return;
    };
    out.extend(kinds.into_iter().map(|kind| Mismatch {
        invoice_id: row.invoice_id.clone(),
        kind,
    }));
}

fn is_paid(row: &StatementItem) -> bool {
    row.status == InvoiceStatus::Success
}

/// Whether one of the `paid` rows of its invoice says all about `row`: a failed attempt
/// took no money, and what was held or under way before the payment became it.
fn is_explained(row: &StatementItem, paid: &[&StatementItem]) -> bool {
    match row.status {
        InvoiceStatus::Failure => !paid.is_empty(),
        InvoiceStatus::Hold | InvoiceStatus::Processing => paid.iter().any(
            |paid| matches!((row.date, paid.date), (Some(before), Some(after)) if before < after),
        ),
        _ => false,
    }
}

/// How the amount and the status of one row differ from `mine`.
fn differences(row: &StatementItem, mine: &LocalPayment) -> Vec<MismatchKind> {
    let mut kinds = Vec::new();
    let remote = row.amount();
    if mine.amount != remote {
        kinds.push(MismatchKind::Amount {
            local: mine.amount,
            remote,
        });
    }
    // The statement has no `reversed`: such an invoice is paid there, with the whole
    // amount in its refunds.
    let reversed = mine.status == InvoiceStatus::Reversed
        && is_paid(row)
        && !row.cancel_list.is_empty()
        && sum(row.cancel_list.iter().map(|refund| (row, refund))) == Some(remote);
    if mine.status != row.status && !reversed {
        kinds.push(MismatchKind::Status {
            local: mine.status.clone(),
            remote: row.status.clone(),
        });
    }
    kinds
}

/// The refunds against `mine`: those of all `compared` rows, and those that stand only
/// on an `explained` one.
fn refund_difference(
    compared: &[&StatementItem],
    explained: &[&StatementItem],
    mine: &LocalPayment,
) -> Option<MismatchKind> {
    let local = mine
        .refunded
        .unwrap_or_else(|| Money::new(0, mine.amount.currency()));
    let mut refunds: Vec<(&StatementItem, &StatementRefund)> = compared
        .iter()
        .flat_map(|row| row.cancel_list.iter().map(move |refund| (*row, refund)))
        .collect();
    let known = refunds.len();
    for row in explained {
        // Each refund as many times as the rows before do not have it.
        let mut left: Vec<&StatementRefund> = refunds.iter().map(|(_, refund)| *refund).collect();
        for refund in &row.cancel_list {
            match left.iter().position(|other| *other == refund) {
                Some(at) => {
                    left.swap_remove(at);
                }
                None => refunds.push((row, refund)),
            }
        }
    }
    let remote = if refunds.is_empty() {
        Some(Money::new(0, local.currency()))
    } else {
        sum(refunds.iter().copied())
    };
    let agree = refunds.len() == known
        && (remote == Some(local)
            // Nothing refunded on either side is agreement whatever the currencies say.
            || (local.minor() == 0 && remote.is_some_and(|r| r.minor() == 0)));
    (!agree).then_some(MismatchKind::Refunded { local, remote })
}

/// The refunds summed, each with the row it stands on; `None` if there are none, if one
/// is in another currency than its row or than the others, or if the sum does not fit.
fn sum<'a>(
    refunds: impl Iterator<Item = (&'a StatementItem, &'a StatementRefund)>,
) -> Option<Money> {
    let mut total = 0_i128;
    let mut currency: Option<Currency> = None;
    for (row, refund) in refunds {
        if refund.ccy != row.ccy || currency.is_some_and(|ccy| ccy != refund.ccy) {
            return None;
        }
        currency = Some(refund.ccy);
        // Added in 128 bits, so the order of the refunds cannot make a sum overflow.
        total += i128::from(refund.amount);
    }
    Some(Money::new(i64::try_from(total).ok()?, currency?))
}

#[cfg(test)]
mod tests {
    use monobank_types::Currency;
    use proptest::prelude::*;

    use super::*;

    fn row(
        id: &str,
        status: &str,
        amount: i64,
        ccy: u16,
        date: i64,
        refunds: &[i64],
    ) -> StatementItem {
        let refunds: Vec<String> = refunds
            .iter()
            .map(|a| format!(r#"{{"amount":{a},"ccy":{ccy},"date":"2026-12-16T10:00:00Z"}}"#))
            .collect();
        let at = jiff::Timestamp::from_second(date).unwrap();
        serde_json::from_str(&format!(
            r#"{{"invoiceId":"{id}","status":"{status}","amount":{amount},"ccy":{ccy},"date":"{at}","cancelList":[{}]}}"#,
            refunds.join(",")
        ))
        .unwrap()
    }

    fn uah(minor: i64) -> Money {
        Money::new(minor, Currency::UAH)
    }

    fn id(text: &str) -> InvoiceId {
        InvoiceId::new(text)
    }

    #[test]
    fn only_remote_only_local_and_clean() {
        let statement = [
            row("a", "success", 100, 980, 1, &[]),
            row("b", "success", 200, 980, 2, &[]),
        ];
        let mut local = HashMap::new();
        local.insert(id("a"), LocalPayment::new(uah(100), InvoiceStatus::Success));
        local.insert(id("z"), LocalPayment::new(uah(5), InvoiceStatus::Success));
        local.insert(id("c"), LocalPayment::new(uah(5), InvoiceStatus::Success));
        let report = reconcile(&statement, &local);
        assert_eq!(report.only_remote, vec![statement[1].clone()]);
        assert_eq!(report.only_local, vec![id("c"), id("z")]);
        assert!(report.mismatches.is_empty());
        assert!(!report.is_clean());

        local.remove(&id("z"));
        local.remove(&id("c"));
        local.insert(id("b"), LocalPayment::new(uah(200), InvoiceStatus::Success));
        assert!(reconcile(&statement, &local).is_clean());
    }

    /// An order taken for paid is not clean until the bank says it is paid.
    #[test]
    fn a_payment_not_known_to_be_paid_is_never_clean() {
        let local = HashMap::from([(id("a"), LocalPayment::new(uah(100), InvoiceStatus::Success))]);
        for remote in ["hold", "processing", "failure", "settled"] {
            let report = reconcile(&[row("a", remote, 100, 980, 1, &[])], &local);
            assert!(!report.is_clean(), "{remote}");
        }
        assert!(reconcile(&[row("a", "success", 100, 980, 1, &[])], &local).is_clean());
    }

    /// A failed payment you hold as failed agrees; money held or under way does not.
    #[test]
    fn a_failure_you_know_of_is_clean_and_held_money_is_not() {
        let failed = LocalPayment::new(uah(100), InvoiceStatus::Failure);
        let local = HashMap::from([(id("a"), failed)]);
        assert!(reconcile(&[row("a", "failure", 100, 980, 1, &[])], &local).is_clean());
        for remote in ["hold", "processing"] {
            let report = reconcile(&[row("a", remote, 100, 980, 1, &[])], &local);
            assert!(!report.is_clean(), "{remote}");
        }
    }

    #[test]
    fn amount_currency_and_status() {
        let statement = [row("a", "success", 100, 980, 1, &[])];
        let mut local = HashMap::new();
        // The same number in another currency is another amount (go-monobank-sdk
        // compared only the number).
        local.insert(
            id("a"),
            LocalPayment::new(Money::new(100, Currency::USD), InvoiceStatus::Failure),
        );
        let report = reconcile(&statement, &local);
        assert_eq!(
            report
                .mismatches
                .iter()
                .map(|m| m.kind.clone())
                .collect::<Vec<_>>(),
            vec![
                MismatchKind::Amount {
                    local: Money::new(100, Currency::USD),
                    remote: uah(100)
                },
                MismatchKind::Status {
                    local: InvoiceStatus::Failure,
                    remote: InvoiceStatus::Success
                },
            ]
        );
    }

    #[test]
    fn refunds_unknown_to_us_are_reported() {
        // go-monobank-sdk ignored `cancelList`: a refund made in the web cabinet never
        // showed.
        let statement = [row("a", "success", 100, 980, 1, &[30, 20])];
        let mut local = HashMap::new();
        local.insert(id("a"), LocalPayment::new(uah(100), InvoiceStatus::Success));
        assert_eq!(
            reconcile(&statement, &local).mismatches,
            vec![Mismatch {
                invoice_id: id("a"),
                kind: MismatchKind::Refunded {
                    local: uah(0),
                    remote: Some(uah(50))
                }
            }]
        );
        local.insert(
            id("a"),
            LocalPayment::new(uah(100), InvoiceStatus::Success).refunded(uah(50)),
        );
        assert!(reconcile(&statement, &local).is_clean());
    }

    #[test]
    fn reversed_matches_a_fully_refunded_success() {
        let mut local = HashMap::new();
        local.insert(
            id("a"),
            LocalPayment::new(uah(100), InvoiceStatus::Reversed).refunded(uah(100)),
        );
        assert!(reconcile(&[row("a", "success", 100, 980, 1, &[100])], &local).is_clean());
        let partly = reconcile(&[row("a", "success", 100, 980, 1, &[40])], &local);
        assert_eq!(partly.mismatches.len(), 2, "{partly:?}");
    }

    #[test]
    fn refunds_in_another_currency_cannot_be_summed() {
        let mut item = row("a", "success", 100, 980, 1, &[10]);
        item.cancel_list[0].ccy = Currency::USD;
        let mut local = HashMap::new();
        local.insert(
            id("a"),
            LocalPayment::new(uah(100), InvoiceStatus::Success).refunded(uah(10)),
        );
        assert_eq!(
            reconcile(&[item], &local).mismatches[0].kind,
            MismatchKind::Refunded {
                local: uah(10),
                remote: None
            }
        );
    }

    /// A row of the invoice `a` in UAH; `date` in seconds, `None` for a missing one.
    fn part(status: &str, amount: i64, date: Option<i64>, refunds: &[i64]) -> StatementItem {
        let mut row = row("a", status, amount, 980, 0, refunds);
        row.date = date.map(|second| jiff::Timestamp::from_second(second).unwrap());
        row
    }

    fn paid(amount: i64) -> LocalPayment {
        LocalPayment::new(uah(amount), InvoiceStatus::Success)
    }

    /// The differences of the one invoice `a`, the same for `rows` in every order of
    /// theirs (up to four rows).
    fn kinds(rows: &[StatementItem], mine: LocalPayment) -> Vec<MismatchKind> {
        let local = HashMap::from([(id("a"), mine)]);
        let of = |rows: &[StatementItem]| -> Vec<MismatchKind> {
            let report = reconcile(rows, &local);
            assert!(report.only_local.is_empty() && report.only_remote.is_empty());
            report.mismatches.into_iter().map(|m| m.kind).collect()
        };
        let expected = of(rows);
        let mut orders = vec![rows.to_vec()];
        for _ in 1..rows.len() {
            // Every rotation of every tail: all the permutations.
            orders = orders
                .iter()
                .flat_map(|order| {
                    (0..order.len()).flat_map(move |from| {
                        (0..order.len() - from).map(move |by| {
                            let mut order = order.clone();
                            order[from..].rotate_left(by);
                            order
                        })
                    })
                })
                .collect();
            orders.sort_by_key(|order| format!("{order:?}"));
            orders.dedup();
        }
        for order in orders {
            assert_eq!(of(&order), expected, "{order:?}");
        }
        expected
    }

    fn extra(amount: i64) -> MismatchKind {
        MismatchKind::Extra {
            remote: uah(amount),
        }
    }

    fn refunds(local: i64, remote: i64) -> MismatchKind {
        MismatchKind::Refunded {
            local: uah(local),
            remote: Some(uah(remote)),
        }
    }

    fn status(local: InvoiceStatus, remote: InvoiceStatus) -> MismatchKind {
        MismatchKind::Status { local, remote }
    }

    #[test]
    fn a_paid_row_explains_failures_and_older_holds() {
        let success = || part("success", 100, Some(20), &[]);
        for explained in [
            part("failure", 100, Some(10), &[]),
            // A failed attempt takes no money, whenever it was.
            part("failure", 100, Some(30), &[]),
            part("failure", 100, None, &[]),
            part("hold", 200, Some(10), &[]),
            part("processing", 100, Some(19), &[]),
        ] {
            assert_eq!(kinds(&[success(), explained], paid(100)), []);
        }
        // Not known to be older than the payment: a person looks.
        for (state, date) in [("hold", Some(20)), ("hold", Some(30)), ("processing", None)] {
            assert_eq!(
                kinds(&[success(), part(state, 100, date, &[])], paid(100)),
                [status(InvoiceStatus::Success, state.into())],
                "{state} {date:?}"
            );
        }
        // A status of the future explains nothing and is not explained.
        assert_eq!(
            kinds(&[success(), part("settled", 100, Some(10), &[])], paid(100)),
            [status(InvoiceStatus::Success, "settled".into())]
        );
        // The paid row is still compared.
        assert_eq!(
            kinds(&[success(), part("failure", 200, Some(10), &[])], paid(200)),
            [MismatchKind::Amount {
                local: uah(200),
                remote: uah(100)
            }]
        );
    }

    #[test]
    fn a_failure_gives_way_to_a_payment_only() {
        let held = LocalPayment::new(uah(100), InvoiceStatus::Hold);
        let rows = [
            part("failure", 100, Some(10), &[]),
            part("hold", 100, Some(20), &[]),
        ];
        assert_eq!(
            kinds(&rows, held),
            [status(InvoiceStatus::Hold, InvoiceStatus::Failure)]
        );
        // One difference of two rows is reported once.
        let rows = [
            part("failure", 100, Some(10), &[]),
            part("failure", 100, Some(20), &[]),
        ];
        assert_eq!(
            kinds(&rows, paid(100)),
            [status(InvoiceStatus::Success, InvoiceStatus::Failure)]
        );
    }

    #[test]
    fn exact_copies_count_once_and_a_second_payment_is_extra() {
        let first = || part("success", 100, Some(10), &[30]);
        let mine = || paid(100).refunded(uah(30));
        assert_eq!(kinds(&[first(), first(), first()], mine()), []);
        // The same sum at another time is another payment.
        assert_eq!(
            kinds(&[part("success", 100, Some(20), &[]), first()], mine()),
            [extra(100)]
        );
        assert_eq!(
            kinds(
                &[
                    part("success", 100, Some(10), &[]),
                    part("success", 100, Some(20), &[]),
                    part("success", 100, Some(30), &[]),
                ],
                paid(100)
            ),
            [extra(100), extra(100)]
        );
        // The row that fits is compared, whichever is newer.
        for other in [5, 15] {
            assert_eq!(
                kinds(&[first(), part("success", 4200, Some(other), &[])], mine()),
                [extra(4200)]
            );
        }
        // Neither fits: the newer one is compared.
        assert_eq!(
            kinds(
                &[
                    part("success", 300, Some(10), &[]),
                    part("success", 200, Some(20), &[]),
                ],
                paid(100)
            ),
            [
                MismatchKind::Amount {
                    local: uah(100),
                    remote: uah(200)
                },
                extra(300)
            ]
        );
        // The refunds of both count.
        assert_eq!(
            kinds(&[part("success", 100, Some(20), &[100]), first()], mine()),
            [refunds(30, 130), extra(100)]
        );
    }

    #[test]
    fn a_refund_that_stands_only_on_an_explained_row_is_a_difference() {
        for state in ["failure", "hold", "processing"] {
            let old = |refunds: &[i64]| part(state, 100, Some(10), refunds);
            let success = |refunds: &[i64]| part("success", 100, Some(20), refunds);
            assert_eq!(
                kinds(&[success(&[]), old(&[100])], paid(100)),
                [refunds(0, 100)]
            );
            // Also when the sums agree.
            assert_eq!(
                kinds(&[success(&[]), old(&[100])], paid(100).refunded(uah(100))),
                [refunds(100, 100)]
            );
            // The same refund on both rows is one refund.
            let mine = || paid(100).refunded(uah(100));
            assert_eq!(kinds(&[success(&[100]), old(&[100])], mine()), []);
            assert_eq!(kinds(&[success(&[100]), old(&[])], mine()), []);
            // Twice there and once here: one of the two is nowhere else.
            assert_eq!(
                kinds(&[success(&[100]), old(&[100, 100])], mine()),
                [refunds(100, 200)]
            );
        }
        // Seen on two explained rows, it is still one.
        assert_eq!(
            kinds(
                &[
                    part("success", 100, Some(30), &[]),
                    part("hold", 100, Some(20), &[50]),
                    part("processing", 100, Some(10), &[50]),
                ],
                paid(100)
            ),
            [refunds(0, 50)]
        );
    }

    #[test]
    fn reversed_needs_a_refund_of_the_whole_amount() {
        let reversed = |amount| LocalPayment::new(uah(amount), InvoiceStatus::Reversed);
        // An amount of zero with no refunds is not a reversed payment.
        assert_eq!(
            kinds(&[part("success", 0, Some(1), &[])], reversed(0)),
            [status(InvoiceStatus::Reversed, InvoiceStatus::Success)]
        );
        assert_eq!(
            kinds(
                &[part("success", 100, Some(1), &[60, 40])],
                reversed(100).refunded(uah(100))
            ),
            []
        );
    }

    #[test]
    fn a_sum_that_does_not_fit_equals_nothing() {
        let row = part("success", 100, Some(1), &[i64::MAX, 1]);
        assert_eq!(
            kinds(&[row], paid(100).refunded(uah(i64::MAX))),
            [MismatchKind::Refunded {
                local: uah(i64::MAX),
                remote: None
            }]
        );
    }

    #[test]
    fn every_row_of_an_unknown_invoice_is_shown_once() {
        let rows = [
            part("success", 100, Some(20), &[]),
            part("failure", 100, Some(10), &[]),
            part("success", 100, Some(20), &[]),
        ];
        let report = reconcile(&rows, &HashMap::new());
        assert_eq!(report.only_remote, rows[..2]);
    }

    /// Nothing tells two such rows from one row twice, so a person looks at them.
    #[test]
    fn rows_without_a_date_are_never_merged() {
        let paid = || part("success", 100, None, &[]);
        let local = HashMap::from([(id("a"), LocalPayment::new(uah(100), InvoiceStatus::Success))]);
        assert!(reconcile(&[paid()], &local).is_clean());
        let report = reconcile(&[paid(), paid()], &local);
        let kinds: Vec<_> = report.mismatches.into_iter().map(|m| m.kind).collect();
        assert_eq!(kinds, [MismatchKind::Extra { remote: uah(100) }]);
        assert_eq!(
            reconcile(&[paid(), paid()], &HashMap::new())
                .only_remote
                .len(),
            2
        );
        // The refund of each counts.
        let refunded = || part("success", 100, None, &[50]);
        let local = HashMap::from([(
            id("a"),
            LocalPayment::new(uah(100), InvoiceStatus::Success).refunded(uah(50)),
        )]);
        let twice = reconcile(&[refunded(), refunded()], &local).mismatches;
        let remote = Some(uah(100));
        let both = MismatchKind::Refunded {
            local: uah(50),
            remote,
        };
        assert!(twice.iter().any(|m| m.kind == both), "{twice:?}");
        let failed = || part("failure", 100, None, &[]);
        assert_eq!(
            reconcile(&[failed(), failed()], &HashMap::new())
                .only_remote
                .len(),
            2
        );
        // Copies with a date count once.
        let local = HashMap::from([(id("a"), LocalPayment::new(uah(100), InvoiceStatus::Success))]);
        let dated = || part("success", 100, Some(1), &[]);
        assert!(reconcile(&[dated(), dated()], &local).is_clean());
    }

    /// The rule written a second time, another way: nothing is sorted or picked in
    /// passing; each question is asked of all the rows. The differences as a sorted list.
    fn by_the_rule(rows: &[StatementItem], mine: &LocalPayment) -> Vec<String> {
        use std::collections::{BTreeMap, BTreeSet};

        let written = |row: &StatementItem| serde_json::to_string(row).unwrap();
        let undated = |row: &&StatementItem| row.date.is_none();
        let once: BTreeSet<String> = rows
            .iter()
            .filter(|row| !undated(row))
            .map(written)
            .collect();
        let mut texts: Vec<String> = once.into_iter().collect();
        texts.extend(rows.iter().filter(undated).map(written));
        let rows: Vec<StatementItem> = texts
            .iter()
            .map(|text| serde_json::from_str(text).unwrap())
            .collect();
        let is = |row: &StatementItem, status: &str| row.status.as_str() == status;
        let (paid, unpaid): (Vec<_>, Vec<_>) = rows.iter().partition(|row| is(row, "success"));
        let last_paid = paid.iter().filter_map(|row| row.date).max();
        let (explained, open): (Vec<_>, Vec<_>) = unpaid.into_iter().partition(|row| {
            let before = row
                .date
                .zip(last_paid)
                .is_some_and(|(row, paid)| row < paid);
            !paid.is_empty()
                && (is(row, "failure") || before && (is(row, "hold") || is(row, "processing")))
        });

        let money = |amount: i64, ccy: Currency| (ccy.numeric(), amount);
        let own = money(mine.amount.minor(), mine.amount.currency());
        let own_status = mine.status.as_str();
        let wrong_amount = |row: &StatementItem| money(row.amount, row.ccy) != own;
        let wrong_status = |row: &StatementItem| match own_status {
            "reversed" if is(row, "success") => {
                let all: i64 = row.cancel_list.iter().map(|r| r.amount).sum();
                let same = row.cancel_list.iter().all(|r| r.ccy == row.ccy);
                row.cancel_list.is_empty() || !same || all != row.amount
            }
            own => !is(row, own),
        };
        let faults =
            |row: &StatementItem| u8::from(wrong_amount(row)) + u8::from(wrong_status(row));

        // The paid row no other one beats: fewer differences, then newer, then smaller.
        let rank = |row: &StatementItem| {
            let newness = row.date.map_or(i64::MIN, jiff::Timestamp::as_second);
            (
                faults(row),
                -i128::from(newness),
                row.amount,
                row.ccy.numeric(),
            )
        };
        let best = paid
            .iter()
            .find(|row| paid.iter().all(|other| rank(row) <= rank(other)));

        let mut found = BTreeSet::new();
        for row in open.iter().chain(best) {
            if wrong_amount(row) {
                found.insert(format!("amount {:?}", money(row.amount, row.ccy)));
            }
            if wrong_status(row) {
                found.insert(format!("status {}", row.status));
            }
        }
        let mut found: Vec<String> = found.into_iter().collect();
        let mut others = paid
            .iter()
            .map(|row| money(row.amount, row.ccy))
            .collect::<Vec<_>>();
        if let Some(best) = best {
            let at = others
                .iter()
                .position(|m| *m == money(best.amount, best.ccy));
            others.remove(at.unwrap());
        }
        found.extend(others.iter().map(|money| format!("extra {money:?}")));

        // How many times each refund stands on the compared rows, and the most times on
        // one explained row.
        type Count = BTreeMap<String, (i64, u16, bool, usize)>;
        let count = |rows: &[&StatementItem]| -> Count {
            let mut count = Count::new();
            for (row, refund) in rows
                .iter()
                .flat_map(|r| r.cancel_list.iter().map(move |c| (r, c)))
            {
                let key = serde_json::to_string(refund).unwrap();
                let ok = refund.ccy == row.ccy;
                let value = (refund.amount, refund.ccy.numeric(), ok, 0);
                let entry = count.entry(format!("{key} {ok}")).or_insert(value);
                entry.3 += 1;
            }
            count
        };
        let compared: Vec<&StatementItem> = paid.iter().chain(&open).copied().collect();
        let mut all = count(&compared);
        // The same refund on rows of two currencies would be two keys here; the rows of a
        // test invoice are of one, or the sum is `None` on both sides.
        let mut lost = false;
        let mut most = Count::new();
        for row in &explained {
            for (key, value) in count(&[*row]) {
                let entry = most.entry(key).or_insert(value);
                entry.3 = entry.3.max(value.3);
            }
        }
        for (key, value) in most {
            let have = all.get(&key).map_or(0, |entry| entry.3);
            if value.3 > have {
                lost = true;
                all.insert(key, value);
            }
        }
        let currencies: BTreeSet<u16> = all.values().map(|v| v.1).collect();
        let whole = currencies.len() < 2 && all.values().all(|v| v.2);
        let total: i64 = all
            .values()
            .map(|v| v.0 * i64::try_from(v.3).unwrap())
            .sum();
        let own = mine.refunded.map_or(0, Money::minor);
        let own_ccy = mine.refunded.map_or(980, |m| m.currency().numeric());
        let same_ccy = total == 0 || currencies.iter().all(|ccy| *ccy == own_ccy);
        if lost || !whole || total != own || !same_ccy {
            found.push(format!("refunded {:?}", whole.then_some(total)));
        }
        found.sort();
        found
    }

    /// What [`reconcile`] found, in the words of [`by_the_rule`].
    fn in_words(kinds: &[MismatchKind]) -> Vec<String> {
        let money = |money: &Money| (money.currency().numeric(), money.minor());
        let mut words: Vec<String> = kinds
            .iter()
            .map(|kind| match kind {
                MismatchKind::Amount { remote, .. } => format!("amount {:?}", money(remote)),
                MismatchKind::Status { remote, .. } => format!("status {remote}"),
                MismatchKind::Extra { remote } => format!("extra {:?}", money(remote)),
                MismatchKind::Refunded { remote, .. } => {
                    format!("refunded {:?}", remote.map(Money::minor))
                }
            })
            .collect();
        words.sort();
        words
    }

    fn any_row() -> impl Strategy<Value = StatementItem> {
        let status = prop_oneof![
            3 => Just("success"),
            2 => Just("failure"),
            2 => Just("hold"),
            1 => Just("processing"),
            1 => Just("settled"),
        ];
        let refund = (
            prop_oneof![Just(50_i64), Just(100)],
            prop_oneof![9 => Just(Currency::UAH), 1 => Just(Currency::USD)],
            proptest::option::of(0_i64..2),
        );
        (
            status,
            prop_oneof![Just(100_i64), Just(200)],
            proptest::option::weighted(0.9, 0_i64..4),
            proptest::collection::vec(refund, 0..3),
        )
            .prop_map(|(status, amount, date, refunds)| {
                let mut row = part(status, amount, date, &[1, 1]);
                row.cancel_list.truncate(refunds.len());
                for (to, (amount, ccy, date)) in row.cancel_list.iter_mut().zip(refunds) {
                    to.amount = amount;
                    to.ccy = ccy;
                    to.date = date.map(|second| jiff::Timestamp::from_second(second).unwrap());
                }
                row
            })
    }

    fn any_record() -> impl Strategy<Value = LocalPayment> {
        let status = prop_oneof![
            3 => Just("success"),
            2 => Just("reversed"),
            1 => Just("hold"),
            1 => Just("failure"),
            1 => Just("processing"),
        ];
        let refunded = prop_oneof![
            Just(None),
            Just(Some(0_i64)),
            Just(Some(50)),
            Just(Some(100))
        ];
        (prop_oneof![Just(100_i64), Just(200)], status, refunded).prop_map(
            |(amount, status, refunded)| LocalPayment {
                amount: uah(amount),
                status: InvoiceStatus::from(status),
                refunded: refunded.map(uah),
            },
        )
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(4000))]

        #[test]
        fn the_verdict_is_the_rule_s_and_no_order_changes_it(
            (rows, shuffled) in proptest::collection::vec(any_row(), 1..6)
                .prop_flat_map(|rows| (Just(rows.clone()), Just(rows).prop_shuffle())),
            mine in any_record(),
        ) {
            let expected = by_the_rule(&rows, &mine);
            let local = HashMap::from([(id("a"), mine)]);
            let of = |rows: &[StatementItem]| -> Vec<MismatchKind> {
                reconcile(rows, &local).mismatches.into_iter().map(|m| m.kind).collect()
            };
            let found = of(&rows);
            prop_assert_eq!(in_words(&found), expected);
            prop_assert_eq!(&of(&shuffled), &found);
            let mut backwards = rows;
            backwards.reverse();
            prop_assert_eq!(&of(&backwards), &found);
        }

        #[test]
        fn records_made_from_the_statement_reconcile_and_each_removal_shows(
            rows in proptest::collection::vec((1_i64..1_000_000, 0_usize..3, 0_i64..1000), 0..20),
            drop_local in proptest::collection::vec(any::<bool>(), 20),
        ) {
            let statuses = ["success", "failure", "hold"];
            let statement: Vec<StatementItem> = rows
                .iter()
                .enumerate()
                .map(|(n, (amount, status, date))| {
                    let refunds: &[i64] = if n % 3 == 0 { &[1] } else { &[] };
                    row(&format!("inv-{n}"), statuses[*status], *amount, 980, *date, refunds)
                })
                .collect();
            let mut local: HashMap<InvoiceId, LocalPayment> = statement
                .iter()
                .enumerate()
                .map(|(n, item)| {
                    let refunded = uah(i64::from(n % 3 == 0));
                    let mine = LocalPayment::new(item.amount(), item.status.clone())
                        .refunded(refunded);
                    (item.invoice_id.clone(), mine)
                })
                .collect();
            prop_assert!(reconcile(&statement, &local).is_clean());

            let dropped: Vec<StatementItem> = statement
                .iter()
                .zip(&drop_local)
                .filter(|(_, drop)| **drop)
                .map(|(item, _)| item.clone())
                .collect();
            for item in &dropped {
                local.remove(&item.invoice_id);
            }
            local.insert(id("never-paid"), LocalPayment::new(uah(1), InvoiceStatus::Success));
            let report = reconcile(&statement, &local);
            prop_assert_eq!(report.only_remote, dropped);
            prop_assert_eq!(report.only_local, vec![id("never-paid")]);
            prop_assert!(report.mismatches.is_empty());
        }
    }
}
