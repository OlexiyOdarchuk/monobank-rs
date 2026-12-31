//! The walk over all pages of grants, on both clients. The answers follow the spec's
//! `GrantsListResponse`: `nextCursor` of one page is `cursor` of the next.

#![cfg(feature = "tokio")]
#![allow(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    reason = "helpers outside #[test] functions: clippy.toml allows these only inside them"
)]

mod support;

use futures_util::{StreamExt as _, TryStreamExt as _};
use monobank_corporate::{Client, Error, GrantInfo, Result};
use serde_json::json;
use support::{Signed, assert_call, request_count, setup};
use wiremock::matchers::{method, path, query_param, query_param_is_missing};
use wiremock::{Mock, MockServer, ResponseTemplate};

const ROUTE: &str = "/personal/corp/grants";

/// Answers the page at `cursor` with one grant per mask and `next`.
async fn page(server: &MockServer, cursor: Option<&str>, masks: &[&str], next: Option<&str>) {
    let grants: Vec<_> = masks
        .iter()
        .map(|mask| json!({"requestIdMask": mask}))
        .collect();
    let mut body = json!({ "grants": grants });
    if let Some(next) = next {
        body["nextCursor"] = json!(next);
    }
    let mock = Mock::given(method("GET")).and(path(ROUTE));
    let mock = match cursor {
        Some(cursor) => mock.and(query_param("cursor", cursor)),
        None => mock.and(query_param_is_missing("cursor")),
    };
    mock.respond_with(ResponseTemplate::new(200).set_body_json(body))
        .mount(server)
        .await;
}

fn masks(rows: &[Result<GrantInfo>]) -> Vec<&str> {
    rows.iter()
        .filter_map(|row| row.as_ref().ok())
        .map(|grant| grant.request_id_mask.as_str())
        .collect()
}

/// A row the walk cannot read gives its `Err` in its place; the other rows of the page
/// and the next pages still come.
#[tokio::test]
async fn an_unreadable_row_does_not_hide_the_others() {
    let (server, client) = setup().await;
    let first = json!({
        "grants": [{"requestIdMask": "a"}, null, {"requestIdMask": "b"}, {}],
        "nextCursor": "c1",
    });
    Mock::given(query_param_is_missing("cursor"))
        .respond_with(ResponseTemplate::new(200).set_body_json(first))
        .mount(&server)
        .await;
    page(&server, Some("c1"), &["c"], None).await;
    let rows = walk(&client, None).await;
    assert_eq!(masks(&rows), ["a", "b", "c"]);
    assert_eq!(rows.len(), 5, "{rows:?}");
    for (index, number, field) in [(1, 2, None), (3, 4, Some("requestIdMask"))] {
        let Err(error @ Error::Row(row)) = &rows[index] else {
            panic!("{:?}", rows[index]);
        };
        assert_eq!((row.number(), row.field()), (number, field));
        assert_eq!(row.list(), Some("grants"));
        assert_eq!(row.route(), Some("/personal/corp/grants"));
        assert!(
            error
                .to_string()
                .contains(&format!("row {number} of `grants`")),
            "{error}"
        );
        assert!(!error.may_have_been_done());
    }
    #[cfg(feature = "blocking")]
    {
        let url = server.uri();
        let blocking = tokio::task::spawn_blocking(move || {
            let client = monobank_corporate::blocking::Client::builder(support::key())
                .base_url(url)
                .retry(monobank_corporate::RetryPolicy::none())
                .build()
                .unwrap();
            client.grants_iter(None).take(50).collect::<Vec<_>>()
        })
        .await
        .unwrap();
        assert_eq!(masks(&blocking), ["a", "b", "c"]);
        assert_eq!(blocking.len(), 5);
        assert!(blocking[1].is_err() && blocking[3].is_err(), "{blocking:?}");
    }
}

/// The bank gives one page with one cursor for ever, and a row of it cannot be read.
#[tokio::test]
async fn the_same_page_with_an_unreadable_row_ends_the_walk() {
    let (server, client) = setup().await;
    let same = json!({ "grants": [{"requestIdMask": "a"}, null], "nextCursor": "c1" });
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(200).set_body_json(same))
        .mount(&server)
        .await;
    let rows = walk(&client, None).await;
    assert_eq!(masks(&rows), ["a", "a"]);
    assert_eq!(rows.len(), 5, "{rows:?}");
    assert!(matches!(rows[4], Err(Error::Decode(_))), "{rows:?}");
    assert_eq!(server.received_requests().await.unwrap().len(), 2);
}

#[tokio::test]
async fn a_page_without_grants_ends_the_walk_with_an_error() {
    let (server, client) = setup().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({})))
        .mount(&server)
        .await;
    let rows = walk(&client, None).await;
    assert_eq!(rows.len(), 1);
    assert!(matches!(rows[0], Err(Error::Decode(_))), "{rows:?}");
}

async fn walk(client: &Client, limit: Option<u8>) -> Vec<Result<GrantInfo>> {
    // The bound turns an endless walk into a failure instead of a hang.
    client.grants_stream(limit).take(50).collect().await
}

