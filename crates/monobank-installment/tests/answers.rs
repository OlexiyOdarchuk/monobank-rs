//! How answers and bodies that are incomplete or odd are read. Every call goes through
//! the pure `calls`, which both clients run.

#![allow(
    clippy::unwrap_used,
    reason = "helpers outside #[test] functions: clippy.toml allows unwrap only inside them"
)]

use jiff::civil::date;
use monobank_core::{Answer, Headers, StatusCode};
use monobank_installment::calls::{self, Call};
use monobank_installment::guarantee::{GuaranteeLetter, GuaranteeLetterRequest, extract_pdf};
use monobank_installment::order::{
    CreateOrderRequest, OrderInvoice, Product, RefundMethod, ReturnRequest, ReturnStatus,
    SalesChannel,
};
use monobank_installment::qr::QrCartRequest;
use monobank_installment::{
    BankTime, Currency, Error, Iban, Money, OrderId, Phone, QrId, StoreOrderId, StoreReturnId,
};

const ORDER: &str = "fa4a8249-336e-4e6d-9b85-79bc8be62377";

fn finish<T>(call: Call<T>, status: u16, body: &[u8]) -> monobank_installment::Result<T> {
    let status = StatusCode::from_u16(status).unwrap();
    call.finish(&Answer::new(status, &Headers::new(), body), None)
}

fn order_id() -> OrderId {
    OrderId::new(ORDER)
}

fn create() -> CreateOrderRequest {
    let price = Money::new(10_000, Currency::UAH);
    CreateOrderRequest::new(
        StoreOrderId::new("ORD-1"),
        Phone::new("+380501234567"),
        price,
        OrderInvoice::new("INV-1", date(2024, 1, 15), SalesChannel::Internet),
        [3],
        [Product::new("a", 1, price)],
    )
}

fn cart() -> QrCartRequest {
    QrCartRequest::new(
        QrId::new("P42U3Z"),
        StoreOrderId::new(ORDER),
        [Product::new("a", 1, Money::new(100, Currency::UAH))],
        "https://shop.example/cb",
    )
}

fn refund() -> ReturnRequest {
    ReturnRequest::new(
        order_id(),
        Money::new(10_000, Currency::UAH),
        StoreReturnId::new("RET-1"),
        RefundMethod::Cash,
    )
}

/// The decode error's text.
#[allow(clippy::panic, reason = "the assertion of a test helper")]
fn refused<T: std::fmt::Debug>(result: monobank_installment::Result<T>) -> String {
    match result {
        Err(error @ Error::Decode(_)) => error.to_string(),
        other => panic!("expected a decode error, got {other:?}"),
    }
}

