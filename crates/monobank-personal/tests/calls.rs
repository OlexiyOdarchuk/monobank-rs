//! The pure `calls` layer: what each call would send, checked against the spec
//! (`personal.json`, `v261218`), and the spec's examples read by its parse step. No
//! server: the async client runs the same calls (`tests/personal.rs`, `public.rs`,
//! `payment.rs` and `jar.rs` check it against a mock server).

#![allow(
    clippy::unwrap_used,
    reason = "helpers outside #[test] functions: clippy.toml allows unwrap only inside them"
)]

use monobank_core::{Answer, Call, Headers, Method, RetryClass, StatusCode};
use monobank_personal::jar::{LongJarId, ShortJarId};
use monobank_personal::payment::{ExternalId, Payee, PaymentId, PaymentRequest};
use monobank_personal::{AccountId, Currency, Error, Money, Secret, Timestamp, calls};
use serde_json::{Value, json};

const CLIENT_INFO_EXAMPLE: &str = r#"{"clientId":"3MSaMMtczs","name":"Мазепа Іван","webHookUrl":"https://example.com/some_random_data_for_security","permissions":"psfj","accounts":[{"id":"kKGVoZuHWzqVoZuH","sendId":"uHWzqVoZuH","balance":10000000,"creditLimit":10000000,"type":"black","currencyCode":980,"cashbackType":"UAH","maskedPan":["537541******1234"],"iban":"UA733220010000026201234567890"}],"jars":[],"managedClients":[]}"#;
const STATEMENT_EXAMPLE: &str = r#"[{"id":"ZuHWzqkKGVo=","time":1554466347,"description":"Покупка щастя","mcc":7997,"originalMcc":7997,"hold":false,"amount":-95000,"operationAmount":-95000,"currencyCode":980,"commissionRate":0,"cashbackAmount":19000,"balance":10050000}]"#;
const RATES_EXAMPLE: &str = r#"[{"currencyCodeA":840,"currencyCodeB":980,"date":1552392228,"rateSell":27,"rateBuy":27.2,"rateCross":27.1}]"#;
const SYNC_EXAMPLE: &str = r#"{"serverKeyId":"2626ff34473bb66260b930af946fa9641a06bcd4","serverPubKey":"BNDZP+AGoRC+ER1plDSUCHOw2/aBNIocmD2gS/v34/b0iQ1HBo+oS3/f402e3OXA5uCxakSjuxGMP6X0XP9VIUk=","serverTimeMsec":1755509467397}"#;
const JAR_EXAMPLE: &str = r#"{"amount":50,"goal":10000000,"ownerIcon":"https://ava-img.monobank.com.ua/test.jpg","title":"Підтримка розробника","ownerName":"Тарас Ш.","currency":980,"description":"На гарний настрій.","jarId":"5BZHrPrJwr","blago":false,"closed":false}"#;
const PAGE_EXAMPLE: &str = r#"{"clientType":"jar","name":"Тепловізійний приціл","currency":"980","jarGoal":11000000,"jarAmount":8300328,"extJarId":"2S9ehWkVCcYY4SdcXQw3HDHzpsCUq81d","jarStatus":"CLOSED"}"#;
/// `ClientPaymentStatus` with the example of each field, as the spec gives them.
const PAYMENT_EXAMPLE: &str = r#"{"paymentId":"2026121500012345","externalId":"order-2026-000123","status":"success","amount":15000,"ccy":980,"purpose":"Оплата за послуги","receiver":{"type":"card","masked":"444111******1111","maskedName":"Іван П."},"expiresAt":"2026-12-15T10:03:00Z","modified":"2026-12-15T10:00:21.123456Z"}"#;
/// `ClientPaymentCreateResponse` with the example of each field, as the spec gives them.
const CREATED_EXAMPLE: &str = r#"{"paymentId":"2026121500012345","status":"awaiting_confirmation","expiresAt":"2026-12-15T10:03:00Z","payer":{"maskedPan":"444111******1111","type":"personal"},"receiver":{"maskedName":"Іван П."}}"#;
/// The spec's example card, 4441111111111111, fails the Luhn check the spec requires
/// (#263); this one differs in the check digit only.
const CARD: &str = "4441111111111112";

