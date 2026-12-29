//! Account information against a mock server. The answers are built from the examples
//! of the spec (`specs/openbanking.json`, `2026.11.10`).

#![allow(
    clippy::unwrap_used,
    reason = "helpers outside #[test] functions: clippy.toml allows unwrap only inside them"
)]

mod support;

use futures_util::TryStreamExt as _;
use jiff::civil::date;
use monobank_openbanking::account::{BalanceType, BookingStatus, TransactionsQuery};
use monobank_openbanking::{
    AccountId, ConsentId, Currency, Error, Iban, Mcc, Money, PageId, RequestId, RetryPolicy,
};
use support::{
    assert_call, assert_only_headers, header, mount, nothing_sent, only_request, requests, setup,
    setup_with,
};
use wiremock::matchers::{method, path, query_param};
use wiremock::{Mock, ResponseTemplate};

const CONSENT: &str = "2409105jHHToBoHe3Lqw";
const ACCOUNT: &str = "hH1eKFyoPmfLkhAuMB0ynA";

const BALANCE: &str = r#"{"balanceAmount":{"currency":"UAH","amount":"100.02"},"balanceType":"interimAvailable","creditLimitIncluded":true}"#;

fn consent() -> ConsentId {
    ConsentId::new(CONSENT)
}

fn account() -> AccountId {
    AccountId::new(ACCOUNT)
}

#[tokio::test]
async fn accounts_send_the_consent() {
    let (server, client) = setup().await;
    mount(
        &server,
        "GET",
        "/v2/accounts",
        200,
        r#"{"accounts":[{"resourceId":"hH1eKFyoPmfLkhAuMB0ynA","iban":"UA413220010000026206347644036",
                         "currency":"UAH","product":"platinum"}]}"#,
        &[],
    )
    .await;
    let accounts = client.accounts(&consent()).await.unwrap();
    assert_eq!(accounts.len(), 1);
    let first = &accounts[0];
    assert_eq!(first.resource_id, account());
    assert_eq!(first.iban, Some(Iban::new("UA413220010000026206347644036")));
    assert_eq!(first.currency.currency(), Some(Currency::UAH));
    assert_eq!(first.product.as_deref(), Some("platinum"));
    assert!(first.balances.is_empty());
    let debug = format!("{first:?}");
    assert!(!debug.contains("26206347644036"), "{debug}");

    let sent = only_request(&server).await;
    assert_call(&sent, "GET", "/v2/accounts", None);
    assert_eq!(header(&sent, "consent-id"), Some(CONSENT));
    assert_only_headers(&sent, &["consent-id"]);
}

