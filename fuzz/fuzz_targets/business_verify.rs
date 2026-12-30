//! The corp-api webhook receiver's check of a delivery, without I/O (the receiver's
//! `verify`, through a hook that only cargo-fuzz builds): the bearer token, the
//! `X-Bank-*` headers, the HMAC and the time window, then the body. The target can sign
//! what it sends with the receiver's secret, so the reading behind the MAC is reached.
//! No panic; a delivery is taken only with the active token and the right signature,
//! and always when it has them, well-formed headers and a fresh time, whatever the body.

#![no_main]

use arbitrary::Arbitrary;
use hmac::{Hmac, KeyInit as _, Mac as _};
use http::{HeaderMap, HeaderValue};
use libfuzzer_sys::fuzz_target;
use monobank_business::Secret;
use monobank_business::webhook::{DEFAULT_MAX_BODY_BYTES, Receiver};
use monobank_core::webhook::DedupKey as _;
use sha2::Sha256;

const SIGNING_SECRET: &str = "synthetic-signing-secret";
const TOKEN: &str = "synthetic-active-token";
const NOW: i64 = 1_766_000_000;
const EVENT_ID: &str = "0f8fad5b-d9cb-469f-a165-70867728950e";
const DELIVERY_ID: &str = "7c9e6679-7425-40de-944b-e07fc1f90ae7";
const TYPES: [&str; 3] = ["payment.incoming", "payment.outgoing", "payment.other_kind"];

#[derive(Arbitrary, Debug)]
struct Input<'a> {
    authorization: &'a str,
    /// Send `Bearer` and the active token instead of `authorization`.
    right_token: bool,
    /// Send version 1, the ids above and one of `TYPES` (by `kind`) instead of
    /// `version`, `event_id`, `delivery_id` and `event_type`.
    well_formed: bool,
    kind: u8,
    version: &'a str,
    event_id: &'a str,
    delivery_id: &'a str,
    event_type: &'a str,
    /// Seconds from `NOW`.
    skew: i16,
    signature: &'a str,
    /// Sign the delivery instead of sending `signature`.
    sign: bool,
    content_type: Option<&'a str>,
    body: &'a [u8],
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fuzz_target!(|input: Input<'_>| {
    let receiver = Receiver::new(Secret::new(SIGNING_SECRET), || Some(Secret::new(TOKEN)))
        .expect("a valid receiver");
    let time = (NOW + i64::from(input.skew)).to_string();
    let (version, event_id, delivery_id, event_type) = if input.well_formed {
        let kind = TYPES[usize::from(input.kind) % TYPES.len()];
        ("1", EVENT_ID, DELIVERY_ID, kind)
    } else {
        (
            input.version,
            input.event_id,
            input.delivery_id,
            input.event_type,
        )
    };
    let authorization = if input.right_token {
        format!("Bearer {TOKEN}")
    } else {
        input.authorization.to_owned()
    };
    let mut mac = Hmac::<Sha256>::new_from_slice(SIGNING_SECRET.as_bytes()).expect("any key");
    for field in [time.as_str(), event_id, delivery_id, event_type] {
        mac.update(field.as_bytes());
        mac.update(b".");
    }
    mac.update(input.body);
    let right_signature = hex(&mac.finalize().into_bytes());
    let signature = if input.sign {
        right_signature.as_str()
    } else {
        input.signature
    };
    let mut headers = HeaderMap::new();
    let pairs = [
        ("authorization", authorization.as_str()),
        ("x-bank-signature-version", version),
        ("x-bank-event-id", event_id),
        ("x-bank-delivery-id", delivery_id),
        ("x-bank-event-type", event_type),
        ("x-bank-timestamp", time.as_str()),
        ("x-bank-signature", signature),
    ];
    for (name, value) in pairs {
        if let Ok(value) = HeaderValue::from_str(value) {
            headers.insert(name, value);
        }
    }
    if let Some(Ok(value)) = input.content_type.map(HeaderValue::from_str) {
        headers.insert("content-type", value);
    }
    let result = receiver.__fuzz_verify(&headers, input.body, NOW);
    if input.well_formed
        && input.sign
        && input.right_token
        && input.skew.unsigned_abs() <= 300
        && input.body.len() <= DEFAULT_MAX_BODY_BYTES
    {
        assert!(result.is_ok(), "a signed delivery was refused: {result:?}");
    }
    if let Ok(event) = result {
        let _ = format!("{event:?}");
        let _ = event.dedup_key();
        assert_eq!(signature, right_signature, "a wrong signature was taken");
        let token = authorization
            .split_once(' ')
            .map(|(_, t)| t.trim_start_matches(' '));
        assert_eq!(token, Some(TOKEN), "another token was taken");
    }
});
