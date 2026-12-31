//! Invoices and holds against a mock server. The answers are the examples of the
//! portal's pages (monobank.ua/api-docs/acquiring) unless a test says otherwise.

#![cfg(feature = "tokio")]
#![allow(
    clippy::unwrap_used,
    reason = "helpers outside #[test] functions: clippy.toml allows unwrap only inside them"
)]

mod support;

use std::time::Duration;

use monobank_acquiring::invoice::WalletStatus;
use monobank_acquiring::invoice::{
    CancelRequest, CancelStatus, CardData, CardNumberType, CreatedInvoice, DeviceTokenData,
    DirectPaymentRequest, DisplayType, FinalizeRequest, FinalizeResult, FinalizeStatus,
    FiscalCheckStatus, FiscalCheckType, FiscalizationSource, InvoiceRequest, InvoiceStatus,
    PaymentMethod, PaymentStatus, PaymentSystem, SyncCardData, SyncPaymentRequest,
    SyncPaymentSource,
};
use monobank_acquiring::order::{
    BasketItem, Discount, DiscountMode, DiscountType, FiscalItem, MerchantPaymInfo,
};
use monobank_acquiring::qr::QrId;
use monobank_acquiring::wallet::{WalletPaymentRequest, WalletPaymentSource};
use monobank_acquiring::{
    CardToken, Currency, Decimal, Email, Error, InitiationKind, InvoiceId, Money, PaymentType,
    RetryPolicy, SaveCardData, SplitReceiverId, WalletId, error_code,
};
use serde_json::json;
use support::{
    assert_call, assert_reads_all, body, mount, nothing_sent, only_request, query, setup,
    setup_with,
};

const STATUS: &str = r#"{
 "invoiceId": "p2_9ZgpZVsl3",
 "status": "success",
 "amount": 4200,
 "ccy": 980,
 "finalAmount": 4200,
 "createdDate": "2023-01-01T00:00:00Z",
 "modifiedDate": "2023-01-01T00:01:00Z",
 "reference": "84d0070ee4e44667b31371d8f8813947",
 "destination": "Покупка щастя",
 "paymentInfo": {
 "maskedPan": "444403******1902",
 "approvalCode": "662476",
 "rrn": "060189181768",
 "tranId": "13194036",
 "terminal": "MI001088",
 "bank": "Універсал Банк",
 "paymentSystem": "visa",
 "paymentMethod": "pan",
 "country": "804",
 "fee": 0,
 "agentFee": 0
 },
 "cancelList": [],
 "tipsInfo": null,
 "walletData": null
}"#;

const PAYMENT: &str = r#"{
 "invoiceId": "2210012MPLYwJjVUzchj",
 "status": "success",
 "amount": 4200,
 "ccy": 980,
 "createdDate": "2023-01-01T00:00:00Z",
 "modifiedDate": "2023-01-01T00:01:00Z",
 "failureReason": null,
 "tdsUrl": null
}"#;

fn uah(minor: i64) -> Money {
    Money::new(minor, Currency::UAH)
}

#[tokio::test]
async fn create_invoice_sends_every_field_and_the_cms_headers() {
    let (server, client) = setup_with(|b| b.cms("WooCommerce", "8.9")).await;
    let answer = r#"{"invoiceId":"p2_9ZgpZVsl3","pageUrl":"https://pay.mbnk.biz/p2_9ZgpZVsl3","appUrl":"monobank://pay/p2_9ZgpZVsl3"}"#;
    mount(&server, "POST", "/api/merchant/invoice/create", 200, answer).await;
    assert_reads_all::<CreatedInvoice>(answer);

    let order = MerchantPaymInfo::new()
        .reference("84d0070ee4e44667b31371d8f8813947")
        .destination("Покупка щастя")
        .comment("Покупка щастя")
        .customer_email("buyer@example.com")
        .discount(
            Discount::new(
                DiscountType::Discount,
                DiscountMode::Percent,
                "10".parse().unwrap(),
            )
            .tax(1)
            .tax(2),
        )
        .basket_item(
            BasketItem::new(
                "Табуретка",
                Decimal::from(2),
                2100,
                "d21da1c47f3c45fca10a10c32518bdeb",
            )
            .total(4200)
            .unit("шт.")
            .tax(1)
            .split_receiver(SplitReceiverId::new("sr_1")),
        )
        .basket_item(BasketItem::new(
            "Цукор",
            "0.285".parse().unwrap(),
            4000,
            "sugar",
        ))
        .metadata("order", "1042");
    let request = InvoiceRequest::new(uah(4200))
        .merchant_paym_info(order)
        .redirect_url("https://example.com/your/website/result/page")
        .success_url("https://example.com/ok")
        .fail_url("https://example.com/fail")
        .webhook_url("https://example.com/mono/acquiring/webhook")
        .validity(Duration::from_secs(3600))
        .payment_type(PaymentType::Hold)
        .qr_id(QrId::new("XJ_DiM4rTd5V"))
        .save_card(SaveCardData::new(WalletId::new(
            "69f780d841a0434aa535b08821f4822c",
        )))
        .agent_fee_percent("1.42".parse().unwrap())
        .display_type(DisplayType::Iframe)
        .with_app_url();
    let created = client.create_invoice(&request).await.unwrap();

    let sent = only_request(&server).await;
    assert_call(&sent, "POST", "/api/merchant/invoice/create");
    assert_eq!(sent.headers.get("x-cms").unwrap(), "WooCommerce");
    assert_eq!(sent.headers.get("x-cms-version").unwrap(), "8.9");
    assert_eq!(
        body(&sent),
        json!({
            "amount": 4200,
            "ccy": 980,
            "merchantPaymInfo": {
                "reference": "84d0070ee4e44667b31371d8f8813947",
                "destination": "Покупка щастя",
                "comment": "Покупка щастя",
                "customerEmails": ["buyer@example.com"],
                "discounts": [{"type": "DISCOUNT", "mode": "PERCENT", "value": 10, "tax": [1, 2]}],
                "basketOrder": [
                    {"name": "Табуретка", "qty": 2, "sum": 2100, "total": 4200, "unit": "шт.",
                     "code": "d21da1c47f3c45fca10a10c32518bdeb", "tax": [1],
                     "splitReceiverId": "sr_1"},
                    {"name": "Цукор", "qty": 0.285, "sum": 4000, "code": "sugar"}
                ],
                "metadata": {"order": "1042"}
            },
            "redirectUrl": "https://example.com/your/website/result/page",
            "successUrl": "https://example.com/ok",
            "failUrl": "https://example.com/fail",
            "webHookUrl": "https://example.com/mono/acquiring/webhook",
            "validity": 3600,
            "paymentType": "hold",
            "qrId": "XJ_DiM4rTd5V",
            "saveCardData": {"saveCard": true, "walletId": "69f780d841a0434aa535b08821f4822c"},
            "agentFeePercent": 1.42,
            "displayType": "iframe",
            "withAppUrl": true
        })
    );
    assert_eq!(created.invoice_id, InvoiceId::new("p2_9ZgpZVsl3"));
    assert_eq!(created.page_url, "https://pay.mbnk.biz/p2_9ZgpZVsl3");
    assert_eq!(
        created.app_url.as_deref(),
        Some("monobank://pay/p2_9ZgpZVsl3")
    );
}

