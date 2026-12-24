//! The signature of a webhook: `X-Sign` over the exact body.

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use k256::ecdsa::signature::Verifier as _;
use k256::ecdsa::{Signature, VerifyingKey};
use monobank_core::SignatureError;

use crate::server_key::ServerKey;

/// Checks that `x_sign` is the bank's signature of `body` with `key`.
///
/// What the bank does, as observed on 2026-12-16 (issue #7; the personal spec
/// `v250818` documents no signature on webhook events): every event is a POST whose
/// `X-Sign` header is base64 of a raw 64-byte `r||s` ECDSA signature (secp256k1) over
/// SHA-256 of the body, made with the key of `GET /bank/sync`
/// ([`PublicClient::server_key`](crate::PublicClient::server_key)), whose id the event
/// names in `X-Key-Id`. An ASN.1 DER signature is accepted too, as go-monobank-sdk
/// does. Both values of `s` (`s` and `n - s`) are accepted: the bank's signer is not
/// known to produce only the low one.
///
/// `body` must be the bytes as they came, before any parsing: the signature covers
/// them exactly, and the same JSON written again (other spacing, other order) does not
/// verify.
///
/// `X-Sign` is not unique per event (raw or DER, either `s`, and a signer may use a
/// fresh nonce each time): never use it as an idempotency or dedup key.
///
/// Most programs use [`Receiver`](super::Receiver), which fetches the key, verifies,
/// parses and filters redeliveries. Call `verify` for a receiver of your own.
///
/// ```
/// use monobank_personal::ServerKey;
/// use monobank_personal::webhook::verify;
///
/// # fn run(key: &ServerKey, headers: &monobank_personal::webhook::HeaderMap, body: &[u8])
/// #     -> Result<(), Box<dyn std::error::Error>> {
/// let x_sign = headers.get("x-sign").and_then(|v| v.to_str().ok()).unwrap_or("");
/// verify(key, body, x_sign)?; // answer 401 if it fails
/// # Ok(())
/// # }
/// ```
///
/// # Errors
///
/// - [`SignatureError::Missing`] if `x_sign` is empty.
/// - [`SignatureError::Malformed`] if it is not base64 of a raw `r||s` or DER
///   signature.
/// - [`SignatureError::Mismatch`] if it is not a signature of `body` with `key`.
#[doc(alias = "X-Sign")]
pub fn verify(key: &ServerKey, body: &[u8], x_sign: &str) -> Result<(), SignatureError> {
    XSign::parse(x_sign)?.verify(&VerifyingKey::from(key.public_key.as_k256()), body)
}

/// A decoded `X-Sign`, before the key is known: decoding first lets a receiver refuse
/// a malformed header without fetching the key.
#[derive(Debug)]
pub(crate) struct XSign {
    /// The bytes read as raw `r||s`, if they are 64 bytes of two valid scalars.
    raw: Option<Signature>,
    /// The bytes read as DER, if they are a valid DER signature.
    der: Option<Signature>,
}

impl XSign {
    pub(crate) fn parse(x_sign: &str) -> Result<Self, SignatureError> {
        if x_sign.is_empty() {
            return Err(SignatureError::Missing);
        }
        let bytes = STANDARD
            .decode(x_sign.as_bytes())
            .map_err(|_| SignatureError::Malformed)?;
        // A DER signature of 64 bytes is possible (short `r` and `s`), so a 64-byte
        // value is tried both ways rather than taken for raw by its length.
        let raw = Signature::from_slice(&bytes).ok();
        let der = Signature::from_der(&bytes).ok();
        if raw.is_none() && der.is_none() {
            return Err(SignatureError::Malformed);
        }
        Ok(Self { raw, der })
    }

    pub(crate) fn verify(&self, key: &VerifyingKey, body: &[u8]) -> Result<(), SignatureError> {
        // k256 accepts only the low `s` (BIP 62); a generic ECDSA signer, as the bank's
        // may be, gives the high one about half the time, and it is just as valid.
        let verifies = |signature: &Signature| key.verify(body, &signature.normalize_s()).is_ok();
        if self.raw.iter().chain(self.der.iter()).any(verifies) {
            Ok(())
        } else {
            Err(SignatureError::Mismatch)
        }
    }
}

#[cfg(test)]
mod tests {
    use base64::engine::general_purpose::STANDARD;
    use k256::ecdsa::SigningKey;
    use k256::ecdsa::signature::Signer as _;
    use proptest::prelude::*;