#[tokio::test]
async fn every_page_is_read_to_the_last() {
    let (server, client) = setup().await;
    page(&server, None, &["a", "b"], Some("c1")).await;
    // A page without rows is not the end while it has a cursor.
    page(&server, Some("c1"), &[], Some("c2")).await;
    page(&server, Some("c2"), &["c"], None).await;
    let rows = walk(&client, Some(2)).await;
    assert_eq!(masks(&rows), ["a", "b", "c"]);
    assert_eq!(rows.len(), 3, "{rows:?}");
    let requests = server.received_requests().await.unwrap();
    let queries = ["limit=2", "limit=2&cursor=c1", "limit=2&cursor=c2"];
    assert_eq!(requests.len(), queries.len());
    for (request, query) in requests.iter().zip(queries) {
        assert_call(request, "GET", ROUTE, Some(query), &Signed::Plain);
    }
}

#[tokio::test]
async fn a_repeated_cursor_ends_the_walk_with_an_error() {
    // Each circle: the cursors the bank gives, and the pages read before it is seen.
    let circles: [&[(&str, &str)]; 3] = [
        // The same cursor again.
        &[("", "c1"), ("c1", "c1")],
        // Back to the previous page.
        &[("", "c1"), ("c1", "c2"), ("c2", "c1")],
        // A longer circle.
        &[
            ("", "c1"),
            ("c1", "c2"),
            ("c2", "c3"),
            ("c3", "c4"),
            ("c4", "c2"),
        ],
    ];
    for circle in circles {
        let (server, client) = setup().await;
        for (i, (cursor, next)) in circle.iter().enumerate() {
            let cursor = (!cursor.is_empty()).then_some(*cursor);
            page(&server, cursor, &[&i.to_string()], Some(next)).await;
        }
        let rows = walk(&client, None).await;
        // The rows of the page that repeats come before the error.
        assert_eq!(masks(&rows).len(), circle.len(), "{circle:?}");
        assert_eq!(rows.len(), circle.len() + 1, "{circle:?}");
        let Some(Err(error @ Error::Decode(_))) = rows.last() else {
            panic!("{rows:?}");
        };
        let text = error.to_string();
        assert!(
            text.contains("the bank gave a grants cursor again"),
            "{text}"
        );
        assert!(!text.contains("line 0"), "{text}");
        assert_eq!(request_count(&server).await, circle.len());
    }
}

#[tokio::test]
async fn a_failed_page_ends_the_walk_after_the_rows_before_it() {
    let (server, client) = setup().await;
    page(&server, None, &["a"], Some("c1")).await;
    Mock::given(query_param("cursor", "c1"))
        .respond_with(ResponseTemplate::new(429))
        .mount(&server)
        .await;
    let rows = walk(&client, None).await;
    assert_eq!(masks(&rows), ["a"]);
    assert!(matches!(rows[1], Err(Error::Api(_))), "{rows:?}");
    assert_eq!(rows.len(), 2);
}

#[tokio::test]
async fn a_bad_limit_sends_nothing() {
    let (server, client) = setup().await;
    for limit in [0, 101] {
        let result: Result<Vec<GrantInfo>> = client.grants_stream(Some(limit)).try_collect().await;
        assert!(
            matches!(result, Err(Error::InvalidRequest(_))),
            "{result:?}"
        );
        assert_eq!(walk(&client, Some(limit)).await.len(), 1);
    }
    assert_eq!(request_count(&server).await, 0);
}

#[cfg(feature = "blocking")]
#[tokio::test(flavor = "multi_thread")]
async fn the_blocking_client_walks_the_same_way() {
    let (server, client) = setup().await;
    page(&server, None, &["a"], Some("c1")).await;
    page(&server, Some("c1"), &["b"], Some("c2")).await;
    page(&server, Some("c2"), &["c"], Some("c1")).await;
    let asynchronous = walk(&client, Some(1)).await;
    let url = server.uri();
    let blocking = tokio::task::spawn_blocking(move || {
        let client = monobank_corporate::blocking::Client::builder(support::key())
            .base_url(url)
            .retry(monobank_corporate::RetryPolicy::none())
            .build()
            .unwrap();
        let rows: Vec<_> = client.grants_iter(Some(1)).take(50).collect();
        let bad: Vec<_> = client.grants_iter(Some(0)).take(50).collect();
        assert!(
            matches!(bad.as_slice(), [Err(Error::InvalidRequest(_))]),
            "{bad:?}"
        );
        rows
    })
    .await
    .unwrap();
    for rows in [&asynchronous, &blocking] {
        assert_eq!(masks(rows), ["a", "b", "c"]);
        assert_eq!(rows.len(), 4);
        assert!(matches!(rows[3], Err(Error::Decode(_))), "{rows:?}");
    }
    let sent: Vec<_> = server
        .received_requests()
        .await
        .unwrap()
        .iter()
        .map(|request| request.url.query().unwrap_or_default().to_owned())
        .collect();
    assert_eq!(sent.len(), 6);
    assert_eq!(sent[..3], sent[3..]);
}
