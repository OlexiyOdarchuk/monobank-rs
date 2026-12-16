# Personal API and public endpoints (`monobank-personal`)

Everything here is in the crate `monobank-personal`. It re-exports `Money`, `Currency`, `Mcc`,
`Error`, `ApiError`, `IntervalLimiter`, `RetryPolicy`, `Secret` and `jiff::Timestamp`, so most
programs need no other SDK crate. Examples are in `crates/monobank-personal/examples/`.

| Task | Client | Call |
|---|---|---|
| Exchange rates (no token) | `PublicClient` | `rates()`, then `Rates::convert` |
| The bank's public key (no token) | `PublicClient` | `server_key()` |
| A public jar (no token, unofficial) | `jar::JarClient` | `by_short_id()` once, then `by_long_id()` |
| Name, accounts, jars (token) | `Client` | `client_info()` |
| Up to 31 days, one call (token) | `Client` | `statement()` |
| Any period, newest first (token) | `Client` | `statement_stream()` |
| Where the bank pushes events (token) | `Client` | `set_webhook()` |

A token comes from <https://api.monobank.ua/> and reads only its owner's accounts. Read it from
the environment (`MONO_TOKEN`), never from the source.

## Rates

The bank updates the table at most once in 5 minutes and answers frequent calls with 429, so keep
the `Rates` for 5 minutes and put a limiter on the client.

<!-- example: monobank-personal/rates#cache -->
```rust
/// The bank's rates, shared by the whole program: one call to the bank per 5 minutes,
/// however many readers there are.
struct RateCache {
    client: PublicClient,
    cached: Mutex<Option<(Instant, Rates)>>,
}

impl RateCache {
    /// The bank updates its table at most once in 5 minutes.
    const MAX_AGE: Duration = Duration::from_secs(5 * 60);

    fn new(client: PublicClient) -> Self {
        Self {
            client,
            cached: Mutex::new(None),
        }
    }

    async fn get(&self) -> monobank_personal::Result<Rates> {
        // Held across the call on purpose: a second reader waits for the first one's
        // answer instead of sending its own request.
        let mut cached = self.cached.lock().await;
        if let Some((fetched_at, rates)) = cached.as_ref()
            && fetched_at.elapsed() < Self::MAX_AGE
        {
            return Ok(rates.clone());
        }
        let fresh = self.client.rates().await?;
        *cached = Some((Instant::now(), fresh.clone()));
        Ok(fresh)
    }
}
```

Most currencies are quoted against the hryvnia: ask for `pair(Currency::USD, Currency::UAH)`.
`rate_buy`, `rate_sell`, `rate_cross` are the only floats in the SDK; do not compute with them.

<!-- example: monobank-personal/rates#convert -->
```rust
// 100.00 US dollars, as 10000 cents: the amount is an integer.
let dollars = Money::new(10_000, Currency::USD);
// Selling dollars: the bank pays its buy rate.
let hryvnias = rates.convert(dollars, Currency::UAH)?;
println!("{dollars} = {hryvnias}");

// No direct pair: the conversion goes through the hryvnia, rounded once at the end.
let zloty = rates.convert(Money::new(5_000, Currency::EUR), Currency::PLN)?;
println!("50.00 EUR = {zloty}");
```

`Rates::convert` takes the buy rate from A to B and the sell rate from B to A, falls back to the
cross rate, goes through the hryvnia when there is no direct pair, and rounds once at the end.
`ConvertError::NoRate` means the table has no usable rate.

## Jars (unofficial endpoints)

Not in the bank's specs; they can change. The share link `https://send.monobank.ua/jar/<id>`
holds the short id; `by_short_id` (tight limits) returns `JarPage::long_jar_id`. Look it up once
and keep it, then poll `by_long_id`. An unknown long id answers HTTP 400 `invalid alias`, not 404;
`send.monobank.ua` can send an error with HTTP 200 (the SDK reports it as an `ApiError`).
Never show `owner_name` or `owner_icon` without the owner's consent.

<!-- example: monobank-personal/jar_progress#resolve -->
```rust
/// The long id of the jar behind a share link. Call it once per link and keep the
/// result: `send.monobank.ua` has the tightest limits of the bank's hosts.
async fn long_id_of(
    client: &JarClient,
    link: &str,
) -> Result<LongJarId, Box<dyn std::error::Error>> {
    let short = ShortJarId::from_link(link).ok_or("not a monobank jar link")?;
    let page = client.by_short_id(&short).await?;
    Ok(page.long_jar_id.ok_or("the link does not lead to a jar")?)
}
```

