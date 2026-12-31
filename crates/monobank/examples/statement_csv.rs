//! Exports a statement to CSV: one row per transaction, on stdout.
//!
//! ```sh
//! MONO_TOKEN=... cargo run -p monobank --example statement_csv > statement.csv
//! MONO_TOKEN=... cargo run -p monobank --example statement_csv -- 90 > statement.csv
//! MONO_TOKEN=... cargo run -p monobank --example statement_csv -- 90 <account id> > statement.csv
//! ```
//!
//! The arguments are the number of days back from now (30 by default, at most 3650) and
//! the id of an account from `client_info`; without one, the first hryvnia account of
//! the token. The columns are the time (UTC), the description, the merchant category,
//! the amount and the balance as plain numbers, and the currency of the account.
//!
//! The descriptions on stdout are the point of an export, and they hold names. Nothing
//! else leaves the program: stderr carries counts and timing only, and neither the token
//! nor an account id is written anywhere.
//!
//! The pieces between `// region: name` and `// endregion` are shown on the
//! documentation site (the statements guide).

use std::error::Error;
use std::io::{self, BufWriter, Write};
use std::process::ExitCode;
use std::time::{Duration, Instant};

use futures_util::TryStreamExt;
use monobank::personal::{AccountId, Client, StatementItem, Timestamp};
use monobank::types::{Category, Mcc};
use monobank::{Currency, Money};

/// The most days back the example takes: it has to wait a minute for every 31 of them.
const MAX_DAYS: u32 = 3650;
/// The longest period the bank answers in one call; a longer one is cut into windows.
const WINDOW_DAYS: u32 = 31;

// region: csv
/// One CSV field as RFC 4180 writes it: in quotes when it holds a comma, a quote or a
/// line break, with each quote doubled. Descriptions hold all three.
fn field(text: &str) -> String {
    if text.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", text.replace('"', "\"\""))
    } else {
        text.to_owned()
    }
}

/// A field with text that other people wrote (a merchant's name, a payer's note). A
/// spreadsheet runs a cell that starts with `=`, `+`, `-` or `@` as a formula, and may
/// skip a leading tab or carriage return to find one, so a description made to look like
/// a formula could do harm when the file is opened. A leading apostrophe makes the cell
/// plain text.
fn text_field(text: &str) -> String {
    if text.starts_with(['=', '+', '-', '@', '\t', '\r']) {
        field(&format!("'{text}"))
    } else {
        field(text)
    }
}

/// The number of an amount without its currency: `-95.00` for 9500 kopiyky. `Money`
/// writes `-95.00 UAH`, the number first, with the decimals of the currency.
fn number(money: Money) -> String {
    let text = money.to_string();
    match text.rsplit_once(' ') {
        Some((number, _currency)) => number.to_owned(),
        None => text,
    }
}

const HEADER: &str = "time,description,category,amount,balance,currency";

/// One row of the file. `amount` and `balance` of a row are in the currency of the
/// account, which the row does not name: it is given here.
fn row(item: &StatementItem, currency: Currency) -> String {
    format!(
        "{},{},{},{},{},{currency}",
        item.time,
        text_field(&item.description),
        item.mcc.map_or(Category::Unknown, Mcc::category),
        number(item.amount_in(currency)),
        // Empty when the bank left it out: not a zero.
        item.balance_in(currency).map(number).unwrap_or_default(),
    )
}
// endregion

/// Writes one line. `Ok(false)` means the reader closed the pipe (`| head`): that is its
/// choice, not a failure, so the export just stops.
fn put(out: &mut impl Write, line: &str) -> io::Result<bool> {
    match writeln!(out, "{line}") {
        Err(error) if error.kind() == io::ErrorKind::BrokenPipe => Ok(false),
        other => other.map(|()| true),
    }
}

/// The arguments: days back, and an account id if one is named.
fn arguments(args: &[String]) -> Result<(u32, Option<&str>), Box<dyn Error>> {
    let (days, account) = match args {
        [] => (None, None),
        [days] => (Some(days), None),
        [days, account] => (Some(days), Some(account.as_str())),
        _ => return Err("usage: statement_csv [DAYS [ACCOUNT_ID]]".into()),
    };
    let days = match days {
        None => 30,
        Some(text) => text
            .parse::<u32>()
            .ok()
            .filter(|days| (1..=MAX_DAYS).contains(days))
            .ok_or_else(|| format!("DAYS is a whole number from 1 to {MAX_DAYS}, not {text:?}"))?,
    };
    Ok((days, account))
}

