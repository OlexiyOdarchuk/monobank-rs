//! Merchant data, statement, QR cash desks and saved cards against a mock server. The
//! answers are the examples of the portal's pages (monobank.ua/api-docs/acquiring)
//! unless a test says otherwise.

#![cfg(feature = "tokio")]
#![allow(
    clippy::unwrap_used,
    reason = "helpers outside #[test] functions: clippy.toml allows unwrap only inside them"
)]

mod support;

use jiff::Timestamp;
// Deprecated, and tested while it exists.
#[allow(deprecated)]
use monobank_acquiring::EmployeeId;
#[allow(deprecated)]
use monobank_acquiring::merchant::Employee;
use monobank_acquiring::merchant::{
    MerchantDetails, MerchantId, PaymentScheme, StatementQuery, Submerchant,
};
use monobank_acquiring::qr::{QrAmountType, QrDetails, QrId, ShortQrId};
use monobank_acquiring::wallet::{WalletCard, WalletPaymentRequest, WalletPaymentSource};
use monobank_acquiring::{
    CardToken, Currency, Error, InitiationKind, InvoiceId, Money, PaymentType, RetryPolicy, Secret,
    SplitReceiverId, SubmerchantCode, WalletId,
};
use serde_json::json;
use support::{
    assert_call, assert_reads_all, assert_reads_all_in, body, mount, nothing_sent, only_request,
    query, setup, setup_with,
};

fn at(second: i64) -> Timestamp {
    Timestamp::from_second(second).unwrap()
}

#[tokio::test]
async fn merchant_details_decodes_the_example() {
    let (server, client) = setup().await;
    let answer = r#"{"merchantId":"12o4Vv7EWy","merchantName":"Your Favourite Company","edrpou":"4242424242"}"#;
    mount(&server, "GET", "/api/merchant/details", 200, answer).await;
    assert_reads_all::<MerchantDetails>(answer);

    let me = client.merchant_details().await.unwrap();

    let sent = only_request(&server).await;
    assert_call(&sent, "GET", "/api/merchant/details");
    assert_eq!(sent.url.query(), None);
    assert_eq!(me.merchant_id, MerchantId::new("12o4Vv7EWy"));
    assert_eq!(me.merchant_name.as_deref(), Some("Your Favourite Company"));
    assert_eq!(me.edrpou.as_deref(), Some("4242424242"));
}

#[tokio::test]
async fn pubkey_decodes_the_example() {
    let (server, client) = setup().await;
    mount(
        &server,
        "GET",
        "/api/merchant/pubkey",
        200,
        r#"{"key":"LS0tLS1CRUdJTiBQVUJMSUMgS0VZLS0tLS0K"}"#,
    )
    .await;

    let key = client.pubkey().await.unwrap();

    assert_call(&only_request(&server).await, "GET", "/api/merchant/pubkey");
    assert_eq!(key.key, "LS0tLS1CRUdJTiBQVUJMSUMgS0VZLS0tLS0K");
}

#[tokio::test]
async fn statement_sends_the_period_and_decodes_the_example() {
    let (server, client) = setup().await;
    mount(
        &server,
        "GET",
        "/api/merchant/statement",
        200,
        r#"{"list":[{"invoiceId":"2205175v4MfatvmUL2oR","status":"success",
            "maskedPan":"444403******1902","date":"2023-01-01T12:00:00Z","amount":4200,"ccy":980,
            "profitAmount":4100,"reference":"84d0070ee4e44667b31371d8f8813947",
            "destination":"Покупка щастя","approvalCode":"662476","rrn":"060189181768",
            "paymentScheme":"full","shortQrId":null,"cancelList":[
              {"amount":4200,"ccy":980,"date":"2023-01-02T12:00:00Z","approvalCode":"662476",
               "rrn":"060189181768","maskedPan":"444403******1902"}],
            "metadata":{"order":"1042"}}]}"#,
    )
    .await;

    let query_ = StatementQuery::since(at(1_672_531_200))
        .to(at(1_672_617_600))
        .submerchant(SubmerchantCode::new("0a8637b3bccb42aa93fdeb791b8b58e9"));
    let items = client.statement(&query_).await.unwrap();

    let sent = only_request(&server).await;
    assert_call(&sent, "GET", "/api/merchant/statement");
    assert_eq!(
        query(&sent),
        [
            ("from".into(), "1672531200".into()),
            ("to".into(), "1672617600".into()),
            ("code".into(), "0a8637b3bccb42aa93fdeb791b8b58e9".into())
        ]
    );
    let item = &items[0];
    assert_eq!(item.invoice_id, InvoiceId::new("2205175v4MfatvmUL2oR"));
    assert_eq!(item.amount(), Money::new(4200, Currency::UAH));
    assert_eq!(item.profit_amount(), Some(Money::new(4100, Currency::UAH)));
    assert_eq!(item.payment_scheme, Some(PaymentScheme::Full));
    assert_eq!(item.short_qr_id, None);
    assert_eq!(
        item.cancel_list[0].amount(),
        Money::new(4200, Currency::UAH)
    );
    assert_eq!(
        item.metadata.get("order").and_then(|v| v.as_str()),
        Some("1042")
    );
    let debug = format!("{items:?}");
    assert!(!debug.contains("444403"), "{debug}");
}

