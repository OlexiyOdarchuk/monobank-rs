//! Subscriptions, monopay keys, split receivers, T2P and POS refunds against a mock
//! server. The tests named `..._decodes_the_spec_example` decode exactly the example of
//! each answer in the portal's spec (`specs/acquiring-portal.json`, v2412), put together
//! from the examples of its fields, and check that the model reads all of it
//! (`assert_reads_all`; the rest of the answers are in `spec_examples.rs`). The other
//! bodies are the samples of go-monobank-sdk's tests, kept for the cases the spec has no
//! example of (a failed card, a T2P answer with most fields missing, an empty 200).

#![cfg(feature = "tokio")]
#![allow(
    clippy::unwrap_used,
    reason = "helpers outside #[test] functions: clippy.toml allows unwrap only inside them"
)]

mod support;

use jiff::Timestamp;
use monobank_acquiring::invoice::WalletStatus;
use monobank_acquiring::monopay::{MonopayKey, MonopayKeyId, MonopayKeyImport};
use monobank_acquiring::pos::{
    CancelRef, PosCancelRequest, PosCancelResult, PosLanguage, PosRefund, PosRefundStatus,
};
use monobank_acquiring::split::SplitReceiverStatus;
use monobank_acquiring::subscription::{
    Interval, Subscription, SubscriptionId, SubscriptionList, SubscriptionListQuery,
    SubscriptionPaymentStatus, SubscriptionPayments, SubscriptionPaymentsQuery,
    SubscriptionRequest, SubscriptionStatus, SubscriptionWebhooks,
};
use monobank_acquiring::t2p::{
    ExternalPaymentId, T2pPayment, T2pPaymentType, T2pStatus, T2pTerminal,
};
use monobank_acquiring::{
    CardToken, Currency, Error, MaskedPan, Money, Rrn, SplitReceiverId, WalletId,
};
use serde_json::json;
use support::{
    assert_call, assert_reads_all, assert_reads_all_in, body, mount, nothing_sent, only_request,
    query, setup,
};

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
    assert_eq!(sub.summary.unwrap().total_paid, Some(3));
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
    assert_eq!(payments.pagination.unwrap().total_pages, Some(1));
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
    assert_eq!(terminals[0].terminal.as_deref(), Some("T1A"));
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
    let _ = client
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
    assert_eq!(started.status, None);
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

#[tokio::test]
async fn subscription_status_decodes_the_spec_example() {
    const STATUS: &str = r#"{"subscriptionId":"s2_AbrCdXyZ13","status":"active","startDate":"2024-06-01T14:15:22Z",
            "endDate":"2024-06-20T09:30:15Z","amount":4200,"ccy":980,"interval":"1m",
            "nextChargeDate":"2024-07-01T14:15:22Z",
            "cancellationDesc":"Скасовано за запитом користувача",
            "summary":{"totalPaid":3,"totalFailed":1},
            "walletData":{"cardToken":"67XZtXdR4NpKU3","walletId":"c1376a611e17b059aeaf96b73258da9c",
                          "status":"created","failureDescription":"Недостатньо коштів на картці"}}"#;
    let (server, client) = setup().await;
    mount(
        &server,
        "GET",
        "/api/merchant/subscription/status",
        200,
        STATUS,
    )
    .await;

    let sub = client
        .subscription_status(&SubscriptionId::new("s2_AbrCdXyZ13"))
        .await
        .unwrap();

    assert_eq!(sub.subscription_id, SubscriptionId::new("s2_AbrCdXyZ13"));
    assert_eq!(sub.status, SubscriptionStatus::Active);
    assert_eq!(sub.start_date.as_deref(), Some("2024-06-01T14:15:22Z"));
    assert_eq!(sub.end_date.as_deref(), Some("2024-06-20T09:30:15Z"));
    assert_eq!(sub.start_date_timestamp(), Some(at("2024-06-01T14:15:22Z")));
    assert_eq!(sub.end_date_timestamp(), Some(at("2024-06-20T09:30:15Z")));
    assert_eq!(
        sub.next_charge_date_timestamp(),
        Some(at("2024-07-01T14:15:22Z"))
    );
    assert_eq!(sub.amount(), Money::new(4200, Currency::UAH));
    assert_eq!(sub.interval.as_deref(), Some("1m"));
    assert_eq!(
        sub.next_charge_date.as_deref(),
        Some("2024-07-01T14:15:22Z")
    );
    assert_eq!(
        sub.cancellation_desc.as_deref(),
        Some("Скасовано за запитом користувача")
    );
    let summary = sub.summary.as_ref().unwrap();
    assert_eq!(
        (summary.total_paid, summary.total_failed),
        (Some(3), Some(1))
    );
    let wallet = sub.wallet_data.as_ref().unwrap();
    assert_eq!(wallet.card_token, Some(CardToken::new("67XZtXdR4NpKU3")));
    assert_eq!(
        wallet.wallet_id,
        WalletId::new("c1376a611e17b059aeaf96b73258da9c")
    );
    assert_eq!(wallet.status, WalletStatus::Created);
    assert_eq!(
        wallet.failure_description.as_deref(),
        Some("Недостатньо коштів на картці")
    );
    assert_reads_all::<Subscription>(STATUS);
}

