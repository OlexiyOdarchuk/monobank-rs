//! Comparing the bank's statement with your own records of payments.

use std::collections::{BTreeMap, HashMap};

use monobank_types::Money;

use crate::common::InvoiceId;
use crate::invoice::InvoiceStatus;
use crate::merchant::StatementItem;

/// What your system knows about one invoice, to compare with the statement.
///
/// ```
/// use monobank_acquiring::invoice::InvoiceStatus;
/// use monobank_acquiring::reconcile::LocalPayment;
/// use monobank_acquiring::{Currency, Money};
///
/// let paid = LocalPayment::new(Money::new(42_00, Currency::UAH)).status(InvoiceStatus::Success);
/// let refunded = LocalPayment::new(Money::new(42_00, Currency::UAH))
///     .status(InvoiceStatus::Success)
///     .refunded(Money::new(10_00, Currency::UAH));
/// # let _ = (paid, refunded);
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
#[must_use]
pub struct LocalPayment {
    amount: Money,
    status: Option<InvoiceStatus>,
    refunded: Option<Money>,
}

impl LocalPayment {
    /// A payment of `amount` (amount and currency are both compared), with no refunds
    /// and no status to compare.
    pub fn new(amount: Money) -> Self {
        Self {
            amount,
            status: None,
            refunded: None,
        }
    }