/// A `200` answer with `body`, read by `call`.
fn finish<T>(call: Call<T>, body: &str) -> monobank_personal::Result<T> {
    let headers = Headers::new();
    call.finish(
        &Answer::new(StatusCode::OK, &headers, body.as_bytes()),
        None,
    )
}

fn body_json<T>(call: &Call<T>) -> Value {
    serde_json::from_slice(call.request().body_bytes().unwrap()).unwrap()
}

fn content_type<T>(call: &Call<T>) -> Option<String> {
    call.request()
        .headers()
        .get_str("content-type")
        .map(str::to_owned)
}

fn at(second: i64) -> Timestamp {
    Timestamp::from_second(second).unwrap()
}

#[test]
fn client_info_is_a_get_without_a_body_or_a_key() {
    let call = calls::client_info().unwrap();
    let request = call.request();
    assert_eq!(*request.method(), Method::GET);
    assert_eq!(request.path_and_query().unwrap(), "/personal/client-info");
    assert!(request.body_bytes().is_none());
    assert!(request.headers().is_empty());
    assert_eq!(request.limiter_key_str(), None);
    assert!(request.is_replay_safe());
    let info = finish(call, CLIENT_INFO_EXAMPLE).unwrap();
    assert_eq!(info.client_id.as_str(), "3MSaMMtczs");
    assert_eq!(
        info.accounts[0].balance(),
        Some(Money::new(10_000_000, Currency::UAH))
    );
}

#[test]
fn statement_with_to_sends_the_window_keyed_by_the_route() {
    let account = AccountId::new("kKGVoZuHWzqVoZuH");
    let now = at(1_554_500_000);
    let call = calls::statement(&account, at(1_554_000_000), Some(at(1_554_466_347)), now).unwrap();
    let request = call.request();
    assert_eq!(*request.method(), Method::GET);
    assert_eq!(
        request.path_and_query().unwrap(),
        "/personal/statement/kKGVoZuHWzqVoZuH/1554000000/1554466347"
    );
    assert_eq!(request.route(), "/personal/statement/{account}/{from}/{to}");
    assert_eq!(request.limiter_key_str(), Some("/personal/statement"));
    assert!(request.body_bytes().is_none());
    assert!(request.headers().is_empty());
    let rows = finish(call, STATEMENT_EXAMPLE).unwrap();
    assert_eq!(rows[0].id.as_str(), "ZuHWzqkKGVo=");
    assert_eq!(rows[0].time, at(1_554_466_347));
}

#[test]
fn statement_without_to_leaves_the_segment_out() {
    let account = AccountId::default_account();
    let call = calls::statement(&account, at(1_554_000_000), None, at(1_554_466_347)).unwrap();
    assert_eq!(
        call.request().path_and_query().unwrap(),
        "/personal/statement/0/1554000000"
    );
    assert_eq!(
        call.request().limiter_key_str(),
        Some("/personal/statement")
    );
    assert_eq!(
        call.request().route(),
        "/personal/statement/{account}/{from}"
    );
}

#[test]
fn statement_checks_the_period_against_the_given_now() {
    let account = AccountId::default_account();
    let now = at(10_000_000);
    // `to = None` is `now`: a `from` at or after it, or more than 31 days and 1 hour
    // before it, is refused.
    for from in [10_000_000, 10_000_001, 10_000_000 - 2_682_001] {
        let refused = calls::statement(&account, at(from), None, now);
        assert!(
            matches!(refused, Err(Error::InvalidRequest(_))),
            "from {from}"
        );
    }
    assert!(calls::statement(&account, at(10_000_000 - 2_682_000), None, now).is_ok());
    // With `to`, the period itself counts.
    assert!(calls::statement(&account, at(5), Some(at(5)), now).is_err());
    assert!(calls::statement(&account, at(5), Some(at(5 + 2_682_001)), now).is_err());
    assert!(calls::statement(&account, at(5), Some(at(5 + 2_682_000)), now).is_ok());
}

