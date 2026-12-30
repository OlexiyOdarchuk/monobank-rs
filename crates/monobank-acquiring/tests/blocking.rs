//! The blocking client against the same mock server as the async one: for every
//! endpoint, the same request (method, path, query, the headers the SDK sets, body) and
//! the same result. The answers are the examples the async tests decode.

#![cfg(feature = "blocking")]
#![allow(
    clippy::unwrap_used,
    reason = "helpers outside #[test] functions: clippy.toml allows unwrap only inside them"
)]

mod support;

use std::time::Duration;

use jiff::Timestamp;
use monobank_acquiring::invoice::{
    CancelRequest, CardData, CardNumberType, DirectPaymentRequest, FinalizeRequest, InvoiceRequest,
    InvoiceStatus, SyncCardData, SyncPaymentRequest, SyncPaymentSource,
};
use monobank_acquiring::merchant::StatementQuery;
use monobank_acquiring::monopay::{MonopayKeyId, MonopayKeyImport};
use monobank_acquiring::order::{BasketItem, MerchantPaymInfo};
use monobank_acquiring::poll::{PollOptions, PollOutcome};
use monobank_acquiring::pos::{CancelRef, PosCancelRequest, Rrn};
use monobank_acquiring::qr::QrId;
use monobank_acquiring::subscription::{
    Interval, SubscriptionId, SubscriptionListQuery, SubscriptionPaymentsQuery, SubscriptionRequest,
};
use monobank_acquiring::t2p::ExternalPaymentId;
use monobank_acquiring::wallet::{WalletPaymentRequest, WalletPaymentSource};
use monobank_acquiring::{
    CardToken, Currency, Decimal, Email, Error, InitiationKind, InvoiceId, Mode, Money,
    RetryPolicy, SplitReceiverId, WalletId, blocking,
};
use support::{TOKEN, assert_call, mount, setup, setup_with};
use wiremock::{MockServer, Request};

const STATUS: &str = r#"{"invoiceId":"p2_9ZgpZVsl3","status":"success","amount":4200,"ccy":980,
    "createdDate":"2023-01-01T00:00:00Z","modifiedDate":"2023-01-01T00:01:00Z"}"#;

const PAYMENT: &str = r#"{"invoiceId":"2210012MPLYwJjVUzchj","status":"success","amount":4200,
    "ccy":980,"createdDate":"2023-01-01T00:00:00Z","modifiedDate":"2023-01-01T00:01:00Z",
    "failureReason":null,"tdsUrl":null}"#;

fn uah(minor: i64) -> Money {
    Money::new(minor, Currency::UAH)
}

fn at(text: &str) -> Timestamp {
    text.parse().unwrap()
}

fn blocking_on(server: &MockServer) -> blocking::Client {
    blocking_with(server, |builder| builder)
}

fn blocking_with(
    server: &MockServer,
    configure: impl FnOnce(blocking::ClientBuilder) -> blocking::ClientBuilder,
) -> blocking::Client {
    let builder = blocking::Client::builder(TOKEN)
        .base_url(server.uri())
        .retry(RetryPolicy::none());
    configure(builder).build().unwrap()
}

/// What the SDK decides about a request: everything but the headers of the HTTP
/// library (connection, length, host).
fn sent(request: &Request) -> (String, String, Vec<(String, String)>, Vec<u8>) {
    let mut headers: Vec<(String, String)> = request
        .headers
        .iter()
        .filter(|(name, _)| {
            let name = name.as_str();
            name.starts_with("x-")
                || matches!(
                    name,
                    "accept" | "accept-language" | "content-type" | "user-agent"
                )
        })
        .map(|(name, value)| (name.to_string(), value.to_str().unwrap().to_owned()))
        .collect();
    headers.sort();
    let url = request.url.as_str();
    let path = url
        .find(request.url.path())
        .map_or(url, |start| &url[start..]);
    (
        request.method.to_string(),
        path.to_owned(),
        headers,
        request.body.clone(),
    )
}