#[tokio::test]
async fn accounts_with_balances_and_the_customer_present() {
    let (server, client) = setup().await;
    mount(
        &server,
        "GET",
        "/v2/accounts",
        200,
        &format!(r#"{{"accounts":[{{"resourceId":"{ACCOUNT}","currency":"UAH","balances":[{BALANCE}]}}]}}"#),
        &[],
    )
    .await;
    let accounts = client
        .with_psu_ip_address("8.8.8.8".parse().unwrap())
        .accounts_with_balances(&consent())
        .await
        .unwrap();
    let balance = &accounts[0].balances[0];
    assert_eq!(
        balance.balance_amount.money(),
        Some(Money::new(10_002, Currency::UAH))
    );
    assert_eq!(balance.balance_type, BalanceType::InterimAvailable);
    assert_eq!(balance.credit_limit_included, Some(true));
    let sent = only_request(&server).await;
    assert_call(&sent, "GET", "/v2/accounts", Some("withBalance=true"));
    assert_eq!(header(&sent, "psu-ip-address"), Some("8.8.8.8"));
    assert_only_headers(&sent, &["psu-ip-address", "consent-id"]);
}

#[tokio::test]
async fn balances_of_one_account() {
    let (server, client) = setup().await;
    let route = format!("/v2/accounts/{ACCOUNT}/balances");
    mount(
        &server,
        "GET",
        &route,
        200,
        &format!(
            r#"{{"account":{{"iban":"UA413220010000026206347644036","currency":"UAH","product":"platinum"}},"balances":[{BALANCE}]}}"#
        ),
        &[],
    )
    .await;
    let balances = client.balances(&consent(), &account()).await.unwrap();
    assert_eq!(balances.account.product.as_deref(), Some("platinum"));
    assert_eq!(balances.balances.len(), 1);
    let sent = only_request(&server).await;
    assert_call(&sent, "GET", &route, None);
    assert_eq!(header(&sent, "consent-id"), Some(CONSENT));
    assert_only_headers(&sent, &["consent-id"]);

    let (server, client) = setup().await;
    assert!(matches!(
        client.balances(&ConsentId::new(" "), &account()).await,
        Err(Error::InvalidRequest(_))
    ));
    assert!(matches!(
        client.balances(&consent(), &AccountId::new("..")).await,
        Err(Error::InvalidRequest(_))
    ));
    assert!(nothing_sent(&server).await);
}

/// A statement page: the spec's examples for each field.
fn page(next: Option<&str>) -> String {
    let links = match next {
        Some(id) => format!(
            r#"{{"first":{{"href":"/ext/v2/accounts/{ACCOUNT}/transactions?bookingStatus=booked"}},
                 "next":{{"href":"/ext/v2/accounts/{ACCOUNT}/transactions?bookingStatus=booked&pageId={id}"}}}}"#
        ),
        None => r#"{"first":{"href":"/x"}}"#.to_owned(),
    };
    format!(
        r#"{{
          "account": {{"iban": "UA413220010000026206347644036", "currency": "UAH"}},
          "transactions": {{
            "booked": [{{
              "transactionId": "tx-{}",
              "bookingDate": "2024-01-01",
              "transactionAmount": {{"currency": "UAH", "amount": "-100.02"}},
              "creditor": {{"name": "Текст до 140 символів"}},
              "debtor": {{"name": "Іваненко Іван"}},
              "cardTransaction": {{
                "transactionDateTime": "2024-01-01T10:15:30.123456789+02:00",
                "tradeName": "Текст до 70 символів",
                "merchantCategoryCode": "5411"
              }},
              "remittanceInformationUnstructured": ["Оплата за послуги згідно рахунку 314415"]
            }}],
            "_links": {links}
          }}
        }}"#,
        next.unwrap_or("last")
    )
}

#[tokio::test]
async fn transactions_send_the_query_and_read_a_page() {
    let (server, client) = setup().await;
    let route = format!("/v2/accounts/{ACCOUNT}/transactions");
    mount(
        &server,
        "GET",
        &route,
        200,
        &page(Some("Fo-TMxv-PaWyxLfohg5e4keQSQ")),
        &[],
    )
    .await;
    let query = TransactionsQuery::new(BookingStatus::Booked)
        .date_from(date(2024, 1, 1))
        .date_to(date(2024, 1, 31))
        .page(PageId::new("a b&c"));
    let page = client
        .transactions(&consent(), &account(), &query)
        .await
        .unwrap();
    let row = page.rows().next().unwrap();
    assert_eq!(
        row.transaction_id.as_ref().unwrap().as_str(),
        "tx-Fo-TMxv-PaWyxLfohg5e4keQSQ"
    );
    assert_eq!(row.booking_date, Some(date(2024, 1, 1)));
    assert_eq!(
        row.transaction_amount.money(),
        Some(Money::new(-10_002, Currency::UAH))
    );
    assert_eq!(
        row.creditor.as_ref().unwrap().name.as_deref(),
        Some("Текст до 140 символів")
    );
    let card = row.card_transaction.as_ref().unwrap();
    assert_eq!(card.mcc(), Some(Mcc::new(5411)));
    assert_eq!(
        card.transaction_date_time.unwrap().to_string(),
        "2024-01-01T08:15:30.123456789Z"
    );
    assert_eq!(row.remittance_information_unstructured.len(), 1);
    assert_eq!(
        page.next_page(),
        Some(PageId::new("Fo-TMxv-PaWyxLfohg5e4keQSQ"))
    );

    let sent = only_request(&server).await;
    assert_call(
        &sent,
        "GET",
        &route,
        Some("bookingStatus=booked&dateFrom=2024-01-01&dateTo=2024-01-31&pageId=a+b%26c"),
    );
    assert_eq!(header(&sent, "consent-id"), Some(CONSENT));
    assert_only_headers(&sent, &["consent-id"]);
}