#[tokio::test]
async fn subscription_list_decodes_the_spec_example() {
    const LIST: &str = r#"{"list":[{"subscriptionId":"s2_AbrCdXyZ13","amount":4200,"interval":"1m",
            "startDate":"2024-06-01T14:15:22Z","created":"2024-05-30T12:10:05Z",
            "nextChargeDate":"2024-07-01T14:15:22Z","endDate":"2024-09-01T14:15:22Z",
            "status":"active"}],
            "pagination":{"totalItems":5,"itemsPerPage":20,"currentPage":1,"totalPages":1}}"#;
    let (server, client) = setup().await;
    mount(&server, "GET", "/api/merchant/subscription/list", 200, LIST).await;

    let list = client
        .subscriptions(&SubscriptionListQuery::new(at("2024-05-01T00:00:00Z")))
        .await
        .unwrap();

    assert_eq!(list.list.len(), 1);
    let item = &list.list[0];
    assert_eq!(item.subscription_id, SubscriptionId::new("s2_AbrCdXyZ13"));
    assert_eq!(item.amount, 4200);
    assert_eq!(item.interval.as_deref(), Some("1m"));
    assert_eq!(item.start_date.as_deref(), Some("2024-06-01T14:15:22Z"));
    assert_eq!(item.created.as_deref(), Some("2024-05-30T12:10:05Z"));
    assert_eq!(
        item.next_charge_date.as_deref(),
        Some("2024-07-01T14:15:22Z")
    );
    assert_eq!(item.end_date.as_deref(), Some("2024-09-01T14:15:22Z"));
    assert_eq!(
        item.start_date_timestamp(),
        Some(at("2024-06-01T14:15:22Z"))
    );
    assert_eq!(item.created_timestamp(), Some(at("2024-05-30T12:10:05Z")));
    assert_eq!(
        item.next_charge_date_timestamp(),
        Some(at("2024-07-01T14:15:22Z"))
    );
    assert_eq!(item.end_date_timestamp(), Some(at("2024-09-01T14:15:22Z")));
    assert_eq!(item.status, SubscriptionStatus::Active);
    let page = list.pagination.as_ref().unwrap();
    assert_eq!(
        (
            page.total_items,
            page.items_per_page,
            page.current_page,
            page.total_pages
        ),
        (Some(5), Some(20), Some(1), Some(1))
    );
    // The whole page, so a key dropped from `pagination` fails too.
    assert_reads_all::<SubscriptionList>(LIST);
}

