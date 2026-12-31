//! Tickets for a charity event, paid into a jar: each buyer gets a link with the price
//! and a short code, and the order is confirmed when a top-up with that code arrives.
//! The ticket is a thank-you for a donation. Selling goods or services through payments
//! to a jar is not an official use of jars, is regulated by the NBU, and should not be
//! done: that is what acquiring is for.
//!
//! Without a public address, the program reads the jar's statement once a minute:
//!
//! ```sh
//! MONO_TOKEN=... cargo run -p monobank --example jar_payments -- \
//!     poll https://send.monobank.ua/jar/<id> 250
//! ```
//!
//! With a public `https` address that reaches port 8080 here, the bank's webhook brings
//! each top-up within seconds. The program serves it at
//! `/webhooks/monobank/personal/<secret>` and sets the webhook to that path under the
//! address given, which **replaces** the webhook address the token had, so it makes no call
//! until `MONO_ALLOW_WEBHOOK` has the value below:
//!
//! ```sh
//! export MONOBANK_PERSONAL_WEBHOOK_PATH_SECRET="$(openssl rand -base64 32 | tr '+/' '-_' | tr -d '=')"
//! MONO_TOKEN=... MONO_ALLOW_WEBHOOK=yes-replace-my-webhook \
//!     cargo run -p monobank --features axum --example jar_payments -- \
//!     webhook https://send.monobank.ua/jar/<id> 250 https://tickets.example.com
//! ```
//!
//! The jar must be one of the token owner's jars. The program makes one order, prints
//! its link and waits until the order is paid or 30 minutes pass. Payers' names and
//! comments are never printed.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use monobank::personal::jar::ShortJarId;
use monobank::personal::{
    AccountId, Client, ClientInfo, Jar, StatementItem, StatementItemId, Timestamp,
};
use monobank::types::MoneyError;
use monobank::{Currency, IntervalLimiter, Money};

// region: code
/// Lowercase and without lookalikes (no 0, o, 1 or l): a payer who retypes the code
/// cannot mix them up, and the match ignores case anyway.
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
    /// The on-time top-ups with this order's code, added up, for the person who looks
    /// at a partial payment. It never confirms the order by itself.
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
    /// One top-up of at least the price, on time. Send the ticket.
    Paid { code: String },
    /// Less than the price, on time. A person decides: the payer may have changed the
    /// amount, or paid in parts. `received` is every on-time top-up with the code.
    Partial { code: String, received: Money },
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
        if state.seen.contains(&item.id) {
            return Ok(Outcome::Seen);
        }
        let outcome = count(&mut state.by_code, item, currency)?;
        // Only after it is counted: a top-up that failed above is not lost, it is
        // counted when the webhook or the statement brings it again.
        state.seen.insert(item.id.clone());
        Ok(outcome)
    }
}

fn count(
    orders: &mut HashMap<String, Order>,
    item: &StatementItem,
    currency: Currency,
) -> Result<Outcome, MoneyError> {
    if item.amount <= 0 {
        return Ok(Outcome::NoOrder);
    }
    // The payer may retype the code in capitals and add a name: "Taras K7QF3M9T".
    let Some(code) = item
        .comment
        .as_deref()
        .and_then(|comment| code_in(comment, orders))
    else {
        return Ok(Outcome::NoOrder);
    };
    let Some(order) = orders.get_mut(&code) else {
        return Ok(Outcome::NoOrder);
    };
    if order.paid {
        return Ok(Outcome::Extra { code });
    }
    // The time before the amount: a late top-up never counts toward the price,
    // whichever order the top-ups arrive in.
    if item.time > order.expires {
        return Ok(Outcome::Late { code });
    }
    let amount = item.amount_in(currency);
    // Fails on a currency other than the price's, before anything changes.
    order.received = order.received.checked_add(amount)?;
    // Only one top-up of the whole price confirms. Parts that add up go to a person:
    // the payer can change the amount on the jar's page, so a sum is not proof.
    if amount.minor() < order.price.minor() {
        let received = order.received;
        return Ok(Outcome::Partial { code, received });
    }
    order.paid = true;
    Ok(Outcome::Paid { code })
}