#[tokio::test]
async fn create_invoice_sends_only_what_is_set() {
    let (server, client) = setup().await;
    mount(
        &server,
        "POST",
        "/api/merchant/invoice/create",
        200,
        r#"{"invoiceId":"i","pageUrl":"https://pay.mbnk.biz/i","appUrl":"https://mbnk.app/i"}"#,
    )
    .await;

    let created = client
        .create_invoice(&InvoiceRequest::new(Money::new(100, Currency::USD)))
        .await
        .unwrap();

    let sent = only_request(&server).await;
    assert!(sent.headers.get("x-cms").is_none());
    assert_eq!(body(&sent), json!({"amount": 100, "ccy": 840}));
    assert_eq!(created.app_url.as_deref(), Some("https://mbnk.app/i"));
}

#[tokio::test]
#[allow(deprecated)] // the deprecated tips fields are tested while they exist
async fn invoice_status_decodes_the_example() {
    let (server, client) = setup().await;
    mount(&server, "GET", "/api/merchant/invoice/status", 200, STATUS).await;

    let invoice = client
        .invoice_status(&InvoiceId::new("p2_9ZgpZVsl3"))
        .await
        .unwrap();

    let sent = only_request(&server).await;
    assert_call(&sent, "GET", "/api/merchant/invoice/status");
    assert_eq!(query(&sent), [("invoiceId".into(), "p2_9ZgpZVsl3".into())]);
    assert!(sent.body.is_empty());

    assert_eq!(invoice.status, InvoiceStatus::Success);
    assert!(invoice.status.is_terminal());
    assert_eq!(invoice.amount(), uah(4200));
    assert_eq!(invoice.final_amount(), Some(uah(4200)));
    assert_eq!(
        invoice.created_date.unwrap().to_string(),
        "2023-01-01T00:00:00Z"
    );
    assert_eq!(invoice.destination.as_deref(), Some("Покупка щастя"));
    let info = invoice.payment_info.as_ref().unwrap();
    assert_eq!(
        info.masked_pan.as_ref().unwrap().as_str(),
        "444403******1902"
    );
    assert_eq!(info.payment_system, Some(PaymentSystem::Visa));
    assert_eq!(info.payment_method, Some(PaymentMethod::Pan));
    assert_eq!(invoice.fee(), Some(uah(0)));
    assert!(invoice.cancel_list.is_empty());
    assert_eq!(invoice.wallet_data, None);
    assert_eq!(invoice.tips_info, None);
    let debug = format!("{invoice:?}");
    assert!(!debug.contains("444403"), "{debug}");
}

#[tokio::test]
#[allow(deprecated)] // the deprecated tips fields are tested while they exist
async fn invoice_status_decodes_refunds_a_wallet_and_new_values() {
    // The `ReDoc` spec's fields, and a status and payment method this version does not
    // know.
    let (server, client) = setup().await;
    mount(
        &server,
        "GET",
        "/api/merchant/invoice/status",
        200,
        r#"{"invoiceId":"i","status":"refunding","amount":4200,"ccy":980,
            "failureReason":"Неправильний CVV код","errCode":"59",
            "paymentInfo":{"maskedPan":"444403******1902","terminal":"T","paymentSystem":"amex",
                           "paymentMethod":"crypto"},
            "cancelList":[{"status":"success","amount":4200,"ccy":980,
                           "createdDate":"2023-01-02T00:00:00Z","modifiedDate":"2023-01-02T00:01:00Z",
                           "approvalCode":"662476","rrn":"060189181768","extRef":"refund-7"}],
            "walletData":{"cardToken":"67XZtXdR4NpKU3","walletId":"w1","status":"created"},
            "tipsInfo":{"employeeId":"3QFX7e7mZfo3R","amount":500},
            "somethingNew":{"a":1}}"#,
    )
    .await;

    let invoice = client.invoice_status(&InvoiceId::new("i")).await.unwrap();

    assert_eq!(invoice.status, InvoiceStatus::from("refunding"));
    assert!(!invoice.status.is_terminal());
    assert_eq!(invoice.err_code.as_deref(), Some("59"));
    let info = invoice.payment_info.as_ref().unwrap();
    assert_eq!(info.payment_system, Some(PaymentSystem::from("amex")));
    assert_eq!(info.payment_method, Some(PaymentMethod::from("crypto")));
    let refund = &invoice.cancel_list[0];
    assert_eq!(refund.status, CancelStatus::Success);
    assert_eq!(refund.amount(), Some(uah(4200)));
    assert_eq!(refund.ext_ref.as_deref(), Some("refund-7"));
    let wallet = invoice.wallet_data.as_ref().unwrap();
    assert_eq!(
        wallet.card_token.as_ref().unwrap().expose_secret(),
        "67XZtXdR4NpKU3"
    );
    assert_eq!(invoice.tips(), Some(uah(500)));
    let debug = format!("{invoice:?}");
    assert!(!debug.contains("67XZtXdR4NpKU3"), "{debug}");
}

