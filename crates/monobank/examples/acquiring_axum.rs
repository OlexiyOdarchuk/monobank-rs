//! The acquiring flow in one program, with a test token: make an invoice, receive its
//! webhook on an axum server, check it, print each status.
//!
//! The bank POSTs the webhook to an `https` address it can reach, so a program on your
//! machine needs a tunnel to port 8080 here (for example
//! `cloudflared tunnel --url http://localhost:8080`, or ngrok). Its address goes into
//! `MONOBANK_PUBLIC_URL`:
//!
//! ```sh
//! export MONOBANK_ACQUIRING_TEST_TOKEN=...          # a test token from https://api.monobank.ua/
//! export MONOBANK_PUBLIC_URL=https://example.trycloudflare.com
//! export MONOBANK_ACQUIRING_WEBHOOK_PATH_SECRET="$(openssl rand -base64 32 | tr '+/' '-_' | tr -d '=')"
//! cargo run -p monobank --features acquiring,axum --example acquiring_axum
//! ```
//!
//! The program makes one invoice of 1 UAH, prints the payment page, and waits up to 10
//! minutes for the invoice to reach a final status. Open the page and pay with any card
//! number that passes the Luhn check, such as `4444 4444 4444 4448` (see the testing
//! guide). The invoice takes no money: the token is a test token and the client is built
//! with `Mode::Test`. The program reads no other token, so a production token cannot be
//! used here by mistake.
//!
//! At the end it asks the bank for the invoice's status once more and takes the invoice
//! away if nobody paid it. Whether the bank sends webhooks for test invoices has not been
//! checked, and this invoice (no hold, no `saveCardData`) gets none when it expires, so
//! the last status can come from this question and not from a webhook.
//!
//! The pieces between `// region: name` and `// endregion` are shown on the
//! documentation site (the acquiring testing guide).

use std::convert::Infallible;
use std::error::Error;
use std::process::ExitCode;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use monobank::acquiring::invoice::{CancelStatus, Invoice, InvoiceRequest, InvoiceStatus};
use monobank::acquiring::order::MerchantPaymInfo;
use monobank::acquiring::webhook::{Receiver, WebhookEvent};
use monobank::acquiring::{Client, InvoiceId, Mode};
use monobank::{Currency, Money};
use tokio::sync::Notify;

const TOKEN_VAR: &str = "MONOBANK_ACQUIRING_TEST_TOKEN";
const URL_VAR: &str = "MONOBANK_PUBLIC_URL";
const SECRET_VAR: &str = "MONOBANK_ACQUIRING_WEBHOOK_PATH_SECRET";
/// Where the server listens. Only this machine can reach it: the tunnel does.
const LISTEN: &str = "127.0.0.1:8080";
/// How long the invoice can be paid, and how long the program waits for it.
const VALIDITY: Duration = Duration::from_secs(10 * 60);

/// What the program needs from the environment.
struct Config {
    token: String,
    /// The `https` address of the tunnel, without a trailing slash.
    public_url: String,
    /// The path of the webhook, with its secret segment.
    path: String,
}

impl Config {
    /// Reads the three variables with `var`. An error names the variable, never its
    /// value: two of them are secrets.
    fn from_vars(var: impl Fn(&str) -> Option<String>) -> Result<Self, String> {
        let token = var(TOKEN_VAR)
            .ok_or_else(|| format!("set {TOKEN_VAR} to a test token from api.monobank.ua"))?;
        let public_url = var(URL_VAR)
            .ok_or_else(|| format!("set {URL_VAR} to the https address of your tunnel"))?;
        let public_url = public_url.trim_end_matches('/');
        // The bank takes an `https` address; a path, query or space would make the
        // webhook address that this program builds wrong.
        let plain = public_url
            .strip_prefix("https://")
            .is_some_and(|host| !host.is_empty() && !host.contains(['/', '?', '#', ' ']));
        if !plain {
            return Err(format!(
                "{URL_VAR} is an https address with no path, like https://example.com"
            ));
        }
        let secret = var(SECRET_VAR).ok_or_else(|| {
            format!("set {SECRET_VAR} to 32 or more characters of A-Z a-z 0-9 - _")
        })?;
        let path = path(&secret).ok_or_else(|| {
            format!("{SECRET_VAR} must be 32 or more characters of A-Z a-z 0-9 - _")
        })?;
        Ok(Self {
            token,
            public_url: public_url.to_owned(),
            path,
        })
    }
}

