//! How fast the personal API's largest answers decode: a statement page of 500 rows (the
//! most the bank gives in one answer), one row, and a webhook event.
//!
//! ```sh
//! cargo bench -p monobank-personal
//! ```
//!
//! It runs the same decoders as the client and the webhook receiver (`serde_json` into
//! `StatementItem`, and `webhook::parse`), without the network. A change that makes a model
//! slower to decode, such as a new field type, shows here first. Compare runs on the same
//! machine, and run them when nothing else is building: the numbers move with the load.
//!
//! The input is made here, not read from a file: rows as a personal account has them (a
//! comment on every third, a receipt number on every fifth), newest first, in Ukrainian
//! with `UTF-8` text.

// The macros of `criterion` write the entry point and a public function; the lints that
// ask for a doc comment and for `pub(crate)` do not fit generated code.
#![allow(missing_docs, unreachable_pub)]

use std::hint::black_box;

use criterion::{Criterion, Throughput, criterion_group, criterion_main};
use monobank_personal::StatementItem;
use monobank_personal::webhook::parse;
use serde_json::{Value, json};

/// A page of rows the bank gives in one answer.
const PAGE_ROWS: usize = 500;

const DESCRIPTIONS: [&str; 6] = [
    "Покупка у Сільпо",
    "Від: Олена Коваленко",
    "Netflix",
    "Поповнення мобільного",
    "Uber",
    "Переказ на картку",
];

/// One row of a statement. `i` makes it different from the others: the id, the time (an
/// hour apart, newest first), the text, the amount.
fn row(i: usize) -> Value {
    let step = i64::try_from(i).unwrap_or_default();
    let amount = -(1_000 + 37 * step);
    let mut row = json!({
        "id": format!("ZuHWzqkKGV{i:04}="),
        "time": 1_700_000_000_i64 - 3_600 * step,
        "description": DESCRIPTIONS.iter().cycle().nth(i).copied().unwrap_or_default(),
        "mcc": 5411,
        "originalMcc": 5411,
        "hold": false,
        "amount": amount,
        "operationAmount": amount,
        "currencyCode": 980,
        "commissionRate": 0,
        "cashbackAmount": 25,
        "balance": 1_234_567 - 11 * step,
    });
    if let Some(object) = row.as_object_mut() {
        if i.is_multiple_of(3) {
            object.insert("comment".to_owned(), json!("обід"));
        }
        if i.is_multiple_of(5) {
            object.insert("receiptId".to_owned(), json!("XXXX-XXXX-XXXX-XXXX"));
        }
    }
    row
}

/// A statement answer: a JSON array of `rows` rows.
fn statement_page(rows: usize) -> Vec<u8> {
    let page = Value::Array((0..rows).map(row).collect());
    serde_json::to_vec(&page).unwrap_or_default()
}

/// What the bank POSTs to the webhook for one transaction (the spec's example shape).
fn webhook_event() -> Vec<u8> {
    let event = json!({
        "type": "StatementItem",
        "data": {"account": "kKGVoZuHWzqVoZuH", "statementItem": row(0)},
    });
    serde_json::to_vec(&event).unwrap_or_default()
}

fn decode(c: &mut Criterion) {
    let page = statement_page(PAGE_ROWS);
    let one = serde_json::to_vec(&row(0)).unwrap_or_default();
    let event = webhook_event();

    // A benchmark of the error path is a wrong benchmark: check once that every input
    // decodes, so a change of the models that breaks them stops here, loudly.
    assert!(
        serde_json::from_slice::<Vec<StatementItem>>(&page)
            .is_ok_and(|rows| rows.len() == PAGE_ROWS),
        "the generated page must decode to {PAGE_ROWS} rows"
    );
    assert!(
        serde_json::from_slice::<StatementItem>(&one).is_ok(),
        "the generated row must decode"
    );
    assert!(parse(&event).is_ok(), "the generated event must decode");

    let mut group = c.benchmark_group("statement");
    group.throughput(Throughput::Bytes(
        u64::try_from(page.len()).unwrap_or_default(),
    ));
    group.bench_function("page_of_500_rows", |b| {
        b.iter(|| serde_json::from_slice::<Vec<StatementItem>>(black_box(&page)));
    });
    group.throughput(Throughput::Bytes(
        u64::try_from(one.len()).unwrap_or_default(),
    ));
    group.bench_function("one_row", |b| {
        b.iter(|| serde_json::from_slice::<StatementItem>(black_box(&one)));
    });
    group.finish();

    let mut group = c.benchmark_group("webhook");
    group.throughput(Throughput::Bytes(
        u64::try_from(event.len()).unwrap_or_default(),
    ));
    group.bench_function("statement_item_event", |b| {
        b.iter(|| parse(black_box(&event)));
    });
    group.finish();
}

criterion_group!(benches, decode);
criterion_main!(benches);