#[tokio::test]
async fn cancel_invoice_full_sends_no_amount() {
    let (server, client) = setup().await;
    mount(
        &server,
        "POST",
        "/api/merchant/invoice/cancel",
        200,
        r#"{"status":"processing","createdDate":"2023-01-01T00:00:00Z","modifiedDate":"2023-01-01T00:00:00Z"}"#,
    )
    .await;

    let result = client
        .cancel_invoice(&CancelRequest::full(InvoiceId::new("p2_9ZgpZVsl3")))
        .await
        .unwrap();

    let sent = only_request(&server).await;
    assert_call(&sent, "POST", "/api/merchant/invoice/cancel");
    assert_eq!(body(&sent), json!({"invoiceId": "p2_9ZgpZVsl3"}));
    assert_eq!(result.status, CancelStatus::Processing);
}

#[tokio::test]
async fn cancel_invoice_partial_sends_amount_and_items() {
    let (server, client) = setup().await;
    mount(
        &server,
        "POST",
        "/api/merchant/invoice/cancel",
        200,
        r#"{"status":"success","createdDate":"2023-01-01T00:00:00Z","modifiedDate":"2023-01-01T00:00:00Z"}"#,
    )
    .await;

    let request = CancelRequest::partial(InvoiceId::new("i"), 2100)
        .ext_ref("refund-7")
        .item(
            FiscalItem::new("Табуретка", Decimal::from(1), 2100, "stool")
                .split_receiver(SplitReceiverId::new("sr_1")),
        );
    let _ = client.cancel_invoice(&request).await.unwrap();

    assert_eq!(
        body(&only_request(&server).await),
        json!({
            "invoiceId": "i",
            "extRef": "refund-7",
            "amount": 2100,
            "items": [{"name": "Табуретка", "qty": 1, "sum": 2100, "code": "stool",
                       "splitReceiverId": "sr_1"}]
        })
    );
}

#[tokio::test]
async fn zero_or_negative_amounts_are_refused_before_sending() {
    let (server, client) = setup().await;
    for amount in [0, -1] {
        let err = client
            .cancel_invoice(&CancelRequest::partial(InvoiceId::new("i"), amount))
            .await
            .unwrap_err();
        assert!(matches!(err, Error::InvalidRequest(_)), "{err}");
        let err = client
            .finalize_invoice(&FinalizeRequest::new(InvoiceId::new("i"), amount))
            .await
            .unwrap_err();
        assert!(matches!(err, Error::InvalidRequest(_)), "{err}");
    }
    let err = client
        .invoice_status(&InvoiceId::new(" "))
        .await
        .unwrap_err();
    assert!(matches!(err, Error::InvalidRequest(_)));
    assert!(nothing_sent(&server).await);
}

#[tokio::test]
async fn finalize_invoice_sends_the_amount() {
    let (server, client) = setup().await;
    let answer = r#"{"status":"success"}"#;
    mount(
        &server,
        "POST",
        "/api/merchant/invoice/finalize",
        200,
        answer,
    )
    .await;
    assert_reads_all::<FinalizeResult>(answer);

    let result =
        client
            .finalize_invoice(&FinalizeRequest::new(InvoiceId::new("i"), 3000).item(
                FiscalItem::new("Табуретка", Decimal::from(1), 3000, "stool"),
            ))
            .await
            .unwrap();

    let sent = only_request(&server).await;
    assert_call(&sent, "POST", "/api/merchant/invoice/finalize");
    assert_eq!(
        body(&sent),
        json!({"invoiceId": "i", "amount": 3000,
               "items": [{"name": "Табуретка", "qty": 1, "sum": 3000, "code": "stool"}]})
    );
    assert_eq!(result.status, FinalizeStatus::Success);
}

#[tokio::test]
async fn remove_invoice_accepts_an_empty_answer() {
    let (server, client) = setup().await;
    mount(&server, "POST", "/api/merchant/invoice/remove", 200, "").await;

    client.remove_invoice(&InvoiceId::new("i")).await.unwrap();

    let sent = only_request(&server).await;
    assert_call(&sent, "POST", "/api/merchant/invoice/remove");
    assert_eq!(body(&sent), json!({"invoiceId": "i"}));
}

