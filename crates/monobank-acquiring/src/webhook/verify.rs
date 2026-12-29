//! The signature of a webhook: `X-Sign` over the exact body.

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use monobank_core::SignatureError;
use p256::ecdsa::Signature;
use p256::ecdsa::signature::Verifier as _;

use super::key::WebhookKey;

/// Checks that `x_sign` is the bank's signature of `body` with `key`.
///
/// The bank signs every acquiring webhook: the `X-Sign` header is base64 of an ASN.1
/// DER ECDSA signature (P-256, SHA-256) over the body exactly as sent
/// ([portal: verifying the signature](https://monobank.ua/api-docs/acquiring/dev/webhooks/verify)).
/// The key is the answer of [`Client::pubkey`](crate::Client::pubkey), read with
/// [`WebhookKey::from_base64_pem`].
///
/// `body` must be the bytes as they came, before any parsing: the signature covers them
/// exactly, and the same JSON written again (other spacing, other order) does not
/// verify. Read the event from those same bytes ([`parse`](super::parse)) after this
/// returns `Ok`.
///
/// Only DER is accepted, as the portal's examples (`ecdsa.VerifyASN1` in Go,
/// `sigdecode_der` in Python) and go-monobank-sdk do: a DER signature with bytes after
/// it, or in a non-minimal encoding, is refused, so one body cannot have many valid
/// headers. Both values of `s` are accepted, as those examples accept them.
///
/// Most programs use the [`Receiver`](super::Receiver), which fetches the key, verifies,
/// parses and filters redeliveries. Call `verify` for a receiver of your own.
///
/// ```
/// use monobank_acquiring::webhook::{WebhookKey, verify};
///
/// # fn run(key: &WebhookKey, headers: &monobank_acquiring::webhook::HeaderMap, body: &[u8])
/// #     -> Result<(), Box<dyn core::error::Error>> {
/// let x_sign = headers.get("x-sign").and_then(|v| v.to_str().ok()).unwrap_or("");
/// verify(key, body, x_sign)?; // answer 401 if it fails
/// let invoice = monobank_acquiring::webhook::parse(body)?;
/// # let _ = invoice;
/// # Ok(())
/// # }
/// ```
///
/// # Errors
///
/// - [`SignatureError::Missing`] if `x_sign` is empty.
/// - [`SignatureError::Malformed`] if it is not base64 of a DER ECDSA signature.
/// - [`SignatureError::Mismatch`] if it is not a signature of `body` with `key`.
#[doc(alias = "X-Sign")]
pub fn verify(key: &WebhookKey, body: &[u8], x_sign: &str) -> Result<(), SignatureError> {
    XSign::parse(x_sign)?.verify(key, body)
}

/// A decoded `X-Sign`, before the key is known: decoding first lets a receiver refuse a
/// malformed header without fetching the key.
#[derive(Debug)]
pub(crate) struct XSign(Signature);

impl XSign {
    pub(crate) fn parse(x_sign: &str) -> Result<Self, SignatureError> {
        if x_sign.is_empty() {
            return Err(SignatureError::Missing);
        }
        let bytes = STANDARD
            .decode(x_sign.as_bytes())
            .map_err(|_| SignatureError::Malformed)?;
        Signature::from_der(&bytes)
            .map(Self)
            .map_err(|_| SignatureError::Malformed)
    }

