//! The bank's key for acquiring webhooks, as `GET /api/merchant/pubkey` gives it.

use core::fmt;
use core::str::FromStr;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
#[cfg(feature = "tokio")]
use monobank_core::{ApiRequest, Call};
use p256::ecdsa::VerifyingKey;
use p256::pkcs8::DecodePublicKey as _;
#[cfg(feature = "tokio")]
use serde::{Deserialize, Deserializer};

#[cfg(feature = "tokio")]
use crate::client::Client;
use crate::merchant::MerchantPubKey;

#[cfg(feature = "tokio")]
const PUBKEY: &str = "/api/merchant/pubkey";

/// The public key the bank signs acquiring webhooks with: an ECDSA key on the P-256
/// curve (also known as `secp256r1` and `prime256v1`).
///
/// The bank gives it as the `key` of `GET /api/merchant/pubkey`
/// ([`Client::pubkey`]): base64 of a PEM document (`-----BEGIN PUBLIC KEY-----`) with
/// an X.509 `SubjectPublicKeyInfo`. [`from_base64_pem`](Self::from_base64_pem) (also
/// `FromStr` and `TryFrom<&MerchantPubKey>`) reads that form; a key on another curve or
/// of another algorithm is refused, so a substituted key cannot be slipped in.
///
/// Most programs never touch it: the [`Receiver`](super::Receiver) fetches and caches
/// it. It is for [`verify`](super::verify) in a receiver of your own.
///
/// ```
/// use monobank_acquiring::webhook::WebhookKey;
///
/// // The example key of the portal's verification page.
/// let key: WebhookKey = "LS0tLS1CRUdJTiBQVUJMSUMgS0VZLS0tLS0KTUZrd0V3WUhLb1pJemowQ0FRWUlLb1pJemowREFRY0RRZ0FFQUc1LzZ3NnZubGJZb0ZmRHlYWE4vS29CbVVjTgo3NWJSUWg4MFBhaEdldnJoanFCQnI3OXNSS0JSbnpHODFUZVQ5OEFOakU1c0R3RmZ5Znhub0ZJcmZBPT0KLS0tLS1FTkQgUFVCTElDIEtFWS0tLS0tCg=="
///     .parse()?;
/// # let _ = key;
/// # Ok::<(), monobank_acquiring::webhook::InvalidWebhookKey>(())
/// ```
#[derive(Clone, Copy, PartialEq, Eq)]
#[doc(alias = "pubkey")]
pub struct WebhookKey(VerifyingKey);

impl WebhookKey {
    /// Reads the `key` of `GET /api/merchant/pubkey`: base64 of a PEM `PUBLIC KEY`
    /// with a P-256 ECDSA key.
    ///
    /// # Errors
    ///
    /// [`InvalidWebhookKey`] if the text is not base64, the result is not a PEM
    /// `PUBLIC KEY`, or the key is not an ECDSA key on P-256.
    pub fn from_base64_pem(key: &str) -> Result<Self, InvalidWebhookKey> {
        let pem = STANDARD
            .decode(key.trim().as_bytes())
            .map_err(|_| InvalidWebhookKey("the key is not base64"))?;
        let pem =
            core::str::from_utf8(&pem).map_err(|_| InvalidWebhookKey("the key is not a PEM"))?;
        // The PEM parser skips text before the armour; the bank sends none, so any is a
        // sign of something else answering.
        if !pem.starts_with("-----BEGIN PUBLIC KEY-----") {
            return Err(InvalidWebhookKey("the key is not a PEM public key"));
        }
        // `from_public_key_pem` checks the label, the algorithm (`id-ecPublicKey`) and
        // the curve (`prime256v1`), and that the point is on the curve.
        VerifyingKey::from_public_key_pem(pem)
            .map(Self)
            .map_err(|_| InvalidWebhookKey("the key is not a P-256 ECDSA public key in a PEM"))
    }

    pub(crate) fn verifying_key(&self) -> &VerifyingKey {
        &self.0
    }

    #[cfg(all(test, feature = "tokio"))]
    pub(crate) fn from_verifying_key(key: VerifyingKey) -> Self {
        Self(key)
    }
}

impl fmt::Debug for WebhookKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // A public key: nothing to hide, but its point says nothing to a reader either.
        f.write_str("WebhookKey(P-256)")
    }
}

impl FromStr for WebhookKey {
    type Err = InvalidWebhookKey;

    /// As [`WebhookKey::from_base64_pem`].
    fn from_str(key: &str) -> Result<Self, Self::Err> {
        Self::from_base64_pem(key)
    }
}

impl TryFrom<&MerchantPubKey> for WebhookKey {
    type Error = InvalidWebhookKey;

    /// As [`WebhookKey::from_base64_pem`] of the answer's `key`.
    fn try_from(answer: &MerchantPubKey) -> Result<Self, Self::Error> {
        Self::from_base64_pem(&answer.key)
    }
}

/// The text is not a key the bank signs acquiring webhooks with; see
/// [`WebhookKey::from_base64_pem`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InvalidWebhookKey(&'static str);

