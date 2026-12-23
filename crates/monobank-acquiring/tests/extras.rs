//! Subscriptions, monopay keys, split receivers, T2P and POS refunds against a mock
//! server. The portal renders the answers of these pages client-side; the bodies are
//! the samples of go-monobank-sdk's tests, which follow the portal's response schemas.

#![allow(
    clippy::unwrap_used,
    reason = "helpers outside #[test] functions: clippy.toml allows unwrap only inside them"
)]

mod support;

use jiff::Timestamp;
use monobank_acquiring::invoice::WalletStatus;
use monobank_acquiring::monopay::{MonopayKeyId, MonopayKeyImport};
use monobank_acquiring::pos::{CancelRef, PosCancelRequest, PosLanguage, PosRefundStatus, Rrn};
use monobank_acquiring::split::SplitReceiverStatus;
use monobank_acquiring::subscription::{
    Interval, SubscriptionId, SubscriptionListQuery, SubscriptionPaymentStatus,
    SubscriptionPaymentsQuery, SubscriptionRequest, SubscriptionStatus, SubscriptionWebhooks,
};
use monobank_acquiring::t2p::{ExternalPaymentId, T2pPaymentType, T2pStatus};
use monobank_acquiring::{Currency, Error, Money, SplitReceiverId};
use serde_json::json;
use support::{assert_call, body, mount, nothing_sent, only_request, query, setup};

fn at(text: &str) -> Timestamp {
    text.parse().unwrap()
}

#[tokio::test]
async fn create_subscription_sends_the_interval_as_text() {
    let (server, client) = setup().await;
    mount(
        &server,
        "POST",
        "/api/merchant/subscription/create",
        200,
        r#"{"subscriptionId":"sub-1","pageUrl":"https://pay.mbnk.biz/sub-1"}"#,
    )
    .await;

    let request = SubscriptionRequest::new(Money::new(9900, Currency::UAH), Interval::months(1))
        .redirect_url("https://example.com/back")
        .webhooks(
            SubscriptionWebhooks::new()
                .charge_url("https://example.com/charge")
                .status_url("https://example.com/status"),
        )
        .validity(std::time::Duration::from_secs(86_400));
    let created = client.create_subscription(&request).await.unwrap();

    let sent = only_request(&server).await;
    assert_call(&sent, "POST", "/api/merchant/subscription/create");
    assert_eq!(
        body(&sent),
        json!({
            "amount": 9900,
            "ccy": 980,
            "redirectUrl": "https://example.com/back",
            "webHookUrls": {"chargeUrl": "https://example.com/charge",
                            "statusUrl": "https://example.com/status"},
            "interval": "1m",
            "validity": 86400
        })
    );
    assert_eq!(created.subscription_id, SubscriptionId::new("sub-1"));
}

#[tokio::test]
async fn subscription_amounts_and_intervals_of_zero_are_refused() {
    let (server, client) = setup().await;
    let money = Money::new(9900, Currency::UAH);
    for request in [
        SubscriptionRequest::new(money, Interval::days(0)),
        SubscriptionRequest::new(Money::new(0, Currency::UAH), Interval::days(1)),
    ] {
        let err = client.create_subscription(&request).await.unwrap_err();
        assert!(matches!(err, Error::InvalidRequest(_)), "{err}");
    }
    for refund in [0, -100] {
        let err = client
            .cancel_subscription(&SubscriptionId::new("sub-1"), Some(refund))
            .await
            .unwrap_err();
        assert!(matches!(err, Error::InvalidRequest(_)), "{err}");
    }
    let from = at("2026-01-01T00:00:00Z");
    let err = client
        .subscriptions(&SubscriptionListQuery::new(from).limit(0))
        .await
        .unwrap_err();
    assert!(matches!(err, Error::InvalidRequest(_)), "{err}");
    let err = client
        .subscriptions(&SubscriptionListQuery::new(from).date_to(at("2025-01-01T00:00:00Z")))
        .await
        .unwrap_err();
    assert!(matches!(err, Error::InvalidRequest(_)), "{err}");
    assert!(nothing_sent(&server).await);
}