/// The first word of the comment that is an order's code, in any case. A code inside a
/// longer word does not count.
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
fn own_jar<'a>(info: &'a ClientInfo, link: &ShortJarId) -> Result<&'a Jar, &'static str> {
    let jar = info
        .jars
        .iter()
        .find(|jar| {
            // `sendId` of a jar is `jar/<short id>`, the end of its share link.
            jar.send_id
                .as_ref()
                .and_then(|send| ShortJarId::from_link(&format!("https://send.monobank.ua/{send}")))
                .as_ref()
                == Some(link)
        })
        .ok_or("the link is not one of this token's jars")?;
    // The link fills in hryvnias only, and the prices are in hryvnias.
    if jar.currency_code != Some(Currency::UAH) {
        return Err("the jar is not in hryvnias");
    }
    Ok(jar)
}
// endregion

fn report(outcome: &Outcome) {
    // Codes and amounts only: the comment and the description hold the payer's name.
    match outcome {
        Outcome::Seen | Outcome::NoOrder => {}
        Outcome::Paid { code } => println!("{code}: paid, send the ticket"),
        Outcome::Partial { code, received } => {
            println!("{code}: {received} so far, less than the price, check by hand");
        }
        Outcome::Late { code } => println!("{code}: paid after it expired, check by hand"),
        Outcome::Extra { code } => println!("{code}: paid again, check by hand"),
    }
}

// region: poll
/// Reads the jar's statement until the order is paid, and once more after it expires.
/// Each call asks for everything since `from`, so rows come again: `record` counts
/// each id once.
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
    loop {
        // A read that starts after the deadline sees every on-time top-up.
        let last = Timestamp::now() > expires;
        // The limiter makes this call wait for its minute (one statement call per
        // token per 60 s). One answer holds at most 500 rows: for a busy jar or a
        // longer period, use `statement_stream`.
        for item in client.statement(&account, from, None).await? {
            report(&orders.record(&item, Currency::UAH)?);
        }
        if last || orders.is_paid(code) {
            return Ok(());
        }
    }
}
// endregion

/// The variable that says the token's webhook may be replaced, and the one value that does.
const CONSENT_VAR: &str = "MONO_ALLOW_WEBHOOK";
const CONSENT: &str = "yes-replace-my-webhook";

/// The token. The webhook mode changes something at the bank, so it needs the agreement of
/// the person running the program first. The error is what to tell them.
fn token_for(mode: &str, var: impl Fn(&str) -> Option<String>) -> Result<String, String> {
    if mode == "webhook" && var(CONSENT_VAR).as_deref() != Some(CONSENT) {
        return Err(format!(
            "The webhook mode replaces the webhook address of MONO_TOKEN: whatever got the \
             token's events before gets them no more. To go on, set {CONSENT_VAR}={CONSENT} \
             and run it again."
        ));
    }
    var("MONO_TOKEN").ok_or_else(|| "set MONO_TOKEN".into())
}

#[cfg(feature = "axum")]
mod webhook {
    use std::sync::Arc;

    use monobank::Currency;
    use monobank::personal::AccountId;
    use monobank::personal::webhook::{Receiver, WebhookEvent};
    use monobank::types::MoneyError;

    use super::{Orders, report};

