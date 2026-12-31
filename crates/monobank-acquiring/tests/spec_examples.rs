//! The answers of the acquiring calls that #316 did not cover, each decoded from the
//! example in the portal's spec (`specs/acquiring-portal.json`, v2412): the object's
//! `example`, else each property's. Every field is asserted, and the report machinery's
//! probe checks that the model reads the whole example: no key skipped, no enum value
//! kept as `Unknown` (`assert_reads_all`).
//!
//! The spec gives the date-times (`createdDate`, `modifiedDate`, `date`) and the fees of
//! `paymentInfo` (`fee`, `agentFee`) no example. Every date-time is filled with
//! `2024-06-01T14:15:22Z` (`format: date-time`), the optional ones of the invoice too, so
//! the probe sees them; any other optional field without an example is left out. An
//! enum field without an example takes the first value of the spec's `enum`.

#![cfg(feature = "tokio")]
#![allow(
    clippy::unwrap_used,
    reason = "helpers outside #[test] functions: clippy.toml allows unwrap only inside them"
)]

mod support;

use jiff::Timestamp;
use monobank_acquiring::invoice::CardNumberType;
use monobank_acquiring::invoice::{
    CancelRequest, CancelResult, CancelStatus, CardData, DirectPaymentRequest, FiscalCheck,
    FiscalCheckStatus, FiscalCheckType, FiscalizationSource, Invoice, InvoiceStatus, PaymentMethod,
    PaymentResult, PaymentStatus, PaymentSystem, Receipt, SyncCardData, SyncPaymentRequest,
    SyncPaymentSource, WalletStatus,
};
use monobank_acquiring::merchant::{MerchantPubKey, PaymentScheme, StatementItem, StatementQuery};
use monobank_acquiring::qr::{QrAmountType, QrCashDesk, QrId, ShortQrId};
use monobank_acquiring::split::{SplitReceiver, SplitReceiverDetails, SplitReceiverStatus};
use monobank_acquiring::subscription::{
    CreatedSubscription, Interval, SubscriptionId, SubscriptionRequest,
};
use monobank_acquiring::wallet::{WalletPaymentRequest, WalletPaymentSource};
use monobank_acquiring::{
    CardToken, Currency, Iban, InitiationKind, InvoiceId, MaskedPan, Money, Rrn, SplitReceiverId,
    WalletId,
};
use serde_json::json;
use support::{assert_reads_all, assert_reads_all_in, mount, setup};

/// The filler of a date-time the spec gives no example of.
const AT: &str = "2024-06-01T14:15:22Z";

fn at() -> Timestamp {
    AT.parse().unwrap()
}

fn uah(minor: i64) -> Money {
    Money::new(minor, Currency::UAH)
}

/// `InvoiceStatusResponse`, the answer of invoice status and of sync-payment.
const INVOICE: &str = r#"{"invoiceId":"p2_9ZgpZVsl3","status":"created",
    "failureReason":"Неправильний CVV код","errCode":"59","amount":4200,"ccy":980,
    "finalAmount":4200,"createdDate":"2024-06-01T14:15:22Z","modifiedDate":"2024-06-01T14:15:22Z",
    "reference":"84d0070ee4e44667b31371d8f8813947","destination":"Покупка щастя",
    "cancelList":[{"status":"processing","amount":4200,"ccy":980,
        "createdDate":"2024-06-01T14:15:22Z","modifiedDate":"2024-06-01T14:15:22Z",
        "approvalCode":"662476","rrn":"060189181768","extRef":"635ace02599849e981b2cd7a65f417fe"}],
    "paymentInfo":{"maskedPan":"444403******1902","approvalCode":"662476","rrn":"060189181768",
        "tranId":"13194036","terminal":"MI001088","bank":"Універсал Банк","paymentSystem":"visa",
        "paymentMethod":"pan","country":"804"},
    "walletData":{"cardToken":"67XZtXdR4NpKU3","walletId":"c1376a611e17b059aeaf96b73258da9c",
        "status":"new"}}"#;