#[tokio::test]
async fn statement_sends_whole_seconds_and_refuses_a_bad_period() {
    let (server, client) = setup().await;
    mount(
        &server,
        "GET",
        "/api/merchant/statement",
        200,
        r#"{"list":null}"#,
    )
    .await;

    let from = Timestamp::from_millisecond(1_672_531_200_999).unwrap();
    assert!(
        client
            .statement(&StatementQuery::since(from))
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        query(&only_request(&server).await),
        [("from".into(), "1672531200".into())]
    );

    server.reset().await;
    for bad in [
        StatementQuery::since(at(0)),
        StatementQuery::since(at(-5)),
        StatementQuery::since(at(100)).to(at(99)),
    ] {
        let err = client.statement(&bad).await.unwrap_err();
        assert!(matches!(err, Error::InvalidRequest(_)), "{err}");
    }
    assert!(nothing_sent(&server).await);
}

#[tokio::test]
#[allow(deprecated)] // the deprecated employee list is tested while it exists
async fn submerchants_and_employees_hide_personal_data_in_debug() {
    let (server, client) = setup().await;
    let submerchant_list = r#"{"list":[{"code":"0a8637b3bccb42aa93fdeb791b8b58e9","iban":"UA213996220000026007233566001",
            "edrpou":"4242424242","owner":"ТОВ Ворона"}]}"#;
    mount(
        &server,
        "GET",
        "/api/merchant/submerchant/list",
        200,
        submerchant_list,
    )
    .await;
    assert_reads_all_in::<Submerchant>(submerchant_list, "list");
    // The ReDoc spec v2410's example; the portal no longer has the call.
    let employee_list =
        r#"{"list":[{"id":"3QFX7e7mZfo3R","name":"Артур Дент","extRef":"abra_kadabra"}]}"#;
    mount(
        &server,
        "GET",
        "/api/merchant/employee/list",
        200,
        employee_list,
    )
    .await;
    assert_reads_all_in::<Employee>(employee_list, "list");

    let submerchants = client.submerchants().await.unwrap();
    let employees = client.employees().await.unwrap();

    let requests = server.received_requests().await.unwrap();
    assert_call(&requests[0], "GET", "/api/merchant/submerchant/list");
    assert_call(&requests[1], "GET", "/api/merchant/employee/list");
    assert_eq!(submerchants[0].owner.as_deref(), Some("ТОВ Ворона"));
    assert_eq!(
        submerchants[0].iban.as_ref().unwrap().as_str(),
        "UA213996220000026007233566001"
    );
    assert_eq!(employees[0].id, EmployeeId::new("3QFX7e7mZfo3R"));
    assert_eq!(employees[0].name, "Артур Дент");
    let debug = format!("{submerchants:?} {employees:?}");
    for private in ["Ворона", "4242424242", "UA2139", "Артур"] {
        assert!(!debug.contains(private), "{debug}");
    }
}

#[tokio::test]
async fn qr_list_details_and_reset() {
    let (server, client) = setup().await;
    mount(
        &server,
        "GET",
        "/api/merchant/qr/list",
        200,
        r#"{"list":[{"qrId":"XJ_DiM4rTd5V","shortQrId":"OBJE","amountType":"merchant",
            "pageUrl":"https://pay.mbnk.biz/XJ_DiM4rTd5V"}]}"#,
    )
    .await;
    let qr_details = r#"{"shortQrId":"OBJE","amount":4200,"ccy":980,"invoiceId":"4EwIUTA12JIZ"}"#;
    mount(&server, "GET", "/api/merchant/qr/details", 200, qr_details).await;
    assert_reads_all::<QrDetails>(qr_details);
    mount(&server, "POST", "/api/merchant/qr/reset-amount", 200, "").await;

    let desks = client.qr_list().await.unwrap();
    let qr = QrId::new("XJ_DiM4rTd5V");
    let details = client.qr_details(&qr).await.unwrap();
    client.qr_reset_amount(&qr).await.unwrap();

    let requests = server.received_requests().await.unwrap();
    assert_call(&requests[0], "GET", "/api/merchant/qr/list");
    assert_call(&requests[1], "GET", "/api/merchant/qr/details");
    assert_eq!(
        query(&requests[1]),
        [("qrId".into(), "XJ_DiM4rTd5V".into())]
    );
    assert_call(&requests[2], "POST", "/api/merchant/qr/reset-amount");
    assert_eq!(body(&requests[2]), json!({"qrId": "XJ_DiM4rTd5V"}));

    assert_eq!(desks[0].amount_type, Some(QrAmountType::Merchant));
    assert_eq!(desks[0].short_qr_id, ShortQrId::new("OBJE"));
    assert_eq!(details.amount(), Some(Money::new(4200, Currency::UAH)));
    assert_eq!(details.invoice_id, Some(InvoiceId::new("4EwIUTA12JIZ")));
}