#[tokio::test]
async fn subscription_payments_decode_the_spec_example() {
    const PAYMENTS: &str = r#"{"payments":[{"amount":4200,"status":"success","chargedAt":"2024-06-01T14:15:22Z","ccy":980}],
            "pagination":{"totalItems":10,"itemsPerPage":20,"currentPage":1,"totalPages":1}}"#;
    let (server, client) = setup().await;
    mount(
        &server,
        "GET",
        "/api/merchant/subscription/payments",
        200,
        PAYMENTS,
    )
    .await;

    let payments = client
        .subscription_payments(&SubscriptionPaymentsQuery::new(
            SubscriptionId::new("s2_AbrCdXyZ13"),
            at("2024-05-01T00:00:00Z"),
        ))
        .await
        .unwrap();

    assert_eq!(payments.payments.len(), 1);
    let payment = &payments.payments[0];
    assert_eq!(payment.amount(), Money::new(4200, Currency::UAH));
    assert_eq!(payment.status, SubscriptionPaymentStatus::Success);
    assert_eq!(payment.charged_at.as_deref(), Some("2024-06-01T14:15:22Z"));
    assert_eq!(
        payment.charged_at_timestamp(),
        Some(at("2024-06-01T14:15:22Z"))
    );
    let page = payments.pagination.as_ref().unwrap();
    assert_eq!((page.total_items, page.total_pages), (Some(10), Some(1)));
    assert_reads_all::<SubscriptionPayments>(PAYMENTS);
}

#[tokio::test]
async fn monopay_key_list_and_import_decode_the_spec_examples() {
    const KEYS: &str = r#"{"result":[{"keyId":"28F91hHGtzoSFJ","keyValue":"LS0tLS1CRUdJTiBQVUJMSUMgS0VZLS0tLS0K...",
            "keyName":"my_key","expiresAt":"2026-02-02T15:04:05+03:00"}]}"#;
    const IMPORTED: &str = r#"{"result":{"keyId":"28F91hHGtzoSFJ"}}"#;
    let (server, client) = setup().await;
    mount(
        &server,
        "GET",
        "/api/merchant/monopay/pubkey-list",
        200,
        KEYS,
    )
    .await;
    mount(
        &server,
        "POST",
        "/api/merchant/monopay/pubkey-import",
        200,
        IMPORTED,
    )
    .await;

    let keys = client.monopay_keys().await.unwrap();
    let id = client
        .monopay_import_key(&MonopayKeyImport::new(
            "LS0tLS1CRUdJTiBQVUJMSUMgS0VZLS0tLS0K...",
        ))
        .await
        .unwrap();

    assert_eq!(keys.len(), 1);
    let key = &keys[0];
    assert_eq!(key.key_id, MonopayKeyId::new("28F91hHGtzoSFJ"));
    assert_eq!(
        key.key_value.as_deref(),
        Some("LS0tLS1CRUdJTiBQVUJMSUMgS0VZLS0tLS0K...")
    );
    assert_eq!(key.key_name.as_deref(), Some("my_key"));
    assert_eq!(key.expires_at.as_deref(), Some("2026-02-02T15:04:05+03:00"));
    // The offset is kept in the instant: 15:04:05 in +03:00 is 12:04:05 UTC.
    assert_eq!(key.expires_at_timestamp(), Some(at("2026-02-02T12:04:05Z")));
    assert_eq!(id, MonopayKeyId::new("28F91hHGtzoSFJ"));
    assert_reads_all_in::<MonopayKey>(KEYS, "result");
    // The import answer is read by a type of the crate: `src/report_names_tests.rs`.
}

