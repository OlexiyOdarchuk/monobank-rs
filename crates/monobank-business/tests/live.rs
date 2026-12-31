//! Calls to the real bank, run by hand: `cargo test -p monobank-business --test live --
//! --ignored --test-threads 1`. `MONO_BUSINESS_TOKEN` is a company's corp-api token;
//! without it the tests fail rather than pass without calling the bank. They only read:
//! nothing is paid, created or deleted.

#![cfg(feature = "tokio")]

use futures_util::TryStreamExt;
use jiff::{SignedDuration, Timestamp};
use monobank_business::statement::StatementQuery;
use monobank_business::{Client, Page};

const NO_TOKEN: &str = "set MONO_BUSINESS_TOKEN to a company's corp-api token";

fn client() -> Result<Client, std::env::VarError> {
    std::env::var("MONO_BUSINESS_TOKEN").map(Client::new)
}

#[tokio::test]
#[ignore = "calls the real bank; reads MONO_BUSINESS_TOKEN"]
async fn live_accounts_and_balances() {
    let client = client().expect(NO_TOKEN);
    let accounts = client.accounts().await.unwrap();
    let first = accounts.first().expect("the company has no accounts");
    let same = client.account(&first.iban).await.unwrap();
    assert_eq!(same.iban, first.iban);
    first.balance_money().unwrap();
    // UTC is close enough: the bank's day may differ by a few hours.
    let today = jiff::civil::date(1970, 1, 1)
        .checked_add(jiff::Span::new().days(Timestamp::now().as_second() / 86_400))
        .unwrap();
    let week_ago = today.checked_sub(jiff::Span::new().days(7)).unwrap();
    for day in client
        .account_balances(&first.iban, week_ago, today)
        .await
        .unwrap()
    {
        day.balance_in(first.currency.unwrap()).unwrap();
    }
}

/// Also answers an open question: whether the bank includes both ends of the period.
#[tokio::test]
#[ignore = "calls the real bank; reads MONO_BUSINESS_TOKEN"]
async fn live_statement_and_its_bounds() {
    let client = client().expect(NO_TOKEN);
    let accounts = client.accounts().await.unwrap();
    let iban = &accounts.first().expect("the company has no accounts").iban;
    let since = Timestamp::now() - SignedDuration::from_hours(24 * 30);
    let rows: Vec<_> = client
        .statement_stream(iban, since, None)
        .try_collect()
        .await
        .unwrap();
    let Some(row) = rows.first() else {
        return;
    };
    // `from == to` is refused before sending (the bank answers 400, go-monobank-sdk's
    // B8), so each bound is asked with a second next to it: the row at `{from}`, then
    // the row at `{to}`, tells whether the bank includes that bound.
    let second = SignedDuration::from_secs(1);
    let at_from = StatementQuery::since(row.time)
        .to(row.time + second)
        .limit(500);
    let rows_from = client.statement(iban, &at_from).await.unwrap();
    assert!(
        rows_from.iter().any(|r| r.id == row.id),
        "the bank leaves out an operation at {{from}}"
    );
    let at_to = StatementQuery::since(row.time - second)
        .to(row.time)
        .limit(500);
    let rows_to = client.statement(iban, &at_to).await.unwrap();
    assert!(
        rows_to.iter().any(|r| r.id == row.id),
        "the bank leaves out an operation at {{to}}"
    );
    let found = client
        .statement_payment(&row.id.clone().into())
        .await
        .unwrap();
    assert_eq!(found.id, row.id);
}

#[tokio::test]
#[ignore = "calls the real bank; reads MONO_BUSINESS_TOKEN"]
async fn live_salary_reads() {
    let client = client().expect(NO_TOKEN);
    client.salary_registry_types().await.unwrap();
    client.salary_contacts(Page::new(1, 0)).await.unwrap();
}