#[tokio::test]
async fn payment_direct_sends_the_card_and_debug_hides_it() {
    let (server, client) = setup_with(|b| b.cms("OpenCart", "")).await;
    mount(
        &server,
        "POST",
        "/api/merchant/invoice/payment-direct",
        200,
        PAYMENT,
    )
    .await;

    let request =
        DirectPaymentRequest::new(uah(4200), CardData::new("4242424242424242", "0642", "123"))
            .merchant_paym_info(MerchantPaymInfo::new().reference("r"))
            .webhook_url("https://example.com/hook")
            .payment_type(PaymentType::Debit)
            .save_card(SaveCardData::without_wallet())
            .redirect_url("https://example.com/back")
            .initiation_kind(InitiationKind::Client);
    let debug = format!("{request:?}");
    assert!(
        !debug.contains("4242424242424242") && !debug.contains("0642"),
        "{debug}"
    );

    let result = client.payment_direct(&request).await.unwrap();

    let sent = only_request(&server).await;
    assert_call(&sent, "POST", "/api/merchant/invoice/payment-direct");
    assert_eq!(sent.headers.get("x-cms").unwrap(), "OpenCart");
    assert!(sent.headers.get("x-cms-version").is_none());
    assert_eq!(
        body(&sent),
        json!({
            "amount": 4200,
            "ccy": 980,
            "cardData": {"pan": "4242424242424242", "exp": "0642", "cvv": "123"},
            "merchantPaymInfo": {"reference": "r"},
            "webHookUrl": "https://example.com/hook",
            "paymentType": "debit",
            "saveCardData": {"saveCard": true},
            "redirectUrl": "https://example.com/back",
            "initiationKind": "client"
        })
    );
    assert_eq!(result.status, PaymentStatus::Success);
    assert_eq!(result.amount(), Some(uah(4200)));
    assert_eq!(result.tds_url, None);
}

/// The spec (v2412) lists `X-Cms` and `X-Cms-Version` for sync-payment too.
#[tokio::test]
async fn sync_payment_sends_the_cms_headers() {
    let (server, client) = setup_with(|b| b.cms("WooCommerce", "8.9")).await;
    mount(
        &server,
        "POST",
        "/api/merchant/invoice/sync-payment",
        200,
        STATUS,
    )
    .await;
    let google = DeviceTokenData::new("4111111111111111", "1230", "07").cryptogram("AgAAAAAA");
    client
        .sync_payment(&SyncPaymentRequest::new(
            uah(100),
            SyncPaymentSource::GooglePay(google),
        ))
        .await
        .unwrap();
    let sent = only_request(&server).await;
    assert_call(&sent, "POST", "/api/merchant/invoice/sync-payment");
    assert_eq!(sent.headers.get("x-cms").unwrap(), "WooCommerce");
    assert_eq!(sent.headers.get("x-cms-version").unwrap(), "8.9");
}

#[tokio::test]
async fn sync_payment_sends_one_source() {
    let (server, client) = setup().await;
    mount(
        &server,
        "POST",
        "/api/merchant/invoice/sync-payment",
        200,
        STATUS,
    )
    .await;

    let card = SyncCardData::new("4242424242424242", CardNumberType::Fpan, "0642", "05")
        .cvv("123")
        .cavv("AAABBBCCC")
        .ds_tran_id("xid")
        .token_requestor_id("40010030273")
        .mit("1")
        .sst(0)
        .tid("trace");
    let request = SyncPaymentRequest::new(uah(4200), SyncPaymentSource::Card(card))
        .reference("r")
        .destination("d");
    let invoice = client.sync_payment(&request).await.unwrap();

    let sent = only_request(&server).await;
    assert_call(&sent, "POST", "/api/merchant/invoice/sync-payment");
    assert_eq!(
        body(&sent),
        json!({
            "amount": 4200,
            "ccy": 980,
            "merchantPaymInfo": {"reference": "r", "destination": "d"},
            "cardData": {"pan": "4242424242424242", "type": "FPAN", "exp": "0642", "cvv": "123",
                         "eciIndicator": "05", "cavv": "AAABBBCCC", "dsTranId": "xid",
                         "tReqID": "40010030273", "mit": "1", "sst": 0, "tid": "trace"}
        })
    );
    assert_eq!(invoice.status, InvoiceStatus::Success);

    let (server, client) = setup().await;
    mount(
        &server,
        "POST",
        "/api/merchant/invoice/sync-payment",
        200,
        STATUS,
    )
    .await;
    let google = DeviceTokenData::new("4111111111111111", "1230", "07").cryptogram("AgAAAAAA");
    client
        .sync_payment(&SyncPaymentRequest::new(
            uah(100),
            SyncPaymentSource::GooglePay(google),
        ))
        .await
        .unwrap();
    assert_eq!(
        body(&only_request(&server).await),
        json!({"amount": 100, "ccy": 980,
               "googlePay": {"token": "4111111111111111", "exp": "1230", "eciIndicator": "07",
                             "cryptogram": "AgAAAAAA"}})
    );
}

#[tokio::test]
async fn receipt_reads_the_file() {
    let (server, client) = setup().await;
    mount(
        &server,
        "GET",
        "/api/merchant/invoice/receipt",
        200,
        r#"{"file":"CJFVBERi0xLj4QKJaqrr..."}"#,
    )
    .await;

    let receipt = client.receipt(&InvoiceId::new("i")).await.unwrap();

    let sent = only_request(&server).await;
    assert_call(&sent, "GET", "/api/merchant/invoice/receipt");
    assert_eq!(query(&sent), [("invoiceId".into(), "i".into())]);
    assert_eq!(receipt.file.as_deref(), Some("CJFVBERi0xLj4QKJaqrr..."));
}