// region: webhook
/// The path of the webhook: a secret segment from config, so that only the bank knows the
/// full address. At least 32 characters of `A-Z a-z 0-9 - _`.
fn path(secret: &str) -> Option<String> {
    let allowed = |c: char| c.is_ascii_alphanumeric() || c == '-' || c == '_';
    if secret.len() < 32 || !secret.chars().all(allowed) {
        return None;
    }
    Some(format!("/webhooks/monobank/acquiring/{secret}"))
}

/// The invoice this program made, to check each webhook against. The signature says that
/// the bank sent a webhook, not that it is about an invoice of this program.
struct Expected {
    id: InvoiceId,
    amount: Money,
    reference: String,
}

impl Expected {
    fn matches(&self, invoice: &Invoice) -> bool {
        invoice.invoice_id == self.id
            && invoice.amount == self.amount.minor()
            && invoice.ccy == self.amount.currency()
            && invoice.reference.as_deref() == Some(self.reference.as_str())
    }
}

/// The bank's webhook at `path`. The receiver checks the signature of every delivery
/// (a forged or unsigned one is answered 401 and never reaches the closure) and runs the
/// closure once per state of an invoice: the bank may deliver the same state again, and
/// the receiver answers that with 200 without calling it.
///
/// `done` is told when the invoice has a final status. A real shop would also keep the
/// state with the later `modified_date`, since webhooks can arrive out of order.
fn router(
    path: &str,
    client: Client,
    expected: Arc<OnceLock<Expected>>,
    done: Arc<Notify>,
) -> axum::Router {
    let webhook = Receiver::new(client).into_router(move |event: WebhookEvent| {
        let expected = Arc::clone(&expected);
        let done = Arc::clone(&done);
        async move {
            let invoice = match event {
                WebhookEvent::Invoice(invoice) => invoice,
                // Signed by the bank, and this SDK could not read it: never a payment. A
                // real shop stores `event.body()` and asks for the invoice's status.
                WebhookEvent::Unparsed(event) => {
                    println!("a webhook the SDK could not read: {}", event.reason());
                    return Ok(());
                }
                _ => return Ok(()),
            };
            if expected
                .get()
                .is_some_and(|expected| expected.matches(&invoice))
            {
                println!("invoice {}: {}", invoice.invoice_id, invoice.status);
                if invoice.status.is_terminal() {
                    done.notify_one();
                }
            } else {
                // Signed by the bank, but not ours: set it aside, and still answer 200,
                // so that the bank does not send it again.
                println!("a webhook for an invoice this program did not make: ignored");
            }
            Ok::<_, Infallible>(())
        }
    });
    // Without a trailing slash.
    axum::Router::new().nest(path, webhook)
}
// endregion

// region: again
/// An earlier attempt to have an order paid.
struct Earlier {
    /// Read just now with `invoice_status`.
    invoice: Invoice,
    /// `remove_invoice` was called before that read.
    invalidated: bool,
    /// The buyer got its `page_url`.
    buyer_has_page: bool,
}

/// Whether an order may get a new invoice: every earlier one can no longer be paid. One in
/// `created` still can, and for `failure` the bank does not say. An attempt whose answer
/// was lost has no invoice to read: check it separately, by its `reference`.
fn may_charge_again(earlier: &[Earlier]) -> bool {
    earlier.iter().all(|attempt| match attempt.invoice.status {
        InvoiceStatus::Expired => true,
        InvoiceStatus::Failure => attempt.invalidated || !attempt.buyer_has_page,
        InvoiceStatus::Created => attempt.invalidated,
        InvoiceStatus::Reversed => all_went_back(&attempt.invoice),
        // `processing`, `hold`, `success`, or a status this version does not know.
        _ => false,
    })
}