#[tokio::test]
async fn wallet_lists_and_deletes_cards() {
    let (server, client) = setup().await;
    let wallet = r#"{"wallet":[{"cardToken":"67XZtXdR4NpKU3","maskedPan":"424242******4242","country":"804"}]}"#;
    mount(&server, "GET", "/api/merchant/wallet", 200, wallet).await;
    assert_reads_all_in::<WalletCard>(wallet, "wallet");
    mount(&server, "DELETE", "/api/merchant/wallet/card", 200, "").await;

    let cards = client.wallet(&WalletId::new("w-1")).await.unwrap();
    client.delete_card(&cards[0].card_token).await.unwrap();

    let requests = server.received_requests().await.unwrap();
    assert_call(&requests[0], "GET", "/api/merchant/wallet");
    assert_eq!(query(&requests[0]), [("walletId".into(), "w-1".into())]);
    assert_call(&requests[1], "DELETE", "/api/merchant/wallet/card");
    assert_eq!(
        query(&requests[1]),
        [("cardToken".into(), "67XZtXdR4NpKU3".into())]
    );
    assert!(requests[1].body.is_empty());
    assert_eq!(cards[0].country.as_deref(), Some("804"));
    let debug = format!("{cards:?}");
    assert!(
        !debug.contains("67XZ") && !debug.contains("424242"),
        "{debug}"
    );
}

/// The spec does not require `walletId` on `GET /api/merchant/wallet`: an empty one is
/// left out of the query.
#[tokio::test]
async fn wallet_without_an_id_leaves_it_out() {
    let (server, client) = setup().await;
    mount(
        &server,
        "GET",
        "/api/merchant/wallet",
        200,
        r#"{"wallet":[]}"#,
    )
    .await;

    let cards = client.wallet(&WalletId::new("")).await.unwrap();

    assert!(cards.is_empty());
    let request = only_request(&server).await;
    assert_call(&request, "GET", "/api/merchant/wallet");
    assert!(query(&request).is_empty(), "{:?}", query(&request));
}

#[tokio::test]
async fn delete_card_is_not_repeated_and_its_error_hides_the_token() {
    let (server, client) = setup_with(|b| {
        b.retry(RetryPolicy::default().base_delay(std::time::Duration::from_millis(1)))
    })
    .await;
    mount(&server, "DELETE", "/api/merchant/wallet/card", 503, "{}").await;

    let err = client
        .delete_card(&CardToken::new("67XZtXdR4NpKU3"))
        .await
        .unwrap_err();

    only_request(&server).await;
    let shown = format!("{err} {err:?}");
    assert!(!shown.contains("67XZtXdR4NpKU3"), "{shown}");
}