#[tokio::test]
async fn subscription_status_decodes_the_sample() {
    let (server, client) = setup().await;
    mount(
        &server,
        "GET",
        "/api/merchant/subscription/status",
        200,
        r#"{"subscriptionId":"sub-1","status":"active","startDate":"2026-01-01","amount":9900,
            "ccy":980,"interval":"1m","nextChargeDate":"2026-02-01",
            "summary":{"totalPaid":3,"totalFailed":0},
            "walletData":{"cardToken":"tok-secret","walletId":"w","status":"created"}}"#,
    )
    .await;

    let sub = client
        .subscription_status(&SubscriptionId::new("sub-1"))
        .await
        .unwrap();

    let sent = only_request(&server).await;
    assert_call(&sent, "GET", "/api/merchant/subscription/status");
    assert_eq!(query(&sent), [("subscriptionId".into(), "sub-1".into())]);
    assert_eq!(sub.status, SubscriptionStatus::Active);
    assert_eq!(sub.amount(), Money::new(9900, Currency::UAH));
    assert_eq!(sub.summary.unwrap().total_paid, 3);
    let wallet = sub.wallet_data.as_ref().unwrap();
    assert_eq!(wallet.status, WalletStatus::Created);
    assert!(!format!("{sub:?}").contains("tok-secret"));
}

#[tokio::test]
async fn subscription_payments_and_list_send_rfc3339_seconds_in_utc() {
    let (server, client) = setup().await;
    mount(
        &server,
        "GET",
        "/api/merchant/subscription/payments",
        200,
        r#"{"payments":[{"amount":9900,"ccy":980,"status":"success","chargedAt":"2026-02-01T00:00:00Z"}],
            "pagination":{"totalItems":1,"itemsPerPage":20,"currentPage":1,"totalPages":1}}"#,
    )
    .await;
    mount(
        &server,
        "GET",
        "/api/merchant/subscription/list",
        200,
        r#"{"list":[{"subscriptionId":"sub-1","amount":9900,"interval":"1m","startDate":"2026-01-01",
            "created":"2026-01-01","status":"active"}],
            "pagination":{"totalItems":1,"itemsPerPage":20,"currentPage":1,"totalPages":1}}"#,
    )
    .await;

    let from = at("2024-06-26T18:12:44.5+03:00");
    let to = at("2024-07-26T18:12:44+03:00");
    let payments = client
        .subscription_payments(
            &SubscriptionPaymentsQuery::new(SubscriptionId::new("sub-1"), from)
                .date_to(to)
                .limit(20)
                .page(1),
        )
        .await
        .unwrap();
    let list = client
        .subscriptions(
            &SubscriptionListQuery::new(from)
                .date_to(to)
                .status(SubscriptionStatus::Cancelled)
                .limit(5)
                .page(2),
        )
        .await
        .unwrap();

    let requests = server.received_requests().await.unwrap();
    assert_call(&requests[0], "GET", "/api/merchant/subscription/payments");
    assert_eq!(
        query(&requests[0]),
        [
            ("subscriptionId".into(), "sub-1".into()),
            ("dateFrom".into(), "2024-06-26T15:12:44Z".into()),
            ("dateTo".into(), "2024-07-26T15:12:44Z".into()),
            ("limit".into(), "20".into()),
            ("page".into(), "1".into())
        ]
    );
    assert_call(&requests[1], "GET", "/api/merchant/subscription/list");
    assert_eq!(
        query(&requests[1]),
        [
            ("status".into(), "cancelled".into()),
            ("limit".into(), "5".into()),
            ("page".into(), "2".into()),
            ("dateFrom".into(), "2024-06-26T15:12:44Z".into()),
            ("dateTo".into(), "2024-07-26T15:12:44Z".into())
        ]
    );
    assert_eq!(
        payments.payments[0].status,
        SubscriptionPaymentStatus::Success
    );
    assert_eq!(payments.pagination.unwrap().total_pages, 1);
    assert_eq!(list.list[0].subscription_id, SubscriptionId::new("sub-1"));
}