fn assert_spec_invoice(invoice: &Invoice) {
    assert_eq!(invoice.invoice_id, InvoiceId::new("p2_9ZgpZVsl3"));
    assert_eq!(invoice.status, InvoiceStatus::Created);
    assert_eq!(
        invoice.failure_reason.as_deref(),
        Some("Неправильний CVV код")
    );
    assert_eq!(invoice.err_code.as_deref(), Some("59"));
    assert_eq!(invoice.amount, 4200);
    assert_eq!(invoice.ccy, Currency::UAH);
    assert_eq!(invoice.final_amount, Some(4200));
    assert_eq!(invoice.created_date, Some(at()));
    assert_eq!(invoice.modified_date, Some(at()));
    assert_eq!(
        invoice.reference.as_deref(),
        Some("84d0070ee4e44667b31371d8f8813947")
    );
    assert_eq!(invoice.destination.as_deref(), Some("Покупка щастя"));
    assert_eq!(invoice.cancel_list.len(), 1);
    let cancel = invoice.cancel_list.first().unwrap();
    assert_eq!(cancel.status, CancelStatus::Processing);
    assert_eq!(cancel.amount, Some(4200));
    assert_eq!(cancel.ccy, Some(Currency::UAH));
    assert_eq!(
        (cancel.created_date, cancel.modified_date),
        (Some(at()), Some(at()))
    );
    assert_eq!(cancel.approval_code.as_deref(), Some("662476"));
    assert_eq!(cancel.rrn, Some(Rrn::new("060189181768")));
    assert_eq!(
        cancel.ext_ref.as_deref(),
        Some("635ace02599849e981b2cd7a65f417fe")
    );
    let info = invoice.payment_info.as_ref().unwrap();
    assert_eq!(info.masked_pan, Some(MaskedPan::new("444403******1902")));
    assert_eq!(info.approval_code.as_deref(), Some("662476"));
    assert_eq!(info.rrn, Some(Rrn::new("060189181768")));
    assert_eq!(info.tran_id.as_deref(), Some("13194036"));
    assert_eq!(info.terminal.as_deref(), Some("MI001088"));
    assert_eq!(info.bank.as_deref(), Some("Універсал Банк"));
    assert_eq!(info.payment_system, Some(PaymentSystem::Visa));
    assert_eq!(info.payment_method, Some(PaymentMethod::Pan));
    assert_eq!((info.fee, info.agent_fee), (None, None));
    assert_eq!(info.country.as_deref(), Some("804"));
    let wallet = invoice.wallet_data.as_ref().unwrap();
    assert_eq!(wallet.card_token, Some(CardToken::new("67XZtXdR4NpKU3")));
    assert_eq!(
        wallet.wallet_id,
        WalletId::new("c1376a611e17b059aeaf96b73258da9c")
    );
    assert_eq!(wallet.status, WalletStatus::New);
}

/// `PaymentDirectResponse`; the wallet payment answers the same schema.
const PAYMENT: &str = r#"{"invoiceId":"2210012MPLYwJjVUzchj","tdsUrl":"https://example.com/tds/url",
    "status":"success","failureReason":"Неправильний CVV код","amount":4200,"ccy":980,
    "createdDate":"2024-06-01T14:15:22Z","modifiedDate":"2024-06-01T14:15:22Z"}"#;

fn assert_spec_payment(payment: &PaymentResult) {
    assert_eq!(payment.invoice_id, InvoiceId::new("2210012MPLYwJjVUzchj"));
    assert_eq!(
        payment.tds_url.as_deref(),
        Some("https://example.com/tds/url")
    );
    assert_eq!(payment.status, PaymentStatus::Success);
    assert_eq!(
        payment.failure_reason.as_deref(),
        Some("Неправильний CVV код")
    );
    assert_eq!(payment.amount, Some(4200));
    assert_eq!(payment.ccy, Some(Currency::UAH));
    assert_eq!(
        (payment.created_date, payment.modified_date),
        (Some(at()), Some(at()))
    );
}

#[tokio::test]
async fn invoice_status_decodes_the_spec_example() {
    let (server, client) = setup().await;
    mount(&server, "GET", "/api/merchant/invoice/status", 200, INVOICE).await;

    let invoice = client
        .invoice_status(&InvoiceId::new("p2_9ZgpZVsl3"))
        .await
        .unwrap();

    assert_spec_invoice(&invoice);
    assert_reads_all::<Invoice>(INVOICE);
}

#[tokio::test]
async fn sync_payment_decodes_the_spec_example() {
    let (server, client) = setup().await;
    mount(
        &server,
        "POST",
        "/api/merchant/invoice/sync-payment",
        200,
        INVOICE,
    )
    .await;
    let card = SyncCardData::new("4242424242424242", CardNumberType::Fpan, "0642", "05");

    let invoice = client
        .sync_payment(&SyncPaymentRequest::new(
            uah(4200),
            SyncPaymentSource::Card(card),
        ))
        .await
        .unwrap();

    assert_spec_invoice(&invoice);
}