    use super::*;

    /// A real event the bank sent (a jar top-up) with the bank's key, captured for
    /// go-monobank-sdk's tests (`webhook/webhook_test.go`); the key is also the
    /// example of `/bank/sync` in the spec.
    const BANK_KEY: &str = r#"{"serverKeyId":"2626ff34473bb66260b930af946fa9641a06bcd4","serverPubKey":"BNDZP+AGoRC+ER1plDSUCHOw2/aBNIocmD2gS/v34/b0iQ1HBo+oS3/f402e3OXA5uCxakSjuxGMP6X0XP9VIUk=","serverTimeMsec":1755509467397}"#;
    const BANK_BODY: &str = r#"{"type":"StatementItem","data":{"account":"GdIXP9tJybhRwW4yl457iw","statementItem":{"id":"XfHmJ0KH0p1jVAw58w","time":1778612175,"description":"Поповнення «Донатики🥰»","mcc":4829,"originalMcc":4829,"amount":-20000,"operationAmount":-20000,"currencyCode":980,"commissionRate":0,"cashbackAmount":0,"balance":62360,"hold":true,"receiptId":"ACAB-X504-7TP3-143T"}}}"#;
    const BANK_SIGN: &str =
        "hqiXbiDWs4lCkg/i9cZaqWBHgvio2PhGNnzkBiU7MBJxnODkMf8RYKsaLke8gbm+1XSvZgmMHPYFw3XswwL7Qw==";

    /// Made by go-monobank-sdk's code (`secp256k1.PrivKeyFromBytes` of the bytes 1..=32,
    /// `ecdsa.Sign` / `ecdsa.SignASN1` over SHA-256 of [`GO_BODY`]) and each checked
    /// with its `webhook.Verify`, on 2026-12-16. Go is not needed to run these tests.
    const GO_KEY: &str =
        "BIS/dWImK71pQAhXSPO+avpSrjFxVRgezjG2Y1HM/6SwjMQ9Y7KFnUaf7hXzHJ7bUyQmbm/QQH6HOC1g/EURrNg=";
    const GO_BODY: &str = r#"{"type":"StatementItem","data":{"account":"kKGVoZuHWzqVoZuH","statementItem":{"id":"ZuHWzqkKGVo=","time":1554466347,"description":"Покупка щастя","mcc":7997,"originalMcc":7997,"hold":false,"amount":-95000,"operationAmount":-95000,"currencyCode":980,"commissionRate":0,"cashbackAmount":19000,"balance":10050000,"comment":"За каву","receiptId":"XXXX-XXXX-XXXX-XXXX"}}}"#;
    /// Raw `r||s` with `s` in the lower half of the group order.
    const GO_RAW_LOW_S: &str =
        "RmmBFNpzZgtWrY/uc4ifsNu0Ef/zpQpAVj7VFj/n5AkXagK8MSeEFUYNnqMZNj94S+bi1mj0Y26WnSt7mrdAYQ==";
    /// Raw `r||s` with `s` in the upper half, which k256 alone would refuse.
    const GO_RAW_HIGH_S: &str =
        "xvBVyi14cpa6nmf6iL9hMAh6NA7BscWZZDfXiJSIRoKWVQkhxrBgYM01aZvxyQh1htCH74gtzCYyJ0IrmA6n9g==";
    /// DER.
    const GO_DER: &str = "MEQCICbnclv50+h/CMOtLSgXhYsCbX0VcY/o+CaM4lKMgFQjAiAA9cAh/Ia3tq+BtPu7zBNspV5YLt5l1eYkzNzEAPrArw==";

    fn go_key() -> ServerKey {
        serde_json::from_str(&format!(
            r#"{{"serverKeyId":"test","serverPubKey":"{GO_KEY}","serverTimeMsec":0}}"#
        ))
        .unwrap()
    }

    fn signing_key() -> SigningKey {
        let seed: Vec<u8> = (1..=32).collect();
        SigningKey::from_slice(&seed).unwrap()
    }

    #[test]
    fn the_test_key_is_the_one_go_used() {
        let point = signing_key().verifying_key().to_sec1_point(false);
        assert_eq!(STANDARD.encode(point.as_bytes()), GO_KEY);
    }

    #[test]
    fn verifies_a_real_event_of_the_bank() {
        let key: ServerKey = serde_json::from_str(BANK_KEY).unwrap();
        verify(&key, BANK_BODY.as_bytes(), BANK_SIGN).unwrap();
        assert_eq!(BANK_SIGN.len(), 88, "the bank's form: 64 bytes in base64");
    }