#[tokio::test]
async fn cancel_and_remove_subscription() {
    let (server, client) = setup().await;
    mount(&server, "POST", "/api/merchant/subscription/edit", 200, "").await;
    mount(
        &server,
        "POST",
        "/api/merchant/subscription/remove",
        200,
        "",
    )
    .await;

    let id = SubscriptionId::new("sub-1");
    client.cancel_subscription(&id, None).await.unwrap();
    client.cancel_subscription(&id, Some(500)).await.unwrap();
    client.remove_subscription(&id).await.unwrap();

    let requests = server.received_requests().await.unwrap();
    assert_call(&requests[0], "POST", "/api/merchant/subscription/edit");
    assert_eq!(
        body(&requests[0]),
        json!({"subscriptionId": "sub-1", "action": "cancel"})
    );
    assert_eq!(
        body(&requests[1]),
        json!({"subscriptionId": "sub-1", "action": "cancel", "refundAmount": 500})
    );
    assert_call(&requests[2], "POST", "/api/merchant/subscription/remove");
    assert_eq!(body(&requests[2]), json!({"subscriptionId": "sub-1"}));
}

#[tokio::test]
async fn monopay_keys_import_list_delete() {
    let (server, client) = setup().await;
    mount(
        &server,
        "POST",
        "/api/merchant/monopay/pubkey-import",
        200,
        r#"{"result":{"keyId":"key-1"}}"#,
    )
    .await;
    mount(
        &server,
        "GET",
        "/api/merchant/monopay/pubkey-list",
        200,
        r#"{"result":[{"keyId":"key-1","keyValue":"LS0t","keyName":"shop","expiresAt":"2027-01-01T00:00:00Z"}]}"#,
    )
    .await;
    mount(
        &server,
        "POST",
        "/api/merchant/monopay/pubkey-delete",
        200,
        "",
    )
    .await;

    let id = client
        .monopay_import_key(
            &MonopayKeyImport::new("LS0t")
                .name("shop")
                .expires_at(at("2027-01-01T00:00:00Z")),
        )
        .await
        .unwrap();
    let keys = client.monopay_keys().await.unwrap();
    client.monopay_delete_key(&id).await.unwrap();

    let requests = server.received_requests().await.unwrap();
    assert_call(&requests[0], "POST", "/api/merchant/monopay/pubkey-import");
    assert_eq!(
        body(&requests[0]),
        json!({"keyValue": "LS0t", "keyName": "shop", "expiresAt": "2027-01-01T00:00:00Z"})
    );
    assert_call(&requests[1], "GET", "/api/merchant/monopay/pubkey-list");
    assert_call(&requests[2], "POST", "/api/merchant/monopay/pubkey-delete");
    assert_eq!(body(&requests[2]), json!({"keyId": "key-1"}));
    assert_eq!(id, MonopayKeyId::new("key-1"));
    assert_eq!(keys[0].key_name.as_deref(), Some("shop"));
}

