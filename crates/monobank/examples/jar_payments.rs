//! Tickets for a charity event, paid into a jar: each buyer gets a link with the price
//! and a short code, and the order is confirmed when a top-up with that code arrives.
//!
//! Without a public address, the program reads the jar's statement once a minute:
//!
//! ```sh
//! MONO_TOKEN=... cargo run -p monobank --example jar_payments -- \
//!     poll https://send.monobank.ua/jar/<id> 250
//! ```
//!
//! With a public `https` address that reaches port 8080 here, the bank's webhook brings
//! each top-up within seconds. This replaces the webhook address the token had:
//!
//! ```sh
//! MONO_TOKEN=... cargo run -p monobank --features axum --example jar_payments -- \
//!     webhook https://send.monobank.ua/jar/<id> 250 https://tickets.example.com/monobank/webhook
//! ```
//!
//! The jar must be one of the token owner's jars. The program makes one order, prints
//! its link and waits until the order is paid or 30 minutes pass. Payers' names and
//! comments are never printed.

use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use monobank::personal::jar::ShortJarId;
use monobank::personal::{
    AccountId, Client, ClientInfo, Jar, StatementItem, StatementItemId, Timestamp,
};
use monobank::types::MoneyError;
use monobank::{Currency, IntervalLimiter, Money};

// region: code
/// Lowercase, because the jar's page lowercases the whole link. No `0`, `o`, `1` or `l`:
/// a payer who types the code by hand cannot mix them up.
const ALPHABET: &str = "abcdefghijkmnpqrstuvwxyz23456789";

/// A random code of 8 characters (40 bits) for one order. Not an order number that
/// counts up: that one is easy to guess, and `7` is inside `17`.
fn new_code() -> Result<String, getrandom::Error> {
    let mut bytes = [0u8; 8];
    getrandom::fill(&mut bytes)?;
    // 256 is a multiple of 32, so every character is equally likely.
    Ok(bytes
        .iter()
        .filter_map(|byte| ALPHABET.chars().nth(usize::from(byte % 32)))
        .collect())
}
// endregion

// region: orders
/// The jar's page leaves the amount empty outside 10 to 29 999 UAH (`minAmount` and
/// `maxAmount` in kopiyky in the page's data, 2026-12-17).
const MIN_PRICE: i64 = 1_000;
const MAX_PRICE: i64 = 2_999_900;

struct Order {
    price: Money,
    /// What the payer sees as the deadline. A payment after it is still recorded.
    expires: Timestamp,
    /// Every top-up with this order's code, added up.
    received: Money,
    paid: bool,
}

/// What one top-up of the jar means for the orders.
#[derive(Debug)]
enum Outcome {
    /// Counted before: the webhook and the statement can both bring it, and the bank
    /// delivers a webhook again if your answer was late.
    Seen,
    /// Money out of the jar, or a top-up without a known code: a donation.
    NoOrder,
    /// The order is paid in full now. Send the ticket.
    Paid { code: String },
    /// Less than the price so far. A second top-up with the same code adds up.
    Partial { code: String, missing: Money },
    /// Paid after the order expired. A person decides: confirm it if seats are left,
    /// or return the money by hand (a jar cannot refund).
    Late { code: String },
    /// The order was already paid: a second payment. A person returns it, or keeps it
    /// as a donation if the payer agrees.
    Extra { code: String },
}

/// The orders and the top-ups already counted, behind one lock: checking a top-up and
/// marking the order paid is one step, so two deliveries of the same top-up at once
/// cannot both count. A database does the same in one transaction (see the guide).
#[derive(Default)]
struct Orders {
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    by_code: HashMap<String, Order>,
    /// `statementItem.id` of every top-up counted.
    seen: HashSet<StatementItemId>,
}

impl Orders {
    fn add(&self, code: &str, price: Money, expires: Timestamp) {
        let order = Order {
            price,
            expires,
            received: Money::new(0, price.currency()),
            paid: false,
        };
        self.lock().by_code.insert(code.to_owned(), order);
    }

