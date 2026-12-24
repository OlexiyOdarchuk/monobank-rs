//! `monobank_acquiring::webhook::verify` with a fixed key on any `X-Sign` and body: no
//! panic, and nothing verifies (the seeds hold no signature of this key, and one cannot
//! be forged).

#![no_main]

use arbitrary::Arbitrary;
use libfuzzer_sys::fuzz_target;
use monobank_acquiring::webhook::{WebhookKey, verify};

/// A key of go-monobank-sdk's tests, base64 of its PEM, as in
/// `crates/monobank-acquiring/src/webhook/verify.rs`.
const KEY: &str = "LS0tLS1CRUdJTiBQVUJMSUMgS0VZLS0tLS0KTUZrd0V3WUhLb1pJemowQ0FRWUlLb1pJemowREFRY0RRZ0FFVVZ3OWJybmpscmtFMC83S2YxVDl6UXpCNlplLwpOMTNLVVZyUXBzTzBBMTlGTnI0NlVQTVkrL21sUjFrQ29pRlFLKzhOVitDTVU3TE1DbGJ4ZlorVFZBPT0KLS0tLS1FTkQgUFVCTElDIEtFWS0tLS0tCg==";

#[derive(Arbitrary, Debug)]
struct Input<'a> {
    x_sign: &'a str,
    body: &'a [u8],
}

fuzz_target!(|input: Input<'_>| {
    let key = WebhookKey::from_base64_pem(KEY).expect("the test key");
    assert!(
        verify(&key, input.body, input.x_sign).is_err(),
        "a body nobody signed verified"
    );
});