#[tokio::test]
async fn send_receipt_is_sent_once_and_its_error_hides_the_address() {
    let (server, client) =
        setup_with(|b| b.retry(RetryPolicy::default().base_delay(Duration::from_millis(1)))).await;
    mount(
        &server,
        "GET",
        "/api/merchant/invoice/receipt",
        503,
        r#"{"errCode":"INTERNAL_ERROR","errText":"later"}"#,
    )
    .await;

    let err = client
        .send_receipt(&InvoiceId::new("i"), &Email::new("buyer@example.com"))
        .await
        .unwrap_err();

    let sent = only_request(&server).await;
    assert_eq!(
        query(&sent),
        [
            ("invoiceId".into(), "i".into()),
            ("email".into(), "buyer@example.com".into())
        ]
    );
    let shown = format!("{err} {err:?}");
    assert!(
        !shown.contains("buyer") && !shown.contains("example.com"),
        "{shown}"
    );
    assert!(!shown.contains(support::TOKEN), "{shown}");

    // The same answer to a plain receipt is repeated: it only reads.
    server.reset().await;
    mount(&server, "GET", "/api/merchant/invoice/receipt", 503, "{}").await;
    client.receipt(&InvoiceId::new("i")).await.unwrap_err();
    assert!(server.received_requests().await.unwrap().len() > 1);
}

#[tokio::test]
async fn fiscal_checks_decodes_the_split_receiver() {
    let (server, client) = setup().await;
    mount(
        &server,
        "GET",
        "/api/merchant/invoice/fiscal-checks",
        200,
        r#"{"checks":[{"id":"a2fd4aef-cdb8-4e25-9b36-b6d4672c554d","type":"sale","status":"done",
            "statusDescription":"","taxUrl":"https://cabinet.tax.gov.ua/cashregs/check",
            "fiscalizationSource":"monopay","splitReceiverId":"a1b2c3d4"}]}"#,
    )
    .await;

    let checks = client.fiscal_checks(&InvoiceId::new("i")).await.unwrap();

    assert_eq!(
        checks[0].split_receiver_id,
        Some(SplitReceiverId::new("a1b2c3d4"))
    );
}

#[tokio::test]
async fn fiscal_checks_decodes_the_example() {
    let (server, client) = setup().await;
    mount(
        &server,
        "GET",
        "/api/merchant/invoice/fiscal-checks",
        200,
        r#"{"checks":[{"id":"a2fd4aef-cdb8-4e25-9b36-b6d4672c554d","status":"done","type":"sale",
            "fiscalizationSource":"monopay","statusDescription":"",
            "taxUrl":"https://cabinet.tax.gov.ua/cashregs/check","file":"CJFVBERi0xLj4QKJaqrr..."}]}"#,
    )
    .await;

    let checks = client.fiscal_checks(&InvoiceId::new("i")).await.unwrap();

    let sent = only_request(&server).await;
    assert_call(&sent, "GET", "/api/merchant/invoice/fiscal-checks");
    assert_eq!(query(&sent), [("invoiceId".into(), "i".into())]);
    let check = &checks[0];
    assert_eq!(check.kind, FiscalCheckType::Sale);
    assert_eq!(check.status, FiscalCheckStatus::Done);
    assert_eq!(check.split_receiver_id, None);
    assert_eq!(
        check.fiscalization_source,
        Some(FiscalizationSource::Monopay)
    );
}

#[tokio::test]
async fn api_errors_keep_the_code() {
    let (server, client) = setup().await;
    mount(
        &server,
        "POST",
        "/api/merchant/invoice/cancel",
        400,
        r#"{"errCode":"WRONG_CANCEL_AMOUNT","errText":"already cancelled"}"#,
    )
    .await;

    let err = client
        .cancel_invoice(&CancelRequest::full(InvoiceId::new("i")))
        .await
        .unwrap_err();

    let Error::Api(api) = err else {
        panic!("{err:?}")
    };
    assert_eq!(api.code(), Some(error_code::WRONG_CANCEL_AMOUNT));
    assert_eq!(api.description(), Some("already cancelled"));
}

#[tokio::test]
async fn a_failed_card_save_without_a_token_decodes() {
    let (server, client) = setup().await;
    mount(
        &server,
        "GET",
        "/api/merchant/invoice/status",
        200,
        r#"{"invoiceId":"i","status":"success","amount":4200,"ccy":980,
            "walletData":{"walletId":"w","status":"failed"}}"#,
    )
    .await;

    let invoice = client.invoice_status(&InvoiceId::new("i")).await.unwrap();

    let wallet = invoice.wallet_data.unwrap();
    assert_eq!(wallet.status, WalletStatus::Failed);
    assert_eq!(wallet.card_token, None);
    assert_eq!(wallet.wallet_id, WalletId::new("w"));
}

#[tokio::test]
async fn a_refund_is_not_repeated_after_a_503() {
    let (server, client) =
        setup_with(|b| b.retry(RetryPolicy::default().base_delay(Duration::from_millis(1)))).await;
    mount(
        &server,
        "POST",
        "/api/merchant/invoice/cancel",
        503,
        r#"{"errCode":"INTERNAL_ERROR","errText":"later"}"#,
    )
    .await;

    let err = client
        .cancel_invoice(&CancelRequest::partial(InvoiceId::new("i"), 100))
        .await
        .unwrap_err();

    assert!(matches!(err, Error::Api(_)), "{err:?}");
    only_request(&server).await;
}