#[tokio::test]
async fn split_receivers_hide_personal_data_in_debug() {
    let (server, client) = setup().await;
    mount(
        &server,
        "GET",
        "/api/merchant/split-receiver/list",
        200,
        r#"{"list":[{"id":"sr_aB3dC5eF7g","edrpou":"1234567890","name":"Sub LLC"}]}"#,
    )
    .await;
    mount(
        &server,
        "GET",
        "/api/merchant/split-receiver/get-by-id",
        200,
        r#"{"id":"sr_aB3dC5eF7g","edrpou":"1234567890","name":"Іванов Іван","status":"blocked",
            "iban":"UA213223130000026007233566001"}"#,
    )
    .await;

    let list = client.split_receivers().await.unwrap();
    let one = client.split_receiver(&list[0].id).await.unwrap();

    let requests = server.received_requests().await.unwrap();
    assert_call(&requests[0], "GET", "/api/merchant/split-receiver/list");
    assert_call(
        &requests[1],
        "GET",
        "/api/merchant/split-receiver/get-by-id",
    );
    assert_eq!(
        query(&requests[1]),
        [("splitReceiverId".into(), "sr_aB3dC5eF7g".into())]
    );
    assert_eq!(one.id, SplitReceiverId::new("sr_aB3dC5eF7g"));
    assert_eq!(one.status, SplitReceiverStatus::Blocked);
    assert_eq!(one.name.as_deref(), Some("Іванов Іван"));
    let debug = format!("{list:?} {one:?}");
    for private in ["1234567890", "Іванов", "Sub LLC", "UA2132"] {
        assert!(!debug.contains(private), "{debug}");
    }
}

#[tokio::test]
async fn t2p_terminals_and_payment_status() {
    let (server, client) = setup().await;
    mount(
        &server,
        "GET",
        "/api/merchant/t2p/terminal/list",
        200,
        r#"{"list":[{"code":"t1","name":"Shop A","terminal":"T1A"}]}"#,
    )
    .await;
    mount(
        &server,
        "GET",
        "/api/merchant/t2p/terminal/payment/external/status",
        200,
        r#"{"bank":"АТ Універсал Банк","terminal":"MT000001","paymentType":"purchase","amount":4200,
            "ccy":"UAH","status":"success","internalPaymentId":"int-1","externalPaymentId":"ext-42",
            "transactionId":"tr-1","maskedPan":"414141******4141","cardMask":"Visa",
            "approvalCode":"123456","rrn":"123456789012","dataTime":"2026-09-22 10:00:00",
            "responseCode":"1","countryCard":"UA"}"#,
    )
    .await;

    let terminals = client.t2p_terminals().await.unwrap();
    let payment = client
        .t2p_payment_status(&ExternalPaymentId::new("ext-42"))
        .await
        .unwrap();

    let requests = server.received_requests().await.unwrap();
    assert_call(&requests[0], "GET", "/api/merchant/t2p/terminal/list");
    assert_call(
        &requests[1],
        "GET",
        "/api/merchant/t2p/terminal/payment/external/status",
    );
    assert_eq!(
        query(&requests[1]),
        [("externalPaymentId".into(), "ext-42".into())]
    );
    assert_eq!(terminals[0].terminal, "T1A");
    assert_eq!(payment.status, Some(T2pStatus::Success));
    assert_eq!(payment.payment_type, Some(T2pPaymentType::Purchase));
    assert_eq!(payment.amount(), Some(Money::new(4200, Currency::UAH)));
    assert!(!format!("{payment:?}").contains("414141"));
}

#[tokio::test]
async fn t2p_failure_decodes_with_most_fields_missing() {
    let (server, client) = setup().await;
    mount(
        &server,
        "GET",
        "/api/merchant/t2p/terminal/payment/external/status",
        200,
        r#"{"status":"rejected","externalPaymentId":"ext-1","errorMessage":"declined"}"#,
    )
    .await;

    let payment = client
        .t2p_payment_status(&ExternalPaymentId::new("ext-1"))
        .await
        .unwrap();

    assert_eq!(payment.status, Some(T2pStatus::Rejected));
    assert_eq!(payment.amount(), None);
    assert_eq!(payment.error_message.as_deref(), Some("declined"));
}