    /// The status you hold, compared with the statement's. The statement has
    /// `hold`, `processing`, `success` and `failure`; your `reversed` matches its
    /// `success` whose refunds cover the whole amount.
    pub fn status(mut self, status: InvoiceStatus) -> Self {
        self.status = Some(status);
        self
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
    /// write. In the statement's order.
    pub only_remote: Vec<StatementItem>,
    /// Invoices you have that are not in the statement: another period, or never paid.
    /// Sorted.
    pub only_local: Vec<InvoiceId>,
    /// Invoices on both sides that disagree, one entry per difference, in the
    /// statement's order.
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
    /// What was refunded.
    Refunded {
        /// Yours (zero if you gave none).
        local: Money,
        /// The sum of the statement's `cancelList`; `None` if its refunds are in
        /// another currency than the payment, or do not fit in an `i64`.
        remote: Option<Money>,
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
/// - the status, if your record has one (see [`LocalPayment::status`]);
/// - the refunds: the statement's `cancelList` summed, against
///   [`LocalPayment::refunded`] (zero if not given).
///
/// If the statement has several operations of one invoice (a failed attempt and then a
/// paid one), the latest by `date` is compared and the others are ignored.
///
/// The bank settles invoices made in EUR or USD in UAH (see
/// [`Client::create_invoice`](crate::Client::create_invoice)): record what the bank
/// reports for them, or they show up as amount mismatches.
///
/// ```
/// use std::collections::HashMap;
///
/// use monobank_acquiring::reconcile::{LocalPayment, reconcile};
/// use monobank_acquiring::{Currency, InvoiceId, Money};
///
/// # async fn run(client: monobank_acquiring::Client) -> monobank_acquiring::Result<()> {
/// # let query = monobank_acquiring::merchant::StatementQuery::since(jiff::Timestamp::now());
/// let statement = client.statement(&query).await?;
/// let mut local = HashMap::new();
/// local.insert(InvoiceId::new("p2_9ZgpZVsl3"), LocalPayment::new(Money::new(42_00, Currency::UAH)));
/// let report = reconcile(&statement, &local);
/// if !report.is_clean() {
///     println!("{} unknown to us, {} missing", report.only_remote.len(), report.only_local.len());
/// }
/// # Ok(())
/// # }
/// ```
pub fn reconcile(
    statement: &[StatementItem],
    local: &HashMap<InvoiceId, LocalPayment>,
) -> Reconciliation {
    // The latest operation of each invoice, and where the invoice first appears, so
    // the result keeps the statement's order.
    let mut latest: BTreeMap<usize, &StatementItem> = BTreeMap::new();
    let mut first_at: HashMap<&InvoiceId, usize> = HashMap::new();
    for (position, row) in statement.iter().enumerate() {
        match first_at.get(&row.invoice_id) {
            None => {
                first_at.insert(&row.invoice_id, position);
                latest.insert(position, row);
            }
            Some(first) => {
                if let Some(kept) = latest.get_mut(first)
                    && row.date >= kept.date
                {
                    *kept = row;
                }
            }
        }
    }

    let mut report = Reconciliation::default();
    for row in latest.into_values() {
        match local.get(&row.invoice_id) {
            None => report.only_remote.push(row.clone()),
            Some(mine) => compare(row, mine, &mut report.mismatches),
        }
    }
    report.only_local = local
        .keys()
        .filter(|id| !first_at.contains_key(id))
        .cloned()
        .collect();
    report.only_local.sort();
    report
}

fn compare(row: &StatementItem, mine: &LocalPayment, out: &mut Vec<Mismatch>) {
    let mut differ = |kind| {
        out.push(Mismatch {
            invoice_id: row.invoice_id.clone(),
            kind,
        });
    };
    let remote_amount = row.amount();
    if mine.amount != remote_amount {
        differ(MismatchKind::Amount {
            local: mine.amount,
            remote: remote_amount,
        });
    }
    let remote_refunded = refunded(row);
    if let Some(status) = &mine.status {
        let fully_refunded = remote_refunded.is_some_and(|r| r == remote_amount);
        let same = *status == row.status
            || (*status == InvoiceStatus::Reversed
                && row.status == InvoiceStatus::Success
                && fully_refunded);
        if !same {
            differ(MismatchKind::Status {
                local: status.clone(),
                remote: row.status.clone(),
            });
        }
    }
    let local_refunded = mine
        .refunded
        .unwrap_or_else(|| Money::new(0, mine.amount.currency()));
    // Nothing refunded on either side is agreement whatever the currencies say.
    let agree = remote_refunded == Some(local_refunded)
        || (local_refunded.minor() == 0 && remote_refunded.is_some_and(|r| r.minor() == 0));
    if !agree {
        differ(MismatchKind::Refunded {
            local: local_refunded,
            remote: remote_refunded,
        });
    }
}

/// The statement row's refunds summed, in the row's currency; `None` if one is in
/// another currency or the sum overflows.
fn refunded(row: &StatementItem) -> Option<Money> {
    row.cancel_list
        .iter()
        .try_fold(Money::new(0, row.ccy), |sum, refund| {
            sum.checked_add(refund.amount()).ok()
        })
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
        local.insert(
            id("a"),
            LocalPayment::new(uah(100)).status(InvoiceStatus::Success),
        );
        local.insert(id("z"), LocalPayment::new(uah(5)));
        local.insert(id("c"), LocalPayment::new(uah(5)));
        let report = reconcile(&statement, &local);
        assert_eq!(report.only_remote, vec![statement[1].clone()]);
        assert_eq!(report.only_local, vec![id("c"), id("z")]);
        assert!(report.mismatches.is_empty());
        assert!(!report.is_clean());

        local.remove(&id("z"));
        local.remove(&id("c"));
        local.insert(id("b"), LocalPayment::new(uah(200)));
        assert!(reconcile(&statement, &local).is_clean());
    }

    #[test]
    fn amount_currency_and_status() {
        let statement = [row("a", "success", 100, 980, 1, &[])];
        let mut local = HashMap::new();
        // The same number in another currency is another amount (go-monobank-sdk
        // compared only the number).
        local.insert(
            id("a"),
            LocalPayment::new(Money::new(100, Currency::USD)).status(InvoiceStatus::Failure),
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
        local.insert(id("a"), LocalPayment::new(uah(100)));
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
        local.insert(id("a"), LocalPayment::new(uah(100)).refunded(uah(50)));
        assert!(reconcile(&statement, &local).is_clean());
    }

    #[test]
    fn reversed_matches_a_fully_refunded_success() {
        let mut local = HashMap::new();
        local.insert(
            id("a"),
            LocalPayment::new(uah(100))
                .status(InvoiceStatus::Reversed)
                .refunded(uah(100)),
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
        local.insert(id("a"), LocalPayment::new(uah(100)).refunded(uah(10)));
        assert_eq!(
            reconcile(&[item], &local).mismatches[0].kind,
            MismatchKind::Refunded {
                local: uah(10),
                remote: None
            }
        );
    }

    #[test]
    fn the_latest_operation_of_an_invoice_counts() {
        let statement = [
            row("a", "success", 100, 980, 20, &[]),
            row("a", "failure", 100, 980, 10, &[]),
        ];
        let mut local = HashMap::new();
        local.insert(
            id("a"),
            LocalPayment::new(uah(100)).status(InvoiceStatus::Success),
        );
        let report = reconcile(&statement, &local);
        assert!(report.is_clean(), "{report:?}");
    }

    proptest! {
        #[test]
        fn records_made_from_the_statement_reconcile_and_each_removal_shows(
            rows in proptest::collection::vec((0_u8..20, 1_i64..1_000_000, 0_usize..3, 0_i64..1000), 0..30),
            drop_local in proptest::collection::vec(any::<bool>(), 30),
        ) {
            let statuses = ["success", "failure", "hold"];
            let statement: Vec<StatementItem> = rows
                .iter()
                .enumerate()
                .map(|(n, (key, amount, status, date))| {
                    let refunds: &[i64] = if n % 3 == 0 { &[1] } else { &[] };
                    row(&format!("inv-{key}"), statuses[*status], *amount, 980, *date, refunds)
                })
                .collect();
            // Our records: the latest row of each invoice, as the bank has it.
            let mut latest: HashMap<InvoiceId, &StatementItem> = HashMap::new();
            for item in &statement {
                let keep = latest.get(&item.invoice_id).is_none_or(|kept| item.date >= kept.date);
                if keep {
                    latest.insert(item.invoice_id.clone(), item);
                }
            }
            let full: HashMap<InvoiceId, LocalPayment> = latest
                .iter()
                .map(|(id, item)| {
                    let refunded = refunded(item).unwrap();
                    (id.clone(), LocalPayment::new(item.amount()).status(item.status.clone()).refunded(refunded))
                })
                .collect();
            prop_assert!(reconcile(&statement, &full).is_clean());

            let mut ids: Vec<&InvoiceId> = full.keys().collect();
            ids.sort();
            let dropped: Vec<InvoiceId> = ids
                .iter()
                .zip(&drop_local)
                .filter(|(_, drop)| **drop)
                .map(|(id, _)| (*id).clone())
                .collect();
            let mut partial = full.clone();
            for id in &dropped {
                partial.remove(id);
            }
            partial.insert(id("never-paid"), LocalPayment::new(uah(1)));
            let report = reconcile(&statement, &partial);
            let mut remote: Vec<InvoiceId> = report.only_remote.iter().map(|r| r.invoice_id.clone()).collect();
            remote.sort();
            let mut expected = dropped.clone();
            expected.sort();
            prop_assert_eq!(remote, expected);
            prop_assert_eq!(report.only_local, vec![id("never-paid")]);
            prop_assert!(report.mismatches.is_empty());
        }
    }
}