#[tokio::test]
async fn payments_of_zero_or_less_are_refused_before_sending() {
    let (server, client) = setup().await;
    for minor in [0, -1] {
        let err = client
            .payment_direct(&DirectPaymentRequest::new(
                uah(minor),
                CardData::new("4242424242424242", "0642", "123"),
            ))
            .await
            .unwrap_err();
        assert!(matches!(err, Error::InvalidRequest(_)), "{err}");
        let card = SyncCardData::new("4242424242424242", CardNumberType::Fpan, "0642", "05");
        let err = client
            .sync_payment(&SyncPaymentRequest::new(
                uah(minor),
                SyncPaymentSource::Card(card),
            ))
            .await
            .unwrap_err();
        assert!(matches!(err, Error::InvalidRequest(_)), "{err}");
        let err = client
            .wallet_payment(&WalletPaymentRequest::new(
                WalletPaymentSource::Card(CardToken::new("67XZtXdR4NpKU3")),
                uah(minor),
                InitiationKind::Merchant,
            ))
            .await
            .unwrap_err();
        assert!(matches!(err, Error::InvalidRequest(_)), "{err}");
    }
    assert!(nothing_sent(&server).await);
}

/// Refused before sending (matches go-monobank-sdk, #271 there): an amount of 0 or
/// less for `debit` (also when no type is set) and `hold`, an amount other than 0 for
/// `verification`, and a negative amount for a type the SDK does not know.
#[tokio::test]
async fn create_invoice_refuses_amounts_the_bank_refuses() {
    let (server, client) = setup().await;
    let cases = [
        (None, 0),
        (None, -1),
        (Some(PaymentType::Debit), 0),
        (Some(PaymentType::Debit), -1),
        (Some(PaymentType::Hold), 0),
        (Some(PaymentType::Hold), -1),
        (Some(PaymentType::Verification), 1),
        (Some(PaymentType::Verification), -1),
        (Some(PaymentType::Unknown("debit".into())), 0),
        (Some(PaymentType::Unknown("hold".into())), 0),
        (Some(PaymentType::Unknown("verification".into())), 1),
        (Some(PaymentType::from("instalment")), -1),
    ];
    for (kind, minor) in cases {
        let mut request = InvoiceRequest::new(uah(minor));
        if let Some(kind) = kind.clone() {
            request = request.payment_type(kind);
        }
        let err = client.create_invoice(&request).await.unwrap_err();
        assert!(
            matches!(err, Error::InvalidRequest(_)),
            "{kind:?} {minor}: {err:?}"
        );
        assert!(err.to_string().contains("amount"), "{err}");
    }
    assert!(nothing_sent(&server).await);
}

/// A type the SDK does not know may take amounts it cannot judge: only a negative one
/// is refused.
#[tokio::test]
async fn create_invoice_sends_positive_amounts_and_unknown_types() {
    let cases = [
        (None, 1),
        (Some(PaymentType::Debit), 1),
        (Some(PaymentType::Hold), 1),
        (Some(PaymentType::Hold), 4200),
        (Some(PaymentType::Unknown("hold".into())), 1),
        (Some(PaymentType::Unknown("verification".into())), 0),
        (Some(PaymentType::from("instalment")), 0),
        (Some(PaymentType::from("instalment")), 1),
    ];
    for (kind, minor) in cases {
        let (server, client) = setup().await;
        mount(
            &server,
            "POST",
            "/api/merchant/invoice/create",
            200,
            r#"{"invoiceId":"i","pageUrl":"https://pay.mbnk.biz/i"}"#,
        )
        .await;
        let mut request = InvoiceRequest::new(uah(minor));
        if let Some(kind) = kind.clone() {
            // A verification needs a saved card (the spec v2412), whatever the variant.
            if kind.as_str() == "verification" {
                request = request.save_card(SaveCardData::without_wallet());
            }
            request = request.payment_type(kind);
        }
        client
            .create_invoice(&request)
            .await
            .unwrap_or_else(|e| panic!("{kind:?} {minor}: {e:?}"));
        assert_eq!(body(&only_request(&server).await)["amount"], minor);
    }
}

fn discount(mode: DiscountMode, value: &str) -> Discount {
    Discount::new(DiscountType::Discount, mode, value.parse().unwrap())
}

fn order_with(info: MerchantPaymInfo) -> InvoiceRequest {
    InvoiceRequest::new(uah(4200)).merchant_paym_info(info)
}

fn metadata_of(entries: usize) -> MerchantPaymInfo {
    (0..entries).fold(MerchantPaymInfo::new(), |info, i| {
        info.metadata(format!("key{i}"), "value")
    })
}