    pub(crate) fn verify(&self, key: &WebhookKey, body: &[u8]) -> Result<(), SignatureError> {
        // `verify` hashes `body` with SHA-256 itself; P-256 does not require a low `s`.
        key.verifying_key()
            .verify(body, &self.0)
            .map_err(|_| SignatureError::Mismatch)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use p256::ecdsa::SigningKey;
    use p256::ecdsa::signature::Signer as _;
    use proptest::prelude::*;

    use super::*;

    /// The example of the portal's verification page (`dev/webhooks/verify`): key,
    /// header and body, which its Go, Python, PHP and Node.js samples check.
    pub(crate) const PORTAL_KEY: &str = "LS0tLS1CRUdJTiBQVUJMSUMgS0VZLS0tLS0KTUZrd0V3WUhLb1pJemowQ0FRWUlLb1pJemowREFRY0RRZ0FFQUc1LzZ3NnZubGJZb0ZmRHlYWE4vS29CbVVjTgo3NWJSUWg4MFBhaEdldnJoanFCQnI3OXNSS0JSbnpHODFUZVQ5OEFOakU1c0R3RmZ5Znhub0ZJcmZBPT0KLS0tLS1FTkQgUFVCTElDIEtFWS0tLS0tCg==";
    pub(crate) const PORTAL_SIGN: &str = "MEUCIQC/mVKhi8FKoayul2Mim3E2oaIOCNJk5dEXxTqbkeJSOQIgOM0hsW0qcP2H8iXy1aQYpmY0SJWEaWur7nQXlKDCFxA=";
    /// The body as the samples sign it (the page indents the samples by two more
    /// spaces, which are not part of it).
    pub(crate) const PORTAL_BODY: &str = r#"{
  "invoiceId": "p2_9ZgpZVsl3",
  "status": "created",
  "failureReason": "string",
  "amount": 4200,
  "ccy": 980,
  "finalAmount": 4200,
  "createdDate": "2019-08-24T14:15:22Z",
  "modifiedDate": "2019-08-24T14:15:22Z",
  "reference": "84d0070ee4e44667b31371d8f8813947",
  "cancelList": [
    {
      "status": "processing",
      "amount": 4200,
      "ccy": 980,
      "createdDate": "2019-08-24T14:15:22Z",
      "modifiedDate": "2019-08-24T14:15:22Z",
      "approvalCode": "662476",
      "rrn": "060189181768",
      "extRef": "635ace02599849e981b2cd7a65f417fe"
    }
  ]
}"#;

    /// Made on 2026-12-16 with go-monobank-sdk's acquiring signer
    /// (`monobanktest.AcquiringWebhookSigner`: `x509.MarshalPKIXPublicKey`, PEM, base64;
    /// `ecdsa.SignASN1` over SHA-256 of the body) with the private scalars 1..=32
    /// (`GO_KEY_A`) and 101..=132 (`GO_KEY_B`), and each checked with go-monobank-sdk's
    /// `acquiring.ParsePubKey` and `acquiring.VerifyWebhook`. Go is not needed to run
    /// these tests.
    pub(crate) const GO_KEY_A: &str = "LS0tLS1CRUdJTiBQVUJMSUMgS0VZLS0tLS0KTUZrd0V3WUhLb1pJemowQ0FRWUlLb1pJemowREFRY0RRZ0FFVVZ3OWJybmpscmtFMC83S2YxVDl6UXpCNlplLwpOMTNLVVZyUXBzTzBBMTlGTnI0NlVQTVkrL21sUjFrQ29pRlFLKzhOVitDTVU3TE1DbGJ4ZlorVFZBPT0KLS0tLS1FTkQgUFVCTElDIEtFWS0tLS0tCg==";
    pub(crate) const GO_KEY_B: &str = "LS0tLS1CRUdJTiBQVUJMSUMgS0VZLS0tLS0KTUZrd0V3WUhLb1pJemowQ0FRWUlLb1pJemowREFRY0RRZ0FFSlU3bTBiclJ4MHppL1Npc1Vwb1dhdlNWQ2c0OQpvTHhUMld2MERjNDQ2K2ZmV1RmeEhvYWRSVGNwb2lMMlBuQ2RCMEM1ZFVUaFFXc2VXa0FiT0YrNVVBPT0KLS0tLS1FTkQgUFVCTElDIEtFWS0tLS0tCg==";
    pub(crate) const GO_BODY: &str = r#"{"invoiceId":"p2_9ZgpZVsl3","status":"success","amount":4200,"ccy":980,"finalAmount":4200,"createdDate":"2026-12-16T10:00:00Z","modifiedDate":"2026-12-16T10:01:00Z","reference":"order-1042","paymentInfo":{"maskedPan":"444403******1902","terminal":"MI001088","paymentSystem":"visa","paymentMethod":"pan","fee":42,"rrn":"060189181768"}}"#;
    /// `s` in the lower half of the group order.
    pub(crate) const GO_SIGN_A_LOW_S: &str = "MEQCIGymFs7qmD9JdPCUWj9OiG475s7te5KsKLRHjY6TxQKBAiAi0IrXsMyALvWG1VMmv2LdJVzjHG/A9+FK8P5075KieA==";
    /// `s` in the upper half: Go makes such signatures, and accepts them.
    pub(crate) const GO_SIGN_A_HIGH_S: &str = "MEUCIGSf0wdA71RhAGXLbAsBddjGJ14qgVGjXfgsWV5mcdtOAiEAq2vUIzxtYCGwLD8W9+ZDo+gQFtHeum/+PUioTTLMZ1U=";
    pub(crate) const GO_SIGN_B: &str = "MEYCIQDWTfB3x9so+3KcQR5KQ9S4CbTCWbox3uKyUfBOLFvXqQIhANRH1G/ZzVzWC+2YXi1s3RI5gRN9Ctfpnb2GMziI16J9";