/// One test per endpoint: `$call` (a method call on `$c`) through the async client,
/// then through the blocking one, against `$verb $route` answering `$answer`.
macro_rules! same_on_both {
    ($name:ident: $verb:literal $route:literal => $answer:expr, |$c:ident| $call:expr) => {
        #[tokio::test(flavor = "multi_thread")]
        async fn $name() {
            let (server, client) = setup().await;
            mount(&server, $verb, $route, 200, $answer).await;
            let asynchronous = {
                let $c = &client;
                $call.await
            };
            let blocking_client = blocking_on(&server);
            let blocking = tokio::task::spawn_blocking(move || {
                let $c = &blocking_client;
                $call
            })
            .await
            .unwrap();
            assert!(asynchronous.is_ok(), "{asynchronous:?}");
            assert_eq!(format!("{asynchronous:?}"), format!("{blocking:?}"));
            let requests = server.received_requests().await.unwrap();
            assert_eq!(requests.len(), 2);
            assert_call(&requests[0], $verb, $route);
            assert_eq!(sent(&requests[0]), sent(&requests[1]));
        }
    };
}

same_on_both!(merchant_details: "GET" "/api/merchant/details" =>
    r#"{"merchantId":"12o4Vv7EWy","merchantName":"Your Favourite Company","edrpou":"4242424242"}"#,
    |c| c.merchant_details());
same_on_both!(pubkey: "GET" "/api/merchant/pubkey" =>
    r#"{"key":"LS0tLS1CRUdJTiBQVUJMSUMgS0VZLS0tLS0K"}"#,
    |c| c.pubkey());
same_on_both!(submerchants: "GET" "/api/merchant/submerchant/list" =>
    r#"{"list":[{"code":"0a8637b3bccb42aa93fdeb791b8b58e9","iban":"UA213996220000026007233566001",
        "edrpou":"4242424242","owner":"ТОВ Ворона"}]}"#,
    |c| c.submerchants());
same_on_both!(statement: "GET" "/api/merchant/statement" =>
    r#"{"list":[{"invoiceId":"2205175v4MfatvmUL2oR","status":"success",
        "maskedPan":"444403******1902","date":"2023-01-01T12:00:00Z","amount":4200,"ccy":980,
        "reference":"84d0070ee4e44667b31371d8f8813947","metadata":{"order":"1042"}}]}"#,
    |c| c.statement(&StatementQuery::since(at("2023-01-01T00:00:00Z")).to(at("2023-01-02T00:00:00Z"))));
same_on_both!(employees: "GET" "/api/merchant/employee/list" =>
r#"{"list":[{"id":"3QFX7e7mZfo3R","name":"Артур Дент","extRef":"abra_kadabra"}]}"#,
|c| {
    #[allow(deprecated)]
    let read = c.employees();
    read
});

same_on_both!(create_invoice: "POST" "/api/merchant/invoice/create" =>
r#"{"invoiceId":"p2_9ZgpZVsl3","pageUrl":"https://pay.mbnk.biz/p2_9ZgpZVsl3"}"#,
|c| c.create_invoice(&InvoiceRequest::new(uah(4200))
    .merchant_paym_info(MerchantPaymInfo::new().reference("r").basket_item(
        BasketItem::new("Табуретка", Decimal::from(1), 4200, "stool"),
    ))));
same_on_both!(invoice_status: "GET" "/api/merchant/invoice/status" => STATUS,
    |c| c.invoice_status(&InvoiceId::new("p2_9ZgpZVsl3")));
same_on_both!(cancel_invoice: "POST" "/api/merchant/invoice/cancel" =>
    r#"{"status":"processing","createdDate":"2023-01-01T00:00:00Z","modifiedDate":"2023-01-01T00:00:00Z"}"#,
    |c| c.cancel_invoice(&CancelRequest::partial(InvoiceId::new("i"), 2100)));
same_on_both!(remove_invoice: "POST" "/api/merchant/invoice/remove" => "",
    |c| c.remove_invoice(&InvoiceId::new("i")));
