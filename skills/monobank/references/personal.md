# Personal API and public endpoints (`monobank::personal`)

Everything here is in the module `monobank::personal` (feature `personal`, on by default) of the one
crate `monobank`. Items shared with the other APIs are at the root: `monobank::{Error, Result, Money,
Currency, Mcc, IntervalLimiter, RetryPolicy, Secret}`. The module also has `Timestamp`
(`jiff::Timestamp`). Examples are in `crates/monobank/examples/`.

| Task | Client | Call |
|---|---|---|
| Exchange rates (no token) | `PublicClient` | `rates()`, then `Rates::convert` |
| The bank's public key (no token) | `PublicClient` | `server_key()` |
| A public jar (no token, unofficial) | `jar::JarClient` | `by_short_id()` once, then `by_long_id()` |
| Name, accounts, jars (token) | `Client` | `client_info()` |
| Up to 31 days, one call (token) | `Client` | `statement()` |
| Any period, newest first (token) | `Client` | `statement_stream()` |
| Where the bank pushes events (token) | `Client` | `set_webhook()`, `delete_webhook()` to turn it off |

A token comes from <https://api.monobank.ua/> and reads only its owner's accounts. Read it from
the environment (`MONO_TOKEN`), never from the source.

## Rates

The bank updates the table at most once in 5 minutes and answers frequent calls with 429 (the
limit is 1 request per minute per IP, corporate spec v261113), so keep
the `Rates` for 5 minutes and put a limiter on the client. The cache below refreshes in one
background task, readers never wait for the bank, and a failed refresh keeps the old rates
(each snapshot records when it was fetched, so a reader can refuse rates that are too old).

<!-- example: monobank/rates#cache -->
```rust
/// Rates and the moment they were fetched.
struct Snapshot {
    fetched_at: Instant,
    rates: Rates,
}

impl Snapshot {
    fn new(rates: Rates) -> Arc<Self> {
        Arc::new(Self {
            fetched_at: Instant::now(),
            rates,
        })
    }

    /// How old the rates are. Much more than `REFRESH_EVERY` means refreshes are failing.
    fn age(&self) -> Duration {
        self.fetched_at.elapsed()
    }
}

/// The bank's rates for the whole program. One background task asks the bank every
/// 5 minutes; readers take the latest copy and never wait for the bank, so a slow bank
/// or a failed refresh costs them nothing.
struct RateCache {
    latest: watch::Receiver<Arc<Snapshot>>,
}

impl RateCache {
    /// The bank updates its table at most once in 5 minutes.
    const REFRESH_EVERY: Duration = Duration::from_secs(5 * 60);

    /// Fetches once, so that a bad network or a blocked address fails here, at start-up,
    /// then keeps the rates fresh until the cache is dropped.
    async fn start(client: PublicClient) -> monobank::Result<Self> {
        let (publish, latest) = watch::channel(Snapshot::new(client.rates().await?));
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    () = tokio::time::sleep(Self::REFRESH_EVERY) => {}
                    () = publish.closed() => return, // every reader is gone
                }
                match client.rates().await {
                    Ok(rates) => {
                        publish.send_replace(Snapshot::new(rates));
                    }
                    // Keep serving the previous rates; `age()` tells readers how old they are.
                    Err(error) => eprintln!("rates refresh failed, keeping the old ones: {error}"),
                }
            }
        });
        Ok(Self { latest })
    }

    fn latest(&self) -> Arc<Snapshot> {
        Arc::clone(&self.latest.borrow())
    }
}
```

Most currencies are quoted against the hryvnia: ask for `pair(Currency::USD, Currency::UAH)`.
`rate_buy`, `rate_sell`, `rate_cross` are the only floats in the SDK; do not compute with them.

<!-- example: monobank/rates#convert -->
```rust
// An amount is a `Money`, an integer of minor units: this is 100.00 US dollars.
// Selling dollars, the bank pays its buy rate. A pair without a row of its own, such
// as EUR to PLN, goes through the hryvnia and is rounded once, at the end.
let hundred = Money::new(10_000, Currency::USD);
let converted = rates.convert(hundred, Currency::UAH)?;
println!("{hundred} = {converted}");
```