/// The request rules of the portal's spec v2412 that shape a request: refused before
/// anything is sent.
#[tokio::test]
async fn create_invoice_refuses_the_request_rules_of_the_spec() {
    let (server, client) = setup().await;
    let verification = || InvoiceRequest::new(uah(0)).payment_type(PaymentType::Verification);
    let mut not_saved = SaveCardData::new(WalletId::new("w"));
    not_saved.save_card = false;
    let line = || BasketItem::new("Табуретка", Decimal::from(1), 4200, "d21da1c4");
    let cases = [
        // `verification` needs `saveCardData.saveCard: true`.
        ("verification without saveCardData", verification()),
        (
            "verification with saveCard false",
            verification().save_card(not_saved),
        ),
        (
            "an unknown type spelled verification, without saveCardData",
            InvoiceRequest::new(uah(0)).payment_type(PaymentType::Unknown("verification".into())),
        ),
        // `destination` and `comment`: `maxLength: 280`.
        (
            "destination of 281 characters",
            order_with(MerchantPaymInfo::new().destination("я".repeat(281))),
        ),
        (
            "comment of 281 characters",
            order_with(MerchantPaymInfo::new().comment("я".repeat(281))),
        ),
        // `metadata`: at most 10 entries.
        ("metadata of 11 entries", order_with(metadata_of(11))),
        // A discount's `value`: `minimum: 0.01`, `multipleOf: 0.01`; VALUE in whole
        // kopiykas.
        (
            "a percent of 0",
            order_with(MerchantPaymInfo::new().discount(discount(DiscountMode::Percent, "0"))),
        ),
        (
            "a percent of 0.005",
            order_with(MerchantPaymInfo::new().discount(discount(DiscountMode::Percent, "0.005"))),
        ),
        (
            "a percent with three decimals",
            order_with(MerchantPaymInfo::new().discount(discount(DiscountMode::Percent, "10.505"))),
        ),
        (
            "a value that is not whole kopiykas",
            order_with(MerchantPaymInfo::new().discount(discount(DiscountMode::Value, "300.5"))),
        ),
        (
            "a value of 0",
            order_with(MerchantPaymInfo::new().discount(discount(DiscountMode::Value, "0"))),
        ),
        (
            "a mode the SDK does not know, with three decimals",
            order_with(
                MerchantPaymInfo::new().discount(discount(DiscountMode::from("FIXED"), "1.005")),
            ),
        ),
        (
            "a basket line's discount of 0",
            order_with(
                MerchantPaymInfo::new()
                    .basket_item(line().discount(discount(DiscountMode::Percent, "0"))),
            ),
        ),
    ];
    for (what, request) in cases {
        let err = client.create_invoice(&request).await.unwrap_err();
        assert!(matches!(err, Error::InvalidRequest(_)), "{what}: {err:?}");
    }
    assert!(nothing_sent(&server).await);
}

/// The edges of the same rules are sent.
#[tokio::test]
async fn create_invoice_sends_the_edges_of_the_spec_rules() {
    let line = || BasketItem::new("Табуретка", Decimal::from(1), 4200, "d21da1c4");
    let cases = [
        order_with(
            MerchantPaymInfo::new()
                .destination("я".repeat(280))
                .comment("я".repeat(280)),
        ),
        order_with(metadata_of(10)),
        order_with(MerchantPaymInfo::new().discount(discount(DiscountMode::Percent, "0.01"))),
        order_with(MerchantPaymInfo::new().discount(discount(DiscountMode::Percent, "10.5"))),
        order_with(MerchantPaymInfo::new().discount(discount(DiscountMode::Value, "1"))),
        order_with(MerchantPaymInfo::new().discount(discount(DiscountMode::Value, "300"))),
        order_with(MerchantPaymInfo::new().discount(discount(DiscountMode::from("FIXED"), "0.5"))),
        order_with(
            MerchantPaymInfo::new()
                .basket_item(line().discount(discount(DiscountMode::Percent, "99.99"))),
        ),
        InvoiceRequest::new(uah(0))
            .payment_type(PaymentType::Verification)
            .save_card(SaveCardData::without_wallet()),
    ];
    for request in cases {
        let (server, client) = setup().await;
        mount(
            &server,
            "POST",
            "/api/merchant/invoice/create",
            200,
            r#"{"invoiceId":"i","pageUrl":"https://pay.mbnk.biz/i"}"#,
        )
        .await;
        client
            .create_invoice(&request)
            .await
            .unwrap_or_else(|e| panic!("{request:?}: {e:?}"));
        only_request(&server).await;
    }
}

/// payment-direct: `redirectUrl` is required with `initiationKind=client`, and the order
/// data has the same rules as an invoice's.
#[tokio::test]
async fn payment_direct_refuses_the_request_rules_of_the_spec() {
    let (server, client) = setup().await;
    let direct =
        || DirectPaymentRequest::new(uah(4200), CardData::new("4242424242424242", "0642", "123"));
    let cases = [
        (
            "client without redirectUrl",
            direct().initiation_kind(InitiationKind::Client),
        ),
        (
            "client with a blank redirectUrl",
            direct()
                .initiation_kind(InitiationKind::Client)
                .redirect_url(" "),
        ),
        (
            "an unknown kind spelled client, without redirectUrl",
            direct().initiation_kind(InitiationKind::Unknown("client".into())),
        ),
        (
            "destination of 281 characters",
            direct().merchant_paym_info(MerchantPaymInfo::new().destination("я".repeat(281))),
        ),
        (
            "metadata of 11 entries",
            direct().merchant_paym_info(metadata_of(11)),
        ),
        (
            "a discount of 0.001",
            direct().merchant_paym_info(
                MerchantPaymInfo::new().discount(discount(DiscountMode::Percent, "0.001")),
            ),
        ),
    ];
    for (what, request) in cases {
        let err = client.payment_direct(&request).await.unwrap_err();
        assert!(matches!(err, Error::InvalidRequest(_)), "{what}: {err:?}");
    }
    assert!(nothing_sent(&server).await);

    // `merchant`, or no kind, needs no redirectUrl.
    for request in [direct().initiation_kind(InitiationKind::Merchant), direct()] {
        let (server, client) = setup().await;
        mount(
            &server,
            "POST",
            "/api/merchant/invoice/payment-direct",
            200,
            PAYMENT,
        )
        .await;
        client
            .payment_direct(&request)
            .await
            .unwrap_or_else(|e| panic!("{request:?}: {e:?}"));
        only_request(&server).await;
    }
}

