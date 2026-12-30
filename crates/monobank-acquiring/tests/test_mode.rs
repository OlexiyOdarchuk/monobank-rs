//! Test mode (`plans/acquiring-test-mode.md`): what a test client refuses before sending,
//! the opt-out, and that nothing else changes. Every refusal is checked against a mock
//! server that must have received nothing.

#![cfg(feature = "tokio")]
#![allow(
    clippy::unwrap_used,
    reason = "helpers outside #[test] functions: clippy.toml allows unwrap only inside them"
)]

mod support;

use monobank_acquiring::invoice::{
    CardData, CardNumberType, DirectPaymentRequest, InvoiceRequest, SyncCardData,
    SyncPaymentRequest, SyncPaymentSource,
};
use monobank_acquiring::order::{BasketItem, MerchantPaymInfo};
use monobank_acquiring::wallet::{WalletPaymentRequest, WalletPaymentSource};
use monobank_acquiring::{
    CardToken, Client, ClientBuilder, Currency, Decimal, Email, Error, InitiationKind, InvoiceId,
    Mode, Money, SplitReceiverId,
};
use support::{TOKEN, nothing_sent, only_request, setup_with};
use wiremock::matchers::any;
use wiremock::{Mock, MockServer, Request, ResponseTemplate};

/// Strings that must never reach an error: ids and an address the calls below send.
const SECRETS: [&str; 4] = [
    "SECRET-INVOICE",
    "SECRET-RECEIVER",
    "SECRET-CARD",
    "secret@example.com",
];

const GUIDE: &str = "https://monobank.ishawyha.dev/rust/en/guides/acquiring/testing/";

/// The calls, with the argument that decides whether a test client refuses them.
#[derive(Clone, Copy, Debug)]
enum Call {
    SplitReceivers,
    SplitReceiver,
    CreateInvoice { split: bool },
    PaymentDirect { split: bool },
    WalletPayment { split: bool },
    SyncPayment,
    InvoiceStatus,
    FiscalChecks,
    Receipt,
    SendReceipt,
}

/// A test client without the opt-out refuses these, and says why.
const SPLIT: [Call; 5] = [
    Call::SplitReceivers,
    Call::SplitReceiver,
    Call::CreateInvoice { split: true },
    Call::PaymentDirect { split: true },
    Call::WalletPayment { split: true },
];

/// A test client refuses these, with or without the opt-out.
const RECEIPTS: [Call; 2] = [Call::Receipt, Call::SendReceipt];

/// A test client sends these like any other client.
const UNGUARDED: [Call; 6] = [
    Call::CreateInvoice { split: false },
    Call::PaymentDirect { split: false },
    Call::WalletPayment { split: false },
    Call::SyncPayment,
    Call::InvoiceStatus,
    Call::FiscalChecks,
];

fn uah(minor: i64) -> Money {
    Money::new(minor, Currency::UAH)
}

/// An order with one line, naming a split receiver or not.
fn order(split: bool) -> MerchantPaymInfo {
    let line = BasketItem::new("Табуретка", Decimal::from(1), 4200, "stool-1");
    let line = if split {
        line.split_receiver(SplitReceiverId::new("SECRET-RECEIVER"))
    } else {
        line
    };
    MerchantPaymInfo::new()
        .reference("order-1")
        .basket_item(line)
}