#[tokio::test]
async fn an_empty_page_and_odd_rows_do_not_fail() {
    let (server, client) = setup().await;
    let route = format!("/v2/accounts/{ACCOUNT}/transactions");
    mount(
        &server,
        "GET",
        &route,
        200,
        r#"{"account":{},"transactions":{"booked":[
            {"transactionAmount":{"currency":"UAH","amount":"1.005"},"bookingDate":"01.01.2024",
             "cardTransaction":{"transactionDateTime":"2006-01-02T15:04:05.999999999Z07:00","merchantCategoryCode":"12"}}]}}"#,
        &[],
    )
    .await;
    let page = client
        .transactions(
            &consent(),
            &account(),
            &TransactionsQuery::new(BookingStatus::Both),
        )
        .await
        .unwrap();
    let row = page.rows().next().unwrap();
    assert_eq!(row.booking_date, None);
    assert_eq!(row.transaction_amount.money(), None);
    assert_eq!(row.transaction_amount.amount, "1.005");
    let card = row.card_transaction.as_ref().unwrap();
    assert_eq!((card.transaction_date_time, card.mcc()), (None, None));
    assert_eq!(page.next_page(), None);
    assert_call(
        &only_request(&server).await,
        "GET",
        &route,
        Some("bookingStatus=both"),
    );

    let (server, client) = setup().await;
    mount(&server, "GET", &route, 200, r#"{"account":{}}"#, &[]).await;
    let page = client
        .transactions(
            &consent(),
            &account(),
            &TransactionsQuery::new(BookingStatus::Pending),
        )
        .await
        .unwrap();
    assert_eq!(page.rows().count(), 0);
    assert_eq!(page.next_page(), None);
}

#[tokio::test]
async fn the_stream_follows_the_pages() {
    let (server, client) = setup().await;
    let route = format!("/v2/accounts/{ACCOUNT}/transactions");
    Mock::given(method("GET"))
        .and(path(route.as_str()))
        .and(query_param("pageId", "p2"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(page(None), "application/json"))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path(route.as_str()))
        .respond_with(ResponseTemplate::new(200).set_body_raw(page(Some("p2")), "application/json"))
        .with_priority(10)
        .mount(&server)
        .await;
    let rows: Vec<_> = client
        .transactions_stream(
            consent(),
            account(),
            TransactionsQuery::new(BookingStatus::Booked),
        )
        .try_collect()
        .await
        .unwrap();
    let ids: Vec<_> = rows
        .iter()
        .map(|r| r.transaction_id.as_ref().unwrap().as_str().to_owned())
        .collect();
    assert_eq!(ids, ["tx-p2", "tx-last"]);
    let sent = requests(&server).await;
    assert_eq!(sent.len(), 2);
    assert_eq!(sent[0].url.query(), Some("bookingStatus=booked"));
    assert_eq!(sent[1].url.query(), Some("bookingStatus=booked&pageId=p2"));
}

/// A statement page with one row, `row`, and the cursor `next`.
fn page_of(row: &str, next: Option<&str>) -> String {
    page(next).replace(&format!("tx-{}", next.unwrap_or("last")), row)
}

/// Reads the stream to its end; the rows' ids and the error that ended it, if any.
async fn drain(
    stream: impl futures_util::Stream<
        Item = monobank_openbanking::Result<monobank_openbanking::account::Transaction>,
    >,
) -> (Vec<String>, Option<Error>) {
    let mut stream = Box::pin(stream);
    let mut rows = Vec::new();
    loop {
        match stream.try_next().await {
            Ok(Some(row)) => rows.push(row.transaction_id.unwrap().as_str().to_owned()),
            Ok(None) => return (rows, None),
            Err(e) => return (rows, Some(e)),
        }
    }
}