    #[test]
    fn verifies_the_go_vectors() {
        let key = go_key();
        for sign in [GO_RAW_LOW_S, GO_RAW_HIGH_S, GO_DER] {
            verify(&key, GO_BODY.as_bytes(), sign).unwrap();
        }
        // The high-s vector really is high: k256 on its own refuses it.
        let raw = STANDARD.decode(GO_RAW_HIGH_S).unwrap();
        let signature = Signature::from_slice(&raw).unwrap();
        assert_ne!(signature.normalize_s(), signature);
        let vk = VerifyingKey::from(key.public_key.as_k256());
        assert!(vk.verify(GO_BODY.as_bytes(), &signature).is_err());
    }

    #[test]
    fn a_changed_body_or_another_key_is_a_mismatch() {
        let key = go_key();
        let changed = GO_BODY.replace("-95000", "-95001");
        assert_eq!(
            verify(&key, changed.as_bytes(), GO_RAW_LOW_S),
            Err(SignatureError::Mismatch)
        );
        let bank: ServerKey = serde_json::from_str(BANK_KEY).unwrap();
        assert_eq!(
            verify(&bank, GO_BODY.as_bytes(), GO_RAW_LOW_S),
            Err(SignatureError::Mismatch)
        );
        // The same JSON with other spacing is another body.
        let spaced = GO_BODY.replacen(':', ": ", 1);
        assert_eq!(
            verify(&key, spaced.as_bytes(), GO_RAW_LOW_S),
            Err(SignatureError::Mismatch)
        );
    }

    #[test]
    fn malformed_headers() {
        let key = go_key();
        let body = GO_BODY.as_bytes();
        assert_eq!(verify(&key, body, ""), Err(SignatureError::Missing));
        for bad in [
            "not base64!",
            "AAAA",
            // 63 and 65 bytes.
            &STANDARD.encode([1_u8; 63]),
            &STANDARD.encode([1_u8; 65]),
            // r = 0.
            &STANDARD.encode([&[0_u8; 32][..], &[1_u8; 32]].concat()),
            // s = n, not a scalar.
            &STANDARD.encode(
                [
                    &[1_u8; 32][..],
                    &hex("fffffffffffffffffffffffffffffffebaaedce6af48a03bbfd25e8cd0364141"),
                ]
                .concat(),
            ),
            // Unpadded base64 of the valid signature.
            GO_RAW_LOW_S.trim_end_matches('='),
        ] {
            assert_eq!(
                verify(&key, body, bad),
                Err(SignatureError::Malformed),
                "{bad}"
            );
        }
    }

    #[test]
    fn der_with_trailing_bytes_is_refused() {
        // go-monobank-sdk's regression test: one payload must not have many valid
        // signatures through bytes appended to the DER.
        let key = go_key();
        let mut der = STANDARD.decode(GO_DER).unwrap();
        der.push(0);
        let sign = STANDARD.encode(&der);
        assert!(verify(&key, GO_BODY.as_bytes(), &sign).is_err());
    }

    fn hex(text: &str) -> Vec<u8> {
        (0..text.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&text[i..i + 2], 16).unwrap())
            .collect()
    }

    proptest! {
        #[test]
        fn any_signed_body_verifies_and_any_changed_one_does_not(
            body in proptest::collection::vec(any::<u8>(), 0..512),
            flip in any::<proptest::sample::Index>(),
            der in any::<bool>(),
        ) {
            let signer = signing_key();
            let signature: Signature = signer.sign(&body);
            let encoded = if der {
                STANDARD.encode(signature.to_der().as_bytes())
            } else {
                STANDARD.encode(signature.to_bytes())
            };
            let key = go_key();
            prop_assert_eq!(verify(&key, &body, &encoded), Ok(()));
            // The other `s` of the same signature verifies too.
            let high = Signature::from_scalars(signature.r(), -*signature.s()).unwrap();
            prop_assert_eq!(verify(&key, &body, &STANDARD.encode(high.to_bytes())), Ok(()));
            if !body.is_empty() {
                let mut changed = body;
                let at = flip.index(changed.len());
                changed[at] ^= 1;
                prop_assert_eq!(
                    verify(&key, &changed, &encoded),
                    Err(SignatureError::Mismatch)
                );
            }
        }
    }
}