#[tokio::test]
async fn cancel_invoice_decodes_the_spec_example() {
    const CANCEL: &str = r#"{"status":"processing","createdDate":"2024-06-01T14:15:22Z",
        "modifiedDate":"2024-06-01T14:15:22Z"}"#;
    let (server, client) = setup().await;
    mount(&server, "POST", "/api/merchant/invoice/cancel", 200, CANCEL).await;

    let cancel = client
        .cancel_invoice(&CancelRequest::full(InvoiceId::new("p2_9ZgpZVsl3")))
        .await
        .unwrap();

    assert_eq!(cancel.status, CancelStatus::Processing);
    assert_eq!(
        (cancel.created_date, cancel.modified_date),
        (Some(at()), Some(at()))
    );
    assert_reads_all::<CancelResult>(CANCEL);
}

#[tokio::test]
async fn payment_direct_decodes_the_spec_example() {
    let (server, client) = setup().await;
    mount(
        &server,
        "POST",
        "/api/merchant/invoice/payment-direct",
        200,
        PAYMENT,
    )
    .await;

    let payment = client
        .payment_direct(&DirectPaymentRequest::new(
            uah(4200),
            CardData::new("4242424242424242", "0642", "123"),
        ))
        .await
        .unwrap();

    assert_spec_payment(&payment);
    assert_reads_all::<PaymentResult>(PAYMENT);
}

#[tokio::test]
async fn wallet_payment_decodes_the_spec_example() {
    let (server, client) = setup().await;
    mount(
        &server,
        "POST",
        "/api/merchant/wallet/payment",
        200,
        PAYMENT,
    )
    .await;

    let payment = client
        .wallet_payment(&WalletPaymentRequest::new(
            WalletPaymentSource::Card(CardToken::new("67XZtXdR4NpKU3")),
            uah(4200),
            InitiationKind::Merchant,
        ))
        .await
        .unwrap();

    assert_spec_payment(&payment);
}

#[tokio::test]
async fn receipt_and_fiscal_checks_decode_the_spec_examples() {
    const RECEIPT: &str = r#"{"file":"CJFVBERi0xLj4QKJaqrrK0KMSAw123I4G9ia3go38PAovQ43JlYXRvciAoQXBhY2hl5IEZPUCBWZXJzaW9uIfDIuMykKL..."}"#;
    const CHECKS: &str = r#"{"checks":[{"id":"a2fd4aef-cdb8-4e25-9b36-b6d4672c554d","type":"sale",
        "status":"done","statusDescription":"","taxUrl":"https://cabinet.tax.gov.ua/cashregs/check",
        "file":"CJFVBERi0xLj4QKJaqrrK0KMSAw123I4G9ia3go38PAovQ43JlYXRvciAoQXBhY2hl5IEZPUCBWZXJzaW9uIfDIuMykKL...",
        "fiscalizationSource":"monopay","splitReceiverId":"a1b2c3d4"}]}"#;
    const FILE: &str = "CJFVBERi0xLj4QKJaqrrK0KMSAw123I4G9ia3go38PAovQ43JlYXRvciAoQXBhY2hl5IEZPUCBWZXJzaW9uIfDIuMykKL...";
    let (server, client) = setup().await;
    mount(
        &server,
        "GET",
        "/api/merchant/invoice/receipt",
        200,
        RECEIPT,
    )
    .await;
    mount(
        &server,
        "GET",
        "/api/merchant/invoice/fiscal-checks",
        200,
        CHECKS,
    )
    .await;
    let invoice = InvoiceId::new("p2_9ZgpZVsl3");

    let receipt = client.receipt(&invoice).await.unwrap();
    let checks = client.fiscal_checks(&invoice).await.unwrap();

    assert_eq!(receipt.file.as_deref(), Some(FILE));
    assert_reads_all::<Receipt>(RECEIPT);
    assert_eq!(checks.len(), 1);
    let check = &checks[0];
    assert_eq!(check.id, "a2fd4aef-cdb8-4e25-9b36-b6d4672c554d");
    assert_eq!(check.kind, FiscalCheckType::Sale);
    assert_eq!(check.status, FiscalCheckStatus::Done);
    // `""` in the example: an empty text is no data.
    assert_eq!(check.status_description, None);
    assert_eq!(
        check.tax_url.as_deref(),
        Some("https://cabinet.tax.gov.ua/cashregs/check")
    );
    assert_eq!(check.file.as_deref(), Some(FILE));
    assert_eq!(
        check.fiscalization_source,
        Some(FiscalizationSource::Monopay)
    );
    assert_eq!(
        check.split_receiver_id,
        Some(SplitReceiverId::new("a1b2c3d4"))
    );
    assert_reads_all_in::<FiscalCheck>(CHECKS, "checks");
}

