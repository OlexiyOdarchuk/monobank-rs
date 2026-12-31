//! Statement windows and invoice fixture validation.
use monobank_personal::{AccountId, Client, Timestamp};
use monobank_testkit::{MockMonobank, fixtures};
use serde_json::json;

type Result = std::result::Result<(), Box<dyn std::error::Error>>;

#[tokio::test]
async fn inclusive_newest_500_per_account() -> Result {
    let bank = MockMonobank::start().await;
    let rows = (1..=504)
        .map(|n| fixtures::statement_item(&n.to_string(), n, -100))
        .collect();
    bank.mount_statements("a /+", rows).await?;
    bank.mount_statements("b", vec![]).await?;
    let client = Client::builder("fake").base_url(bank.base_url()).build()?;
    let account = AccountId::new("a /+");
    let t = Timestamp::from_second;
    let page = client.statement(&account, t(2)?, Some(t(502)?)).await?;
    assert_eq!(page.len(), 500);
    for (row, expected) in page.iter().zip((3..=502).rev()) {
        assert_eq!(row.time.as_second(), expected);
    }
    let older = client.statement(&account, t(2)?, Some(t(3)?)).await?;
    assert_eq!(
        older.iter().map(|i| i.time.as_second()).collect::<Vec<_>>(),
        [3, 2]
    );
    assert!(
        client
            .statement(&AccountId::new("b"), t(2)?, Some(t(3)?))
            .await?
            .is_empty()
    );
    assert!(
        bank.mount_statements("other", vec![json!({"time":"bad"})])
            .await
            .is_err()
    );
    Ok(())
}

#[tokio::test]
async fn omitted_end_means_now() -> Result {
    let bank = MockMonobank::start().await;
    let now = Timestamp::now().as_second();
    bank.mount_statements(
        "0",
        vec![
            fixtures::statement_item("past", now - 5, 5),
            fixtures::statement_item("future", now + 600, 10),
        ],
    )
    .await?;
    let client = Client::builder("fake").base_url(bank.base_url()).build()?;
    let rows = client
        .statement(
            &AccountId::default_account(),
            Timestamp::from_second(now - 30)?,
            None,
        )
        .await?;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].id.as_str(), "past");
    Ok(())
}

#[tokio::test]
async fn ties_at_the_page_boundary_keep_input_order() -> Result {
    let bank = MockMonobank::start().await;
    let mut rows = vec![fixtures::statement_item("z", 1, 100)];
    rows.extend((2..=499).map(|n| fixtures::statement_item(&n.to_string(), n, 100)));
    rows.push(fixtures::statement_item("a", 1, 100));
    rows.push(fixtures::statement_item("m", 1, 100));
    bank.mount_statements("0", rows).await?;
    let client = Client::builder("fake").base_url(bank.base_url()).build()?;
    let page = client
        .statement(
            &AccountId::default_account(),
            Timestamp::from_second(1)?,
            Some(Timestamp::from_second(499)?),
        )
        .await?;
    assert_eq!(page.len(), 500);
    // The 498 newer rows leave two places for the three transactions at second 1.
    assert_eq!(
        page.iter()
            .skip(498)
            .map(|row| row.id.as_str())
            .collect::<Vec<_>>(),
        ["z", "a"]
    );
    Ok(())
}

#[tokio::test]
async fn invoice_status_requires_a_nonempty_string_id() {
    let bank = MockMonobank::start().await;
    for invoice in [
        json!({}),
        json!({"invoiceId": null}),
        json!({"invoiceId": ""}),
        json!({"invoiceId": 42}),
    ] {
        assert!(matches!(
            bank.mount_invoice_status(&invoice).await,
            Err(monobank_core::Error::InvalidRequest(_))
        ));
    }
}

async fn asked(
    url: &str,
    request: monobank_core::ApiRequest,
) -> monobank_core::Result<serde_json::Value> {
    monobank_core::Transport::builder("https://api.monobank.ua")
        .base_url(url)
        .retry(monobank_core::RetryPolicy::none())
        .build()?
        .execute_call(monobank_core::Call::json(request), &monobank_core::NoAuth)
        .await
}

#[tokio::test]
async fn any_status_can_be_mounted() -> Result {
    use http::{Method, StatusCode};
    use monobank_core::{ApiRequest, Error};
    let bank = MockMonobank::start().await;
    let url = bank.base_url();
    bank.mount_status(
        Method::POST,
        "/created",
        StatusCode::CREATED,
        &json!({"id": "1"}),
    )
    .await?;
    let request = ApiRequest::post("/created").expect(&[StatusCode::CREATED]);
    assert_eq!(asked(&url, request).await?, json!({"id": "1"}));

    bank.mount_status(Method::DELETE, "/gone", StatusCode::NO_CONTENT, None)
        .await?;
    let request = ApiRequest::delete("/gone").expect(&[StatusCode::NO_CONTENT]);
    assert_eq!(asked(&url, request).await?, json!(null));

    let refusal = json!({"errorDescription": "Too many requests"});
    bank.mount_status(
        Method::GET,
        "/busy",
        StatusCode::TOO_MANY_REQUESTS,
        &refusal,
    )
    .await?;
    let Err(Error::Api(error)) = asked(&url, ApiRequest::get("/busy")).await else {
        panic!("429 is an error");
    };
    assert!(error.is_rate_limited());
    assert_eq!(error.description(), Some("Too many requests"));
    Ok(())
}

#[tokio::test]
async fn a_route_that_could_never_match_is_refused() {
    use http::{Method, StatusCode};
    let bank = MockMonobank::start().await;
    for route in ["/bank/currency?x=1", "bank/currency", "", "/x#y"] {
        for refused in [
            bank.mount_json(Method::GET, route, &json!([])).await,
            bank.mount_status(Method::GET, route, StatusCode::OK, None)
                .await,
        ] {
            let error = refused.unwrap_err().to_string();
            assert!(error.contains("path") && error.contains("query"), "{error}");
        }
    }
    // Not a final answer: the client would wait for the next one.
    let early = StatusCode::CONTINUE;
    let refused = bank.mount_status(Method::GET, "/x", early, None).await;
    assert!(refused.unwrap_err().to_string().contains("1xx"));
}