impl fmt::Display for InvalidWebhookKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "invalid acquiring webhook key: {}", self.0)
    }
}

impl core::error::Error for InvalidWebhookKey {}

/// The answer of `GET /api/merchant/pubkey` with the key already read, so a key the SDK
/// cannot use is an [`Error::Decode`](crate::Error::Decode) of that call.
#[cfg(feature = "tokio")]
#[derive(Deserialize)]
pub(crate) struct PubKeyAnswer {
    #[serde(deserialize_with = "webhook_key")]
    key: WebhookKey,
}

#[cfg(feature = "tokio")]
fn webhook_key<'de, D: Deserializer<'de>>(deserializer: D) -> Result<WebhookKey, D::Error> {
    use serde::de::Error as _;
    let text = String::deserialize(deserializer)?;
    // The reason is fixed text: nothing of the key goes into the message.
    WebhookKey::from_base64_pem(&text).map_err(|e| D::Error::custom(e.0))
}

#[cfg(feature = "tokio")]
impl Client {
    /// `GET /api/merchant/pubkey`, read into a [`WebhookKey`]: what the receiver's key
    /// cache calls.
    pub(crate) async fn webhook_key(&self) -> monobank_core::Result<WebhookKey> {
        let call = Call::json(ApiRequest::get(PUBKEY)).map(|answer: PubKeyAnswer| answer.key);
        self.send(call).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::webhook::verify::tests::PORTAL_KEY;

    #[test]
    fn reads_the_portal_key_and_the_spec_example() {
        assert!(WebhookKey::from_base64_pem(PORTAL_KEY).is_ok());
        // The example answer of the ReDoc spec `v2410`.
        let spec = "LS0tLS1CRUdJTiBQVUJMSUMgS0VZLS0tLS0KTUZrd0V3WUhLb1pJemowQ0FRWUlLb1pJemowREFRY0RRZ0FFK0UxRnBVZzczYmhGdmp2SzlrMlhJeTZtQkU1MQpib2F0RU1qU053Z1l5ZW55blpZQWh3Z3dyTGhNY0FpT25SYzNXWGNyMGRrY2NvVnFXcVBhWVQ5T3hRPT0KLS0tLS1FTkQgUFVCTElDIEtFWS0tLS0tCg==";
        let key: WebhookKey = spec.parse().unwrap();
        assert_eq!(format!("{key:?}"), "WebhookKey(P-256)");
        let answer: MerchantPubKey =
            serde_json::from_str(&format!(r#"{{"key":"{spec}"}}"#)).unwrap();
        assert_eq!(WebhookKey::try_from(&answer).unwrap(), key);
    }

    #[test]
    fn refuses_what_is_not_a_p256_key() {
        let b64 = |text: &str| STANDARD.encode(text);
        // Made with `openssl ecparam -genkey` and `openssl ec -pubout`: secp256k1 (the
        // personal API's curve) and P-384.
        let k256 = "-----BEGIN PUBLIC KEY-----\nMFYwEAYHKoZIzj0CAQYFK4EEAAoDQgAEAuEgEsGbVH3AL5kIh0zN9yT8EDh/OGR/\nG5Mh7MFAv0EuhdvHjOmCGJCHsBOIUduaNpBUgigAcYEjuZnOLHyE8g==\n-----END PUBLIC KEY-----\n";
        let p384 = "-----BEGIN PUBLIC KEY-----\nMHYwEAYHKoZIzj0CAQYFK4EEACIDYgAE3i1+rmfUW0CuZnmC/Y0PZxykRE75Mkni\n6dAQEapzHRCUPPkblU6AgkCaaPMGJU841QVCoJoaXE9ReKBbxlrDCIfsuI/LOan5\nqj9Dg9ZAma6jCkWT0wTTzN7t2lD0Fxv+\n-----END PUBLIC KEY-----\n";
        for bad in [
            String::new(),
            "not base64!".to_owned(),
            b64("not a pem"),
            b64("-----BEGIN PUBLIC KEY-----\nAAAA\n-----END PUBLIC KEY-----\n"),
            b64(k256),
            b64(p384),
            STANDARD.encode([0xff_u8, 0xfe]),
            // A good key after other text: the PEM parser alone would take it.
            STANDARD.encode(
                [
                    &b"<html>proxy</html>\n"[..],
                    &STANDARD.decode(PORTAL_KEY).unwrap(),
                ]
                .concat(),
            ),
        ] {
            let err = WebhookKey::from_base64_pem(&bad).unwrap_err();
            assert!(err.to_string().starts_with("invalid acquiring webhook key"));
        }
    }

    #[cfg(feature = "tokio")]
    #[test]
    fn a_bad_key_in_the_answer_is_a_decode_error_without_the_key() {
        let err = serde_json::from_str::<PubKeyAnswer>(r#"{"key":"bm90IGEga2V5"}"#)
            .err()
            .unwrap();
        assert!(!err.to_string().contains("bm90IGEga2V5"), "{err}");
    }
}
