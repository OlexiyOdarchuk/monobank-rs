//! Answers that are not as the spec draws them, and requests refused before sending,
//! through the pure `calls` layer that every client runs (async, blocking, without `std`).
//! The rule for each is in ARCHITECTURE.md ("personal").

#![allow(
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "helpers outside #[test] functions: clippy.toml allows these only inside them"
)]

use std::fmt::Debug;

use monobank_core::{Answer, Call, Headers, StatusCode};
use monobank_personal::jar::{JarPage, LongJarId, ShortJarId};
use monobank_personal::payment::{CreatedPayment, ExternalId, Payee, PaymentId, PaymentRequest};
use monobank_personal::{
    Account, AccountId, ClientInfo, Currency, Error, Money, Rate, Result, Secret, ServerKey,
    StatementItem, Timestamp, calls,
};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

const ID: &str = "2026121500012345";

/// A `200` answer with `body`, read by `call`.
fn finish<T>(call: Call<T>, body: &str) -> Result<T> {
    let headers = Headers::new();
    call.finish(
        &Answer::new(StatusCode::OK, &headers, body.as_bytes()),
        None,
    )
}

fn order(purpose: &str) -> PaymentRequest {
    PaymentRequest::new(
        ExternalId::new("order-2026-000123"),
        Payee::phone(Secret::new("380501234567")),
        Money::new(15_000, Currency::UAH),
        purpose,
    )
}

fn created(body: &str) -> Result<CreatedPayment> {
    finish(calls::create_payment(&order("Оплата")).unwrap(), body)
}

fn refused<T: Debug>(result: Result<T>) {
    let error = result.unwrap_err();
    assert!(matches!(error, Error::InvalidRequest(_)), "{error:?}");
}

// Every field but the ones that say what the answer is about may be missing, `null` or of
// another form, and only that field is lost (the maintainer's rule of 2026-12-30).

/// Reads `full` with each of `optional` missing and of every JSON form in turn, and checks
/// that the other fields stay as they are; then that each of `required` is.
fn only_the_odd_field_is_lost<T>(full: &Value, optional: &[&str], required: &[&str])
where
    T: Serialize + DeserializeOwned,
{
    let read = |body: &Value| -> serde_json::Result<Value> {
        serde_json::to_value(serde_json::from_value::<T>(body.clone())?)
    };
    let mut names: Vec<&str> = full
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    let mut listed = [optional, required].concat();
    names.sort_unstable();
    listed.sort_unstable();
    assert_eq!(names, listed, "every field of the model is listed");
    let whole = read(full).unwrap();
    assert_eq!(whole, *full, "the full answer is read whole");
    let forms = [
        json!(null),
        json!({}),
        json!({"a": 1}),
        json!([]),
        json!([1]),
        json!(true),
        json!("odd"),
        json!(""),
        json!(-1.5),
        json!(1e300),
        json!(u64::MAX),
    ];
    let without = |value: &Value, field: &str| {
        let mut value = value.clone();
        value.as_object_mut().unwrap().remove(field);
        value
    };
    for field in optional {
        let want = without(&whole, field);
        let got = read(&without(full, field)).unwrap_or_else(|e| panic!("no {field}: {e}"));
        assert_eq!(without(&got, field), want, "no {field}");
        for form in &forms {
            let mut body = full.clone();
            body[*field] = form.clone();
            let got = read(&body).unwrap_or_else(|e| panic!("{field} = {form}: {e}"));
            assert_eq!(without(&got, field), want, "{field} = {form}");
        }
    }
    for field in required {
        assert!(read(&without(full, field)).is_err(), "no {field}");
        for form in [json!(null), json!({}), json!([1]), json!(true)] {
            let mut body = full.clone();
            body[*field] = form.clone();
            assert!(read(&body).is_err(), "{field} = {form}");
        }
    }
}