`Rates::convert` takes the buy rate from A to B and the sell rate from B to A, falls back to the
cross rate, goes through the hryvnia when there is no direct pair, and rounds once at the end.
`ConvertError::NoRate` means the table has no usable rate, `ConvertError::NegativeRate` that the
bank's row is wrong. `Rate::date` is an `Option`.

## Jars (unofficial endpoints)

Not in the bank's specs; they can change. The share link `https://send.monobank.ua/jar/<id>`
holds the short id; `by_short_id` (tight limits) returns `JarPage::long_jar_id`. Look it up once
and keep it, then poll `by_long_id`. An unknown long id answers HTTP 400 `invalid alias`, not 404;
`send.monobank.ua` can send an error with HTTP 200 (the SDK reports it as an `ApiError`).
The link of a person looks the same; `by_short_id` then ends with `Error::MissingData`.
Never show `owner_name` or `owner_icon` without the owner's consent.

<!-- example: monobank/jar_progress#resolve -->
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

<!-- example: monobank/jar_progress#progress -->
```rust
// As often as your cache expires (every minute or two), not once per visitor.
match client.by_long_id(&long_id).await {
    Ok(jar) => {
        // `None`: the answer has no balance or no currency, which is not zero.
        let amount = jar.amount().ok_or("the bank did not send the balance")?;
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

## Payments into a jar (order code in the comment)

For fundraising, such as tickets to a charity event (a ticket for a donation); goods and
services need acquiring. Selling goods or services through payments to a jar is not an
official use, is regulated by the NBU, and should not be done. The whole pattern, with tests,
is `crates/monobank/examples/jar_payments.rs`.

- Per order, a random code of 8 characters from `abcdefghijkmnpqrstuvwxyz23456789`: lowercase
  and without lookalikes, because the payer may retype it, and the match ignores case
  (`JarPayLink` itself keeps capitals; it encodes every byte as `%XX`). Never a counting
  order number.
- The link: `ShortJarId::pay_link().amount(price).comment(code).to_url()?` (UAH only; the page
  ignores an amount outside 10 to 29 999 UAH; `to_url` refuses a comment over 160 UTF-16 units).
- Top-ups come from the signed webhook (`webhook::Receiver` with `ReceiverBuilder::accounts`
  set to the jar, served at `/webhooks/monobank/personal/<secret>`) or from `Client::statement` with
  `AccountId::from(jar.id)` (one call per 60 s). Find the jar in `ClientInfo::jars` by `send_id`;
  refuse a jar whose `currency_code` is not UAH.
- The payer can edit the amount and the comment: check the account, `amount > 0`, the code in
  `StatementItem::comment` ignoring case (a whole word), the time before the amount (a late
  top-up never counts), and one top-up against the price: never add parts up to confirm.
  Count each `StatementItem::id` once, only after it was counted, and mark the order paid in
  the same atomic step (in SQL: `INSERT ... ON CONFLICT (statement_item_id) DO NOTHING`, then
  an `UPDATE` only of an open unpaid order; answer a duplicate webhook 200). Late, partial
  and second payments go to a person; never drop them.

## Client info

One call per 60 s: keep the answer. Pick accounts by what you know (`accounts_by_currency`,
`account_by_iban`, `account`), not by position. Amounts are minor units; the methods
`balance()` and `credit_limit()` give `Option<Money>`. Only ids are certain: any other field
the bank leaves out or garbles is `None`, never a zero (a text or a list of cards is empty).

<!-- example: monobank/client_info#read -->
```rust
// The bank allows one call per 60 seconds: keep `info` instead of asking again.
let info = client.client_info().await?;
for account in &info.accounts {
    // `None`: the bank left the balance or the currency out, which is not zero.
    match account.balance() {
        Some(balance) => println!("{:?}: {balance}", account.account_type),
        None => println!("{:?}: balance unknown", account.account_type),
    }
}
println!("{} jars", info.jars.len());
```

## Statements

Limits: one call per 60 s, per token (monobank's support, 2026-12-23; not enforced in a live
check on 2026-12-24, neither per token nor per account); at most 31 days and 1 hour
per call; at most 500 rows per answer, newest first, older rows dropped without a word.
`statement_stream(&account.id, from, to)` handles windows, full answers, duplicates and pacing
(60 s between its own calls); a year takes 12 calls or more. `Error::Row` is one row that
cannot be read: the stream goes on, but the statement is not complete. Any other error is the
last item; `Error::PageOverflow` means 500 or more rows in one second, so some may be missing.

`StatementItem` money: `operation_amount()` is in `currency_code` (the operation's currency;
the spec is wrong); `amount_in(account_currency)` and `balance_in(..)` are in the account's.
A row always has `id`, `time`, `amount` and `currency_code`; `mcc`, `hold`, `balance`,
`operation_amount` and the rest are `Option`.
`description`, `comment`, `counter_name`, `counter_iban` are personal data.

<!-- example: monobank/statements#client -->
```rust
// The spec allows one statement call per minute (per token, says monobank's
// support). With this limiter the client's statements, whatever the account, wait
// their turn instead of failing with HTTP 429, and `client_info` has its own minute.
// The statement stream also waits a minute between its own calls.
let client = Client::builder(std::env::var("MONO_TOKEN")?)
    .rate_limiter(IntervalLimiter::per_key(Duration::from_secs(60)))
    .build()?;