same_on_both!(finalize_invoice: "POST" "/api/merchant/invoice/finalize" => r#"{"status":"success"}"#,
    |c| c.finalize_invoice(&FinalizeRequest::new(InvoiceId::new("i"), 3000)));
same_on_both!(fiscal_checks: "GET" "/api/merchant/invoice/fiscal-checks" =>
    r#"{"checks":[{"id":"a2fd4aef-cdb8-4e25-9b36-b6d4672c554d","type":"sale","status":"done",
        "statusDescription":"","taxUrl":"https://cabinet.tax.gov.ua/cashregs/check",
        "fiscalizationSource":"monopay"}]}"#,
    |c| c.fiscal_checks(&InvoiceId::new("i")));
same_on_both!(receipt: "GET" "/api/merchant/invoice/receipt" => r#"{"file":"CJFVBERi0xLj4QKJaqrr..."}"#,
    |c| c.receipt(&InvoiceId::new("i")));
same_on_both!(send_receipt: "GET" "/api/merchant/invoice/receipt" => r#"{"file":"CJFVBERi0xLj4QKJaqrr..."}"#,
    |c| c.send_receipt(&InvoiceId::new("i"), &Email::new("buyer@example.com")));
same_on_both!(payment_direct: "POST" "/api/merchant/invoice/payment-direct" => PAYMENT,
|c| c.payment_direct(&DirectPaymentRequest::new(
    uah(4200),
    CardData::new("4242424242424242", "0642", "123"),
)));
same_on_both!(sync_payment: "POST" "/api/merchant/invoice/sync-payment" => STATUS,
|c| c.sync_payment(&SyncPaymentRequest::new(
    uah(4200),
    SyncPaymentSource::Card(SyncCardData::new("4242424242424242", CardNumberType::Fpan, "0642", "05")),
)));

same_on_both!(qr_list: "GET" "/api/merchant/qr/list" =>
    r#"{"list":[{"qrId":"XJ_DiM4rTd5V","shortQrId":"OBJE","amountType":"merchant",
        "pageUrl":"https://pay.mbnk.biz/XJ_DiM4rTd5V"}]}"#,
    |c| c.qr_list());
same_on_both!(qr_details: "GET" "/api/merchant/qr/details" =>
    r#"{"shortQrId":"OBJE","amount":4200,"ccy":980,"invoiceId":"4EwIUTA12JIZ"}"#,
    |c| c.qr_details(&QrId::new("XJ_DiM4rTd5V")));
same_on_both!(qr_reset_amount: "POST" "/api/merchant/qr/reset-amount" => "",
    |c| c.qr_reset_amount(&QrId::new("XJ_DiM4rTd5V")));

same_on_both!(wallet: "GET" "/api/merchant/wallet" =>
    r#"{"wallet":[{"cardToken":"67XZtXdR4NpKU3","maskedPan":"424242******4242","country":"804"}]}"#,
    |c| c.wallet(&WalletId::new("w-1")));
same_on_both!(delete_card: "DELETE" "/api/merchant/wallet/card" => "",
    |c| c.delete_card(&CardToken::new("67XZtXdR4NpKU3")));
same_on_both!(wallet_payment: "POST" "/api/merchant/wallet/payment" => PAYMENT,
|c| c.wallet_payment(&WalletPaymentRequest::new(
    WalletPaymentSource::Card(CardToken::new("67XZtXdR4NpKU3")),
    uah(4200),
    InitiationKind::Merchant,
)));

same_on_both!(split_receivers: "GET" "/api/merchant/split-receiver/list" =>
    r#"{"list":[{"id":"sr_aB3dC5eF7g","edrpou":"1234567890","name":"Sub LLC"}]}"#,
    |c| c.split_receivers());
same_on_both!(split_receiver: "GET" "/api/merchant/split-receiver/get-by-id" =>
    r#"{"id":"sr_aB3dC5eF7g","edrpou":"1234567890","name":"Іванов Іван","status":"blocked",
        "iban":"UA213223130000026007233566001"}"#,
    |c| c.split_receiver(&SplitReceiverId::new("sr_aB3dC5eF7g")));