    fn key(text: &str) -> WebhookKey {
        WebhookKey::from_base64_pem(text).unwrap()
    }

    /// The private key of [`GO_KEY_A`].
    pub(crate) fn signing_key_a() -> SigningKey {
        let scalar: Vec<u8> = (1..=32).collect();
        SigningKey::from_slice(&scalar).unwrap()
    }

    #[test]
    fn the_test_key_is_the_one_go_used() {
        assert_eq!(
            key(GO_KEY_A).verifying_key(),
            signing_key_a().verifying_key()
        );
    }

    #[test]
    fn verifies_the_portal_example() {
        verify(&key(PORTAL_KEY), PORTAL_BODY.as_bytes(), PORTAL_SIGN).unwrap();
    }

    #[test]
    fn verifies_the_go_vectors() {
        let body = GO_BODY.as_bytes();
        verify(&key(GO_KEY_A), body, GO_SIGN_A_LOW_S).unwrap();
        verify(&key(GO_KEY_A), body, GO_SIGN_A_HIGH_S).unwrap();
        verify(&key(GO_KEY_B), body, GO_SIGN_B).unwrap();
        let high = Signature::from_der(&STANDARD.decode(GO_SIGN_A_HIGH_S).unwrap()).unwrap();
        assert_ne!(high.normalize_s(), high, "the vector really has a high s");
    }

    #[test]
    fn another_key_or_a_changed_body_is_a_mismatch() {
        let body = GO_BODY.as_bytes();
        assert_eq!(
            verify(&key(GO_KEY_B), body, GO_SIGN_A_LOW_S),
            Err(SignatureError::Mismatch)
        );
        let changed = GO_BODY.replace("4200", "4201");
        assert_eq!(
            verify(&key(GO_KEY_A), changed.as_bytes(), GO_SIGN_A_LOW_S),
            Err(SignatureError::Mismatch)
        );
        // The same JSON with other spacing is another body.
        let spaced = GO_BODY.replacen(':', ": ", 1);
        assert_eq!(
            verify(&key(GO_KEY_A), spaced.as_bytes(), GO_SIGN_A_LOW_S),
            Err(SignatureError::Mismatch)
        );
    }

    #[test]
    fn malformed_headers() {
        let key = key(GO_KEY_A);
        let body = GO_BODY.as_bytes();
        assert_eq!(verify(&key, body, ""), Err(SignatureError::Missing));
        let der = STANDARD.decode(GO_SIGN_A_LOW_S).unwrap();
        let raw = Signature::from_der(&der).unwrap().to_bytes();
        let mut trailing = der;
        trailing.push(0);
        for bad in [
            "not base64!".to_owned(),
            "AAAA".to_owned(),
            // Raw `r||s` of the same valid signature: the bank sends DER.
            STANDARD.encode(raw),
            // One payload must not have many valid headers through appended bytes.
            STANDARD.encode(&trailing),
            // Unpadded base64.
            GO_SIGN_A_LOW_S.trim_end_matches('=').to_owned(),
        ] {
            assert_eq!(
                verify(&key, body, &bad),
                Err(SignatureError::Malformed),
                "{bad}"
            );
        }
    }

    proptest! {
        #[test]
        fn any_signed_body_verifies_and_any_changed_one_does_not(
            body in proptest::collection::vec(any::<u8>(), 0..512),
            flip in any::<proptest::sample::Index>(),
            high in any::<bool>(),
        ) {
            let signature: Signature = signing_key_a().sign(&body);
            let signature = if high {
                Signature::from_scalars(signature.r(), -*signature.s()).unwrap()
            } else {
                signature
            };
            let encoded = STANDARD.encode(signature.to_der().as_bytes());
            let key = key(GO_KEY_A);
            prop_assert_eq!(verify(&key, &body, &encoded), Ok(()));
            if !body.is_empty() {
                let mut changed = body;
                let at = flip.index(changed.len());
                changed[at] ^= 1;
                prop_assert_eq!(verify(&key, &changed, &encoded), Err(SignatureError::Mismatch));
            }
        }
    }
}