impl Call {
    /// The SDK's own name for the call: what a refusal names.
    fn name(self) -> &'static str {
        match self {
            Self::SplitReceivers => "split_receivers",
            Self::SplitReceiver => "split_receiver",
            Self::CreateInvoice { .. } => "create_invoice",
            Self::PaymentDirect { .. } => "payment_direct",
            Self::WalletPayment { .. } => "wallet_payment",
            Self::SyncPayment => "sync_payment",
            Self::InvoiceStatus => "invoice_status",
            Self::FiscalChecks => "fiscal_checks",
            Self::Receipt => "receipt",
            Self::SendReceipt => "send_receipt",
        }
    }

    /// Whether the call uses split payments, so a test client refuses it unless it opted
    /// out.
    fn splits(self) -> bool {
        matches!(
            self,
            Self::SplitReceivers
                | Self::SplitReceiver
                | Self::CreateInvoice { split: true }
                | Self::PaymentDirect { split: true }
                | Self::WalletPayment { split: true }
        )
    }

    /// Makes the call and drops what it returns. The mock answers `{}`, which most of
    /// the calls cannot decode: only whether and what the client sent matters here.
    async fn run(self, client: &Client) -> monobank_acquiring::Result<()> {
        let invoice = InvoiceId::new("SECRET-INVOICE");
        match self {
            Self::SplitReceivers => client.split_receivers().await.map(|_| ()),
            Self::SplitReceiver => client
                .split_receiver(&SplitReceiverId::new("SECRET-RECEIVER"))
                .await
                .map(|_| ()),
            Self::CreateInvoice { split } => client
                .create_invoice(&InvoiceRequest::new(uah(4200)).merchant_paym_info(order(split)))
                .await
                .map(|_| ()),
            Self::PaymentDirect { split } => client
                .payment_direct(
                    &DirectPaymentRequest::new(
                        uah(4200),
                        CardData::new("4242424242424242", "0642", "123"),
                    )
                    .merchant_paym_info(order(split)),
                )
                .await
                .map(|_| ()),
            Self::WalletPayment { split } => client
                .wallet_payment(
                    &WalletPaymentRequest::new(
                        WalletPaymentSource::Card(CardToken::new("SECRET-CARD")),
                        uah(4200),
                        InitiationKind::Merchant,
                    )
                    .merchant_paym_info(order(split)),
                )
                .await
                .map(|_| ()),
            Self::SyncPayment => client
                .sync_payment(&SyncPaymentRequest::new(
                    uah(4200),
                    SyncPaymentSource::Card(SyncCardData::new(
                        "4242424242424242",
                        CardNumberType::Fpan,
                        "0642",
                        "05",
                    )),
                ))
                .await
                .map(|_| ()),
            Self::InvoiceStatus => client.invoice_status(&invoice).await.map(|_| ()),
            Self::FiscalChecks => client.fiscal_checks(&invoice).await.map(|_| ()),
            Self::Receipt => client.receipt(&invoice).await.map(|_| ()),
            Self::SendReceipt => client
                .send_receipt(&invoice, &Email::new("secret@example.com"))
                .await
                .map(|_| ()),
        }
    }
}

/// A mock server that answers every request with an empty object, and a client of it.
async fn setup(configure: impl FnOnce(ClientBuilder) -> ClientBuilder) -> (MockServer, Client) {
    let (server, client) = setup_with(configure).await;
    Mock::given(any())
        .respond_with(ResponseTemplate::new(200).set_body_raw(b"{}".to_vec(), "application/json"))
        .mount(&server)
        .await;
    (server, client)
}

fn test_client(builder: ClientBuilder) -> ClientBuilder {
    builder.mode(Mode::Test)
}

fn test_client_with_split(builder: ClientBuilder) -> ClientBuilder {
    builder.mode(Mode::Test).allow_split_on_test_token()
}

/// Checks a refusal: the variant, the call it names, the reason, the way to test it and
/// the link to the guide, and that it holds no token and no id.
fn assert_refused(err: &Error, call: Call, why: &str, how: &str, section: &str) {
    assert!(matches!(err, Error::InvalidRequest(_)), "{call:?}: {err:?}");
    let text = err.to_string();
    let name = call.name();
    assert!(
        text.starts_with(&format!(
            "invalid request: {name} refused on a test token: "
        )),
        "{text}"
    );
    assert!(text.contains(why), "{call:?}: {text}");
    let (_, second_line) = text.split_once("\nTo test this: ").unwrap();
    assert!(second_line.contains(how), "{call:?}: {text}");
    assert!(second_line.contains("monobank-testkit"), "{call:?}: {text}");
    assert!(
        text.ends_with(&format!("; see {GUIDE}{section}")),
        "{call:?}: {text}"
    );
    for shown in [text, format!("{err:?}")] {
        for secret in SECRETS.into_iter().chain([TOKEN]) {
            assert!(!shown.contains(secret), "{call:?} shows {secret}: {shown}");
        }
    }
}