#[test]
fn a_statement_row_needs_its_id_time_amount_and_currency() {
    let full = json!({
        "id": "ZuHWzqkKGVo=", "time": 1_554_466_347, "description": "Покупка щастя", "mcc": 7997,
        "originalMcc": 7997, "hold": true, "amount": -95000, "operationAmount": -95000,
        "currencyCode": 980, "commissionRate": 1, "cashbackAmount": 19000, "balance": 10_050_000,
        "comment": "За каву", "receiptId": "XXXX-XXXX-XXXX-XXXX", "invoiceId": "2103.в.27",
        "counterEdrpou": "3096889974", "counterIban": "UA898999980000355639201001404",
        "counterName": "ТОВ"
    });
    only_the_odd_field_is_lost::<StatementItem>(
        &full,
        &[
            "description",
            "mcc",
            "originalMcc",
            "hold",
            "operationAmount",
            "commissionRate",
            "cashbackAmount",
            "balance",
            "comment",
            "receiptId",
            "invoiceId",
            "counterEdrpou",
            "counterIban",
            "counterName",
        ],
        &["id", "time", "amount", "currencyCode"],
    );
    // Absent is not zero.
    let row: StatementItem = serde_json::from_value(
        json!({"id": "a", "time": 1, "amount": -5, "currencyCode": 980, "balance": "x"}),
    )
    .unwrap();
    assert_eq!((row.balance, row.hold, row.mcc), (None, None, None));
    assert_eq!(row.balance_in(Currency::UAH), None);
    assert_eq!(row.operation_amount(), None);
}

#[test]
fn an_account_and_a_jar_need_only_their_ids() {
    only_the_odd_field_is_lost::<Account>(
        &json!({
            "id": "kKGVoZuHWzqVoZuH", "sendId": "uHWzqVoZuH", "balance": 10_000_000,
            "creditLimit": 1, "type": "black", "currencyCode": 980, "cashbackType": "UAH",
            "maskedPan": ["537541******1234"], "iban": "UA733220010000026201234567890"
        }),
        &[
            "sendId",
            "balance",
            "creditLimit",
            "type",
            "currencyCode",
            "cashbackType",
            "maskedPan",
            "iban",
        ],
        &["id"],
    );
    only_the_odd_field_is_lost::<monobank_personal::Jar>(
        &json!({
            "id": "kKGVoZuHWzqVoZuH", "sendId": "uHWzqVoZuH", "title": "На тепловізор",
            "description": "text", "currencyCode": 980, "balance": 1_000_000, "goal": 10_000_000
        }),
        &[
            "sendId",
            "title",
            "description",
            "currencyCode",
            "balance",
            "goal",
        ],
        &["id"],
    );
    let account: Account = serde_json::from_value(json!({"id": "a", "balance": 5})).unwrap();
    assert_eq!((account.balance, account.balance()), (Some(5), None));
    let jar: monobank_personal::Jar =
        serde_json::from_value(json!({"id": "a", "currencyCode": 980, "goal": null})).unwrap();
    assert_eq!((jar.balance(), jar.goal()), (None, None));
}

#[test]
fn an_unreadable_card_mask_does_not_hide_the_others() {
    let account: Account = serde_json::from_value(json!({
        "id": "a", "maskedPan": ["537541******1234", 5, null, {}, "444111******1111"]
    }))
    .unwrap();
    let masks: Vec<&str> = account
        .masked_pan
        .iter()
        .map(monobank_personal::MaskedPan::as_str)
        .collect();
    assert_eq!(masks, ["537541******1234", "444111******1111"]);
}

/// The lists are not among them: a list read as empty would hide accounts.
#[test]
fn client_info_keeps_its_other_fields() {
    let full = json!({
        "clientId": "3MSaMMtczs", "name": "Мазепа Іван", "webHookUrl": "https://example.com/x",
        "permissions": "psfj", "isAdult": true
    });
    let mut read = full.clone();
    read["accounts"] = json!([]);
    read["jars"] = json!([]);
    for field in ["name", "webHookUrl", "permissions", "isAdult"] {
        for form in [json!(null), json!({}), json!([1]), json!(-1.5)] {
            let mut body = full.clone();
            body[field] = form.clone();
            let info: ClientInfo =
                serde_json::from_value(body).unwrap_or_else(|e| panic!("{field} = {form}: {e}"));
            let mut got = serde_json::to_value(info).unwrap();
            let mut want = read.clone();
            got.as_object_mut().unwrap().remove(field);
            want.as_object_mut().unwrap().remove(field);
            assert_eq!(got, want, "{field} = {form}");
        }
    }
    for (field, form) in [
        ("accounts", json!({})),
        ("accounts", json!([{"balance": 1}])),
        ("jars", json!("x")),
        ("managedClients", json!(1)),
        ("clientId", json!(null)),
    ] {
        let mut body = full.clone();
        body[field] = form.clone();
        assert!(
            serde_json::from_value::<ClientInfo>(body).is_err(),
            "{field} = {form}"
        );
    }
}