```

<!-- example: monobank/statements#stream -->
```rust
// Any period works: the stream cuts it into windows of at most 31 days, newest
// first, and asks again when a window holds more than the 500 rows one answer has.
let from = Timestamp::now() - Duration::from_secs(30 * 24 * 3600);
let rows = client.statement_stream(&account.id, from, None);
let mut rows = std::pin::pin!(rows);

let mut spent: HashMap<_, Money> = HashMap::new();
let mut complete = true;
loop {
    match rows.try_next().await {
        Ok(Some(row)) => {
            // Negative is money out. `amount` is in the account's currency, which
            // the row does not name: a hryvnia one here.
            if row.amount < 0 {
                let total = spent
                    .entry(row.mcc.map_or(Category::Unknown, Mcc::category))
                    .or_insert_with(|| Money::new(0, Currency::UAH));
                *total = total.checked_add(row.amount_in(Currency::UAH))?;
            }
        }
        Ok(None) => break,
        // One row cannot be read; the others still come.
        Err(Error::Row(row)) => {
            println!("a row is missing: {row}");
            complete = false;
        }
        // 500 or more rows in one second: the bank has no way to page past them, so
        // some rows of that second may be missing. Everything before was fine.
        Err(Error::PageOverflow(overflow)) => {
            println!("some rows at {} may be missing", overflow.at());
            complete = false;
            break;
        }
        Err(error) => return Err(error.into()),
    }
}
```

## Webhook setup

`set_webhook(url)`: the URL must be `https` (plain `http` only to this machine). The spec
describes a `GET` that must answer 200 first; monobank's support said on 2026-12-23 that none is
sent (answering `GET` 200 is harmless). Then a `POST` per transaction must be answered 200 within
5 s; it retries after 60 s and 600 s and then turns the webhook off (call `set_webhook` again).
A 200 from `set_webhook` means the address is saved (monobank's support said on 2026-12-23), but developers have
seen otherwise: compare `client_info().web_hook_url` afterwards. The call is not retried. Serve the URL at a path with a secret segment
(`/webhooks/monobank/personal/<secret>`, the secret from `MONOBANK_PERSONAL_WEBHOOK_PATH_SECRET`),
not in the query. `delete_webhook()` turns the webhook off (an empty `webHookUrl`, as the spec
says); a token has one webhook, so this stops delivery for every program on the token, a relay
and its targets included. What `client_info().web_hook_url` shows afterwards is unverified.
Verifying the events you receive, and `ReceiverBuilder::accounts`: see
`webhooks.md`.