<!-- example: monobank-personal/jar_progress#progress -->
```rust
// As often as your cache expires (every minute or two), not once per visitor.
match client.by_long_id(&long_id).await {
    Ok(jar) => {
        let amount = jar.amount();
        match jar.goal() {
            Some(goal) => {
                let percent = progress_percent(amount.minor(), goal.minor());
                println!("{}: {amount} of {goal} ({percent}%)", jar.title);
            }
            None => println!("{}: {amount}", jar.title),
        }
    }
    // Too many calls: keep showing the last value you have.
    Err(Error::Api(e)) if e.is_rate_limited() => println!("busy, try again later"),
    // The bank answers an unknown id with HTTP 400 `invalid alias`, not 404: the
    // jar was deleted, or the id is wrong. Stop polling it.
    Err(Error::Api(e)) if e.status().as_u16() == 400 => println!("no such jar"),
    Err(e) => return Err(e.into()),
}
```

## Client info

One call per 60 s: keep the answer. Pick accounts by what you know (`accounts_by_currency`,
`account_by_iban`, `account`), not by position. Amounts are minor units; the methods
`balance()` and `credit_limit()` give `Money`.

<!-- example: monobank-personal/client_info#read -->
```rust
// The bank allows one call per 60 seconds: keep `info` instead of asking again.
let info = client.client_info().await?;
for account in &info.accounts {
    println!(
        "{:?} account in {}: {}",
        account.account_type,
        account.currency_code,
        account.balance(),
    );
}
println!("{} jars", info.jars.len());
```

## Statements

Limits: one call per 60 s, per account (observed once on 2026-12-16); at most 31 days and 1 hour
per call; at most 500 rows per answer, newest first, older rows dropped without a word.
`statement_stream(&account.id, from, to)` handles windows, full answers, duplicates and pacing
(60 s between its own calls); a year takes 12 calls or more. An error is the stream's last item;
`Error::PageOverflow` means 500 or more rows in one second, so some may be missing.

`StatementItem` money: `operation_amount()` is in `currency_code` (the operation's currency;
the spec is wrong); `amount_in(account_currency)` and `balance_in(..)` are in the account's.
`description`, `comment`, `counter_name`, `counter_iban` are personal data.

<!-- example: monobank-personal/statements#client -->
```rust
// The bank allows one statement call per account per minute. With this limiter the
// client waits its turn instead of failing with HTTP 429. The statement stream also
// waits a minute between its own calls.
let client = Client::builder(std::env::var("MONO_TOKEN")?)
    .rate_limiter(IntervalLimiter::per_key(Duration::from_secs(60)))
    .build()?;
```

<!-- example: monobank-personal/statements#stream -->
```rust
// Any period works: the stream cuts it into windows of at most 31 days, newest
// first, and asks again when a window holds more than the 500 rows one answer has.
let from = Timestamp::now() - SignedDuration::from_hours(30 * 24);
let rows = client.statement_stream(&account.id, from, None);
let mut rows = std::pin::pin!(rows);

let mut spent: HashMap<_, Money> = HashMap::new();
loop {
    match rows.try_next().await {
        Ok(Some(row)) => {
            // Negative is money out. `amount` is in the account's currency, which
            // the row does not name: take it from the account.
            if row.amount < 0 {
                let total = spent
                    .entry(row.mcc.category())
                    .or_insert_with(|| Money::new(0, account.currency_code));
                *total = total.checked_add(row.amount_in(account.currency_code))?;
            }
        }
        Ok(None) => break,
        // 500 or more rows in one second: the bank has no way to page past them, so
        // some rows of that second may be missing. Everything before was fine.
        Err(Error::PageOverflow(overflow)) => {
            println!("some rows at {} may be missing", overflow.at());
            break;
        }
        Err(error) => return Err(error.into()),
    }
}
```

## Webhook setup

`set_webhook(url)`: the URL must be `https` (plain `http` only to this machine). The bank first
sends a `GET` that must answer 200, then a `POST` per transaction that must be answered 200 within
5 s; it retries after 60 s and 600 s and then turns the webhook off (call `set_webhook` again).
The call is not retried. The receiver that verifies the events is not in this release: see
`webhooks.md`.