#[tokio::main]
async fn main() -> ExitCode {
    match run().await {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("error: {error}");
            ExitCode::FAILURE
        }
    }
}

async fn run() -> Result<(), Box<dyn Error>> {
    // Arguments and the token before the network: a typo costs no request.
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (days, wanted) = arguments(&args)?;
    let token = std::env::var("MONO_TOKEN")
        .map_err(|_| "set MONO_TOKEN to your personal token (api.monobank.ua)")?;

    let client = Client::builder(token).build()?;

    let mut out = BufWriter::new(io::stdout().lock());
    let rows = export(&client, wanted, days, Timestamp::now(), &mut out).await?;
    eprintln!("{rows} rows");
    Ok(())
}

/// Writes the header and the rows of the `days` days before `now` to `out`; returns how
/// many rows. The file is flushed also when the export fails, so what was read is kept.
/// `now` is where the period ends: an argument, so the tests give a fixed time (#343).
async fn export(
    client: &Client,
    wanted: Option<&str>,
    days: u32,
    now: Timestamp,
    out: &mut impl Write,
) -> Result<u64, Box<dyn Error>> {
    // The account's currency tells what the amounts of its rows are in. The message
    // does not repeat the id: it is the user's, and it is not needed to find the mistake.
    let info = client.client_info().await?;
    let account = match wanted {
        Some(id) => info
            .account(&AccountId::new(id))
            .ok_or("no account with that id among the accounts of this token")?,
        None => info
            .accounts_by_currency(Currency::UAH)
            .next()
            .ok_or("this token has no hryvnia account: give an account id")?,
    };
    let currency = account
        .currency_code
        .ok_or("the bank did not send the currency of the account")?;

    let from = now
        .checked_sub(Duration::from_secs(u64::from(days) * 24 * 3600))
        .map_err(|_| "that many days back is out of range")?;
    if days > WINDOW_DAYS {
        // The stream asks for up to 31 days at a time and waits between its calls.
        let calls = days.div_ceil(WINDOW_DAYS);
        eprintln!(
            "{days} days are {calls} requests of at most {WINDOW_DAYS} days, a minute apart \
             (the bank's limit): this takes at least {} minutes",
            calls - 1
        );
    }

    let mut rows = 0_u64;
    if !put(out, HEADER)? {
        return Ok(rows);
    }
    let stream = client.statement_stream(&account.id, from, Some(now));
    let mut stream = std::pin::pin!(stream);
    let mut waited_since = Instant::now();
    let mut unread = 0_u64;
    loop {
        match stream.try_next().await {
            Ok(Some(item)) => {
                // A gap this long is the stream keeping to the bank's limit.
                let gap = waited_since.elapsed();
                if gap >= Duration::from_secs(10) {
                    eprintln!("waited {} s for the bank's next page", gap.as_secs());
                }
                if !put(out, &row(&item, currency))? {
                    return Ok(rows);
                }
                rows += 1;
                waited_since = Instant::now();
            }
            Ok(None) => break,
            // One row cannot be read; the others still come.
            Err(monobank::Error::Row(lost)) => {
                eprintln!("{lost}");
                unread += 1;
            }
            // 500 or more rows in one second: the bank cannot page past them. The file
            // is not complete, so say so and fail, rather than finish as if it were.
            Err(monobank::Error::PageOverflow(overflow)) => {
                out.flush().ok();
                return Err(format!(
                    "500 or more rows share the second {}: some rows of it may be missing, and \
                     the rows older than it were not read ({rows} rows written)",
                    overflow.at()
                )
                .into());
            }
            Err(error) => {
                out.flush().ok();
                return Err(error.into());
            }
        }
    }
    // A closed pipe is the reader's choice (see `put`).
    if let Err(error) = out.flush()
        && error.kind() != io::ErrorKind::BrokenPipe
    {
        return Err(error.into());
    }
    if unread > 0 {
        return Err(format!(
            "{unread} rows could not be read, so the file is not complete ({rows} rows written)"
        )
        .into());
    }
    Ok(rows)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(words: &[&str]) -> Vec<String> {
        words.iter().map(|word| (*word).to_owned()).collect()
    }

    fn item(description: &str, amount: i64, balance: i64) -> StatementItem {
        item_at(1_554_466_347, description, amount, balance)
    }

    fn item_at(time: i64, description: &str, amount: i64, balance: i64) -> StatementItem {
        serde_json::from_value(serde_json::json!({
            "id": format!("{time}-{amount}"), "time": time, "description": description,
            "mcc": 5411, "originalMcc": 5411, "hold": false, "amount": amount,
            "operationAmount": amount, "currencyCode": 980, "commissionRate": 0,
            "cashbackAmount": 0, "balance": balance,
        }))
        .unwrap()
    }

    #[test]
    fn a_plain_field_is_left_alone() {
        assert_eq!(field("Сільпо"), "Сільпо");
        assert_eq!(field(""), "");
    }

    #[test]
    fn commas_quotes_and_line_breaks_get_quotes() {
        assert_eq!(field("a,b"), "\"a,b\"");
        assert_eq!(field("say \"hi\""), "\"say \"\"hi\"\"\"");
        assert_eq!(field("one\ntwo"), "\"one\ntwo\"");
        assert_eq!(field("one\r\ntwo"), "\"one\r\ntwo\"");
    }

    #[test]
    fn a_description_that_looks_like_a_formula_is_text() {
        assert_eq!(text_field("=SUM(A1:A9)"), "'=SUM(A1:A9)");
        assert_eq!(text_field("+380"), "'+380");
        assert_eq!(text_field("-1"), "'-1");
        assert_eq!(text_field("@home"), "'@home");
        assert_eq!(text_field("\t=1+1"), "'\t=1+1");
        assert_eq!(text_field("\r=1+1"), "\"'\r=1+1\"");
        // The apostrophe goes in before the quoting, so both rules hold at once.
        assert_eq!(
            text_field("=HYPERLINK(\"x\",\"y\")"),
            "\"'=HYPERLINK(\"\"x\"\",\"\"y\"\")\""
        );
        assert_eq!(text_field("Сільпо = дім"), "Сільпо = дім");
    }

    #[test]
    fn a_row_has_plain_numbers_and_the_currency_of_the_account() {
        let line = row(
            &item("Покупка, \"Сільпо\"", -9_550, 1_000_000),
            Currency::UAH,
        );
        assert_eq!(
            line,
            "2019-04-05T12:12:27Z,\"Покупка, \"\"Сільпо\"\"\",Groceries,-95.50,10000.00,UAH"
        );
        // A currency with no decimals writes none.
        assert_eq!(number(Money::new(-1250, Currency::JPY)), "-1250");
    }

    #[test]
    fn the_header_names_the_columns_of_a_row() {
        let columns = HEADER.split(',').count();
        let line = row(&item("x", 1, 1), Currency::UAH);
        assert_eq!(line.split(',').count(), columns);
    }

    #[test]
    fn days_default_to_thirty_and_must_be_a_whole_number_in_range() {
        assert_eq!(arguments(&[]).unwrap(), (30, None));
        assert_eq!(arguments(&args(&["90"])).unwrap(), (90, None));
        assert_eq!(
            arguments(&args(&["7", "kKGVoZuHWzqVoZuH"])).unwrap(),
            (7, Some("kKGVoZuHWzqVoZuH"))
        );
        for bad in ["0", "-3", "3651", "1.5", "abc", ""] {
            assert!(arguments(&args(&[bad])).is_err(), "{bad:?}");
        }
        assert!(arguments(&args(&["1", "a", "b"])).is_err());
    }

    /// A local stand-in for the bank: the client info and one statement answer, with the
    /// requests it got.
    mod bank {
        use std::sync::{Arc, Mutex};

        use axum::Router;
        use axum::extract::{Path, State};
        use axum::routing::get;
        use serde_json::{Value, json};

        use super::*;

        /// An answer with a JSON body (axum's `Json` needs a feature the facade does not
        /// turn on for its examples).
        fn json(value: &Value) -> ([(&'static str, &'static str); 1], String) {
            ([("content-type", "application/json")], value.to_string())
        }

        /// The three path segments of each statement request.
        pub(super) type Calls = Arc<Mutex<Vec<(String, String, String)>>>;

        /// The tests' time: they give it to the export, and the mock's rows are an hour
        /// before it (inside any period asked for), so the results do not depend on the clock
        /// (#343).
        pub(super) const NOW: &str = "2023-11-14T22:13:20Z";

        pub(super) struct Bank {
            pub(super) client: Client,
            pub(super) calls: Calls,
            pub(super) now: Timestamp,
            pub(super) when: Timestamp,
        }

        pub(super) async fn start() -> Bank {
            let now: Timestamp = NOW.parse().unwrap();
            let when = now.checked_sub(Duration::from_secs(3600)).unwrap();
            let seconds = when.as_second();
            let calls = Calls::default();
            let app = Router::new()
                .route(
                    "/personal/client-info",
                    get(|| async {
                        json(&json!({
                            "clientId": "c", "name": "Test", "permissions": "psfj",
                            "accounts": [
                                {"id": "usd1", "balance": 5, "creditLimit": 0, "type": "white",
                                 "currencyCode": 840},
                                {"id": "uah1", "balance": 100_000, "creditLimit": 0,
                                 "type": "black", "currencyCode": 980},
                            ],
                            "jars": [],
                        }))
                    }),
                )
                .route(
                    "/personal/statement/{account}/{from}/{to}",
                    get(
                        move |State(calls): State<Calls>,
                         Path((account, from, to)): Path<(String, String, String)>| async move {
                            calls.lock().unwrap().push((account, from, to));
                            json(&Value::Array(vec![
                                serde_json::to_value(item_at(
                                    seconds,
                                    "Покупка, \"Сільпо\"",
                                    -9_550,
                                    90_450,
                                ))
                                .unwrap(),
                                serde_json::to_value(item_at(seconds, "=1+1", 10_000, 100_000))
                                    .unwrap(),
                            ]))
                        },
                    ),
                )
                .with_state(Arc::clone(&calls));
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let address = listener.local_addr().unwrap();
            tokio::spawn(async move { axum::serve(listener, app).await });
            let client = Client::builder("a-test-token")
                .base_url(format!("http://{address}"))
                .statement_pacing(Duration::ZERO)
                .build()
                .unwrap();
            Bank {
                client,
                calls,
                now,
                when,
            }
        }
    }

    #[tokio::test]
    async fn the_export_writes_a_header_and_a_row_per_transaction() {
        let bank::Bank {
            client,
            calls,
            now,
            when: time,
        } = bank::start().await;
        let mut out = Vec::new();
        let rows = export(&client, None, 30, now, &mut out).await.unwrap();
        assert_eq!(rows, 2);
        assert_eq!(
            String::from_utf8(out).unwrap(),
            format!(
                "time,description,category,amount,balance,currency\n\
                 {time},\"Покупка, \"\"Сільпо\"\"\",Groceries,-95.50,904.50,UAH\n\
                 {time},'=1+1,Groceries,100.00,1000.00,UAH\n"
            )
        );
        // The first hryvnia account was asked for, once: 30 days fit one window.
        let calls = calls.lock().unwrap();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].0, "uah1");
    }

    #[tokio::test]
    async fn a_named_account_is_exported_in_its_own_currency() {
        let bank::Bank {
            client, calls, now, ..
        } = bank::start().await;
        let mut out = Vec::new();
        export(&client, Some("usd1"), 7, now, &mut out)
            .await
            .unwrap();
        let text = String::from_utf8(out).unwrap();
        assert!(text.lines().nth(1).unwrap().ends_with(",USD"), "{text}");
        assert_eq!(calls.lock().unwrap()[0].0, "usd1");
    }

    #[tokio::test]
    async fn an_unknown_account_is_an_error_that_does_not_name_it() {
        let bank::Bank {
            client, calls, now, ..
        } = bank::start().await;
        let mut out = Vec::new();
        let error = export(&client, Some("secret-account-id"), 7, now, &mut out)
            .await
            .unwrap_err()
            .to_string();
        assert!(!error.contains("secret-account-id"), "{error}");
        assert!(out.is_empty());
        assert!(calls.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_period_of_more_than_31_days_is_asked_for_in_windows() {
        let bank::Bank {
            client, calls, now, ..
        } = bank::start().await;
        let mut out = Vec::new();
        export(&client, None, 70, now, &mut out).await.unwrap();
        // 70 days are three windows (31, 31 and 8 days), newest first.
        assert_eq!(calls.lock().unwrap().len(), 3);
    }

    /// The period is in whole seconds, truncated: the end is never past `now` (#343).
    #[tokio::test]
    async fn the_period_ends_at_the_time_given_even_at_the_edge_of_a_second() {
        let bank::Bank { client, calls, .. } = bank::start().await;
        // 2023-11-14T22:13:20Z and the last nanosecond before the next second.
        let now = Timestamp::new(1_700_000_000, 999_999_999).unwrap();
        export(&client, None, 30, now, &mut Vec::new())
            .await
            .unwrap();
        let calls = calls.lock().unwrap();
        // 30 days are 2 592 000 s before it.
        assert_eq!(
            calls.as_slice(),
            [(
                "uah1".to_owned(),
                "1697408000".to_owned(),
                "1700000000".to_owned()
            )]
        );
    }
}
