//! The calls that read every page of a list, on both clients, against a mock server
//! (issue #454, items 6, 16 and 19).

#![cfg(all(feature = "tokio", feature = "blocking"))]
#![allow(
    clippy::unwrap_used,
    reason = "helpers outside #[test] functions: clippy.toml allows unwrap only inside them"
)]

mod support;

use futures_util::TryStreamExt;
use monobank_acquiring::subscription::{
    SubscriptionId, SubscriptionListQuery, SubscriptionPaymentsQuery, SubscriptionStatus,
};
use monobank_acquiring::{Error, Result, RetryPolicy, Timestamp, blocking};
use support::{TOKEN, assert_call, query, setup};
use wiremock::matchers::{method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

const LIST: &str = "/api/merchant/subscription/list";
const PAYMENTS: &str = "/api/merchant/subscription/payments";

fn since() -> Timestamp {
    "2026-01-01T00:00:00Z".parse().unwrap()
}

/// Page `number` of `route` is `body`.
async fn page(server: &MockServer, route: &str, number: u32, body: &str) {
    Mock::given(method("GET"))
        .and(path(route))
        .and(query_param("page", number.to_string()))
        .respond_with(ResponseTemplate::new(200).set_body_raw(body.to_owned(), "application/json"))
        .mount(server)
        .await;
}

fn list(ids: &[&str], total: u32) -> String {
    let rows: Vec<String> = ids
        .iter()
        .map(|id| format!(r#"{{"subscriptionId":"{id}","amount":1,"status":"active"}}"#))
        .collect();
    format!(
        r#"{{"list":[{}],"pagination":{{"totalPages":{total}}}}}"#,
        rows.join(",")
    )
}

fn payments(days: &[u32], total: u32) -> String {
    let rows: Vec<String> = days
        .iter()
        .map(|day| {
            format!(
                r#"{{"amount":{day},"ccy":980,"status":"success","chargedAt":"2026-01-{day:02}T00:00:00Z"}}"#
            )
        })
        .collect();
    format!(
        r#"{{"payments":[{}],"pagination":{{"totalPages":{total}}}}}"#,
        rows.join(",")
    )
}

/// The rows of a walk and the error it ended with, if any.
fn split<T>(items: Vec<Result<T>>) -> (Vec<T>, Option<Error>) {
    let (mut rows, mut error) = (Vec::new(), None);
    for item in items {
        assert!(error.is_none(), "nothing comes after the error");
        match item {
            Ok(row) => rows.push(row),
            Err(e) => error = Some(e),
        }
    }
    (rows, error)
}

/// Every item of both clients' walk over the list, the async one first.
async fn both(server: &MockServer, query: SubscriptionListQuery) -> [(Vec<String>, bool); 2] {
    let client = monobank_acquiring::Client::builder(TOKEN)
        .base_url(server.uri())
        .retry(RetryPolicy::none())
        .build()
        .unwrap();
    let items: Vec<_> = {
        use futures_util::StreamExt;
        client.subscriptions_stream(&query).collect().await
    };
    let on_async = split(items);
    let uri = server.uri();
    let items = tokio::task::spawn_blocking(move || {
        let client = blocking::Client::builder(TOKEN)
            .base_url(uri)
            .retry(RetryPolicy::none())
            .build()
            .unwrap();
        client.subscriptions_stream(&query).collect::<Vec<_>>()
    })
    .await
    .unwrap();
    [on_async, split(items)].map(|(rows, error)| {
        assert!(
            error
                .as_ref()
                .is_none_or(|e| matches!(e, Error::Decode(_) | Error::Api(_))),
            "{error:?}"
        );
        let ids = rows.iter().map(|r| r.subscription_id.to_string()).collect();
        (ids, error.is_some())
    })
}

#[tokio::test(flavor = "multi_thread")]
async fn every_page_is_read_past_an_empty_one() {
    let (server, _) = setup().await;
    page(&server, LIST, 1, &list(&["a", "b"], 4)).await;
    page(&server, LIST, 2, &list(&[], 4)).await;
    page(&server, LIST, 3, &list(&["b", "c"], 4)).await;
    page(&server, LIST, 4, &list(&["d"], 4)).await;
    let query_all = SubscriptionListQuery::new(since())
        .status(SubscriptionStatus::Active)
        .limit(2);
    for (ids, failed) in both(&server, query_all).await {
        assert_eq!((ids.join(""), failed), ("abcd".to_owned(), false));
    }
    let requests = server.received_requests().await.unwrap();
    assert_eq!(requests.len(), 8);
    for (request, page) in requests.iter().zip([1, 2, 3, 4, 1, 2, 3, 4]) {
        assert_call(request, "GET", LIST);
        let pairs = query(request);
        let expected = [
            ("status", "active".to_owned()),
            ("limit", "2".to_owned()),
            ("page", page.to_string()),
            ("dateFrom", "2026-01-01T00:00:00Z".to_owned()),
        ]
        .map(|(name, value)| (name.to_owned(), value));
        assert_eq!(pairs, expected);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_walk_that_cannot_end_well_ends_with_an_error() {
    let (server, _) = setup().await;
    page(&server, LIST, 1, &list(&["a"], 9)).await;
    for number in 2..=4 {
        page(&server, LIST, number, &list(&[], 9)).await;
    }
    for (ids, failed) in both(&server, SubscriptionListQuery::new(since())).await {
        assert_eq!((ids.join(""), failed), ("a".to_owned(), true));
    }
    // Page 5 has no answer (404): the error of the call is the last item.
    for (ids, failed) in both(&server, SubscriptionListQuery::new(since()).page(5)).await {
        assert_eq!((ids.join(""), failed), (String::new(), true));
    }
    let asked = server.received_requests().await.unwrap().len();
    assert_eq!(asked, 2 * 4 + 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_query_the_call_refuses_sends_nothing() {
    let (server, _) = setup().await;
    let client = monobank_acquiring::Client::builder(TOKEN)
        .base_url(server.uri())
        .build()
        .unwrap();
    for bad in [
        SubscriptionListQuery::new(since()).page(0),
        SubscriptionListQuery::new(since()).limit(0),
    ] {
        let all: Result<Vec<_>> = client.subscriptions_stream(&bad).try_collect().await;
        assert!(matches!(all, Err(Error::InvalidRequest(_))), "{all:?}");
    }
    assert!(support::nothing_sent(&server).await);
}

#[tokio::test(flavor = "multi_thread")]
async fn every_charge_of_a_subscription() {
    let (server, client) = setup().await;
    page(&server, PAYMENTS, 1, &payments(&[9, 8], 2)).await;
    page(&server, PAYMENTS, 2, &payments(&[8, 7], 2)).await;
    let query = SubscriptionPaymentsQuery::new(SubscriptionId::new("s2_x"), since());
    let on_async: Vec<_> = client
        .subscription_payments_stream(&query)
        .try_collect()
        .await
        .unwrap();
    let uri = server.uri();
    let on_blocking = tokio::task::spawn_blocking(move || {
        let client = blocking::Client::builder(TOKEN)
            .base_url(uri)
            .build()
            .unwrap();
        client
            .subscription_payments_stream(&query)
            .collect::<Result<Vec<_>>>()
    })
    .await
    .unwrap()
    .unwrap();
    assert_eq!(on_async, on_blocking);
    let amounts: Vec<i64> = on_async.iter().map(|payment| payment.amount).collect();
    assert_eq!(amounts, [9, 8, 7]);
}

/// A charge has no id: the instant of its time names it, however the time is written. One
/// whose time is no instant has nothing to be told by, so it is given every time it comes:
/// two real charges of a day could look the same.
#[tokio::test]
async fn a_charge_is_told_from_another_by_the_instant_of_its_time() {
    let charges = |rows: &[(i64, &str)]| {
        let rows: Vec<String> = rows
            .iter()
            .map(|(amount, at)| {
                format!(r#"{{"amount":{amount},"ccy":980,"status":"success","chargedAt":"{at}"}}"#)
            })
            .collect();
        format!(
            r#"{{"payments":[{}],"pagination":{{"totalPages":2}}}}"#,
            rows.join(",")
        )
    };
    let (server, client) = setup().await;
    let first = charges(&[
        (1, "2026-01-09T10:00Z"),
        (2, "2026-01-08"),
        (3, "0001-01-01T00:00:00Z"),
        (4, "soon"),
        (5, "2026-01-05T00:00:00Z"),
    ]);
    let second = charges(&[
        (1, "2026-01-09T12:00:00+02:00"),
        (2, "2026-01-08"),
        (3, "0001-01-01T00:00:00Z"),
        (4, "soon"),
        (5, "2026-01-05T00:00:00Z"),
        (6, "2026-01-04T00:00:00Z"),
    ]);
    page(&server, PAYMENTS, 1, &first).await;
    page(&server, PAYMENTS, 2, &second).await;
    let query = SubscriptionPaymentsQuery::new(SubscriptionId::new("s2_x"), since());
    let all: Vec<_> = client
        .subscription_payments_stream(&query)
        .try_collect()
        .await
        .unwrap();
    let amounts: Vec<i64> = all.iter().map(|payment| payment.amount).collect();
    assert_eq!(amounts, [1, 2, 3, 4, 5, 2, 3, 4, 6]);
}