#[tokio::test]
async fn wallet_payment_sends_each_source() {
    let payment = r#"{"invoiceId":"2210012MPLYwJjVUzchj","status":"processing","amount":4200,
        "ccy":980,"createdDate":"2023-01-01T00:00:00Z","modifiedDate":"2023-01-01T00:01:00Z",
        "failureReason":null,"tdsUrl":"https://example.com/tds/url"}"#;
    let cases = [
        (
            WalletPaymentSource::Card(CardToken::new("67XZtXdR4NpKU3")),
            json!({"cardToken": "67XZtXdR4NpKU3"}),
        ),
        (
            WalletPaymentSource::GooglePay(Secret::new(r#"{"signature":"MEUCI"}"#)),
            json!({"gToken": r#"{"signature":"MEUCI"}"#}),
        ),
        (
            WalletPaymentSource::ApplePay(Secret::new(r#"{"data":"x"}"#)),
            json!({"aToken": r#"{"data":"x"}"#}),
        ),
    ];
    for (source, token) in cases {
        let debug = format!("{source:?}");
        assert!(
            !debug.contains("67XZ") && !debug.contains("MEUCI"),
            "{debug}"
        );
        let (server, client) = setup_with(|b| b.cms("WooCommerce", "8.9")).await;
        mount(
            &server,
            "POST",
            "/api/merchant/wallet/payment",
            200,
            payment,
        )
        .await;

        let request = WalletPaymentRequest::new(
            source,
            Money::new(4200, Currency::UAH),
            InitiationKind::Merchant,
        )
        .redirect_url("https://example.com/back")
        .webhook_url("https://example.com/hook")
        .payment_type(PaymentType::Debit);
        let result = client.wallet_payment(&request).await.unwrap();

        let sent = only_request(&server).await;
        assert_call(&sent, "POST", "/api/merchant/wallet/payment");
        assert_eq!(sent.headers.get("x-cms").unwrap(), "WooCommerce");
        let mut expected = json!({
            "amount": 4200,
            "ccy": 980,
            "initiationKind": "merchant",
            "redirectUrl": "https://example.com/back",
            "webHookUrl": "https://example.com/hook",
            "paymentType": "debit"
        });
        expected
            .as_object_mut()
            .unwrap()
            .extend(token.as_object().unwrap().clone());
        assert_eq!(body(&sent), expected);
        assert_eq!(
            result.tds_url.as_deref(),
            Some("https://example.com/tds/url")
        );
    }
}

#[tokio::test]
async fn statement_reads_any_metadata_without_failing() {
    // `metadata` is not documented: a number, a nested value or a non-object must not
    // fail the whole statement.
    let (server, client) = setup().await;
    mount(
        &server,
        "GET",
        "/api/merchant/statement",
        200,
        r#"{"list":[
            {"invoiceId":"a","status":"success","date":"2023-01-01T12:00:00Z","amount":1,"ccy":980,
             "metadata":{"n":1,"nested":{"k":[1,2]}}},
            {"invoiceId":"b","status":"success","date":"2023-01-01T12:00:00Z","amount":1,"ccy":980,
             "metadata":"text"},
            {"invoiceId":"c","status":"success","date":"2023-01-01T12:00:00Z","amount":1,"ccy":980,
             "metadata":null}]}"#,
    )
    .await;

    let items = client
        .statement(&StatementQuery::since(at(1_672_531_200)))
        .await
        .unwrap();

    assert_eq!(items[0].metadata.get("n"), Some(&json!(1)));
    assert_eq!(items[0].metadata.get("nested"), Some(&json!({"k": [1, 2]})));
    assert!(items[1].metadata.is_empty());
    assert!(items[2].metadata.is_empty());
}

#[test]
fn a_statement_item_with_an_inexact_number_in_its_metadata_round_trips() {
    // A number that is not exactly an `f64` (here an integer past `u64`) must read to
    // the same `f64` from the bank's text and from the text the SDK writes, so a cached
    // statement is equal to the one read (found for personal's events by the fuzzer).
    let sent = r#"{"invoiceId":"a","status":"success","date":"2023-01-01T12:00:00Z","amount":1,"ccy":980,
        "metadata":{"n":[22222222222222222222222222222222222222222222222222222222222222225,0.1,5e-324]}}"#;
    let item: monobank_acquiring::merchant::StatementItem = serde_json::from_str(sent).unwrap();
    let text = serde_json::to_string(&item).unwrap();
    let back: monobank_acquiring::merchant::StatementItem = serde_json::from_str(&text).unwrap();
    assert!(back == item, "the metadata changed: {text}");
    let back: monobank_acquiring::merchant::StatementItem =
        serde_json::from_value(serde_json::to_value(&item).unwrap()).unwrap();
    assert!(back == item, "the metadata changed through a value");
}

#[tokio::test]
async fn statement_decodes_the_agent_fee_and_the_split_receivers() {
    let (server, client) = setup().await;
    mount(
        &server,
        "GET",
        "/api/merchant/statement",
        200,
        r#"{"list":[{"invoiceId":"a","status":"success","date":"2026-12-16T10:00:00Z",
            "amount":4200,"profitAmount":4100,"agentFee":500,"ccy":980,
            "splitReceiverList":[
                {"splitReceiverId":"a1b2c3d4","amount":4200,"profit":4100,"agentFee":500},
                {"splitReceiverId":"sr_2","amount":100,"profit":90}]},
            {"invoiceId":"b","status":"success","date":"2026-12-16T10:00:00Z","amount":1,
             "ccy":980,"splitReceiverList":null}]}"#,
    )
    .await;

    let items = client
        .statement(&StatementQuery::since(at(1_672_531_200)))
        .await
        .unwrap();

    assert_eq!(items[0].agent_fee, Some(500));
    assert_eq!(items[0].agent_fee(), Some(Money::new(500, Currency::UAH)));
    let parts = &items[0].split_receiver_list;
    assert_eq!(parts.len(), 2);
    assert_eq!(
        parts[0].split_receiver_id,
        Some(SplitReceiverId::new("a1b2c3d4"))
    );
    assert_eq!(
        (parts[0].amount, parts[0].profit, parts[0].agent_fee),
        (Some(4200), Some(4100), Some(500))
    );
    assert_eq!(parts[1].agent_fee, None);
    assert_eq!(items[1].agent_fee, None);
    assert_eq!(items[1].agent_fee(), None);
    assert!(items[1].split_receiver_list.is_empty());
}
