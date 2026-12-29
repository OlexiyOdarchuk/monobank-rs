//! `monobank_personal::webhook::verify` with a fixed key on any `X-Sign` and body: no
//! panic, and nothing verifies but the body in the fixed test vector (a signature
//! cannot be forged, so another body that verifies is a bug).

#![no_main]

use arbitrary::Arbitrary;
use libfuzzer_sys::fuzz_target;
use monobank_personal::ServerKey;
use monobank_personal::webhook::verify;

/// go-monobank-sdk's test key (the bytes 1..=32) and the body its vectors sign, as in
/// `crates/monobank-personal/src/webhook/verify.rs`.
const KEY: &str = r#"{"serverKeyId":"2626ff34473bb66260b930af946fa9641a06bcd4","serverPubKey":"BIS/dWImK71pQAhXSPO+avpSrjFxVRgezjG2Y1HM/6SwjMQ9Y7KFnUaf7hXzHJ7bUyQmbm/QQH6HOC1g/EURrNg=","serverTimeMsec":1755509467397}"#;
const SIGNED_BODY: &str = r#"{"type":"StatementItem","data":{"account":"kKGVoZuHWzqVoZuH","statementItem":{"id":"ZuHWzqkKGVo=","time":1554466347,"description":"Покупка щастя","mcc":7997,"originalMcc":7997,"hold":false,"amount":-95000,"operationAmount":-95000,"currencyCode":980,"commissionRate":0,"cashbackAmount":19000,"balance":10050000,"comment":"За каву","receiptId":"XXXX-XXXX-XXXX-XXXX"}}}"#;

const GO_DER: &str = "MEQCICbnclv50+h/CMOtLSgXhYsCbX0VcY/o+CaM4lKMgFQjAiAA9cAh/Ia3tq+BtPu7zBNspV5YLt5l1eYkzNzEAPrArw==";

#[derive(Arbitrary, Debug)]
struct Input<'a> {
    known_pair: bool,
    x_sign: &'a str,
    body: &'a [u8],
}

fuzz_target!(|input: Input<'_>| {
    let key: ServerKey = serde_json::from_str(KEY).expect("the test key");
    if input.known_pair {
        assert!(verify(&key, SIGNED_BODY.as_bytes(), GO_DER).is_ok());
    } else if verify(&key, input.body, input.x_sign).is_ok() {
        assert_eq!(
            input.body,
            SIGNED_BODY.as_bytes(),
            "a body nobody signed verified"
        );
    }
});