fn assert_split_refused(err: &Error, call: Call) {
    assert_refused(
        err,
        call,
        "split mode cannot be switched off on a test token, and every later invoice would need basketOrder",
        ".mode(Mode::Test).allow_split_on_test_token()",
        "#split-payments",
    );
}

fn assert_receipt_refused(err: &Error, call: Call) {
    assert_refused(
        err,
        call,
        "monobank does not support invoice/receipt with a test token",
        "refund it (live test, refund opt-in)",
        "#receipts",
    );
}

#[tokio::test]
async fn a_test_client_refuses_split_calls_before_sending() {
    for call in SPLIT {
        let (server, client) = setup(test_client).await;
        let err = call.run(&client).await.unwrap_err();
        assert_split_refused(&err, call);
        assert!(nothing_sent(&server).await, "{call:?} sent a request");
    }
}

#[tokio::test]
async fn a_blank_split_receiver_is_still_a_split_line() {
    // The id would be sent, and the bank may take it as split.
    let (server, client) = setup(test_client).await;
    let info = MerchantPaymInfo::new().basket_item(
        BasketItem::new("a", Decimal::from(1), 100, "c").split_receiver(SplitReceiverId::new("")),
    );
    let err = client
        .create_invoice(&InvoiceRequest::new(uah(100)).merchant_paym_info(info))
        .await
        .unwrap_err();
    assert_split_refused(&err, Call::CreateInvoice { split: true });
    assert!(nothing_sent(&server).await);
}

#[tokio::test]
async fn the_guard_comes_before_the_other_checks() {
    // A call that is wrong in two ways says it is refused in test mode, not that its
    // amount or id is bad: fixing the other fault would only lead to the refusal.
    let (server, client) = setup(test_client).await;

    let direct =
        DirectPaymentRequest::new(uah(0), CardData::new("4242424242424242", "0642", "123"))
            .merchant_paym_info(order(true));
    let err = client.payment_direct(&direct).await.unwrap_err();
    assert_split_refused(&err, Call::PaymentDirect { split: true });

    let err = client.receipt(&InvoiceId::new(" ")).await.unwrap_err();
    assert_receipt_refused(&err, Call::Receipt);

    let err = client
        .send_receipt(&InvoiceId::new(" "), &Email::new(" "))
        .await
        .unwrap_err();
    assert_receipt_refused(&err, Call::SendReceipt);

    let err = client
        .split_receiver(&SplitReceiverId::new(" "))
        .await
        .unwrap_err();
    assert_split_refused(&err, Call::SplitReceiver);

    assert!(nothing_sent(&server).await);
}

#[tokio::test]
async fn a_test_client_refuses_receipts_before_sending() {
    for call in RECEIPTS {
        let (server, client) = setup(test_client).await;
        let err = call.run(&client).await.unwrap_err();
        assert_receipt_refused(&err, call);
        assert!(nothing_sent(&server).await, "{call:?} sent a request");
    }
}

#[tokio::test]
async fn the_split_opt_out_sends_the_split_calls() {
    let builders: [fn(ClientBuilder) -> ClientBuilder; 2] = [
        test_client_with_split,
        // The order of the builder calls does not matter.
        |builder| builder.allow_split_on_test_token().mode(Mode::Test),
    ];
    for call in SPLIT {
        for builder in builders {
            let (server, client) = setup(builder).await;
            let result = call.run(&client).await;
            assert!(
                !matches!(result, Err(Error::InvalidRequest(_))),
                "{call:?}: {result:?}"
            );
            only_request(&server).await;
        }
    }
}

#[tokio::test]
async fn nothing_opts_out_of_the_receipt_guard() {
    for call in RECEIPTS {
        let (server, client) = setup(test_client_with_split).await;
        let err = call.run(&client).await.unwrap_err();
        assert_receipt_refused(&err, call);
        assert!(nothing_sent(&server).await, "{call:?} sent a request");
    }
}