#[test]
fn a_public_jar_needs_only_its_id() {
    only_the_odd_field_is_lost::<monobank_personal::jar::Jar>(
        &json!({
            "jarId": "5BZHrPrJwr", "title": "Jar", "description": "text", "ownerName": "Іван М.",
            "ownerIcon": "https://example.com/i.png", "amount": 50, "goal": 10_000_000,
            "currency": 980, "closed": true
        }),
        &[
            "title",
            "description",
            "ownerName",
            "ownerIcon",
            "amount",
            "goal",
            "currency",
            "closed",
        ],
        &["jarId"],
    );
    only_the_odd_field_is_lost::<JarPage>(
        &json!({
            "name": "Jar", "description": "text", "avatar": "https://example.com/i.png",
            "ownerName": "Іван М.", "jarAmount": 50, "jarGoal": 100, "currency": 980,
            "jarStatus": "ACTIVE", "extJarId": "2zQL6sqnKgTYi7e69271YYWKTXTfMK8g",
            "isTrusted": true
        }),
        &[
            "name",
            "description",
            "avatar",
            "ownerName",
            "jarAmount",
            "jarGoal",
            "currency",
            "jarStatus",
            "extJarId",
            "isTrusted",
        ],
        &[],
    );
}

#[test]
fn a_rate_needs_its_currencies_and_the_bank_key_its_id_and_key() {
    only_the_odd_field_is_lost::<Rate>(
        &json!({
            "currencyCodeA": 840, "currencyCodeB": 980, "date": 1_552_392_228, "rateBuy": 27.0,
            "rateSell": 27.2, "rateCross": 27.1
        }),
        &["date", "rateBuy", "rateSell", "rateCross"],
        &["currencyCodeA", "currencyCodeB"],
    );
    only_the_odd_field_is_lost::<ServerKey>(
        &json!({
            "serverKeyId": "2626ff34473bb66260b930af946fa9641a06bcd4",
            "serverPubKey": "BNDZP+AGoRC+ER1plDSUCHOw2/aBNIocmD2gS/v34/b0iQ1HBo+oS3/f402e3OXA5uCxakSjuxGMP6X0XP9VIUk=",
            "serverTimeMsec": 1_755_509_467_397_i64
        }),
        &["serverTimeMsec"],
        &["serverKeyId", "serverPubKey"],
    );
}

/// The answer to a cancel too: the payment is cancelled by then.
#[test]
fn a_payment_status_needs_its_id_and_state() {
    let full = json!({
        "paymentId": ID, "externalId": "o-1", "status": "success", "amount": 15000, "ccy": 980,
        "purpose": "Оплата", "receiver": {"type": "phone", "masked": "38050*****67"},
        "legs": [{"maskedPan": "444111******1111", "amount": 15000, "status": "success"}],
        "expiresAt": "2026-12-15T10:03:00Z", "modified": "2026-12-15T10:03:00Z"
    });
    let read = |body: &Value| {
        finish(
            calls::cancel_payment(&PaymentId::new(ID)).unwrap(),
            &body.to_string(),
        )
    };
    let status = read(&full).unwrap();
    let legs = status.legs.map(|legs| legs.len());
    assert_eq!((status.amount, legs), (Some(15000), Some(1)));
    for field in full.as_object().unwrap().keys() {
        let required = ["paymentId", "status"].contains(&field.as_str());
        for odd in [
            json!(null),
            json!({"a": 1}),
            json!([1]),
            json!(true),
            json!(-1.5),
        ] {
            let mut body = full.clone();
            body[field] = odd.clone();
            assert_eq!(read(&body).is_err(), required, "{field} = {odd}");
        }
        let mut body = full.clone();
        body.as_object_mut().unwrap().remove(field);
        assert_eq!(read(&body).is_err(), required, "no {field}");
    }
    // An odd field of a leg is lost alone.
    let mut body = full;
    body["legs"][0]["amount"] = json!("x");
    let status = read(&body).unwrap();
    let legs = status.legs.unwrap();
    assert_eq!(legs[0].amount, None);
    assert!(legs[0].masked_pan.is_some());
    // A leg that cannot be read must show: no list, not a shorter one.
    for odd in [json!(null), json!(5), json!("x")] {
        body["legs"] = json!([{"amount": 15000, "status": "success"}, odd]);
        assert!(read(&body).unwrap().legs.is_none(), "{odd}");
    }
    body["legs"] = json!([]);
    assert!(read(&body).unwrap().legs.unwrap().is_empty());
}