#[test]
fn a_report_without_orders_or_an_order_id_is_not_an_empty_day() {
    let call = || calls::daily_report(date(2024, 1, 15)).unwrap();
    assert!(finish(call(), 200, br#"{"orders":[]}"#).unwrap().is_empty());
    for body in [
        "",
        "null",
        "{}",
        r#"{"orders":null}"#,
        r#"{"orders":[{}]}"#,
        r#"{"orders":[{"order_id":"","total_sum":1}]}"#,
        r#"{"orders":[{"order_id":"a","total_sum":1},{"order_id":"  ","total_sum":1}]}"#,
        r#"{"orders":[{"order_id":null,"total_sum":1}]}"#,
    ] {
        refused(finish(call(), 200, body.as_bytes()));
    }
}

#[test]
#[allow(deprecated, reason = "the deprecated call is tested too")]
fn an_order_answer_without_any_of_its_fields_is_refused() {
    for body in [
        "{}",
        "null",
        r#"{"unrelated":1}"#,
        r#"{"total_sum":null,"reverse_list":null}"#,
        r#"{"reverse_list":[],"store_order_id":"  ","invoice_number":"","invoice_date":""}"#,
    ] {
        refused(finish(
            calls::order_data(&order_id()).unwrap(),
            200,
            body.as_bytes(),
        ));
        refused(finish(
            calls::order_info(&order_id()).unwrap(),
            200,
            body.as_bytes(),
        ));
    }
    // Any one of them is enough.
    for body in [
        r#"{"total_sum":0}"#,
        r#"{"store_order_id":"ORD-1"}"#,
        r#"{"iban":"UA123456789012345678901234567"}"#,
        r#"{"invoice_date":"15.01.2024"}"#,
        r#"{"reverse_list":[{"sum":1}]}"#,
    ] {
        finish(
            calls::order_data(&order_id()).unwrap(),
            200,
            body.as_bytes(),
        )
        .unwrap();
        finish(
            calls::order_info(&order_id()).unwrap(),
            200,
            body.as_bytes(),
        )
        .unwrap();
    }
}

/// Answers without a usable id or state.
const NO_STATE: [&str; 8] = [
    "{}",
    "null",
    "<html>",
    r#"{"order_id":"","state":"SUCCESS"}"#,
    r#"{"order_id":" ","state":"SUCCESS"}"#,
    r#"{"order_id":"a","state":""}"#,
    r#"{"order_id":"a","state":" "}"#,
    r#"{"order_id":"a","state":null}"#,
];

#[test]
fn confirm_and_reject_without_a_state_say_it_may_be_done() {
    for body in NO_STATE {
        let text = refused(finish(
            calls::confirm_order(&order_id()).unwrap(),
            200,
            body.as_bytes(),
        ));
        assert!(text.contains("may have been confirmed"), "{text}");
        assert!(text.contains("order_state"), "{text}");
        let text = refused(finish(
            calls::reject_order(&order_id()).unwrap(),
            200,
            body.as_bytes(),
        ));
        assert!(text.contains("may have been rejected"), "{text}");
        assert!(text.contains("order_state"), "{text}");
        // Reading changes nothing, so there is nothing to warn of.
        let text = refused(finish(
            calls::order_state(&order_id()).unwrap(),
            200,
            body.as_bytes(),
        ));
        assert!(!text.contains("may have been"), "{text}");
    }
}

#[test]
fn create_without_an_id_says_the_order_may_exist() {
    for body in ["{}", "<html>", r#"{"order_id":""}"#, r#"{"order_id":"  "}"#] {
        for status in [200, 201] {
            let text = refused(finish(
                calls::create_order(&create()).unwrap(),
                status,
                body.as_bytes(),
            ));
            assert!(text.contains("may have been created"), "{text}");
            assert!(text.contains("state"), "{text}");
        }
        let text = refused(finish(
            calls::create_qr_cart(&cart()).unwrap(),
            201,
            body.replace("order_id", "id").as_bytes(),
        ));
        assert!(text.contains("may have been created"), "{text}");
        assert!(text.contains("cancel_qr_cart"), "{text}");
    }
}

#[test]
fn a_return_without_a_status_says_it_may_be_done() {
    for body in ["{}", "<html>", r#"{"status":""}"#, r#"{"status":" "}"#] {
        let text = refused(finish(
            calls::return_order(&refund()).unwrap(),
            200,
            body.as_bytes(),
        ));
        assert!(text.contains("may have been accepted"), "{text}");
        assert!(text.contains("order_data"), "{text}");
    }
}

#[test]
fn a_null_header_or_expansion_is_a_missing_one() {
    for body in [
        r#"{"header":null,"expansion":null}"#,
        r#"{"header":null}"#,
        r#"{"expansion":null}"#,
        "{}",
    ] {
        let letter: GuaranteeLetter = serde_json::from_str(body).unwrap();
        assert_eq!(letter, GuaranteeLetter::default(), "{body}");
    }
}

#[test]
fn empty_optional_texts_are_not_sent() {
    let order = create()
        .result_callback("")
        .merchant_store_name("")
        .merchant_iban(Iban::new(""));
    let call = calls::create_order(&order).unwrap();
    let sent = std::str::from_utf8(call.request().body_bytes().unwrap()).unwrap();
    for field in [
        "result_callback",
        "store_name",
        "iban_account",
        "financial_company_merchant_info",
    ] {
        assert!(!sent.contains(field), "{field}: {sent}");
    }
}

#[test]
fn an_unreadable_date_keeps_its_text() {
    let body = br#"{"create_timestamp":"2024-01-16T16:49:51Z","invoice_date":"15.01.2024","reverse_list":[{"sum":1,"timestamp":1705416591},{"sum":2,"timestamp":""},{"sum":3,"timestamp":null},{"sum":4,"timestamp":"2024-01-16T16:49:51"}]}"#;
    let details = finish(calls::order_data(&order_id()).unwrap(), 200, body).unwrap();
    let created = details.create_timestamp.as_ref().unwrap();
    assert_eq!(created.unread(), Some("2024-01-16T16:49:51Z"));
    assert_eq!(created.get(), None);
    let invoiced = details.invoice_date.as_ref().unwrap();
    assert_eq!(invoiced.unread(), Some("15.01.2024"));
    let times: Vec<_> = details.reverse_list.iter().map(|r| &r.timestamp).collect();
    assert_eq!(times[0], &Some(BankTime::Unread("1705416591".into())));
    assert_eq!(times[1], &None);
    assert_eq!(times[2], &None);
    let read = date(2024, 1, 16).at(16, 49, 51, 0);
    assert_eq!(times[3].as_ref().unwrap().get(), Some(read));
    assert_eq!(times[3].as_ref().unwrap().unread(), None);
    // Written back as it came, or in the form that was read.
    let written = serde_json::to_string(&details).unwrap();
    for text in [
        r#""create_timestamp":"2024-01-16T16:49:51Z""#,
        r#""invoice_date":"15.01.2024""#,
        r#""timestamp":"2024-01-16T16:49:51""#,
    ] {
        assert!(written.contains(text), "{written}");
    }

    let report =
        br#"{"orders":[{"order_id":"a","total_sum":1,"order_date":"2024-01-15","operation_timestamp":"soon"}]}"#;
    let rows = finish(calls::daily_report(date(2024, 1, 15)).unwrap(), 200, report).unwrap();
    assert_eq!(
        rows[0].order_date.as_ref().unwrap().get(),
        Some(date(2024, 1, 15))
    );
    assert_eq!(
        rows[0].operation_timestamp.as_ref().unwrap().unread(),
        Some("soon")
    );
}

/// A PDF, and the same in CMS `SignedData` as `openssl cms -sign` writes it: DER, BER
/// with indefinite lengths and the content in chunks (`-stream`), and detached.
const PDF: &[u8] = include_bytes!("data/letter.pdf");
const SIGNED_DER: &[u8] = include_bytes!("data/letter-der.p7s");
const SIGNED_BER: &[u8] = include_bytes!("data/letter-ber.p7s");
const DETACHED: &[u8] = include_bytes!("data/letter-detached.p7s");

fn letter(body: &[u8]) -> monobank_installment::Result<Vec<u8>> {
    let request = GuaranteeLetterRequest::new(order_id());
    finish(calls::guarantee_letter_pdf(&request).unwrap(), 200, body)
}

#[test]
fn a_letter_is_a_pdf_or_signed_data_whatever_its_type() {
    for body in [PDF, SIGNED_DER, SIGNED_BER, DETACHED, b"%PDF"] {
        assert_eq!(letter(body).unwrap(), body);
    }
    let request = GuaranteeLetterRequest::new(order_id());
    let mut labelled = Headers::new();
    labelled.insert("content-type", "application/pdf");
    for body in [
        &b""[..],
        b"<html>",
        b"\n%PDF-1.7",
        br#"{"message":"no letter"}"#,
        // A SEQUENCE that is not SignedData (its content type is `data`).
        b"\x30\x0b\x06\x09\x2a\x86\x48\x86\xf7\x0d\x01\x07\x01",
        &SIGNED_DER[..10],
    ] {
        refused(letter(body));
        let call = calls::guarantee_letter_pdf(&request).unwrap();
        let answer = Answer::new(StatusCode::OK, &labelled, body);
        refused(call.finish(&answer, None));
    }
}

#[test]
fn the_pdf_comes_out_of_a_signed_letter() {
    assert_eq!(&*extract_pdf(PDF).unwrap(), PDF);
    assert_eq!(&*extract_pdf(SIGNED_DER).unwrap(), PDF);
    assert_eq!(&*extract_pdf(SIGNED_BER).unwrap(), PDF);
    assert!(extract_pdf(DETACHED).is_err());
}

#[test]
fn a_cut_or_padded_envelope_is_refused() {
    for signed in [SIGNED_DER, SIGNED_BER] {
        for end in 0..signed.len() {
            assert!(extract_pdf(&signed[..end]).is_err(), "cut at {end}");
        }
        let mut padded = signed.to_vec();
        padded.push(0);
        assert!(extract_pdf(&padded).is_err());
    }
}

/// `SignedData` around `content`, the OCTET STRING element of the encapsulated content.
fn envelope(content: &[u8]) -> Vec<u8> {
    fn der(tag: u8, parts: &[&[u8]]) -> Vec<u8> {
        let body = parts.concat();
        let mut out = vec![tag, 0x84];
        out.extend_from_slice(&u32::try_from(body.len()).unwrap().to_be_bytes());
        out.extend_from_slice(&body);
        out
    }
    let signed_data_oid = b"\x06\x09\x2a\x86\x48\x86\xf7\x0d\x01\x07\x02";
    let data_oid = b"\x06\x09\x2a\x86\x48\x86\xf7\x0d\x01\x07\x01";
    let eci = der(0x30, &[data_oid, &der(0xa0, &[content])]);
    let signed_data = der(0x30, &[b"\x02\x01\x01", b"\x31\x00", &eci]);
    der(0x30, &[signed_data_oid, &der(0xa0, &[&signed_data])])
}

#[test]
fn hand_built_envelopes() {
    let pdf = |content: &[u8]| {
        extract_pdf(&envelope(content))
            .map(std::borrow::Cow::into_owned)
            .ok()
    };
    assert_eq!(pdf(b"\x04\x04%PDF").unwrap(), b"%PDF");
    // In chunks, one of them in chunks itself.
    assert_eq!(
        pdf(b"\x24\x80\x04\x02%P\x24\x04\x04\x02DF\x00\x00").unwrap(),
        b"%PDF"
    );
    for bad in [
        &b"\x04\x04text"[..],
        b"\x02\x04%PDF",
        b"\x04\x05%PDF",
        b"\x04\x80%PDF\x00\x00",
        b"\x04\x04%PDF\x04\x00",
        b"\x04\x88\xff\xff\xff\xff\xff\xff\xff\xff%PDF",
        b"\x24\x04\x02\x02%P",
        b"\x24\x80\x04\x04%PDF",
        b"",
    ] {
        assert_eq!(pdf(bad), None, "{bad:?}");
    }
}

#[test]
fn deep_nesting_is_refused_without_a_deep_stack() {
    // Far past any envelope: constructed octet strings inside one another.
    let mut content = b"\x24\x80".repeat(200_000);
    content.extend_from_slice(b"\x04\x04%PDF");
    content.extend(b"\x00\x00".repeat(200_000));
    assert!(extract_pdf(&envelope(&content)).is_err());
    // And an outer element of nothing but openings.
    assert!(extract_pdf(&b"\x30\x80".repeat(1_000_000)).is_err());
}

#[cfg(any(feature = "tokio", feature = "blocking"))]
/// A store id no request could carry: blank, or not a header value.
const BAD_STORE_IDS: [&str; 4] = ["", "  ", "store\nid", "store\r"];

#[cfg(feature = "tokio")]
#[test]
fn build_refuses_a_bad_store_id() {
    for id in BAD_STORE_IDS {
        let built = monobank_installment::Client::builder(id, "secret").build();
        assert!(matches!(built, Err(Error::InvalidRequest(_))), "{id:?}");
    }
    assert!(
        monobank_installment::Client::builder("test_store_with_confirm", "secret")
            .build()
            .is_ok()
    );
}

#[cfg(feature = "blocking")]
#[test]
fn the_blocking_build_refuses_a_bad_store_id() {
    for id in BAD_STORE_IDS {
        let built = monobank_installment::blocking::Client::builder(id, "secret").build();
        assert!(matches!(built, Err(Error::InvalidRequest(_))), "{id:?}");
    }
}

/// The error of the bank's answer with `status`.
#[allow(clippy::panic, reason = "the assertion of a test helper")]
fn banks<T: std::fmt::Debug>(call: Call<T>, status: u16) -> String {
    match finish(call, status, br#"{"message":"m"}"#) {
        Err(error @ Error::Api(_)) => error.to_string(),
        other => panic!("expected the bank's error, got {other:?}"),
    }
}

/// A failure of the bank, a 408 or a success that is not the expected one leaves open
/// whether the money moved; any other 4xx, a 429 too, is a refusal.
#[test]
fn an_unexpected_status_of_a_money_call_says_it_may_be_done() {
    let says = |text: String, done: &str| {
        assert!(text.contains(done), "{text}");
        assert!(text.contains("may have been"), "{text}");
    };
    let silent = |text: String| assert!(!text.contains("may have been"), "{text}");
    for status in [408, 500, 502, 503, 504, 202, 204] {
        says(
            banks(calls::create_order(&create()).unwrap(), status),
            "created",
        );
        says(
            banks(calls::confirm_order(&order_id()).unwrap(), status),
            "order_state",
        );
        says(
            banks(calls::reject_order(&order_id()).unwrap(), status),
            "order_state",
        );
        says(
            banks(calls::return_order(&refund()).unwrap(), status),
            "order_data",
        );
        says(
            banks(calls::create_qr_cart(&cart()).unwrap(), status),
            "cancel_qr_cart",
        );
        silent(banks(calls::order_state(&order_id()).unwrap(), status));
    }
    says(
        banks(calls::create_qr_cart(&cart()).unwrap(), 200),
        "new store_order_id",
    );
    for status in [400, 401, 403, 404, 409, 429] {
        silent(banks(calls::create_order(&create()).unwrap(), status));
        silent(banks(calls::confirm_order(&order_id()).unwrap(), status));
        silent(banks(calls::reject_order(&order_id()).unwrap(), status));
        silent(banks(calls::return_order(&refund()).unwrap(), status));
        silent(banks(calls::create_qr_cart(&cart()).unwrap(), status));
    }
}

#[test]
fn an_unreadable_report_does_not_say_the_day_was_empty() {
    for body in ["{}", "<html>", r#"{"orders":[{}]}"#] {
        let call = calls::daily_report(date(2024, 1, 15)).unwrap();
        let text = refused(finish(call, 200, body.as_bytes()));
        assert!(text.contains("no usable list of operations"), "{text}");
        assert!(
            text.contains("does not mean that the day had none"),
            "{text}"
        );
    }
}

#[test]
fn a_decode_error_keeps_its_note_in_debug_and_claims_no_place_it_has_not() {
    let call = calls::order_data(&order_id()).unwrap();
    let Err(Error::Decode(error)) = finish(call, 200, b"{}") else {
        panic!("expected a decode error");
    };
    let text = error.to_string();
    assert!(!text.contains("line 0"), "{text}");
    assert!(text.contains("details of the order"), "{text}");
    assert!(
        format!("{error:?}").contains("details of the order"),
        "{error:?}"
    );
}

/// A value of the wrong JSON type may hold anything (a name, an account), so `Debug`
/// does not print it; a text that only looks like no date is printed.
#[test]
fn debug_of_an_unread_value_masks_what_was_not_a_string() {
    for (sent, secret) in [
        (r#"{"name":"Secret"}"#, "Secret"),
        (r#"["UA123456789012345678901234567"]"#, "UA12345"),
        ("1705416591", "1705416591"),
        ("true", "true"),
    ] {
        let body = format!(r#"{{"create_timestamp":{sent}}}"#);
        let call = calls::order_data(&order_id()).unwrap();
        let details = finish(call, 200, body.as_bytes()).unwrap();
        let debug = format!("{details:?}");
        assert!(!debug.contains(secret), "{debug}");
        assert!(debug.contains("Unread(***)"), "{debug}");
    }
    for text in ["15.01.2024", "soon", "2024-01-16T16:49:51Z"] {
        let value: BankTime<jiff::civil::Date> = BankTime::Unread(text.into());
        assert!(format!("{value:?}").contains(text), "{value:?}");
    }
}

/// The error of a success the bank did not mean as one: its `Error::Api`.
#[allow(clippy::panic, reason = "the assertion of a test helper")]
fn refused_by_status(body: &str) -> monobank_installment::ApiError {
    match finish(
        calls::return_order(&refund()).unwrap(),
        200,
        body.as_bytes(),
    ) {
        Err(Error::Api(error)) => error,
        other => panic!("expected the bank's error for {body}, got {other:?}"),
    }
}

/// The spec: "Статус операції повернення (OK - успішно)", so only `OK` is a success.
#[test]
fn a_return_with_another_status_than_ok_is_an_error() {
    let error = refused_by_status(r#"{"status":"ERROR","message":"Ліміт вичерпано"}"#);
    assert_eq!(error.status().as_u16(), 200);
    assert_eq!(error.code(), Some("ERROR"));
    assert_eq!(error.description(), Some("Ліміт вичерпано"));
    let text = error.to_string();
    for part in [
        "ERROR",
        "Ліміт вичерпано",
        "may have been accepted",
        "order_data",
        "reverse_list",
    ] {
        assert!(text.contains(part), "{part}: {text}");
    }
    for status in ["ok", "Ok", "OK ", "IN_PROCESS", "FAIL"] {
        let error = refused_by_status(&format!(r#"{{"status":"{status}"}}"#));
        assert_eq!(error.code(), Some(status));
        assert!(
            error.to_string().contains("may have been accepted"),
            "{error}"
        );
    }
    // The bank's own code says more than the status.
    let error = refused_by_status(r#"{"status":"ERROR","errorCode":"E1"}"#);
    assert_eq!(error.code(), Some("E1"));
    let call = calls::return_order(&refund()).unwrap();
    let done = finish(call, 200, br#"{"status":"OK","message":"m"}"#).unwrap();
    assert_eq!(done.status, ReturnStatus::Ok);
}

#[test]
fn confirm_reject_and_state_refuse_an_answer_about_another_order() {
    for id in [
        "00000000-0000-4000-8000-000000000001",
        "fa4a8249-336e-4e6d-9b85-79bc8be62377 ",
        "fa4a8249336e4e6d9b8579bc8be62377",
    ] {
        let body = format!(r#"{{"order_id":"{id}","state":"SUCCESS"}}"#);
        for (call, done) in [
            (calls::confirm_order(&order_id()), "may have been confirmed"),
            (calls::reject_order(&order_id()), "may have been rejected"),
        ] {
            let error = finish(call.unwrap(), 200, body.as_bytes()).unwrap_err();
            let Error::Decode(error) = error else {
                panic!("{id}: expected a decode error, got {error:?}");
            };
            let text = error.to_string();
            assert!(text.contains(done), "{text}");
            assert!(text.contains("order_state"), "{text}");
            assert_eq!(error.body(), body);
        }
        // A read: nothing may have been done.
        let call = calls::order_state(&order_id()).unwrap();
        let text = refused(finish(call, 200, body.as_bytes()));
        assert!(!text.contains("may have"), "{text}");
        assert!(!text.contains(id.trim()), "{text}");
    }
    let body = format!(r#"{{"order_id":"{ORDER}","state":"SUCCESS"}}"#);
    for call in [
        calls::order_state(&order_id()),
        calls::confirm_order(&order_id()),
        calls::reject_order(&order_id()),
    ] {
        let state = finish(call.unwrap(), 200, body.as_bytes()).unwrap();
        assert_eq!(state.order_id, order_id());
    }
}

/// Non-money fields of the report in another form than the spec's (`invoice_number` and
/// `odb_contract_number` texts, `pay_parts` an integer, `commission_percent` a number).
#[test]
fn an_odd_field_that_is_not_money_does_not_lose_the_report() {
    let day = |row: &str| {
        let body = format!(r#"{{"orders":[{{"order_id":"a","total_sum":1}},{row}]}}"#);
        let call = calls::daily_report(date(2024, 1, 15)).unwrap();
        finish(call, 200, body.as_bytes())
    };
    let row = |fields: &str| {
        let mut rows = day(&format!(r#"{{"order_id":"b","total_sum":1,{fields}}}"#)).unwrap();
        assert_eq!(rows.len(), 2, "{fields}");
        rows.pop().unwrap()
    };
    let read = row(concat!(
        r#""pay_parts":"10","invoice_number":1234,"commission_percent":"2.5","#,
        r#""odb_contract_number":123456789012345678901234567890"#,
    ));
    assert_eq!(read.pay_parts, Some(10));
    assert_eq!(read.invoice_number.as_deref(), Some("1234"));
    assert_eq!(read.commission_percent.unwrap().as_str(), "2.5");
    // Every digit is kept.
    assert_eq!(
        read.odb_contract_number.as_deref(),
        Some("123456789012345678901234567890")
    );
    for odd in ["{}", "[1]", "true", "null"] {
        let read = row(&format!(
            r#""pay_parts":{odd},"invoice_number":{odd},"commission_percent":{odd},"odb_contract_number":{odd}"#
        ));
        assert_eq!(read.pay_parts, None, "{odd}");
        assert_eq!(read.invoice_number, None, "{odd}");
        assert_eq!(read.commission_percent, None, "{odd}");
        assert_eq!(read.odb_contract_number, None, "{odd}");
    }
    for odd in [r#""""#, r#""ten""#, "-1", "2.5", "99999999999"] {
        assert_eq!(row(&format!(r#""pay_parts":{odd}"#)).pay_parts, None);
    }
    // Sums and ids stay strict.
    for bad in [
        r#"{"order_id":"b","total_sum":"many"}"#,
        r#"{"order_id":"b","total_sum":1,"transferred_sum":{}}"#,
        r#"{"order_id":"b","total_sum":1,"commission":1.005}"#,
        r#"{"order_id":5,"total_sum":1}"#,
    ] {
        refused(day(bad));
    }
}

/// `result_callback` follows the rule of the other callback URLs: `https`, plain `http`
/// only to this machine, and nothing a URL parser would read another way.
#[test]
fn a_callback_url_is_checked_before_sending() {
    let sent = |url: &str| {
        let order = calls::create_order(&create().result_callback(url)).map(drop);
        let cart = QrCartRequest::new(
            QrId::new("P42U3Z"),
            StoreOrderId::new(ORDER),
            [Product::new("a", 1, Money::new(100, Currency::UAH))],
            url,
        );
        [order, calls::create_qr_cart(&cart).map(drop)]
    };
    for good in [
        "https://shop.example",
        "https://shop.example:8443/cb?order=1",
        "HTTPS://shop.example/cb",
        "http://localhost:8080/cb",
        "http://127.0.0.1/cb",
        "http://[::1]:8080/cb",
    ] {
        for result in sent(good) {
            assert!(result.is_ok(), "{good}: {result:?}");
        }
    }
    for plain in [
        "http://shop.example/s3cret",
        "HTTP://shop.example:8080/s3cret",
    ] {
        for result in sent(plain) {
            let error = result.unwrap_err();
            assert!(
                matches!(error, Error::InvalidRequest(_)),
                "{plain}: {error:?}"
            );
            let text = format!("{error} {error:?}");
            assert!(text.contains("allow_insecure_result_callback"), "{text}");
            assert!(!text.contains("shop.example"), "{text}");
            assert!(!text.contains("s3cret"), "{text}");
        }
    }
    for bad in [
        " ",
        "/s3cret",
        "shop.example/s3cret",
        "ftp://shop.example/s3cret",
        "myshop://s3cret",
        "https:/shop.example/s3cret",
        "https:///s3cret",
        "https://:443/s3cret",
        "https://user:pw@shop.example/s3cret",
        "https://shop.example/s3cret#part",
        "https://shop.example\\s3cret",
        " https://shop.example/s3cret",
        "https://shop.example/s3cret\n",
        "https://shop.example/%zz/s3cret",
        "https://shop.example/a/../s3cret",
        "https://shop.example:99999/s3cret",
        "https://shop.example:+443/s3cret",
        "https://shop.example]/s3cret",
        "https://[zzz]/s3cret",
        "http://::1]/s3cret",
        "http://[::1/s3cret",
        "https://shop|example/s3cret",
    ] {
        for result in sent(bad) {
            let error = result.unwrap_err();
            assert!(
                matches!(error, Error::InvalidRequest(_)),
                "{bad}: {error:?}"
            );
            assert!(!error.to_string().contains("s3cret"), "{error}");
            assert!(
                !format!("{error} {error:?}").contains("shop.example"),
                "{error}"
            );
        }
    }
}

/// A 408, a 5xx or an unexpected success of the cancel leaves open whether the cart is
/// there, and the error says what to look at.
#[test]
fn a_lost_cancel_of_a_cart_says_what_to_check() {
    let call = || calls::cancel_qr_cart(&QrId::new("P42U3Z")).unwrap();
    for status in [408, 500, 502, 503, 504, 202] {
        let text = banks(call(), status);
        assert!(text.contains("may have been cleared"), "{status}: {text}");
        assert!(text.contains("order_state"), "{status}: {text}");
    }
    for status in [400, 401, 429] {
        let text = banks(call(), status);
        assert!(!text.contains("may have"), "{status}: {text}");
    }
}

#[test]
#[allow(deprecated, reason = "the deprecated call is tested too")]
fn a_letter_without_any_known_field_is_refused() {
    let request = GuaranteeLetterRequest::new(order_id());
    let both = |body: &str| {
        [
            calls::guarantee_letter(&request),
            calls::guarantee_letter_v1(&request),
        ]
        .map(|call| finish(call.unwrap(), 200, body.as_bytes()))
    };
    for body in [
        "{}",
        "null",
        r#"{"data":{"header":{"request_id":"x"}}}"#,
        r#"{"header":null,"expansion":null}"#,
        r#"{"header":{},"expansion":{"customer":{"document":{}},"bank":{}}}"#,
        r#"{"header":{"request_id":" "},"expansion":{"sign":""}}"#,
    ] {
        for result in both(body) {
            refused(result);
        }
    }
    for body in [
        r#"{"header":{"request_id":"x"}}"#,
        r#"{"expansion":{"bank":{"available_parts_count":3}}}"#,
        r#"{"expansion":{"invoice":{"invoice_amount":0}}}"#,
    ] {
        for result in both(body) {
            result.unwrap();
        }
    }
}

/// The docs' signed string has the series, number, issuer and date of the document the
/// buyer has: a blank one beside it is none.
#[test]
fn a_blank_document_does_not_displace_the_filled_one() {
    let card = r#""id_card":{"number":"1","issued":"2","date_of_issue":"3","registry_number":"4"}"#;
    let signed = |documents: &str| {
        let body = format!(r#"{{"expansion":{{"customer":{{"document":{{{documents}}}}}}}}}"#);
        serde_json::from_str::<GuaranteeLetter>(&body)
            .unwrap()
            .signed_string()
    };
    for blank in [
        "{}",
        r#"{"number":"","series":""}"#,
        r#"{"number":" ","issued":null}"#,
    ] {
        for name in ["passport", "residence_permit", "international_passport"] {
            assert_eq!(signed(&format!(r#""{name}":{blank},{card}"#)), "4123");
        }
    }
    // A filled passport still goes first.
    let passport = r#""passport":{"number":"5","series":"6"}"#;
    assert_eq!(signed(&format!("{passport},{card}")), "65");
}

/// A row of money without a readable sum fails the answer and is named by its number.
#[test]
#[allow(deprecated, reason = "the deprecated call is tested too")]
fn a_row_without_a_readable_sum_is_named_by_its_number() {
    for bad in [
        r#"{"order_id":"c"}"#,
        r#"{"order_id":"c","total_sum":null,"transferred_sum":null,"commission":null}"#,
        r#"{"order_id":"c","total_sum":""}"#,
        r#"{"order_id":"c","total_sum":1,"commission":"many"}"#,
        r#"{"order_id":"c","total_sum":[]}"#,
    ] {
        let body = format!(
            r#"{{"orders":[{{"order_id":"a","total_sum":1}},{{"order_id":"b","commission":0}},{bad}]}}"#
        );
        let call = calls::daily_report(date(2024, 1, 15)).unwrap();
        let text = refused(finish(call, 200, body.as_bytes()));
        assert!(text.contains("row 3 of `orders`"), "{bad}: {text}");
        assert!(text.contains("no usable list of operations"), "{text}");
    }
    for bad in [
        "{}",
        r#"{"sum":null}"#,
        r#"{"sum":""}"#,
        r#"{"sum":"many"}"#,
    ] {
        let body = format!(r#"{{"total_sum":5,"reverse_list":[{{"sum":1}},{{"sum":2}},{bad}]}}"#);
        for call in [
            calls::order_data(&order_id()),
            calls::order_info(&order_id()),
        ] {
            let text = refused(finish(call.unwrap(), 200, body.as_bytes()));
            assert!(text.contains("row 3 of `reverse_list`"), "{bad}: {text}");
        }
    }
    // The fault is not in a row.
    let body = br#"{"total_sum":"many","reverse_list":[{"sum":1}]}"#;
    let text = refused(finish(calls::order_data(&order_id()).unwrap(), 200, body));
    assert!(!text.contains("row "), "{text}");
}

/// The choice lifts only the rule about `https`; the URL is sent as written, without the
/// choice, and every other rule stays.
#[test]
fn an_allowed_insecure_callback_is_still_checked() {
    let sent = |url: &str| {
        let order = create()
            .result_callback(url)
            .allow_insecure_result_callback(true);
        let cart = QrCartRequest::new(
            QrId::new("P42U3Z"),
            StoreOrderId::new(ORDER),
            [Product::new("a", 1, Money::new(100, Currency::UAH))],
            url,
        )
        .allow_insecure_result_callback(true);
        [
            calls::create_order(&order).map(|call| call.request().body_bytes().unwrap().to_vec()),
            calls::create_qr_cart(&cart).map(|call| call.request().body_bytes().unwrap().to_vec()),
        ]
    };
    for good in [
        "http://shop.test/cb",
        "HTTP://10.0.0.5:8080/cb?order=1",
        "http://localhost/cb",
        "https://shop.example/cb",
    ] {
        for body in sent(good) {
            let body = String::from_utf8(body.unwrap()).unwrap();
            assert!(
                body.contains(&format!(r#""result_callback":"{good}""#)),
                "{body}"
            );
            assert!(!body.contains("insecure"), "{body}");
        }
    }
    for bad in [
        "ftp://shop.test/cb",
        "http:///cb",
        "http://user:pw@shop.test/cb",
        "http://shop.test/a/../cb",
        "http://shop.test:99999/cb",
        "http://shop.test/cb#part",
    ] {
        for result in sent(bad) {
            assert!(matches!(result, Err(Error::InvalidRequest(_))), "{bad}");
        }
    }
}

/// RFC 9562: a UUID is written in small letters and read in either case, so a server that
/// writes it another way means the same order. Any other id is compared as it is.
#[test]
fn the_letter_case_of_an_order_id_matters_only_outside_a_uuid() {
    let states = |asked: &str, answered: &str| {
        let body = format!(r#"{{"order_id":"{answered}","state":"SUCCESS"}}"#);
        let asked = OrderId::new(asked);
        [
            calls::order_state(&asked),
            calls::confirm_order(&asked),
            calls::reject_order(&asked),
        ]
        .map(|call| finish(call.unwrap(), 200, body.as_bytes()))
    };
    let capitals = ORDER.to_ascii_uppercase();
    for (asked, answered) in [
        (ORDER, capitals.as_str()),
        (capitals.as_str(), ORDER),
        ("Order-1", "Order-1"),
    ] {
        for result in states(asked, answered) {
            assert_eq!(result.unwrap().order_id.as_str(), answered);
        }
    }
    for (asked, answered) in [
        ("Order-1", "order-1"),
        (
            "fa4a8249336e4e6d9b8579bc8be62377",
            "FA4A8249336E4E6D9B8579BC8BE62377",
        ),
        (ORDER, "order-1"),
    ] {
        for result in states(asked, answered) {
            refused(result);
        }
    }
}

/// The spec's answers are objects; an array is no accepted return and no state.
#[test]
fn an_array_is_no_answer() {
    let call = calls::return_order(&refund()).unwrap();
    let text = refused(finish(call, 200, br#"["OK"]"#));
    assert!(text.contains("may have been accepted"), "{text}");
    let body = format!(r#"["{ORDER}","SUCCESS","ACTIVE",null]"#);
    for call in [
        calls::order_state(&order_id()),
        calls::confirm_order(&order_id()),
    ] {
        refused(finish(call.unwrap(), 200, body.as_bytes()));
    }
}

/// A date without a time is kept as text: no time is made up for it.
#[test]
fn a_time_is_not_made_up_for_a_date() {
    for text in ["2024-01-16", "2024-01-16T16", "2024-01-16T", "20240116"] {
        let body = format!(r#"{{"create_timestamp":"{text}"}}"#);
        let call = calls::order_data(&order_id()).unwrap();
        let read = finish(call, 200, body.as_bytes()).unwrap();
        let time = read.create_timestamp.unwrap();
        assert_eq!((time.get(), time.unread()), (None, Some(text)));
    }
}

/// The docs' table of states: the goods of a paid order, `ACTIVE` or `DONE`, may be handed
/// over; a returned order is a `SUCCESS` too.
#[test]
fn an_order_is_paid_when_active_or_done() {
    let state = |state: &str, sub: &str| {
        let body = format!(r#"{{"order_id":"{ORDER}","state":"{state}"{sub}}}"#);
        finish(
            calls::order_state(&order_id()).unwrap(),
            200,
            body.as_bytes(),
        )
        .unwrap()
    };
    for sub in ["ACTIVE", "DONE"] {
        let sub = format!(r#","order_sub_state":"{sub}""#);
        assert!(state("SUCCESS", &sub).is_paid(), "{sub}");
        // The sub-state alone is not enough.
        for other in ["IN_PROCESS", "FAIL", "NEW", "success"] {
            assert!(!state(other, &sub).is_paid(), "{other}{sub}");
        }
    }
    for (of, sub) in [
        ("SUCCESS", "RETURNED"),
        ("IN_PROCESS", "WAITING_FOR_CLIENT"),
        ("IN_PROCESS", "WAITING_FOR_STORE_CONFIRM"),
        ("FAIL", "CLIENT_NOT_FOUND"),
        ("FAIL", "EXCEEDED_SUM_LIMIT"),
        ("FAIL", "EXISTS_OTHER_OPEN_ORDER"),
        ("FAIL", "NOT_ENOUGH_MONEY_FOR_INIT_DEBIT"),
        ("FAIL", "REJECTED_BY_CLIENT"),
        ("FAIL", "PAY_PARTS_ARE_NOT_ACCEPTABLE"),
        ("FAIL", "FRAUD_REJECTED"),
        ("FAIL", "RESTRICTED_BY_RISKS"),
        ("FAIL", "CLIENT_PUSH_TIMEOUT"),
        ("FAIL", "REJECTED_BY_STORE"),
        ("FAIL", "FAIL"),
        ("FAIL", "CONFIRM_TIME_EXPIRED"),
        ("SUCCESS", "NEW"),
        ("SUCCESS", "active"),
    ] {
        let read = state(of, &format!(r#","order_sub_state":"{sub}""#));
        assert!(!read.is_paid(), "{of}/{sub}");
    }
    for missing in ["", r#","order_sub_state":null"#, r#","order_sub_state":5"#] {
        assert!(!state("SUCCESS", missing).is_paid(), "{missing}");
    }
}

/// The day's operations one by one: an unreadable one is an error in its place, and
/// `daily_report` still fails.
#[test]
fn daily_report_rows_gives_the_operations_beside_one_that_cannot_be_read() {
    let good = |id: &str| format!(r#"{{"order_id":"{id}","total_sum":1.50}}"#);
    for (bad, field) in [
        ("null", None),
        ("[]", None),
        (r#"{"total_sum":1}"#, Some("order_id")),
        (r#"{"order_id":"SECRET"}"#, None),
        (
            r#"{"order_id":"SECRET","total_sum":"many"}"#,
            Some("total_sum"),
        ),
        (
            r#"{"order_id":"SECRET","total_sum":1,"total_sum":2}"#,
            Some("total_sum"),
        ),
        (
            r#"{"order_id":"\ud800","total_sum":1,"commission":[]}"#,
            Some("commission"),
        ),
    ] {
        for at in 0..3 {
            let mut rows = vec![good("a"), good("b")];
            rows.insert(at, bad.to_owned());
            let body = format!(r#"{{"orders":[{}]}}"#, rows.join(","));
            let call = calls::daily_report_rows(date(2024, 1, 15)).unwrap();
            let read = finish(call, 200, body.as_bytes()).unwrap();
            assert_eq!(read.len(), 3, "{bad}");
            for (index, row) in read.iter().enumerate() {
                match row {
                    Ok(row) => assert_eq!(row.total_sum.unwrap().minor(), 150),
                    Err(Error::Row(row)) => {
                        assert_eq!((index, row.number(), row.field()), (at, at + 1, field));
                        assert_eq!(row.list(), Some("orders"));
                        let text = format!("{row} {row:?}");
                        assert!(!text.contains("SECRET"), "{text}");
                    }
                    Err(error) => panic!("{error:?}"),
                }
            }
            assert_eq!(read.iter().filter(|row| row.is_err()).count(), 1);
            let strict = calls::daily_report(date(2024, 1, 15)).unwrap();
            refused(finish(strict, 200, body.as_bytes()));
        }
    }
    // Without the list there are no rows to give.
    for body in ["{}", r#"{"orders":null}"#, "[]", r#"{"orders":[{]}"#] {
        let call = calls::daily_report_rows(date(2024, 1, 15)).unwrap();
        let text = refused(finish(call, 200, body.as_bytes()));
        assert!(text.contains("no usable list of operations"), "{text}");
    }
}