    fn is_paid(&self, code: &str) -> bool {
        self.lock()
            .by_code
            .get(code)
            .is_some_and(|order| order.paid)
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        // A panic elsewhere while the lock was held leaves the maps whole.
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}
// endregion

// region: record
impl Orders {
    /// Counts one top-up of the jar. `currency` is the jar's: a statement row does not
    /// name the currency of its `amount`.
    fn record(&self, item: &StatementItem, currency: Currency) -> Result<Outcome, MoneyError> {
        let mut state = self.lock();
        if !state.seen.insert(item.id.clone()) {
            return Ok(Outcome::Seen);
        }
        if item.amount <= 0 {
            return Ok(Outcome::NoOrder);
        }
        // The payer may retype the code in capitals and add a name: "Taras K7QF3M9T".
        let Some(code) = item
            .comment
            .as_deref()
            .and_then(|comment| code_in(comment, &state.by_code))
        else {
            return Ok(Outcome::NoOrder);
        };
        let Some(order) = state.by_code.get_mut(&code) else {
            return Ok(Outcome::NoOrder);
        };
        if order.paid {
            return Ok(Outcome::Extra { code });
        }
        order.received = order.received.checked_add(item.amount_in(currency))?;
        if item.time > order.expires {
            return Ok(Outcome::Late { code });
        }
        if order.received.minor() < order.price.minor() {
            let missing = order.price.checked_sub(order.received)?;
            return Ok(Outcome::Partial { code, missing });
        }
        order.paid = true;
        Ok(Outcome::Paid { code })
    }
}

/// The first word of the comment that is an order's code, in any case.
fn code_in(comment: &str, orders: &HashMap<String, Order>) -> Option<String> {
    comment
        .to_lowercase()
        .split(|c: char| !c.is_ascii_alphanumeric())
        .find(|word| orders.contains_key(*word))
        .map(str::to_owned)
}
// endregion

// region: jar
/// The jar behind a share link, among the token owner's jars. Its id is the account of
/// its statement and of its webhook events.
fn own_jar<'a>(info: &'a ClientInfo, link: &ShortJarId) -> Option<&'a Jar> {
    info.jars.iter().find(|jar| {
        // `sendId` of a jar is `jar/<short id>`, the end of its share link.
        jar.send_id
            .as_ref()
            .and_then(|send| ShortJarId::from_link(&format!("https://send.monobank.ua/{send}")))
            .as_ref()
            == Some(link)
    })
}
// endregion

fn report(outcome: &Outcome) {
    // Codes and amounts only: the comment and the description hold the payer's name.
    match outcome {
        Outcome::Seen | Outcome::NoOrder => {}
        Outcome::Paid { code } => println!("{code}: paid, send the ticket"),
        Outcome::Partial { code, missing } => println!("{code}: {missing} still missing"),
        Outcome::Late { code } => println!("{code}: paid after it expired, check by hand"),
        Outcome::Extra { code } => println!("{code}: paid again, check by hand"),
    }
}

// region: poll
/// Reads the jar's statement until the order is paid or expires. Each call asks for
/// everything since `from`, so rows come again: `record` counts each id once.
async fn poll(
    client: &Client,
    jar: &Jar,
    orders: &Orders,
    code: &str,
    expires: Timestamp,
) -> Result<(), Box<dyn std::error::Error>> {
    // A jar's id works as the account of a statement.
    let account = AccountId::from(jar.id.clone());
    // A little before the order, so that no top-up falls between two calls.
    let from = Timestamp::now() - Duration::from_secs(5 * 60);
    while !orders.is_paid(code) && Timestamp::now() < expires {
        // The limiter makes this call wait for its minute (one statement call per
        // account per 60 s). One answer holds at most 500 rows: for a busy jar or a
        // longer period, use `statement_stream`.
        for item in client.statement(&account, from, None).await? {
            report(&orders.record(&item, jar.currency_code)?);
        }
    }
    Ok(())
}
// endregion

#[cfg(feature = "axum")]
mod webhook {
    use std::sync::Arc;

    use monobank::Currency;
    use monobank::personal::AccountId;
    use monobank::personal::webhook::{Receiver, WebhookEvent};
    use monobank::types::MoneyError;

    use super::{Orders, report};

    // region: webhook
    /// The bank's webhook, at `/monobank/webhook`. The receiver checks the bank's
    /// signature on every event, so a stranger who learns the address cannot report a
    /// payment that did not happen.
    pub(crate) fn router(orders: Arc<Orders>, jar: AccountId, currency: Currency) -> axum::Router {
        let webhook = Receiver::new().into_router(move |event: WebhookEvent| {
            let orders = Arc::clone(&orders);
            let jar = jar.clone();
            async move {
                // The token's other accounts and jars send their events here too.
                if let Some(event) = event.as_statement_item()
                    && event.account == jar
                {
                    report(&orders.record(&event.statement_item, currency)?);
                }
                Ok::<_, MoneyError>(())
            }
        });
        // `/monobank/webhook`, without a trailing slash.
        axum::Router::new().nest("/monobank/webhook", webhook)
    }
    // endregion

    pub(crate) async fn serve(app: axum::Router) -> std::io::Result<()> {
        let listener = tokio::net::TcpListener::bind("0.0.0.0:8080").await?;
        axum::serve(listener, app).await
    }
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let usage = "usage: jar_payments poll|webhook <jar link> <price in UAH> [webhook URL]";
    let (mode, link, price) = match args.as_slice() {
        [mode, link, price, ..] => (mode.as_str(), link.as_str(), price.as_str()),
        _ => return Err(usage.into()),
    };