    // region: webhook
    /// The path of the webhook: a secret segment from config, so that only the bank
    /// knows the full address. At least 32 characters of `A-Z a-z 0-9 - _`.
    pub(crate) fn path(secret: &str) -> Result<String, &'static str> {
        let allowed = |c: char| c.is_ascii_alphanumeric() || c == '-' || c == '_';
        if secret.len() < 32 || !secret.chars().all(allowed) {
            return Err("MONOBANK_PERSONAL_WEBHOOK_PATH_SECRET: 32 or more of A-Z a-z 0-9 - _");
        }
        Ok(format!("/webhooks/monobank/personal/{secret}"))
    }

    /// The bank's webhook at `path`. The receiver checks the bank's signature on every
    /// event, and hands the handler only the jar's events: the token's other accounts
    /// and jars send theirs here too, and are answered 200 and set aside.
    pub(crate) fn router(
        path: &str,
        orders: Arc<Orders>,
        jar: AccountId,
        currency: Currency,
    ) -> monobank::Result<axum::Router> {
        let receiver = Receiver::builder().accounts([jar]).build()?;
        let webhook = receiver.into_router(move |event: WebhookEvent| {
            let orders = Arc::clone(&orders);
            async move {
                if let Some(event) = event.as_statement_item() {
                    report(&orders.record(&event.statement_item, currency)?);
                }
                Ok::<_, MoneyError>(())
            }
        });
        // Without a trailing slash.
        Ok(axum::Router::new().nest(path, webhook))
    }
    // endregion
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let usage = "usage: jar_payments poll|webhook <jar link> <price in UAH> [public https address]";
    let (mode, link, price) = match args.as_slice() {
        [mode, link, price, ..] => (mode.as_str(), link.as_str(), price.as_str()),
        _ => return Err(usage.into()),
    };
    let token = token_for(mode, |name| std::env::var(name).ok())?;

    // region: link
    let price = Money::parse_major(price, Currency::UAH)?;
    if !(MIN_PRICE..=MAX_PRICE).contains(&price.minor()) {
        return Err("the jar's page takes 10 to 29 999 UAH".into());
    }
    let short = ShortJarId::from_link(link).ok_or("not a monobank jar link")?;

    let code = new_code()?;
    let expires = Timestamp::now() + Duration::from_secs(30 * 60);
    // Shared with the webhook server in the webhook mode.
    let orders = Arc::new(Orders::default());
    orders.add(&code, price, expires);

    // The code is the whole comment: short, and the payer sees it first.
    let pay = short
        .pay_link()
        .amount(price)
        .comment(code.as_str())
        .to_url()?;
    println!("order {code}: pay {price} at {pay}");
    // endregion

    let client = Client::builder(token)
        .rate_limiter(IntervalLimiter::per_key(Duration::from_secs(60)))
        .build()?;
    let info = client.client_info().await?;
    let jar = own_jar(&info, &short)?;

    match mode {
        "poll" => poll(&client, jar, &orders, &code, expires).await?,
        #[cfg(feature = "axum")]
        "webhook" => {
            let address = args.get(3).ok_or(usage)?.trim_end_matches('/');
            let path = webhook::path(&std::env::var("MONOBANK_PERSONAL_WEBHOOK_PATH_SECRET")?)?;
            let url = format!("{address}{path}");
            let account = AccountId::from(jar.id.clone());
            let app = webhook::router(&path, Arc::clone(&orders), account, Currency::UAH)?;
            // Listening before the webhook is set: the spec describes a GET to the
            // address first (monobank's support said on 2026-12-23 that none is sent),
            // and events may start right after.
            let listener = tokio::net::TcpListener::bind("0.0.0.0:8080").await?;
            let server = tokio::spawn(async move { axum::serve(listener, app).await });
            client.set_webhook(&url).await?;
            while !orders.is_paid(&code) && Timestamp::now() <= expires {
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
            server.abort();
        }
        #[cfg(not(feature = "axum"))]
        "webhook" => return Err("the webhook mode needs `--features axum`".into()),
        _ => return Err(usage.into()),
    }
    if !orders.is_paid(&code) {
        println!("{code}: expired unpaid; a payment after this is late, check it by hand");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const CODE: &str = "k7qf3m9t";

    fn top_up(id: &str, amount: i64, comment: &str, time: Timestamp) -> StatementItem {
        serde_json::from_value(serde_json::json!({
            "id": id, "time": time.as_second(), "description": "", "mcc": 4829,
            "originalMcc": 4829, "hold": false, "amount": amount, "operationAmount": amount,
            "currencyCode": 980, "commissionRate": 0, "cashbackAmount": 0, "balance": 0,
            "comment": comment,
        }))
        .unwrap()
    }

    fn orders(price: i64, expires: Timestamp) -> Orders {
        let orders = Orders::default();
        orders.add(CODE, Money::new(price, Currency::UAH), expires);
        orders
    }

    fn uah(minor: i64) -> Money {
        Money::new(minor, Currency::UAH)
    }

    #[test]
    fn the_webhook_mode_needs_the_exact_value_and_poll_none() {
        let token = |mode: &str, consent: Option<&str>| {
            token_for(mode, |name| match name {
                CONSENT_VAR => consent.map(str::to_owned),
                "MONO_TOKEN" if mode == "poll" || consent == Some(CONSENT) => Some("t".into()),
                name => panic!("{name} was read"),
            })
        };
        assert_eq!(token("poll", None).unwrap(), "t");
        assert_eq!(
            token("webhook", Some("yes-replace-my-webhook")).unwrap(),
            "t"
        );
        for other in [None, Some(""), Some("yes"), Some("yes-replace-my-webhook ")] {
            let told = token("webhook", other).unwrap_err();
            assert!(
                told.contains("MONO_ALLOW_WEBHOOK=yes-replace-my-webhook"),
                "{told}"
            );
        }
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
        let orders = orders(25_000, now + Duration::from_secs(60));
        let item = top_up("a", 25_000, "Taras K7QF3M9T", now);
        let paid = orders.record(&item, Currency::UAH).unwrap();
        assert!(matches!(paid, Outcome::Paid { .. }));
        assert!(orders.is_paid(CODE));
        let again = orders.record(&item, Currency::UAH).unwrap();
        assert!(matches!(again, Outcome::Seen));
        let second = orders
            .record(&top_up("b", 25_000, CODE, now), Currency::UAH)
            .unwrap();
        assert!(matches!(second, Outcome::Extra { .. }));
    }

    #[test]
    fn parts_that_add_up_go_to_a_person() {
        let now = Timestamp::now();
        let orders = orders(25_000, now + Duration::from_secs(60));
        let first = orders
            .record(&top_up("a", 10_000, CODE, now), Currency::UAH)
            .unwrap();
        assert!(matches!(first, Outcome::Partial { received, .. } if received == uah(10_000)));
        let rest = orders
            .record(&top_up("b", 15_000, CODE, now), Currency::UAH)
            .unwrap();
        assert!(matches!(rest, Outcome::Partial { received, .. } if received == uah(25_000)));
        assert!(!orders.is_paid(CODE));
    }

    #[test]
    fn one_kopiyka_short_is_partial() {
        let now = Timestamp::now();
        let orders = orders(25_000, now + Duration::from_secs(60));
        let short = orders
            .record(&top_up("a", 24_999, CODE, now), Currency::UAH)
            .unwrap();
        assert!(matches!(short, Outcome::Partial { .. }));
    }

    #[test]
    fn a_payment_at_the_deadline_is_on_time() {
        let expires = Timestamp::now();
        let orders = orders(25_000, expires);
        let paid = orders
            .record(&top_up("a", 25_000, CODE, expires), Currency::UAH)
            .unwrap();
        assert!(matches!(paid, Outcome::Paid { .. }));
    }

    #[test]
    fn a_late_part_never_completes_the_order_in_either_order() {
        // Price 250.00, deadline T: 100.00 at T - 10 s and 150.00 at T + 10 s.
        let expires = Timestamp::now();
        let on_time = top_up("a", 10_000, CODE, expires - Duration::from_secs(10));
        let late = top_up("b", 15_000, CODE, expires + Duration::from_secs(10));
        for rows in [[&on_time, &late], [&late, &on_time]] {
            let orders = orders(25_000, expires);
            for row in rows {
                let outcome = orders.record(row, Currency::UAH).unwrap();
                assert!(!matches!(outcome, Outcome::Paid { .. }), "{outcome:?}");
            }
            assert!(!orders.is_paid(CODE));
        }
    }

    #[test]
    fn late_unknown_and_outgoing_payments_are_not_confirmed() {
        let now = Timestamp::now();
        let orders = orders(25_000, now - Duration::from_secs(60));
        let late = orders
            .record(&top_up("a", 25_000, CODE, now), Currency::UAH)
            .unwrap();
        assert!(matches!(late, Outcome::Late { .. }));
        assert!(!orders.is_paid(CODE));
        let other = orders
            .record(&top_up("b", 25_000, "thanks", now), Currency::UAH)
            .unwrap();
        assert!(matches!(other, Outcome::NoOrder));
        let out = orders
            .record(&top_up("c", -25_000, CODE, now), Currency::UAH)
            .unwrap();
        assert!(matches!(out, Outcome::NoOrder));
    }

    #[test]
    fn a_code_inside_a_longer_word_does_not_count() {
        let now = Timestamp::now();
        let orders = orders(25_000, now + Duration::from_secs(60));
        let outcome = orders
            .record(&top_up("a", 25_000, "xk7qf3m9t", now), Currency::UAH)
            .unwrap();
        assert!(matches!(outcome, Outcome::NoOrder));
    }

    #[test]
    fn a_failed_top_up_is_counted_when_it_comes_again() {
        let now = Timestamp::now();
        let orders = orders(25_000, now + Duration::from_secs(60));
        let item = top_up("a", 25_000, CODE, now);
        // A dollar amount cannot be added to a price in hryvnias.
        assert!(orders.record(&item, Currency::USD).is_err());
        let again = orders.record(&item, Currency::UAH).unwrap();
        assert!(matches!(again, Outcome::Paid { .. }));
    }

    fn client_info(currency: u16) -> ClientInfo {
        serde_json::from_value(serde_json::json!({
            "clientId": "c", "name": "n", "jars": [
                {"id": "other", "sendId": "jar/2AbCdEfGh", "title": "", "description": "",
                 "currencyCode": 980, "balance": 0},
                {"id": "mine", "sendId": "jar/9WcXyZaBc", "title": "", "description": "",
                 "currencyCode": currency, "balance": 0},
            ],
        }))
        .unwrap()
    }

    #[test]
    fn the_jar_is_found_by_its_link_and_must_be_in_hryvnias() {
        let link = ShortJarId::from_link("https://send.monobank.ua/jar/9WcXyZaBc").unwrap();
        let info = client_info(980);
        assert_eq!(own_jar(&info, &link).unwrap().id.as_str(), "mine");
        let elsewhere = ShortJarId::from_link("https://send.monobank.ua/jar/5ZzZzZzZz").unwrap();
        assert!(own_jar(&info, &elsewhere).is_err());
        assert!(own_jar(&client_info(840), &link).is_err());
    }

    #[cfg(feature = "axum")]
    mod webhook {
        use std::sync::Arc;

        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        use super::super::webhook::{path, router};
        use super::*;

        const SECRET: &str = "kV2x9Qm4Tz7Lp0Rs8Wn3Yb6Hc1Jd5Fg-";

        fn event(account: &str) -> String {
            let item = serde_json::to_value(top_up("a", 25_000, CODE, Timestamp::now())).unwrap();
            serde_json::json!({
                "type": "StatementItem",
                "data": {"account": account, "statementItem": item},
            })
            .to_string()
        }

        #[test]
        fn the_path_needs_a_long_secret_of_safe_characters() {
            assert_eq!(
                path(SECRET).unwrap(),
                format!("/webhooks/monobank/personal/{SECRET}")
            );
            assert!(path("short").is_err());
            assert!(path(&format!("{SECRET}/x")).is_err());
            assert!(path(&format!("{SECRET}?x")).is_err());
        }

        /// POSTs `body`, unsigned, to `path` of `app`, and returns the answer's status
        /// line.
        async fn post(app: axum::Router, path: &str, body: &str) -> String {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let address = listener.local_addr().unwrap();
            let server = tokio::spawn(async move { axum::serve(listener, app).await });
            let request = format!(
                "POST {path} HTTP/1.1\r\nHost: localhost\r\n\
                 Content-Type: application/json\r\nContent-Length: {}\r\n\
                 Connection: close\r\n\r\n{body}",
                body.len()
            );
            let mut stream = tokio::net::TcpStream::connect(address).await.unwrap();
            stream.write_all(request.as_bytes()).await.unwrap();
            let mut answer = String::new();
            stream.read_to_string(&mut answer).await.unwrap();
            server.abort();
            answer.lines().next().unwrap_or_default().to_owned()
        }

        #[tokio::test]
        async fn an_unsigned_post_gets_401_and_counts_nothing() {
            let orders = Arc::new(orders(25_000, Timestamp::now() + Duration::from_secs(60)));
            let path = path(SECRET).unwrap();
            let app = router(
                &path,
                Arc::clone(&orders),
                AccountId::new("mine"),
                Currency::UAH,
            )
            .unwrap();
            let answer = post(app, &path, &event("mine")).await;
            assert!(answer.starts_with("HTTP/1.1 401"), "{answer}");
            assert!(!orders.is_paid(CODE));
        }

        #[tokio::test]
        async fn only_the_secret_path_is_served() {
            let orders = Arc::new(orders(25_000, Timestamp::now() + Duration::from_secs(60)));
            let path = path(SECRET).unwrap();
            let app = router(&path, orders, AccountId::new("mine"), Currency::UAH).unwrap();
            let answer = post(app, "/webhooks/monobank/personal", &event("mine")).await;
            assert!(answer.starts_with("HTTP/1.1 404"), "{answer}");
        }
    }
}