#[tokio::test]
async fn pos_cancel_sends_the_language_and_status_decodes() {
    let (server, client) = setup().await;
    mount(
        &server,
        "POST",
        "/api/merchant/pos-transaction-cancel",
        200,
        r#"{"status":"ok","tranId":"acq123456789"}"#,
    )
    .await;
    mount(
        &server,
        "GET",
        "/api/merchant/pos-transaction-cancel/status",
        200,
        r#"{"amount":4200,"cancelRef":"1234567890","createTime":"2026-01-01T00:00:00Z",
            "modifyTime":"2026-01-01T00:00:01Z","originalTranId":"acq123456789",
            "rrn":"060189181768","status":"new"}"#,
    )
    .await;

    let started = client
        .pos_cancel(&PosCancelRequest::new(Rrn::new("060189181768"), 4200))
        .await
        .unwrap();
    client
        .pos_cancel(&PosCancelRequest::new(Rrn::new("060189181768"), 100).language(PosLanguage::En))
        .await
        .unwrap();
    let refund = client
        .pos_cancel_status(&CancelRef::new("1234567890"))
        .await
        .unwrap();

    let requests = server.received_requests().await.unwrap();
    assert_call(&requests[0], "POST", "/api/merchant/pos-transaction-cancel");
    assert_eq!(requests[0].headers.get("accept-language").unwrap(), "uk");
    assert_eq!(
        body(&requests[0]),
        json!({"rrn": "060189181768", "amount": 4200})
    );
    assert_eq!(requests[1].headers.get("accept-language").unwrap(), "en");
    assert_call(
        &requests[2],
        "GET",
        "/api/merchant/pos-transaction-cancel/status",
    );
    assert_eq!(
        query(&requests[2]),
        [("cancelRef".into(), "1234567890".into())]
    );
    assert_eq!(started.tran_id.as_deref(), Some("acq123456789"));
    assert_eq!(refund.status, Some(PosRefundStatus::New));
    assert_eq!(refund.amount, Some(4200));

    server.reset().await;
    let err = client
        .pos_cancel(&PosCancelRequest::new(Rrn::new("060189181768"), 0))
        .await
        .unwrap_err();
    assert!(matches!(err, Error::InvalidRequest(_)), "{err}");
    assert!(nothing_sent(&server).await);
}

#[tokio::test]
async fn pos_cancel_reads_an_empty_200_as_started() {
    let (server, client) = setup().await;
    mount(
        &server,
        "POST",
        "/api/merchant/pos-transaction-cancel",
        200,
        "",
    )
    .await;

    let started = client
        .pos_cancel(&PosCancelRequest::new(Rrn::new("060189181768"), 100))
        .await
        .unwrap();

    only_request(&server).await;
    assert_eq!(started.status, "");
    assert_eq!(started.tran_id, None);
}

#[tokio::test]
async fn a_subscription_whose_card_failed_decodes() {
    let (server, client) = setup().await;
    mount(
        &server,
        "GET",
        "/api/merchant/subscription/status",
        200,
        r#"{"subscriptionId":"sub-1","status":"cancelled","amount":9900,"ccy":980,"interval":"1m",
            "walletData":{"walletId":"w","status":"failed","failureDescription":"declined"}}"#,
    )
    .await;

    let sub = client
        .subscription_status(&SubscriptionId::new("sub-1"))
        .await
        .unwrap();

    let wallet = sub.wallet_data.unwrap();
    assert_eq!(wallet.card_token, None);
    assert_eq!(wallet.status, WalletStatus::Failed);
    assert_eq!(wallet.failure_description.as_deref(), Some("declined"));
}

#[tokio::test]
async fn t2p_status_decodes_without_a_status() {
    let (server, client) = setup().await;
    mount(
        &server,
        "GET",
        "/api/merchant/t2p/terminal/payment/external/status",
        200,
        r#"{"externalPaymentId":"ext-1","amount":4200,"ccy":"UAH"}"#,
    )
    .await;

    let payment = client
        .t2p_payment_status(&ExternalPaymentId::new("ext-1"))
        .await
        .unwrap();

    assert_eq!(payment.status, None);
    assert_eq!(payment.amount(), Some(Money::new(4200, Currency::UAH)));
}