#[test]
fn set_webhook_posts_the_url_and_reads_any_answer() {
    let call = calls::set_webhook("https://example.com/hook").unwrap();
    let request = call.request();
    assert_eq!(*request.method(), Method::POST);
    assert_eq!(request.path_and_query().unwrap(), "/personal/webhook");
    assert_eq!(
        body_json(&call),
        json!({"webHookUrl": "https://example.com/hook"})
    );
    assert_eq!(content_type(&call).as_deref(), Some("application/json"));
    assert!(matches!(call.request().retry_class(), RetryClass::Never));
    // The bank answers `{"status":"ok"}`, or nothing.
    assert!(finish(calls::set_webhook("https://example.com/hook").unwrap(), "").is_ok());
    assert!(finish(call, r#"{"status":"ok"}"#).is_ok());
    for url in ["not a url", "", "https://example.com/hook#part"] {
        assert!(
            matches!(calls::set_webhook(url), Err(Error::InvalidRequest(_))),
            "{url}"
        );
    }
    // Plain http to another machine is refused as it is for base URLs.
    assert!(matches!(
        calls::set_webhook("http://example.com/hook"),
        Err(Error::InsecureUrl(_))
    ));
}

#[test]
fn delete_webhook_posts_an_empty_url() {
    // The spec (`SetWebHook`): "порожній рядок вимикає вебхук".
    let call = calls::delete_webhook().unwrap();
    let request = call.request();
    assert_eq!(*request.method(), Method::POST);
    assert_eq!(request.path_and_query().unwrap(), "/personal/webhook");
    assert_eq!(body_json(&call), json!({"webHookUrl": ""}));
    assert_eq!(content_type(&call).as_deref(), Some("application/json"));
    assert!(matches!(call.request().retry_class(), RetryClass::Never));
    assert!(finish(calls::delete_webhook().unwrap(), "").is_ok());
    assert!(finish(call, r#"{"status":"ok"}"#).is_ok());
}

#[test]
fn create_payment_posts_the_order_and_is_not_retried() {
    let order = PaymentRequest::new(
        ExternalId::new("order-1"),
        Payee::card(Secret::new(CARD)),
        Money::new(15000, Currency::UAH),
        "Оплата",
    );
    let call = calls::create_payment(&order).unwrap();
    assert_eq!(*call.request().method(), Method::POST);
    assert_eq!(
        call.request().path_and_query().unwrap(),
        "/personal/payment/create"
    );
    assert_eq!(
        body_json(&call),
        json!({"externalId":"order-1","receiver":{"type":"card","card":CARD},
               "amount":15000,"ccy":980,"purpose":"Оплата"})
    );
    assert!(matches!(call.request().retry_class(), RetryClass::Never));
    assert_eq!(content_type(&call).as_deref(), Some("application/json"));
    // Each payment route is a limiter key of its own.
    assert_eq!(
        call.request().limiter_key_str(),
        Some("/personal/payment/create")
    );
    let created = finish(call, CREATED_EXAMPLE).unwrap();
    assert_eq!(created.payment_id.as_str(), "2026121500012345");
    let too_small = PaymentRequest::new(
        ExternalId::new("order-1"),
        Payee::card(Secret::new(CARD)),
        Money::new(99, Currency::UAH),
        "Оплата",
    );
    assert!(matches!(
        calls::create_payment(&too_small),
        Err(Error::InvalidRequest(_))
    ));
}

#[test]
fn payment_status_and_cancel_post_the_id() {
    let id = PaymentId::new("2026121500012345");
    for (call, route, safe) in [
        (
            calls::payment_status(&id).unwrap(),
            "/personal/payment/status",
            // A read, although a POST: retried after a temporary failure.
            true,
        ),
        (
            calls::cancel_payment(&id).unwrap(),
            "/personal/payment/cancel",
            false,
        ),
    ] {
        assert_eq!(*call.request().method(), Method::POST);
        assert_eq!(call.request().path_and_query().unwrap(), route);
        assert_eq!(body_json(&call), json!({"paymentId": "2026121500012345"}));
        assert_eq!(content_type(&call).as_deref(), Some("application/json"));
        assert_eq!(call.request().limiter_key_str(), Some(route));
        assert_eq!(
            matches!(call.request().retry_class(), RetryClass::Safe),
            safe,
            "{route}"
        );
        assert_eq!(
            matches!(call.request().retry_class(), RetryClass::Never),
            !safe,
            "{route}"
        );
        let payment = finish(call, PAYMENT_EXAMPLE).unwrap();
        assert_eq!(payment.payment_id, id);
    }
    // An empty id is refused before anything is sent.
    let empty = PaymentId::new("");
    assert!(matches!(
        calls::payment_status(&empty),
        Err(Error::InvalidRequest(_))
    ));
    assert!(matches!(
        calls::cancel_payment(&empty),
        Err(Error::InvalidRequest(_))
    ));
}

#[test]
fn rates_and_server_key_are_public_gets() {
    let call = calls::rates().unwrap();
    assert_eq!(*call.request().method(), Method::GET);
    assert!(call.request().headers().is_empty());
    assert_eq!(call.request().path_and_query().unwrap(), "/bank/currency");
    let rates = finish(call, RATES_EXAMPLE).unwrap();
    assert_eq!(rates.as_slice()[0].currency_code_a, Currency::USD);

    let call = calls::server_key().unwrap();
    assert_eq!(*call.request().method(), Method::GET);
    assert!(call.request().headers().is_empty());
    assert_eq!(call.request().path_and_query().unwrap(), "/bank/sync");
    let key = finish(call, SYNC_EXAMPLE).unwrap();
    assert_eq!(
        key.key_id.as_str(),
        "2626ff34473bb66260b930af946fa9641a06bcd4"
    );
}

#[test]
fn jars_by_long_and_short_id() {
    let call = calls::by_long_id(&LongJarId::new("2zQL6sqnKgTYi7e69271YYWKTXTfMK8g")).unwrap();
    assert_eq!(*call.request().method(), Method::GET);
    assert!(call.request().headers().is_empty());
    assert_eq!(
        call.request().path_and_query().unwrap(),
        "/bank/jar/2zQL6sqnKgTYi7e69271YYWKTXTfMK8g"
    );
    assert_eq!(
        call.request().limiter_key_str(),
        Some("2zQL6sqnKgTYi7e69271YYWKTXTfMK8g")
    );
    assert_eq!(
        finish(call, JAR_EXAMPLE).unwrap().title,
        "Підтримка розробника"
    );

    let call = calls::by_short_id(&ShortJarId::new("3zs3UByNna")).unwrap();
    assert_eq!(*call.request().method(), Method::POST);
    assert_eq!(call.request().path_and_query().unwrap(), "/api/handler");
    assert_eq!(
        body_json(&call),
        json!({"c": "hello", "clientId": "3zs3UByNna", "Pc": "random"})
    );
    assert!(matches!(call.request().retry_class(), RetryClass::Safe));
    assert_eq!(call.request().limiter_key_str(), Some("3zs3UByNna"));
    assert_eq!(
        finish(call, PAGE_EXAMPLE).unwrap().name,
        "Тепловізійний приціл"
    );

    // send.monobank.ua answers some errors with status 200.
    let call = calls::by_short_id(&ShortJarId::new("3zs3UByNna")).unwrap();
    let err = finish(call, r#"{"errCode":"NOT_FOUND","errText":"jar not found"}"#).unwrap_err();
    let Error::Api(api) = err else {
        panic!("{err:?}");
    };
    assert_eq!(api.status(), StatusCode::OK);
    assert_eq!(api.code(), Some("NOT_FOUND"));
    assert!(calls::by_short_id(&ShortJarId::new("")).is_err());
}

/// No body is documented, so a 204 is a success as a 200 is.
#[test]
fn the_calls_without_an_answer_take_200_and_204() {
    for status in [StatusCode::OK, StatusCode::NO_CONTENT] {
        for call in [
            calls::set_webhook("https://example.com/hook"),
            calls::delete_webhook(),
        ] {
            let headers = Headers::new();
            call.unwrap()
                .finish(&Answer::new(status, &headers, b""), None)
                .unwrap();
        }
    }
}