#[tokio::test]
async fn a_production_client_refuses_nothing() {
    let builders: [fn(ClientBuilder) -> ClientBuilder; 3] = [
        |builder| builder,
        |builder| builder.mode(Mode::Production),
        // The opt-out means nothing where nothing is refused.
        |builder| builder.mode(Mode::Production).allow_split_on_test_token(),
    ];
    for builder in builders {
        for call in SPLIT.into_iter().chain(RECEIPTS).chain(UNGUARDED) {
            let (server, client) = setup(builder).await;
            let result = call.run(&client).await;
            assert!(
                !matches!(result, Err(Error::InvalidRequest(_))),
                "{call:?}: {result:?}"
            );
            only_request(&server).await;
        }
    }
}

#[tokio::test]
async fn a_test_client_sends_the_calls_that_are_not_on_the_list() {
    // A basket without split lines is an ordinary invoice, and on a token that has
    // used split it is the only kind that works. `sync_payment` has no basket at all.
    for call in UNGUARDED {
        let (server, client) = setup(test_client).await;
        let result = call.run(&client).await;
        assert!(
            !matches!(result, Err(Error::InvalidRequest(_))),
            "{call:?}: {result:?}"
        );
        only_request(&server).await;
    }
}

/// What the server got, apart from the `Host` header, which names the server.
#[derive(Debug, PartialEq, Eq)]
struct Sent {
    method: String,
    path: String,
    query: Option<String>,
    headers: Vec<(String, Vec<u8>)>,
    body: Vec<u8>,
}

impl Sent {
    fn of(request: &Request) -> Self {
        let mut headers: Vec<_> = request
            .headers
            .iter()
            .filter(|(name, _)| name.as_str() != "host")
            .map(|(name, value)| (name.to_string(), value.as_bytes().to_vec()))
            .collect();
        headers.sort();
        Self {
            method: request.method.to_string(),
            path: request.url.path().to_owned(),
            query: request.url.query().map(str::to_owned),
            headers,
            body: request.body.clone(),
        }
    }
}

async fn sent_by(configure: fn(ClientBuilder) -> ClientBuilder, call: Call) -> Sent {
    let (server, client) = setup(configure).await;
    let result = call.run(&client).await;
    assert!(
        !matches!(result, Err(Error::InvalidRequest(_))),
        "{call:?}: {result:?}"
    );
    Sent::of(&only_request(&server).await)
}

#[tokio::test]
async fn a_request_is_the_same_in_both_modes() {
    // The token is the only thing that makes a payment a test one: the mode changes
    // nothing on the wire. Receipts are not here: a test client refuses them.
    for call in SPLIT.into_iter().chain(UNGUARDED) {
        let production = sent_by(|builder| builder, call).await;
        assert!(
            production.path.starts_with("/api/merchant/"),
            "{production:?}"
        );
        assert!(
            production
                .headers
                .iter()
                .any(|(name, value)| name == "x-token" && value == TOKEN.as_bytes()),
            "{production:?}"
        );
        assert_eq!(
            sent_by(test_client_with_split, call).await,
            production,
            "{call:?} with the split opt-out"
        );
        if !call.splits() {
            assert_eq!(
                sent_by(test_client, call).await,
                production,
                "{call:?} without it"
            );
        }
    }
}

#[test]
fn debug_shows_the_mode_and_no_token() {
    let production = Client::new(TOKEN);
    assert_eq!(production.mode(), Mode::Production);
    let shown = format!("{production:?}");
    assert!(shown.contains("mode: Production"), "{shown}");

    let builder = Client::builder(TOKEN).mode(Mode::Test);
    let client = builder.clone().build().unwrap();
    assert_eq!(client.mode(), Mode::Test);
    for shown in [format!("{client:?}"), format!("{builder:?}")] {
        assert!(shown.contains("mode: Test"), "{shown}");
        assert!(shown.contains("split_on_test_token: false"), "{shown}");
        assert!(!shown.contains(TOKEN), "{shown}");
    }
    let opted_out = Client::builder(TOKEN)
        .mode(Mode::Test)
        .allow_split_on_test_token()
        .build()
        .unwrap();
    assert!(format!("{opted_out:?}").contains("split_on_test_token: true"));
}

#[test]
fn the_mode_has_names() {
    assert_eq!(Mode::Production.to_string(), "production");
    assert_eq!(Mode::Test.to_string(), "test");
    assert_eq!(Mode::default(), Mode::Production);
}