#[tokio::test]
async fn a_looping_bank_ends_the_stream_after_the_page_rows() {
    let (server, client) = setup().await;
    let route = format!("/v2/accounts/{ACCOUNT}/transactions");
    // Page 1 points at A; page A has a row of its own and points at A again.
    Mock::given(method("GET"))
        .and(path(route.as_str()))
        .and(query_param("pageId", "A"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_raw(page_of("row-of-A", Some("A")), "application/json"),
        )
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path(route.as_str()))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_raw(page_of("row-of-1", Some("A")), "application/json"),
        )
        .with_priority(10)
        .mount(&server)
        .await;
    let (rows, err) = drain(client.transactions_stream(
        consent(),
        account(),
        TransactionsQuery::new(BookingStatus::Booked),
    ))
    .await;
    assert_eq!(rows, ["row-of-1", "row-of-A"]);
    // A bank-side fault: the answer cannot be used, so a decode error, not the caller's.
    assert!(matches!(err, Some(Error::Decode(_))), "{err:?}");
    assert_eq!(requests(&server).await.len(), 2);

    // A stream that starts at a page counts that page as followed.
    let (server, client) = setup().await;
    mount(
        &server,
        "GET",
        &route,
        200,
        &page_of("row-of-B", Some("B")),
        &[],
    )
    .await;
    let (rows, err) = drain(client.transactions_stream(
        consent(),
        account(),
        TransactionsQuery::new(BookingStatus::Booked).page(PageId::new("B")),
    ))
    .await;
    assert_eq!(rows, ["row-of-B"]);
    assert!(matches!(err, Some(Error::Decode(_))), "{err:?}");
    assert_eq!(requests(&server).await.len(), 1);
}

#[tokio::test]
async fn each_page_has_its_own_request_id() {
    let (server, client) = setup().await;
    let route = format!("/v2/accounts/{ACCOUNT}/transactions");
    Mock::given(method("GET"))
        .and(path(route.as_str()))
        .and(query_param("pageId", "p2"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(page(None), "application/json"))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path(route.as_str()))
        .respond_with(ResponseTemplate::new(200).set_body_raw(page(Some("p2")), "application/json"))
        .with_priority(10)
        .mount(&server)
        .await;
    let pinned = "99391c7e-ad88-49ec-a2ad-99ddcb1f7721";
    let (rows, err) = drain(
        client
            .with_request_id(RequestId::new(pinned))
            .transactions_stream(
                consent(),
                account(),
                TransactionsQuery::new(BookingStatus::Booked),
            ),
    )
    .await;
    assert_eq!((rows.len(), err.is_none()), (2, true));
    let sent = requests(&server).await;
    let ids: Vec<_> = sent
        .iter()
        .map(|r| header(r, "x-request-id").unwrap())
        .collect();
    assert_ne!(ids[0], ids[1]);
    assert!(!ids.contains(&pinned), "{ids:?}");
}

#[tokio::test]
async fn an_ipv6_customer_address_is_refused() {
    let (server, client) = setup().await;
    let result = client
        .with_psu_ip_address("2001:db8::1".parse().unwrap())
        .accounts(&consent())
        .await;
    assert!(
        matches!(result, Err(Error::InvalidRequest(_))),
        "{result:?}"
    );
    assert!(nothing_sent(&server).await);
}

#[tokio::test]
async fn a_failed_page_ends_the_stream_with_its_error() {
    let (server, client) = setup_with(|b| b.retry(RetryPolicy::none())).await;
    let route = format!("/v2/accounts/{ACCOUNT}/transactions");
    mount(
        &server,
        "GET",
        &route,
        401,
        r#"{"apiClientMessages":[{"category":"ERROR","code":"CONSENT_INVALID"}]}"#,
        &[],
    )
    .await;
    let result: Result<Vec<_>, _> = client
        .transactions_stream(
            consent(),
            account(),
            TransactionsQuery::new(BookingStatus::Booked),
        )
        .try_collect()
        .await;
    let err = result.unwrap_err();
    assert!(err.api_error().unwrap().is_unauthorized());
    assert_eq!(err.api_error().unwrap().code(), Some("CONSENT_INVALID"));
}

#[cfg(feature = "rustls")]
#[tokio::test]
async fn blocking_matches_the_pure_calls() {
    support::compare_calls(|client| {
    let query = TransactionsQuery::new(BookingStatus::Both);
    support::compare!(client, accounts(&consent()) => None, accounts_with_balances(&consent()) => None,
    balances(&consent(),&account()) => None, transactions(&consent(),&account(),&query) => None)
    }).await;
}