/// wallet payment: the order data has the same rules as an invoice's. `redirectUrl` is
/// not required with `initiationKind=client` here: the spec says so of payment-direct
/// only.
#[tokio::test]
async fn wallet_payment_refuses_the_order_rules_of_the_spec() {
    let (server, client) = setup().await;
    let wallet = |kind| {
        WalletPaymentRequest::new(
            WalletPaymentSource::Card(CardToken::new("67XZtXdR4NpKU3")),
            uah(4200),
            kind,
        )
    };
    let cases = [
        (
            "comment of 281 characters",
            wallet(InitiationKind::Merchant)
                .merchant_paym_info(MerchantPaymInfo::new().comment("я".repeat(281))),
        ),
        (
            "metadata of 11 entries",
            wallet(InitiationKind::Merchant).merchant_paym_info(metadata_of(11)),
        ),
        (
            "a VALUE discount of 300.5",
            wallet(InitiationKind::Merchant).merchant_paym_info(
                MerchantPaymInfo::new().discount(discount(DiscountMode::Value, "300.5")),
            ),
        ),
    ];
    for (what, request) in cases {
        let err = client.wallet_payment(&request).await.unwrap_err();
        assert!(matches!(err, Error::InvalidRequest(_)), "{what}: {err:?}");
    }
    assert!(nothing_sent(&server).await);

    let (server, client) = setup().await;
    mount(
        &server,
        "POST",
        "/api/merchant/wallet/payment",
        200,
        PAYMENT,
    )
    .await;
    client
        .wallet_payment(
            &wallet(InitiationKind::Client)
                .merchant_paym_info(metadata_of(10).destination("я".repeat(280))),
        )
        .await
        .unwrap();
    only_request(&server).await;
}

#[tokio::test]
async fn a_verification_invoice_of_zero_is_sent() {
    let (server, client) = setup().await;
    mount(
        &server,
        "POST",
        "/api/merchant/invoice/create",
        200,
        r#"{"invoiceId":"i","pageUrl":"https://pay.mbnk.biz/i"}"#,
    )
    .await;

    client
        .create_invoice(
            &InvoiceRequest::new(uah(0))
                .payment_type(PaymentType::Verification)
                .save_card(SaveCardData::new(WalletId::new("w"))),
        )
        .await
        .unwrap();

    assert_eq!(
        body(&only_request(&server).await),
        json!({"amount": 0, "ccy": 980, "paymentType": "verification",
               "saveCardData": {"saveCard": true, "walletId": "w"}})
    );
}

#[tokio::test]
async fn a_basket_line_discount_sends_its_tax_rates() {
    let (server, client) = setup().await;
    mount(
        &server,
        "POST",
        "/api/merchant/invoice/create",
        200,
        r#"{"invoiceId":"i","pageUrl":"https://pay.mbnk.biz/i"}"#,
    )
    .await;
    let surcharge = Discount::new(
        DiscountType::ExtraCharge,
        DiscountMode::Value,
        "300".parse().unwrap(),
    );
    let line = BasketItem::new("Цукор", Decimal::from(1), 4200, "sugar")
        .discount(surcharge.clone().tax(3))
        .discount(surcharge);

    client
        .create_invoice(
            &InvoiceRequest::new(uah(4200))
                .merchant_paym_info(MerchantPaymInfo::new().basket_item(line)),
        )
        .await
        .unwrap();

    assert_eq!(
        body(&only_request(&server).await)["merchantPaymInfo"]["basketOrder"][0]["discounts"],
        json!([{"type": "EXTRA_CHARGE", "mode": "VALUE", "value": 300, "tax": [3]},
               {"type": "EXTRA_CHARGE", "mode": "VALUE", "value": 300}])
    );
}

#[tokio::test]
async fn verification_is_refused_for_payments_by_card_data_and_by_token() {
    let (server, client) = setup().await;
    let direct =
        DirectPaymentRequest::new(uah(100), CardData::new("4242424242424242", "0642", "123"));
    let wallet = WalletPaymentRequest::new(
        WalletPaymentSource::Card(CardToken::new("67XZtXdR4NpKU3")),
        uah(100),
        InitiationKind::Merchant,
    );

    // A real verification has amount 0: the payment type is what to report.
    let direct_of_zero =
        DirectPaymentRequest::new(uah(0), CardData::new("4242424242424242", "0642", "123"))
            .payment_type(PaymentType::Verification);
    let wallet_of_zero = WalletPaymentRequest::new(
        WalletPaymentSource::Card(CardToken::new("67XZtXdR4NpKU3")),
        uah(0),
        InitiationKind::Merchant,
    )
    .payment_type(PaymentType::Verification);
    for err in [
        client.payment_direct(&direct_of_zero).await.unwrap_err(),
        client.wallet_payment(&wallet_of_zero).await.unwrap_err(),
    ] {
        assert!(err.to_string().contains("verification"), "{err}");
    }

    for kind in [
        PaymentType::Verification,
        PaymentType::Unknown("verification".into()),
    ] {
        let err = client
            .payment_direct(&direct.clone().payment_type(kind.clone()))
            .await
            .unwrap_err();
        assert!(matches!(err, Error::InvalidRequest(_)), "{err:?}");
        assert!(err.to_string().contains("paymentType"), "{err}");

        let err = client
            .wallet_payment(&wallet.clone().payment_type(kind))
            .await
            .unwrap_err();
        assert!(matches!(err, Error::InvalidRequest(_)), "{err:?}");
        assert!(err.to_string().contains("paymentType"), "{err}");
    }
    assert!(nothing_sent(&server).await);
}

/// `tipsInfo` of the `ReDoc` spec v2410 (the portal no longer has it). The schema requires
/// `employeeId` and gives it no example, so it takes the employee list's example id;
/// `amount` is the schema's example.
#[test]
#[allow(deprecated)] // the deprecated tips are read while the bank may send them
fn tips_info_reads_the_v2410_schema() {
    assert_reads_all::<monobank_acquiring::invoice::TipsInfo>(
        r#"{"employeeId":"3QFX7e7mZfo3R","amount":4200}"#,
    );
}