// Create payment: the payment is made by then, so its id comes back whatever the rest of
// the answer looks like.

/// `ClientPaymentCreateResponse` with the spec's examples.
fn full() -> Value {
    json!({
        "paymentId": ID, "status": "awaiting_confirmation", "expiresAt": "2026-12-15T10:03:00Z",
        "payer": {"maskedPan": "444111******1111", "type": "personal"},
        "receiver": {"maskedName": "Іван П."}
    })
}

#[test]
fn a_created_payment_keeps_its_id_whatever_the_other_fields_are() {
    for field in ["status", "expiresAt", "payer", "receiver"] {
        for odd in [
            json!(null),
            json!(""),
            json!(5),
            json!(true),
            json!([1]),
            json!({"maskedPan": 5, "type": [], "maskedName": {}}),
            json!("2026-12-15T10:03:00"),
        ] {
            let mut body = full();
            body[field] = odd.clone();
            let payment =
                created(&body.to_string()).unwrap_or_else(|e| panic!("{field} {odd}: {e}"));
            assert_eq!(payment.payment_id.as_str(), ID);
        }
        let mut body = full();
        body.as_object_mut().unwrap().remove(field);
        assert_eq!(created(&body.to_string()).unwrap().payment_id.as_str(), ID);
    }
    // The fields next to an odd one are still read.
    let mut body = full();
    body["expiresAt"] = json!("");
    let payment = created(&body.to_string()).unwrap();
    assert!(payment.expires_at.is_none());
    assert!(payment.payer.unwrap().masked_pan.is_some());
    // An id sent as a number is an id.
    let mut body = full();
    body["paymentId"] = json!(2_026_121_500_012_345_u64);
    assert_eq!(created(&body.to_string()).unwrap().payment_id.as_str(), ID);
}