    // region: link
    let price = Money::parse_major(price, Currency::UAH)?;
    if !(MIN_PRICE..=MAX_PRICE).contains(&price.minor()) {
        return Err("the jar's page takes 10 to 29 999 UAH".into());
    }
    let short = ShortJarId::from_link(link).ok_or("not a monobank jar link")?;

    let code = new_code()?;
    let expires = Timestamp::now() + Duration::from_secs(30 * 60);
    let orders = Orders::default();
    orders.add(&code, price, expires);

    // The code is the whole comment: short, and the payer sees it first.
    let pay = short
        .pay_link()
        .amount(price)
        .comment(code.as_str())
        .to_url()?;
    println!("order {code}: pay {price} at {pay}");
    // endregion

    let client = Client::builder(std::env::var("MONO_TOKEN")?)
        .rate_limiter(IntervalLimiter::per_key(Duration::from_secs(60)))
        .build()?;
    let info = client.client_info().await?;
    let jar = own_jar(&info, &short).ok_or("the link is not one of this token's jars")?;

    match mode {
        "poll" => poll(&client, jar, &orders, &code, expires).await?,
        #[cfg(feature = "axum")]
        "webhook" => {
            use std::sync::Arc;
            let url = args.get(3).ok_or(usage)?;
            let orders = Arc::new(orders);
            let account = AccountId::from(jar.id.clone());
            let app = webhook::router(Arc::clone(&orders), account, jar.currency_code);
            // The server must answer before the webhook is set: the bank sends a GET to
            // the address first and sets it only if the answer is 200.
            let server = tokio::spawn(webhook::serve(app));
            client.set_webhook(url).await?;
            while !orders.is_paid(&code) && Timestamp::now() < expires {
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
            server.abort();
        }
        _ => return Err(usage.into()),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn top_up(id: &str, amount: i64, comment: &str, time: Timestamp) -> StatementItem {
        serde_json::from_value(serde_json::json!({
            "id": id, "time": time.as_second(), "description": "", "mcc": 4829,
            "originalMcc": 4829, "hold": false, "amount": amount, "operationAmount": amount,
            "currencyCode": 980, "commissionRate": 0, "cashbackAmount": 0, "balance": 0,
            "comment": comment,
        }))
        .unwrap()
    }

    fn orders(code: &str, price: i64, expires: Timestamp) -> Orders {
        let orders = Orders::default();
        orders.add(code, Money::new(price, Currency::UAH), expires);
        orders
    }

    #[test]
    fn codes_are_eight_characters_of_the_alphabet() {
        let code = new_code().unwrap();
        assert_eq!(code.len(), 8);
        assert!(code.chars().all(|c| ALPHABET.contains(c)));
    }

    #[test]
    fn a_full_payment_in_any_case_confirms_once() {
        let now = Timestamp::now();
        let orders = orders("k7qf3m9t", 25_000, now + Duration::from_secs(60));
        let item = top_up("a", 25_000, "Taras K7QF3M9T", now);
        let paid = orders.record(&item, Currency::UAH).unwrap();
        assert!(matches!(paid, Outcome::Paid { .. }));
        assert!(orders.is_paid("k7qf3m9t"));
        let again = orders.record(&item, Currency::UAH).unwrap();
        assert!(matches!(again, Outcome::Seen));
        let second = orders
            .record(&top_up("b", 25_000, "k7qf3m9t", now), Currency::UAH)
            .unwrap();
        assert!(matches!(second, Outcome::Extra { .. }));
    }

    #[test]
    fn partial_payments_add_up() {
        let now = Timestamp::now();
        let orders = orders("k7qf3m9t", 25_000, now + Duration::from_secs(60));
        let first = orders
            .record(&top_up("a", 10_000, "k7qf3m9t", now), Currency::UAH)
            .unwrap();
        assert!(
            matches!(first, Outcome::Partial { missing, .. } if missing == Money::new(15_000, Currency::UAH))
        );
        let rest = orders
            .record(&top_up("b", 15_000, "k7qf3m9t", now), Currency::UAH)
            .unwrap();
        assert!(matches!(rest, Outcome::Paid { .. }));
    }

    #[test]
    fn late_and_unknown_payments_are_not_confirmed() {
        let now = Timestamp::now();
        let orders = orders("k7qf3m9t", 25_000, now - Duration::from_secs(60));
        let late = orders
            .record(&top_up("a", 25_000, "k7qf3m9t", now), Currency::UAH)
            .unwrap();
        assert!(matches!(late, Outcome::Late { .. }));
        assert!(!orders.is_paid("k7qf3m9t"));
        let other = orders
            .record(&top_up("b", 25_000, "thanks", now), Currency::UAH)
            .unwrap();
        assert!(matches!(other, Outcome::NoOrder));
        let out = orders
            .record(&top_up("c", -25_000, "k7qf3m9t", now), Currency::UAH)
            .unwrap();
        assert!(matches!(out, Outcome::NoOrder));
    }
}
