//! An installment callback: `parse_callback` on any body does not panic and never takes
//! a blank order id or state, and
//! `verify_callback` takes exactly the HMAC-SHA256 of the body under the store's secret
//! (the target computes it itself), as standard padded base64, and nothing else: any
//! signature that is taken decodes to those 32 bytes.

#![no_main]

use arbitrary::Arbitrary;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use hmac::{Hmac, KeyInit as _, Mac as _};
use libfuzzer_sys::fuzz_target;
use monobank_installment::{Client, parse_callback};
use sha2::Sha256;

const SECRET: &str = "synthetic-store-secret";

#[derive(Arbitrary, Debug)]
struct Input<'a> {
    body: &'a [u8],
    signature: &'a str,
    /// Check the target's own signature of the body as well.
    sign: bool,
}

fuzz_target!(|input: Input<'_>| {
    if let Ok(state) = parse_callback(input.body) {
        assert!(
            !state.order_id.as_str().trim().is_empty(),
            "a blank order id"
        );
        assert!(!state.state.as_str().trim().is_empty(), "a blank state");
    }
    let client = Client::new("synthetic-store", SECRET);
    let mut mac = Hmac::<Sha256>::new_from_slice(SECRET.as_bytes()).expect("any key length");
    mac.update(input.body);
    let tag = mac.finalize().into_bytes();
    if input.sign {
        assert!(
            client
                .verify_callback(input.body, &STANDARD.encode(tag))
                .is_ok(),
            "the body's own signature was refused"
        );
    }
    if client.verify_callback(input.body, input.signature).is_ok() {
        let decoded = STANDARD
            .decode(input.signature)
            .expect("it was taken as base64");
        assert_eq!(decoded, tag.as_slice(), "a wrong signature was taken");
    }
});