#[tokio::test]
async fn pubkey_decodes_the_spec_example() {
    const KEY: &str = "LS0tLS1CRUdJTiBQVUJMSUMgS0VZLS0tLS0KTUZrd0V3WUhLb1pJemowQ0FRWUlLb1pJemowREFRY0RRZ0FFK0UxRnBVZzczYmhGdmp2SzlrMlhJeTZtQkU1MQpib2F0RU1qU053Z1l5ZW55blpZQWh3Z3dyTGhNY0FpT25SYzNXWGNyMGRrY2NvVnFXcVBhWVQ5T3hRPT0KLS0tLS1FTkQgUFVCTElDIEtFWS0tLS0tCg==";
    let body = json!({ "key": KEY }).to_string();
    let (server, client) = setup().await;
    mount(&server, "GET", "/api/merchant/pubkey", 200, &body).await;

    let key = client.pubkey().await.unwrap();

    assert_eq!(key.key, KEY);
    assert_reads_all::<MerchantPubKey>(&body);
}

#[tokio::test]
async fn qr_list_decodes_the_spec_example() {
    const LIST: &str = r#"{"list":[{"shortQrId":"OBJE","qrId":"XJ_DiM4rTd5V","amountType":"merchant",
        "pageUrl":"https://pay.mbnk.biz/XJ_DiM4rTd5V"}]}"#;
    let (server, client) = setup().await;
    mount(&server, "GET", "/api/merchant/qr/list", 200, LIST).await;

    let desks = client.qr_list().await.unwrap();

    assert_eq!(desks.len(), 1);
    let desk = &desks[0];
    assert_eq!(desk.short_qr_id, ShortQrId::new("OBJE"));
    assert_eq!(desk.qr_id, QrId::new("XJ_DiM4rTd5V"));
    assert_eq!(desk.amount_type, Some(QrAmountType::Merchant));
    assert_eq!(
        desk.page_url.as_deref(),
        Some("https://pay.mbnk.biz/XJ_DiM4rTd5V")
    );
    assert_reads_all_in::<QrCashDesk>(LIST, "list");
}

#[tokio::test]
async fn statement_decodes_the_spec_example() {
    const LIST: &str = r#"{"list":[{"invoiceId":"2205175v4MfatvmUL2oR","status":"success",
        "maskedPan":"444403******1902","date":"2024-06-01T14:15:22Z","paymentScheme":"bnpl_later_30",
        "amount":4200,"profitAmount":4100,"agentFee":500,"ccy":980,"approvalCode":"662476",
        "rrn":"060189181768","reference":"84d0070ee4e44667b31371d8f8813947","shortQrId":"OBJE",
        "destination":"Покупка щастя",
        "cancelList":[{"amount":4200,"ccy":980,"date":"2024-06-01T14:15:22Z","approvalCode":"662476",
            "rrn":"060189181768","maskedPan":"444403******1902"}],
        "splitReceiverList":[{"splitReceiverId":"sr_aB3dC5eF7g","amount":4200,"profit":4100,
            "agentFee":500}],
        "metadata":{"key1":"value1","key2":"value2"}}]}"#;
    let (server, client) = setup().await;
    mount(&server, "GET", "/api/merchant/statement", 200, LIST).await;

    let items = client
        .statement(&StatementQuery::since(at()))
        .await
        .unwrap();

    assert_eq!(items.len(), 1);
    let item = &items[0];
    assert_eq!(item.invoice_id, InvoiceId::new("2205175v4MfatvmUL2oR"));
    assert_eq!(item.status, InvoiceStatus::Success);
    assert_eq!(item.masked_pan, Some(MaskedPan::new("444403******1902")));
    assert_eq!(item.date, Some(at()));
    assert_eq!(item.payment_scheme, Some(PaymentScheme::BnplLater30));
    assert_eq!(item.amount, 4200);
    assert_eq!(item.profit_amount, Some(4100));
    assert_eq!(item.agent_fee, Some(500));
    assert_eq!(item.ccy, Currency::UAH);
    assert_eq!(item.approval_code.as_deref(), Some("662476"));
    assert_eq!(item.rrn, Some(Rrn::new("060189181768")));
    assert_eq!(
        item.reference.as_deref(),
        Some("84d0070ee4e44667b31371d8f8813947")
    );
    assert_eq!(item.short_qr_id, Some(ShortQrId::new("OBJE")));
    assert_eq!(item.destination.as_deref(), Some("Покупка щастя"));
    assert_eq!(item.cancel_list.len(), 1);
    let refund = &item.cancel_list[0];
    assert_eq!(refund.amount, 4200);
    assert_eq!(refund.ccy, Currency::UAH);
    assert_eq!(refund.date, Some(at()));
    assert_eq!(refund.approval_code.as_deref(), Some("662476"));
    assert_eq!(refund.rrn, Some(Rrn::new("060189181768")));
    assert_eq!(refund.masked_pan, Some(MaskedPan::new("444403******1902")));
    assert_eq!(item.split_receiver_list.len(), 1);
    let split = &item.split_receiver_list[0];
    assert_eq!(
        split.split_receiver_id,
        Some(SplitReceiverId::new("sr_aB3dC5eF7g"))
    );
    assert_eq!(
        (split.amount, split.profit, split.agent_fee),
        (Some(4200), Some(4100), Some(500))
    );
    assert_eq!(
        serde_json::Value::Object(item.metadata.clone()),
        json!({"key1": "value1", "key2": "value2"})
    );
    assert_reads_all_in::<StatementItem>(LIST, "list");
}