same_on_both!(monopay_keys: "GET" "/api/merchant/monopay/pubkey-list" =>
    r#"{"result":[{"keyId":"key-1","keyValue":"LS0t","keyName":"shop","expiresAt":"2027-01-01T00:00:00Z"}]}"#,
    |c| c.monopay_keys());
same_on_both!(monopay_import_key: "POST" "/api/merchant/monopay/pubkey-import" =>
    r#"{"result":{"keyId":"key-1"}}"#,
    |c| c.monopay_import_key(&MonopayKeyImport::new("LS0t").name("shop")));
same_on_both!(monopay_delete_key: "POST" "/api/merchant/monopay/pubkey-delete" => "",
    |c| c.monopay_delete_key(&MonopayKeyId::new("key-1")));

same_on_both!(pos_cancel: "POST" "/api/merchant/pos-transaction-cancel" =>
    r#"{"status":"ok","tranId":"acq123456789"}"#,
    |c| c.pos_cancel(&PosCancelRequest::new(Rrn::new("060189181768"), 4200)));
same_on_both!(pos_cancel_status: "GET" "/api/merchant/pos-transaction-cancel/status" =>
    r#"{"amount":4200,"cancelRef":"1234567890","createTime":"2026-01-01T00:00:00Z",
        "modifyTime":"2026-01-01T00:00:01Z","originalTranId":"acq123456789",
        "rrn":"060189181768","status":"new"}"#,
    |c| c.pos_cancel_status(&CancelRef::new("1234567890")));

same_on_both!(create_subscription: "POST" "/api/merchant/subscription/create" =>
    r#"{"subscriptionId":"sub-1","pageUrl":"https://pay.mbnk.biz/sub-1"}"#,
    |c| c.create_subscription(&SubscriptionRequest::new(uah(9900), Interval::months(1))));
same_on_both!(subscription_status: "GET" "/api/merchant/subscription/status" =>
    r#"{"subscriptionId":"sub-1","status":"active","startDate":"2026-01-01","amount":9900,
        "ccy":980,"interval":"1m"}"#,
    |c| c.subscription_status(&SubscriptionId::new("sub-1")));
same_on_both!(subscriptions: "GET" "/api/merchant/subscription/list" =>
    r#"{"list":[{"subscriptionId":"sub-1","amount":9900,"interval":"1m","startDate":"2026-01-01",
        "created":"2026-01-01","status":"active"}],
        "pagination":{"totalItems":1,"itemsPerPage":20,"currentPage":1,"totalPages":1}}"#,
    |c| c.subscriptions(&SubscriptionListQuery::new(at("2026-01-01T00:00:00Z")).limit(20)));
same_on_both!(subscription_payments: "GET" "/api/merchant/subscription/payments" =>
r#"{"payments":[{"amount":9900,"ccy":980,"status":"success","chargedAt":"2026-02-01T00:00:00Z"}],
    "pagination":{"totalItems":1,"itemsPerPage":20,"currentPage":1,"totalPages":1}}"#,
|c| c.subscription_payments(&SubscriptionPaymentsQuery::new(
    SubscriptionId::new("sub-1"),
    at("2026-01-01T00:00:00Z"),
)));
same_on_both!(cancel_subscription: "POST" "/api/merchant/subscription/edit" => "",
    |c| c.cancel_subscription(&SubscriptionId::new("sub-1"), Some(100)));
same_on_both!(remove_subscription: "POST" "/api/merchant/subscription/remove" => "",
    |c| c.remove_subscription(&SubscriptionId::new("sub-1")));

same_on_both!(t2p_terminals: "GET" "/api/merchant/t2p/terminal/list" =>
    r#"{"list":[{"code":"t1","name":"Shop A","terminal":"T1A"}]}"#,
    |c| c.t2p_terminals());