#[tokio::test]
async fn t2p_terminals_and_status_decode_the_spec_examples() {
    const TERMINALS: &str = r#"{"list":[{"code":"56f27a30b94c4e8db5c3912e7d6af8b1","name":"Cats n Cash inc.","terminal":"MT500001"},
            {"code":"a4c7e0f19d2b487588e45c6fb2d31e9a","name":"Pobutovyi mahazyn","terminal":"MT000001"}]}"#;
    const PAYMENT: &str = r#"{"bank":"АТ Універсал Банк","terminal":"MT507582","paymentType":"purchase","amount":3500,
            "ccy":"UAH","status":"success","dataTime":"2026-04-21 23:01:54",
            "internalPaymentId":"f2224275-ba0a-4f58-b6f7-bd00df63b01c",
            "externalPaymentId":"18247112-4eac-4465-aa3c-c42c18f601eb","transactionId":"23417832268",
            "maskedPan":"44179274******76","cardMask":"visa","approvalCode":"125261",
            "rrn":"448571901425","responseCode":"1","errorMessage":null,"countryCard":"804"}"#;
    let (server, client) = setup().await;
    mount(
        &server,
        "GET",
        "/api/merchant/t2p/terminal/list",
        200,
        TERMINALS,
    )
    .await;
    mount(
        &server,
        "GET",
        "/api/merchant/t2p/terminal/payment/external/status",
        200,
        PAYMENT,
    )
    .await;

    let terminals = client.t2p_terminals().await.unwrap();
    let payment = client
        .t2p_payment_status(&ExternalPaymentId::new(
            "18247112-4eac-4465-aa3c-c42c18f601eb",
        ))
        .await
        .unwrap();

    assert_eq!(terminals.len(), 2);
    assert_eq!(terminals[0].code, "56f27a30b94c4e8db5c3912e7d6af8b1");
    assert_eq!(terminals[0].name.as_deref(), Some("Cats n Cash inc."));
    assert_eq!(terminals[0].terminal.as_deref(), Some("MT500001"));
    assert_eq!(terminals[1].terminal.as_deref(), Some("MT000001"));

    assert_eq!(payment.bank.as_deref(), Some("АТ Універсал Банк"));
    assert_eq!(payment.terminal.as_deref(), Some("MT507582"));
    assert_eq!(payment.payment_type, Some(T2pPaymentType::Purchase));
    assert_eq!(payment.amount(), Some(Money::new(3500, Currency::UAH)));
    assert_eq!(payment.status, Some(T2pStatus::Success));
    assert_eq!(payment.data_time.as_deref(), Some("2026-04-21 23:01:54"));
    assert_eq!(
        payment.internal_payment_id.as_deref(),
        Some("f2224275-ba0a-4f58-b6f7-bd00df63b01c")
    );
    assert_eq!(
        payment.external_payment_id,
        Some(ExternalPaymentId::new(
            "18247112-4eac-4465-aa3c-c42c18f601eb"
        ))
    );
    assert_eq!(payment.transaction_id.as_deref(), Some("23417832268"));
    assert_eq!(
        payment.masked_pan.as_ref().map(MaskedPan::as_str),
        Some("44179274******76")
    );
    assert_eq!(payment.card_mask.as_deref(), Some("visa"));
    assert_eq!(payment.approval_code.as_deref(), Some("125261"));
    assert_eq!(payment.rrn, Some(Rrn::new("448571901425")));
    assert_eq!(payment.response_code.as_deref(), Some("1"));
    assert_eq!(payment.error_message, None);
    assert_eq!(payment.country_card.as_deref(), Some("804"));
    assert_reads_all_in::<T2pTerminal>(TERMINALS, "list");
    assert_reads_all::<T2pPayment>(PAYMENT);
}

#[tokio::test]
async fn pos_cancel_and_status_decode_the_spec_examples() {
    const STARTED: &str = r#"{"status":"ok","tranId":"acq123456789"}"#;
    const REFUND: &str = r#"{"amount":4200,"cancelRef":"1234567890","createTime":"2026-10-01T10:30:00Z",
            "modifyTime":"2026-10-01T11:30:00Z","originalTranId":"acq123456789",
            "rrn":"060189181768","status":"new"}"#;
    let (server, client) = setup().await;
    mount(
        &server,
        "POST",
        "/api/merchant/pos-transaction-cancel",
        200,
        STARTED,
    )
    .await;
    mount(
        &server,
        "GET",
        "/api/merchant/pos-transaction-cancel/status",
        200,
        REFUND,
    )
    .await;

    let started = client
        .pos_cancel(&PosCancelRequest::new(Rrn::new("060189181768"), 4200))
        .await
        .unwrap();
    let refund = client
        .pos_cancel_status(&CancelRef::new("1234567890"))
        .await
        .unwrap();

    assert_eq!(started.status.as_deref(), Some("ok"));
    assert_eq!(started.tran_id.as_deref(), Some("acq123456789"));
    assert_eq!(refund.amount, Some(4200));
    assert_eq!(refund.cancel_ref, Some(CancelRef::new("1234567890")));
    assert_eq!(refund.create_time.as_deref(), Some("2026-10-01T10:30:00Z"));
    assert_eq!(refund.modify_time.as_deref(), Some("2026-10-01T11:30:00Z"));
    assert_eq!(
        refund.create_time_timestamp(),
        Some(at("2026-10-01T10:30:00Z"))
    );
    assert_eq!(
        refund.modify_time_timestamp(),
        Some(at("2026-10-01T11:30:00Z"))
    );
    assert_eq!(refund.original_tran_id.as_deref(), Some("acq123456789"));
    assert_eq!(refund.rrn, Some(Rrn::new("060189181768")));
    assert_eq!(refund.status, Some(PosRefundStatus::New));
    assert_reads_all::<PosCancelResult>(STARTED);
    assert_reads_all::<PosRefund>(REFUND);
}