#[test]
fn a_created_payment_without_a_usable_id_says_it_may_have_been_done() {
    let mut bodies: Vec<String> = [
        json!(null),
        json!(""),
        json!(" \u{a0}"),
        json!({}),
        json!([1]),
    ]
    .into_iter()
    .map(|id| {
        let mut body = full();
        body["paymentId"] = id;
        body.to_string()
    })
    .collect();
    let mut missing = full();
    missing.as_object_mut().unwrap().remove("paymentId");
    bodies.push(missing.to_string());
    bodies.extend(["", "null", "{}", "[]", "<html>", r#"{"paymentId":"#].map(str::to_owned));
    for body in bodies {
        let error = created(&body).unwrap_err();
        let Error::Decode(decode) = &error else {
            panic!("{body}: {error:?}")
        };
        assert_eq!(decode.route(), "/personal/payment/create");
        let text = error.to_string();
        assert!(text.contains("may have been done"), "{text}");
        assert!(!text.contains("Іван"), "{text}");
    }
}

#[test]
fn a_purpose_of_spaces_is_refused() {
    for purpose in ["   ", "\u{a0}\u{a0}\u{a0}", "\t \n "] {
        refused(calls::create_payment(&order(purpose)));
    }
    assert!(calls::create_payment(&order(" Оплата ")).is_ok());
}

// `null` is a missing field, except for ids and what a statement row needs.

#[test]
fn null_in_client_info_reads_as_missing() {
    let info = |body: Value| finish(calls::client_info().unwrap(), &body.to_string());
    let bare = info(
        json!({"clientId": "c", "name": "Т", "permissions": null, "accounts": null,
        "jars": null, "managedClients": null}),
    )
    .unwrap();
    assert_eq!(bare, info(json!({"clientId": "c", "name": "Т"})).unwrap());
    assert!(bare.permissions.is_empty() && bare.accounts.is_empty());

    let account = json!({"id": "a", "balance": 1, "creditLimit": 0, "type": "black",
        "currencyCode": 980, "maskedPan": null});
    let jar = json!({"id": "j", "title": null, "description": null, "currencyCode": 980,
        "balance": 1, "goal": null});
    let full = json!({"clientId": "c", "name": "Т", "accounts": [account], "jars": [jar],
    "managedClients": [
        {"clientId": "m", "tin": null, "name": null, "accounts": null},
        {"clientId": "m", "name": "М", "accounts": [account]}
    ]});
    let read = info(full.clone()).unwrap();
    assert!(read.accounts[0].masked_pan.is_empty());
    assert_eq!(read.jars[0].title, "");
    assert_eq!(read.jars[0].description, "");
    assert_eq!(read.managed_clients[0].name, "");
    assert!(read.managed_clients[0].accounts.is_empty());
    assert_eq!(read.managed_clients[1].accounts.len(), 1);

    // Ids stay required.
    for pointer in ["/clientId", "/accounts/0/id", "/jars/0/id"] {
        let mut body = full.clone();
        *body.pointer_mut(pointer).unwrap() = Value::Null;
        assert!(matches!(info(body), Err(Error::Decode(_))), "{pointer}");
    }
}

fn statement_row(field: &str, value: Value) -> Result<Vec<StatementItem>> {
    let mut row = json!({"id": "ZuHWzqkKGVo=", "time": 1_554_466_347, "description": "Покупка",
        "mcc": 7997, "originalMcc": 7997, "hold": false, "amount": -95000,
        "operationAmount": -95000, "currencyCode": 980, "commissionRate": 0,
        "cashbackAmount": 19000, "balance": 10_050_000, "counterEdrpou": "3096889974"});
    row[field] = value;
    let at = |second| Timestamp::from_second(second).unwrap();
    let call = calls::statement(
        &AccountId::default_account(),
        at(1_554_466_000),
        Some(at(1_554_467_000)),
        at(1_554_468_000),
    );
    finish(call.unwrap(), &json!([row]).to_string())
}

#[test]
fn a_statement_row_reads_a_null_description_and_a_numeric_edrpou() {
    let rows = statement_row("description", Value::Null).unwrap();
    assert_eq!(rows[0].description, "");
    let rows = statement_row("counterEdrpou", json!(21_133_352)).unwrap();
    assert_eq!(rows[0].counter_edrpou.as_deref(), Some("21133352"));
    let rows = statement_row("counterEdrpou", json!("0123456789")).unwrap();
    assert_eq!(rows[0].counter_edrpou.as_deref(), Some("0123456789"));
    let rows = statement_row("counterEdrpou", Value::Null).unwrap();
    assert_eq!(rows[0].counter_edrpou, None);
    for (field, value) in [("id", Value::Null), ("amount", Value::Null)] {
        assert!(
            matches!(statement_row(field, value), Err(Error::Decode(_))),
            "{field}"
        );
    }
}

#[test]
fn null_legs_of_a_payment_read_as_none() {
    let body = json!({"paymentId": ID, "status": "cancelled", "legs": null}).to_string();
    let id = PaymentId::new(ID);
    for call in [calls::payment_status(&id), calls::cancel_payment(&id)] {
        assert!(finish(call.unwrap(), &body).unwrap().legs.is_none());
    }
}

// Rates.

#[test]
fn a_rate_without_a_readable_date_does_not_fail_the_table() {
    for date in [
        Value::Null,
        json!(""),
        json!("today"),
        json!(-1.5),
        json!({}),
        // Past the last time there is.
        json!(i64::MAX),
        json!(u64::MAX),
    ] {
        let mut row = json!({"currencyCodeA": 840, "currencyCodeB": 980, "rateBuy": 41.5});
        let whole = json!({"currencyCodeA": 978, "currencyCodeB": 980, "date": 1_552_392_228,
            "rateBuy": 45});
        for with_date in [true, false] {
            if with_date {
                row["date"] = date.clone();
            } else {
                row.as_object_mut().unwrap().remove("date");
            }
            let body = json!([row, whole]).to_string();
            let rates =
                finish(calls::rates().unwrap(), &body).unwrap_or_else(|e| panic!("{date}: {e}"));
            assert_eq!(rates.len(), 2);
            assert_eq!(
                rates.convert(Money::new(100, Currency::USD), Currency::UAH),
                Ok(Money::new(4150, Currency::UAH))
            );
            // Written and read back the same.
            let text = serde_json::to_string(&rates).unwrap();
            assert_eq!(
                serde_json::from_str::<monobank_personal::Rates>(&text).unwrap(),
                rates
            );
        }
    }
}

// Jars.

#[test]
fn an_error_code_with_http_200_is_an_error_for_both_ids() {
    // With the jar's fields next to it too.
    let bodies = [
        json!({"errCode": "TMR", "errText": "Too many requests"}),
        json!({"errCode": "TMR", "errText": "Too many requests", "jarId": "5BZHrPrJwr",
            "title": "Т", "amount": 50, "currency": 980, "jarAmount": 1}),
    ];
    for body in bodies.map(|body| body.to_string()) {
        let long = finish(
            calls::by_long_id(&LongJarId::new("long/id")).unwrap(),
            &body,
        );
        let short = finish(
            calls::by_short_id(&ShortJarId::new("short")).unwrap(),
            &body,
        );
        let (long, short) = (long.unwrap_err(), short.unwrap_err());
        for (error, route) in [(&long, "/bank/jar/{longJarId}"), (&short, "/api/handler")] {
            let error = error.api_error().unwrap();
            assert!(error.is_rate_limited());
            assert_eq!(error.status(), StatusCode::OK);
            assert_eq!(error.route(), route);
            assert_eq!(error.description(), Some("Too many requests"));
        }
    }
    // No code: no error.
    let jar = r#"{"errCode":"","jarId":"5BZHrPrJwr","title":"Т","amount":50,"currency":980}"#;
    assert!(finish(calls::by_long_id(&LongJarId::new("a")).unwrap(), jar).is_ok());
}

#[test]
fn null_in_a_public_jar_reads_as_missing() {
    let jar = |body: Value| {
        finish(
            calls::by_long_id(&LongJarId::new("a")).unwrap(),
            &body.to_string(),
        )
    };
    let bare = json!({"jarId": "5BZHrPrJwr", "amount": 50, "currency": 980});
    let read = jar(bare.clone()).unwrap();
    assert!(read.title.is_empty() && read.owner_name.is_empty() && read.closed.is_none());
    assert_eq!(read.goal(), None);
    let mut nulls = bare.clone();
    for field in [
        "title",
        "description",
        "ownerName",
        "ownerIcon",
        "goal",
        "closed",
    ] {
        nulls[field] = Value::Null;
    }
    assert_eq!(jar(nulls).unwrap(), read);
    let mut body = bare;
    body["jarId"] = Value::Null;
    assert!(matches!(jar(body), Err(Error::Decode(_))));
}

#[test]
fn a_page_that_is_not_a_jar_is_refused() {
    let page = |body: &str| finish(calls::by_short_id(&ShortJarId::new("a")).unwrap(), body);
    for body in [
        "{}",
        "[]",
        // A person's page: the same names as a jar's, without the jar.
        r#"{"clientType":"person","name":"Тарас Ш.","avatar":"https://example.com/a.png","ownerName":"Тарас Ш.","currency":"980"}"#,
        r#"{"name":"Т","jarAmount":null,"jarGoal":null,"jarStatus":null,"extJarId":""}"#,
    ] {
        let error = page(body).unwrap_err();
        assert!(matches!(error, Error::MissingData(_)), "{body}: {error:?}");
        assert!(!error.to_string().contains("Тарас"), "{error}");
    }
    // A refusal, as in any other success.
    let refused = page(r#"{"errorDescription":"internal error"}"#).unwrap_err();
    let description = refused.api_error().and_then(|e| e.description());
    assert_eq!(description, Some("internal error"));
    // Any field of a jar is enough.
    for body in [
        r#"{"extJarId":"2S9ehWkVCcYY4SdcXQw3HDHzpsCUq81d"}"#,
        r#"{"longJarId":"2S9ehWkVCcYY4SdcXQw3HDHzpsCUq81d"}"#,
        r#"{"jarAmount":0}"#,
        r#"{"jarGoal":0}"#,
        r#"{"jarStatus":"ACTIVE"}"#,
    ] {
        assert!(page(body).is_ok(), "{body}");
    }
}

#[test]
fn a_blank_short_id_is_refused() {
    for id in ["", " ", "\u{a0}\t"] {
        refused(calls::by_short_id(&ShortJarId::new(id)));
    }
}

// Webhook and callback URLs: sent as written, so what a parser would correct or drop is
// refused.

#[test]
fn a_url_a_parser_would_correct_is_refused() {
    for url in [
        " https://example.com/hook",
        "https://example.com/hook ",
        "https://example.com/hook\n",
        "https://example.com/ho ok",
        "https://example.com/ho\tok",
        "https://example.com/ho\r\nok",
        "https://exam\nple.com/hook",
        "https://example.com/hook?a=b c",
        "https://example.com/\u{a0}hook",
        "https://example.com/ho\\ok",
        "https://@example.com/hook",
        "https://example.com/%zz",
        "https://example.com/100%",
        "https://example.com/hook?a=%2",
        "https://example.com/%2é",
    ] {
        refused(calls::set_webhook(url));
        refused(calls::create_payment(&order("Оплата").callback_url(url)));
        let text = calls::set_webhook(url).unwrap_err().to_string();
        assert!(!text.contains("example"), "{text}");
    }
    for url in [
        "https://example.com/a%20b?c=%D0%B0",
        "https://example.com/hook?key=s3cret&x=1",
    ] {
        let call = calls::set_webhook(url).unwrap();
        let body: Value = serde_json::from_slice(call.request().body_bytes().unwrap()).unwrap();
        assert_eq!(body["webHookUrl"], url);
        assert!(calls::create_payment(&order("Оплата").callback_url(url)).is_ok());
    }
}

// Debug.

#[test]
fn debug_of_payments_hides_the_card_and_the_debited_amounts() {
    let payment = created(&full().to_string()).unwrap();
    let body = json!({"paymentId": ID, "status": "success", "legs": [
        {"maskedPan": "444111******1111", "amount": 15099, "status": "success"}, {}]});
    let call = calls::payment_status(&PaymentId::new(ID)).unwrap();
    let status = finish(call, &body.to_string()).unwrap();
    let debug = format!(
        "{payment:?} {:?} {:?} {status:?}",
        payment.payer, status.legs
    );
    for hidden in ["1111", "444111", "15099", "Іван"] {
        assert!(!debug.contains(hidden), "{hidden}: {debug}");
    }
    // Whether there is one, and what is no personal data.
    for shown in [ID, "Personal", "masked_pan: Some(***)", "amount: None"] {
        assert!(debug.contains(shown), "{shown}: {debug}");
    }
}

/// A code is a number from 1 to 999. What needs its currency is refused with any other,
/// and the rest only loses it.
#[test]
fn a_number_that_is_no_currency_code_is_not_read_as_one() {
    fn read<T: DeserializeOwned>(body: Value) -> serde_json::Result<T> {
        serde_json::from_value(body)
    }
    for (code, want) in [
        (json!(1), Currency::new(1)),
        (json!(777), Currency::new(777)),
        (json!(999), Currency::new(999)),
        (json!("036"), Some(Currency::AUD)),
        (json!(0), None),
        (json!(1000), None),
        (json!(65535), None),
        // 980 after a wrap to 16 bits.
        (json!(66516), None),
        (json!(-980), None),
        (json!(980.0), None),
        (json!("0"), None),
        (json!("000"), None),
        (json!("1000"), None),
    ] {
        let row = json!({"id": "a", "balance": 5, "currencyCode": code});
        let info: ClientInfo =
            read(json!({"clientId": "c", "accounts": [row], "jars": [row]})).unwrap();
        let (account, jar) = (&info.accounts[0], &info.jars[0]);
        assert_eq!((account.balance, account.currency_code), (Some(5), want));
        assert_eq!((jar.balance, jar.currency_code), (Some(5), want));
        assert_eq!(account.balance().is_some(), want.is_some(), "{code}");

        let jar: monobank_personal::jar::Jar =
            read(json!({"jarId": "j", "amount": 5, "currency": code})).unwrap();
        assert_eq!((jar.amount, jar.currency), (Some(5), want), "{code}");
        let page: JarPage = read(json!({"name": "n", "jarAmount": 5, "currency": code})).unwrap();
        assert_eq!((page.jar_amount, page.currency), (Some(5), want), "{code}");
        let paid = json!({"paymentId": ID, "status": "success", "amount": 5, "ccy": code});
        let paid = finish(
            calls::payment_status(&PaymentId::new(ID)).unwrap(),
            &paid.to_string(),
        );
        assert_eq!(paid.unwrap().ccy, want, "{code}");

        let row = json!({"id": "t", "time": 1, "amount": 5, "currencyCode": code});
        let row = read::<StatementItem>(row).ok().map(|row| row.currency_code);
        assert_eq!(row, want, "{code}");
        for (a, b) in [(&code, &json!(980)), (&json!(980), &code)] {
            let rate = read::<Rate>(json!({"currencyCodeA": a, "currencyCodeB": b}));
            assert_eq!(rate.is_ok(), want.is_some(), "{code}");
        }
    }
}