/// The finished refunds add up to the whole amount. The status alone does not say it: the
/// bank does not document whether a partial refund makes an invoice `reversed` too.
fn all_went_back(invoice: &Invoice) -> bool {
    let back = invoice
        .cancel_list
        .iter()
        .filter(|entry| entry.status == CancelStatus::Success)
        .filter(|entry| entry.ccy.is_none_or(|ccy| ccy == invoice.ccy))
        .filter_map(|entry| entry.amount)
        .fold(0_i64, i64::saturating_add);
    back >= invoice.amount
}
// endregion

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
    let config = Config::from_vars(|name| std::env::var(name).ok())?;

    // The declared mode is what keeps the SDK from the calls that go wrong on a test
    // token (split payments, receipts).
    let client = Client::builder(config.token).mode(Mode::Test).build()?;

    let expected = Arc::new(OnceLock::new());
    let done = Arc::new(Notify::new());
    let app = router(
        &config.path,
        client.clone(),
        Arc::clone(&expected),
        Arc::clone(&done),
    );
    // Listening before the invoice exists, so that no webhook can come to a closed port.
    let listener = tokio::net::TcpListener::bind(LISTEN).await?;
    let mut server = tokio::spawn(async move { axum::serve(listener, app).await });
    println!(
        "listening on {LISTEN}; the bank is told {}/webhooks/monobank/acquiring/...",
        config.public_url
    );

    // region: invoice
    let amount = Money::new(100, Currency::UAH);
    // For the demo only: a process id repeats. In a shop this is new for every attempt.
    let reference = format!("acquiring-axum-{}", std::process::id());
    let created = client
        .create_invoice(
            &InvoiceRequest::new(amount)
                .merchant_paym_info(MerchantPaymInfo::new().reference(reference.as_str()))
                // The whole address, secret segment included: the bank POSTs here at each
                // change of the invoice's status.
                .webhook_url(format!("{}{}", config.public_url, config.path))
                .validity(VALIDITY),
        )
        .await?;
    // A `created` webhook may beat this line and is set aside: fine, nobody can pay yet.
    // Set once: nothing else sets it, so the result is not needed.
    expected
        .set(Expected {
            id: created.invoice_id.clone(),
            amount,
            reference,
        })
        .ok();
    println!("payment page: {}", created.page_url);
    // endregion

    // This invoice (no hold, no `saveCardData`) gets no webhook when it expires, so the
    // wait has an end.
    // Without the server no webhook can come, so its end also ends the wait.
    let server_stopped = tokio::select! {
        waited = tokio::time::timeout(VALIDITY + Duration::from_secs(30), done.notified()) => {
            if waited.is_err() {
                println!("no final status came by webhook");
            }
            false
        }
        stopped = &mut server => {
            eprintln!("the webhook server stopped: {stopped:?}");
            true
        }
    };

    // region: status
    // The webhook is what to act on, and asking is the check. An invoice like this one (no
    // hold, no `saveCardData`) gets no `expired` webhook: only asking shows it.
    let mut invoice = client.invoice_status(&created.invoice_id).await?;
    println!("the bank says: {}", invoice.status);
    let mut invalidated = false;
    if matches!(
        invoice.status,
        InvoiceStatus::Created | InvoiceStatus::Failure
    ) {
        match client.remove_invoice(&created.invoice_id).await {
            Ok(()) => invalidated = true,
            Err(error) => println!("not removed: {error}"),
        }
        // Read again: the buyer may have paid just before.
        invoice = client.invoice_status(&created.invoice_id).await?;
        println!("removed: {invalidated}; the bank says: {}", invoice.status);
    }
    let earlier = [Earlier {
        invoice,
        invalidated,
        buyer_has_page: true,
    }];
    if may_charge_again(&earlier) {
        println!("the order may get a new invoice");
    }
    // endregion
    server.abort();
    if server_stopped {
        return Err("the webhook server stopped before the invoice had a final status".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    use super::*;

    const SECRET: &str = "kV2x9Qm4Tz7Lp0Rs8Wn3Yb6Hc1Jd5Fg-";

    fn vars<'a>(pairs: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<String> + 'a {
        let map: HashMap<_, _> = pairs.iter().copied().collect();
        move |name| map.get(name).map(|value| (*value).to_owned())
    }

    fn invoice(id: &str, amount: i64, ccy: u16, reference: Option<&str>) -> Invoice {
        serde_json::from_value(serde_json::json!({
            "invoiceId": id, "status": "success", "amount": amount, "ccy": ccy,
            "reference": reference,
        }))
        .unwrap()
    }

    fn expected() -> Expected {
        Expected {
            id: InvoiceId::new("p2_9ZgpZVsl3"),
            amount: Money::new(100, Currency::UAH),
            reference: "acquiring-axum-1".to_owned(),
        }
    }

    #[test]
    fn the_path_needs_a_long_secret_of_safe_characters() {
        assert_eq!(
            path(SECRET).unwrap(),
            format!("/webhooks/monobank/acquiring/{SECRET}")
        );
        assert!(path("short").is_none());
        assert!(path(&format!("{SECRET}/x")).is_none());
        assert!(path(&format!("{SECRET}?x")).is_none());
    }

    /// An invoice of 4200 kopiykas with refunds of (status, amount, currency).
    fn refunded(status: &str, refunds: &[(&str, Option<i64>, u16)]) -> Invoice {
        let list: Vec<_> = refunds
            .iter()
            .map(|(status, amount, ccy)| {
                serde_json::json!({
                    "status": status, "amount": amount, "ccy": ccy,
                    "createdDate": "2026-12-24T10:00:00Z", "modifiedDate": "2026-12-24T10:00:00Z",
                })
            })
            .collect();
        // `finalAmount` is optional and not relied on: here it contradicts the refunds.
        serde_json::from_value(serde_json::json!({
            "invoiceId": "p2_9ZgpZVsl3", "status": status, "amount": 4200, "ccy": 980,
            "finalAmount": 0, "cancelList": list,
        }))
        .unwrap()
    }

    #[test]
    fn a_reversed_invoice_is_closed_only_if_all_of_it_went_back() {
        let may = |refunds: &[(&str, Option<i64>, u16)]| {
            may_charge_again(&[Earlier {
                invoice: refunded("reversed", refunds),
                invalidated: true,
                buyer_has_page: false,
            }])
        };
        assert!(may(&[("success", Some(4200), 980)]));
        assert!(may(&[
            ("success", Some(2000), 980),
            ("success", Some(2200), 980)
        ]));
        assert!(!may(&[]));
        assert!(!may(&[("success", Some(4199), 980)]));
        assert!(!may(&[("success", None, 980)]));
        // Only finished refunds, and only in the invoice's currency.
        for status in ["processing", "failure"] {
            assert!(!may(&[
                ("success", Some(2000), 980),
                (status, Some(2200), 980)
            ]));
        }
        assert!(!may(&[("success", Some(4200), 840)]));
    }

    #[test]
    fn an_order_gets_a_new_invoice_only_when_every_earlier_one_is_closed() {
        let may = |earlier: &[(&str, bool)]| {
            let earlier: Vec<Earlier> = earlier
                .iter()
                .map(|(status, invalidated)| Earlier {
                    invoice: refunded(status, &[]),
                    invalidated: *invalidated,
                    buyer_has_page: true,
                })
                .collect();
            may_charge_again(&earlier)
        };
        assert!(may(&[]));
        assert!(may(&[("expired", false)]));
        // Not paid yet is not closed: the buyer still can pay it, and maybe a failed one.
        for unpaid in ["created", "failure"] {
            assert!(!may(&[(unpaid, false)]), "{unpaid}");
            assert!(may(&[(unpaid, true)]), "{unpaid}");
        }
        // A failed one whose page nobody got is closed; `created` is not.
        let unseen = |status| {
            may_charge_again(&[Earlier {
                invoice: refunded(status, &[]),
                invalidated: false,
                buyer_has_page: false,
            }])
        };
        assert!(unseen("failure"));
        assert!(!unseen("created"));
        // Paid or on its way, even if it was invalidated before the read.
        for open in ["processing", "hold", "success", "a-status-from-the-future"] {
            assert!(!may(&[(open, false)]), "{open}");
            assert!(!may(&[(open, true)]), "{open}");
        }
        // Every one of them, not only the last.
        assert!(!may(&[("created", false), ("expired", false)]));
        assert!(!may(&[("expired", false), ("success", false)]));
    }

    #[test]
    fn a_webhook_is_ours_only_if_id_amount_currency_and_reference_match() {
        let ours = expected();
        assert!(ours.matches(&invoice("p2_9ZgpZVsl3", 100, 980, Some("acquiring-axum-1"))));
        for other in [
            invoice("p2_other", 100, 980, Some("acquiring-axum-1")),
            invoice("p2_9ZgpZVsl3", 101, 980, Some("acquiring-axum-1")),
            invoice("p2_9ZgpZVsl3", 100, 840, Some("acquiring-axum-1")),
            invoice("p2_9ZgpZVsl3", 100, 980, Some("another-order")),
            invoice("p2_9ZgpZVsl3", 100, 980, None),
        ] {
            assert!(!ours.matches(&other), "{other:?}");
        }
    }

    #[test]
    fn the_config_needs_all_three_variables_and_names_the_one_that_is_wrong() {
        let all = [
            (TOKEN_VAR, "the-token"),
            (URL_VAR, "https://example.trycloudflare.com/"),
            (SECRET_VAR, SECRET),
        ];
        let config = Config::from_vars(vars(&all)).unwrap();
        assert_eq!(config.token, "the-token");
        // The trailing slash goes, so the address and the path join with one slash.
        assert_eq!(config.public_url, "https://example.trycloudflare.com");
        assert_eq!(
            config.path,
            format!("/webhooks/monobank/acquiring/{SECRET}")
        );

        for (without, name) in [(0, TOKEN_VAR), (1, URL_VAR), (2, SECRET_VAR)] {
            let some: Vec<_> = all
                .iter()
                .enumerate()
                .filter(|(i, _)| *i != without)
                .map(|(_, pair)| *pair)
                .collect();
            let text = Config::from_vars(vars(&some)).err().unwrap();
            assert!(text.contains(name), "{text}");
        }
    }

    #[test]
    fn the_address_must_be_a_plain_https_origin_and_no_error_repeats_a_secret() {
        for bad in [
            "http://example.com",
            "example.com",
            "https://",
            "https://example.com/hook",
            "https://example.com?x=1",
            "https://exa mple.com",
        ] {
            let pairs = [(TOKEN_VAR, "t"), (URL_VAR, bad), (SECRET_VAR, SECRET)];
            let text = Config::from_vars(vars(&pairs)).err().unwrap();
            assert!(text.contains(URL_VAR), "{bad}: {text}");
        }
        let pairs = [
            (TOKEN_VAR, "the-token"),
            (URL_VAR, "https://example.com"),
            (SECRET_VAR, "short-secret-value"),
        ];
        let text = Config::from_vars(vars(&pairs)).err().unwrap();
        assert!(text.contains(SECRET_VAR), "{text}");
        assert!(!text.contains("short-secret-value"), "{text}");
        assert!(!text.contains("the-token"), "{text}");
    }

    /// POSTs `body`, unsigned, to `path` of `app`, and returns the answer's status line.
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

    /// The router, with a client that cannot reach any bank: a request that got as far
    /// as fetching the bank's key would fail, and the tests below end before that.
    fn app() -> (axum::Router, Arc<Notify>) {
        let client = Client::builder("a-test-token")
            .base_url("http://127.0.0.1:1")
            .mode(Mode::Test)
            .build()
            .unwrap();
        let done = Arc::new(Notify::new());
        let expected = Arc::new(OnceLock::new());
        let app = router(
            &path(SECRET).unwrap(),
            client,
            Arc::clone(&expected),
            Arc::clone(&done),
        );
        (app, done)
    }

    #[tokio::test]
    async fn an_unsigned_post_gets_401_and_finishes_nothing() {
        let (app, done) = app();
        let body = r#"{"invoiceId":"p2_9ZgpZVsl3","status":"success","amount":100,"ccy":980}"#;
        let answer = post(app, &path(SECRET).unwrap(), body).await;
        assert!(answer.starts_with("HTTP/1.1 401"), "{answer}");
        // Nothing told `done`: a permit would make this wait return at once.
        let waited = tokio::time::timeout(Duration::from_millis(50), done.notified()).await;
        assert!(waited.is_err());
    }

    #[tokio::test]
    async fn only_the_secret_path_is_served() {
        let (app, _) = app();
        let answer = post(app, "/webhooks/monobank/acquiring", "{}").await;
        assert!(answer.starts_with("HTTP/1.1 404"), "{answer}");
    }
}