/// The date fields stay text; their `*_timestamp()` helpers read RFC 3339 only. A plain
/// date (go-monobank-sdk's samples), a time without an offset, an empty or a missing
/// value give `None`: there is no instant to give without guessing a time zone.
#[test]
fn date_helpers_read_rfc3339_only() {
    use monobank_acquiring::monopay::MonopayKey;
    use monobank_acquiring::pos::PosRefund;
    use monobank_acquiring::subscription::{
        Subscription, SubscriptionListItem, SubscriptionPayment,
    };

    let not_instants = [
        json!("2026-01-01"),
        json!("2024-06-01T14:15:22"),
        json!("2024-06-01 14:15"),
        json!(""),
        json!(null),
    ];
    for text in not_instants {
        let refund: PosRefund =
            serde_json::from_value(json!({"createTime": text, "modifyTime": text})).unwrap();
        assert_eq!(refund.create_time_timestamp(), None, "{text}");
        assert_eq!(refund.modify_time_timestamp(), None, "{text}");

        let key: MonopayKey =
            serde_json::from_value(json!({"keyId": "k", "expiresAt": text})).unwrap();
        assert_eq!(key.expires_at_timestamp(), None, "{text}");

        let sub: Subscription = serde_json::from_value(json!({
            "subscriptionId": "s", "status": "active", "amount": 1, "ccy": 980,
            "interval": "1m", "startDate": text, "endDate": text, "nextChargeDate": text,
        }))
        .unwrap();
        assert_eq!(sub.start_date_timestamp(), None, "{text}");
        assert_eq!(sub.end_date_timestamp(), None, "{text}");
        assert_eq!(sub.next_charge_date_timestamp(), None, "{text}");

        let item: SubscriptionListItem = serde_json::from_value(json!({
            "subscriptionId": "s", "status": "active", "amount": 1, "interval": "1m",
            "startDate": text, "created": text, "nextChargeDate": text, "endDate": text,
        }))
        .unwrap();
        assert_eq!(item.start_date_timestamp(), None, "{text}");
        assert_eq!(item.created_timestamp(), None, "{text}");
        assert_eq!(item.next_charge_date_timestamp(), None, "{text}");
        assert_eq!(item.end_date_timestamp(), None, "{text}");
    }

    for text in ["2026-01-01", ""] {
        let payment: SubscriptionPayment = serde_json::from_value(
            json!({"amount": 1, "ccy": 980, "status": "success", "chargedAt": text}),
        )
        .unwrap();
        assert_eq!(payment.charged_at_timestamp(), None, "{text}");
    }
    // Missing: `chargedAt` defaults to "".
    let payment: SubscriptionPayment =
        serde_json::from_value(json!({"amount": 1, "ccy": 980, "status": "success"})).unwrap();
    assert_eq!(payment.charged_at_timestamp(), None);

    // Fractions of a second and a lower-case `z` are RFC 3339 too.
    let key: MonopayKey =
        serde_json::from_value(json!({"keyId": "k", "expiresAt": "2026-02-02t15:04:05.25z"}))
            .unwrap();
    assert_eq!(
        key.expires_at_timestamp(),
        Some(at("2026-02-02T15:04:05.25Z"))
    );
}