same_on_both!(t2p_payment_status: "GET" "/api/merchant/t2p/terminal/payment/external/status" =>
    r#"{"bank":"АТ Універсал Банк","terminal":"MT000001","paymentType":"purchase","amount":4200,
        "ccy":"UAH","status":"success","internalPaymentId":"int-1","externalPaymentId":"ext-42"}"#,
    |c| c.t2p_payment_status(&ExternalPaymentId::new("ext-42")));

/// Runs `f` off the async runtime, as a blocking client must be.
async fn off_runtime<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
    tokio::task::spawn_blocking(f).await.unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn an_error_status_is_the_same_api_error_on_both() {
    let (server, client) = setup().await;
    let body = r#"{"errCode":"BAD_REQUEST","errText":"invalid invoiceId"}"#;
    mount(&server, "GET", "/api/merchant/invoice/status", 400, body).await;
    mount(&server, "POST", "/api/merchant/invoice/remove", 403, "").await;
    let id = InvoiceId::new("p2_9ZgpZVsl3");
    let asynchronous = [
        client.invoice_status(&id).await.map(drop).unwrap_err(),
        client.remove_invoice(&id).await.map(drop).unwrap_err(),
    ];
    let blocking_client = blocking_on(&server);
    let blocking = off_runtime(move || {
        [
            blocking_client.invoice_status(&id).map(drop).unwrap_err(),
            blocking_client.remove_invoice(&id).map(drop).unwrap_err(),
        ]
    })
    .await;
    let Error::Api(first) = &blocking[0] else {
        panic!("{:?}", blocking[0]);
    };
    assert_eq!(first.status(), 400);
    assert_eq!(first.code(), Some("BAD_REQUEST"));
    assert!(matches!(&blocking[1], Error::Api(e) if e.status() == 403));
    for (a, b) in asynchronous.iter().zip(&blocking) {
        assert_eq!(format!("{a:?}"), format!("{b:?}"));
        assert_eq!(a.to_string(), b.to_string());
    }
    // A final error is not repeated by either client: one request each.
    assert_eq!(server.received_requests().await.unwrap().len(), 4);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_bad_argument_is_refused_before_anything_is_sent() {
    let (server, _) = setup().await;
    let client = blocking_on(&server);
    let err = off_runtime(move || client.invoice_status(&InvoiceId::new(" ")))
        .await
        .unwrap_err();
    assert!(matches!(err, Error::InvalidRequest(_)), "{err}");
    assert!(server.received_requests().await.unwrap().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_test_mode_client_refuses_what_the_async_one_refuses() {
    let (server, async_client) = setup_with(|builder| builder.mode(Mode::Test)).await;
    let client = blocking_with(&server, |builder| builder.mode(Mode::Test));
    assert_eq!(client.mode(), Mode::Test);
    let split = InvoiceRequest::new(uah(4200)).merchant_paym_info(
        MerchantPaymInfo::new().basket_item(
            BasketItem::new("Табуретка", Decimal::from(1), 4200, "stool")
                .split_receiver(SplitReceiverId::new("sr_1")),
        ),
    );
    // A call wrong in two ways: the refusal comes before the amount or the id.
    let zero = InvoiceRequest::new(uah(0)).merchant_paym_info(
        MerchantPaymInfo::new().basket_item(
            BasketItem::new("Табуретка", Decimal::from(1), 0, "stool")
                .split_receiver(SplitReceiverId::new("sr_1")),
        ),
    );
    let blank = InvoiceId::new(" ");
    let async_errors = [
        async_client.split_receivers().await.map(drop).unwrap_err(),
        async_client
            .create_invoice(&zero)
            .await
            .map(drop)
            .unwrap_err(),
        async_client.receipt(&blank).await.map(drop).unwrap_err(),
        async_client
            .split_receiver(&SplitReceiverId::new(" "))
            .await
            .map(drop)
            .unwrap_err(),
        async_client
            .receipt(&InvoiceId::new("i"))
            .await
            .map(drop)
            .unwrap_err(),
        async_client
            .create_invoice(&split)
            .await
            .map(drop)
            .unwrap_err(),
    ];
    let blocking_errors = off_runtime(move || {
        [
            client.split_receivers().map(drop).unwrap_err(),
            client.create_invoice(&zero).map(drop).unwrap_err(),
            client.receipt(&blank).map(drop).unwrap_err(),
            client
                .split_receiver(&SplitReceiverId::new(" "))
                .map(drop)
                .unwrap_err(),
            client.receipt(&InvoiceId::new("i")).map(drop).unwrap_err(),
            client.create_invoice(&split).map(drop).unwrap_err(),
        ]
    })
    .await;
    for (a, b) in async_errors.iter().zip(&blocking_errors) {
        assert!(matches!(b, Error::InvalidRequest(_)), "{b}");
        assert!(b.to_string().contains("refused on a test token"), "{b}");
        assert_eq!(a.to_string(), b.to_string());
    }
    assert!(server.received_requests().await.unwrap().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn the_cms_headers_go_with_the_same_calls() {
    let (server, async_client) = setup_with(|builder| builder.cms("shop-cms", "1.2")).await;
    mount(
        &server,
        "POST",
        "/api/merchant/invoice/create",
        200,
        r#"{"invoiceId":"p2_9ZgpZVsl3","pageUrl":"https://pay.mbnk.biz/p2_9ZgpZVsl3"}"#,
    )
    .await;
    mount(&server, "GET", "/api/merchant/invoice/status", 200, STATUS).await;
    let client = blocking_with(&server, |builder| builder.cms("shop-cms", "1.2"));
    let request = InvoiceRequest::new(uah(4200));
    async_client.create_invoice(&request).await.unwrap();
    async_client
        .invoice_status(&InvoiceId::new("i"))
        .await
        .unwrap();
    off_runtime(move || {
        client.create_invoice(&request).unwrap();
        client.invoice_status(&InvoiceId::new("i")).unwrap();
    })
    .await;
    let requests = server.received_requests().await.unwrap();
    assert_eq!(requests.len(), 4);
    for (a, b) in [(0, 2), (1, 3)] {
        assert_eq!(sent(&requests[a]), sent(&requests[b]));
    }
    assert_eq!(requests[2].headers.get("x-cms").unwrap(), "shop-cms");
    assert!(requests[3].headers.get("x-cms").is_none());
}

#[tokio::test(flavor = "multi_thread")]
async fn poll_invoice_reads_until_the_invoice_settles() {
    let (server, _) = setup().await;
    mount(&server, "GET", "/api/merchant/invoice/status", 200, STATUS).await;
    let client = blocking_on(&server);
    let outcome = off_runtime(move || {
        client.poll_invoice(
            &InvoiceId::new("p2_9ZgpZVsl3"),
            PollOptions::new(Duration::from_secs(10)),
        )
    })
    .await
    .unwrap();
    assert!(
        matches!(&outcome, PollOutcome::Done(invoice) if invoice.invoice_id == InvoiceId::new("p2_9ZgpZVsl3")),
        "{outcome:?}"
    );
    assert_eq!(server.received_requests().await.unwrap().len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn poll_invoice_times_out_with_the_last_state() {
    let (server, _) = setup().await;
    let open = STATUS.replace(r#""status":"success""#, r#""status":"processing""#);
    mount(&server, "GET", "/api/merchant/invoice/status", 200, &open).await;
    let client = blocking_on(&server);
    let started = std::time::Instant::now();
    let outcome = off_runtime(move || {
        client.poll_invoice(
            &InvoiceId::new("p2_9ZgpZVsl3"),
            PollOptions::new(Duration::from_millis(1200)).interval(Duration::from_millis(500)),
        )
    })
    .await
    .unwrap();
    assert!(
        matches!(&outcome, PollOutcome::TimedOut(Some(invoice))
            if invoice.invoice_id == InvoiceId::new("p2_9ZgpZVsl3")
                && invoice.status == InvoiceStatus::Processing),
        "{outcome:?}"
    );
    // Real HTTP reads and scheduling consume part of the polling budget.
    assert!((1..=3).contains(&server.received_requests().await.unwrap().len()));
    assert!(started.elapsed() < Duration::from_secs(5));
}