#[tokio::test]
async fn split_receivers_decode_the_spec_examples() {
    const LIST: &str = r#"{"list":[{"id":"sr_aB3dC5eF7g","edrpou":"1234567890",
        "name":"ФОП Іванов Іван Іванович"}]}"#;
    const ONE: &str = r#"{"id":"sr_aB3dC5eF7g","edrpou":"1234567890","name":"Іванов Іван",
        "status":"active","iban":"UA213996220000026007233566001"}"#;
    let (server, client) = setup().await;
    mount(
        &server,
        "GET",
        "/api/merchant/split-receiver/list",
        200,
        LIST,
    )
    .await;
    mount(
        &server,
        "GET",
        "/api/merchant/split-receiver/get-by-id",
        200,
        ONE,
    )
    .await;

    let receivers = client.split_receivers().await.unwrap();
    let one = client
        .split_receiver(&SplitReceiverId::new("sr_aB3dC5eF7g"))
        .await
        .unwrap();

    assert_eq!(receivers.len(), 1);
    let receiver = &receivers[0];
    assert_eq!(receiver.id, SplitReceiverId::new("sr_aB3dC5eF7g"));
    assert_eq!(receiver.edrpou.as_deref(), Some("1234567890"));
    assert_eq!(receiver.name.as_deref(), Some("ФОП Іванов Іван Іванович"));
    assert_reads_all_in::<SplitReceiver>(LIST, "list");
    assert_eq!(one.id, SplitReceiverId::new("sr_aB3dC5eF7g"));
    assert_eq!(one.edrpou.as_deref(), Some("1234567890"));
    assert_eq!(one.name.as_deref(), Some("Іванов Іван"));
    assert_eq!(one.status, SplitReceiverStatus::Active);
    assert_eq!(one.iban, Some(Iban::new("UA213996220000026007233566001")));
    assert_reads_all::<SplitReceiverDetails>(ONE);
}

#[tokio::test]
async fn create_subscription_decodes_the_spec_example() {
    const CREATED: &str =
        r#"{"subscriptionId":"s2_AbrCdXyZ13","pageUrl":"https://pay.mbnk.biz/s2_AbrCdXyZ13"}"#;
    let (server, client) = setup().await;
    mount(
        &server,
        "POST",
        "/api/merchant/subscription/create",
        200,
        CREATED,
    )
    .await;

    let created = client
        .create_subscription(&SubscriptionRequest::new(uah(4200), Interval::months(1)))
        .await
        .unwrap();

    assert_eq!(
        created.subscription_id,
        SubscriptionId::new("s2_AbrCdXyZ13")
    );
    assert_eq!(created.page_url, "https://pay.mbnk.biz/s2_AbrCdXyZ13");
    assert_reads_all::<CreatedSubscription>(CREATED);
}
