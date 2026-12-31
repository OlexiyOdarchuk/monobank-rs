//! A payment's status must be of the payment asked for, and a statement walk must have a
//! real start.

#![allow(
    clippy::unwrap_used,
    clippy::panic,
    reason = "helpers outside #[test] functions: clippy.toml allows these only inside them"
)]

use monobank_core::{Answer, Call, Headers, StatusCode};
use monobank_personal::calls::{self, StatementPager};
use monobank_personal::payment::{PaymentId, PaymentStatus};
use monobank_personal::{AccountId, Error, Result, Timestamp};

/// The spec's example of a `paymentId`.
const ID: &str = "2026121500012345";

fn finish(call: Call<PaymentStatus>, body: &str) -> Result<PaymentStatus> {
    let headers = Headers::new();
    call.finish(
        &Answer::new(StatusCode::OK, &headers, body.as_bytes()),
        None,
    )
}

#[test]
fn a_payment_status_is_of_the_payment_asked_for() {
    let id = PaymentId::new(ID);
    type Make = fn(&PaymentId) -> Result<Call<PaymentStatus>>;
    let calls: [(Make, bool); 2] = [
        (calls::payment_status, false),
        (calls::cancel_payment, true),
    ];
    for (call, changes) in calls {
        let body = format!(r#"{{"paymentId":"{ID}","status":"cancelled"}}"#);
        let status = finish(call(&id).unwrap(), &body).unwrap();
        assert_eq!(status.payment_id, id);
        // Spaces around the id asked for are not another payment.
        let spaced = PaymentId::new(format!(" {ID}\n"));
        let status = finish(call(&spaced).unwrap(), &body).unwrap();
        assert_eq!(status.payment_id, id);
        for other in ["2026121500012346", "", " "] {
            let body = format!(r#"{{"paymentId":"{other}","status":"cancelled"}}"#);
            let error = match finish(call(&id).unwrap(), &body) {
                Err(Error::Decode(error)) => error,
                other => panic!("{body}: {other:?}"),
            };
            let text = error.to_string();
            assert_eq!(text.contains("may have been done"), changes, "{text}");
            assert!(!text.contains("20261215"), "{text}");
        }
    }
}

const NOW: i64 = 1_767_225_600;

fn at(second: i64) -> Timestamp {
    Timestamp::from_second(second).unwrap()
}

#[test]
fn a_walk_from_the_epoch_or_before_is_refused() {
    let account = AccountId::default_account();
    for from in [-1_000_000_000, -1, 0] {
        for to in [None, Some(at(NOW))] {
            let pager = StatementPager::new(&account, at(from), to, at(NOW));
            assert!(matches!(pager, Err(Error::InvalidRequest(_))), "{from}");
        }
    }
    assert!(StatementPager::new(&account, at(1), None, at(NOW)).is_ok());
}

/// No server listens there: a call would be another error.
#[cfg(any(feature = "tokio", feature = "blocking"))]
const NOWHERE: &str = "http://127.0.0.1:9";

#[cfg(feature = "tokio")]
#[tokio::test]
async fn a_stream_from_the_epoch_ends_before_any_call() {
    use futures_util::StreamExt as _;

    let client = monobank_personal::Client::builder("token")
        .base_url(NOWHERE)
        .build()
        .unwrap();
    let rows: Vec<_> = client
        .statement_stream(&AccountId::default_account(), at(0), None)
        .collect()
        .await;
    assert!(
        matches!(rows.as_slice(), [Err(Error::InvalidRequest(_))]),
        "{rows:?}"
    );
}

#[cfg(feature = "blocking")]
#[test]
fn an_iterator_from_the_epoch_ends_before_any_call() {
    let client = monobank_personal::blocking::Client::builder("token")
        .base_url(NOWHERE)
        .build()
        .unwrap();
    let rows: Vec<_> = client
        .statement_iter(&AccountId::default_account(), at(0), None)
        .collect();
    assert!(
        matches!(rows.as_slice(), [Err(Error::InvalidRequest(_))]),
        "{rows:?}"
    );
}
