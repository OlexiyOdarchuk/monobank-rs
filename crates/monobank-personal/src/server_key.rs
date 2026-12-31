//! The bank's public key (`GET /bank/sync`).

use jiff::Timestamp;
use monobank_core::serde_helpers;
use serde::{Deserialize, Serialize};

use monobank_core::id_type;

use crate::PublicKey;

id_type! {
    /// The id of the bank's key (`serverKeyId`, a hex string). Webhooks name the key
    /// that signed them in the `X-Key-Id` header; when it differs from the id of the
    /// key you hold, the bank has a new key: fetch it again.
    #[doc(alias = "serverKeyId")]
    #[doc(alias = "X-Key-Id")]
    pub struct ServerKeyId;
}

/// The bank's current public key, with its id and the bank's clock, from
/// [`PublicClient::server_key`](crate::PublicClient::server_key).
///
/// The key is a secp256k1 point; the bank signs webhooks of the personal API with it.
/// It was checked to be a valid point of the curve when the answer was decoded.
///
/// `Serialize` writes the SDK's JSON form (the key as base64 of the uncompressed
/// point), which `Deserialize` reads back, so the key can be cached.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
#[doc(alias = "SyncInfo")]
pub struct ServerKey {
    /// The id of the key (`serverKeyId`), as webhooks send it in `X-Key-Id`.
    #[serde(rename = "serverKeyId")]
    pub key_id: ServerKeyId,
    /// The key (`serverPubKey`: base64 of the uncompressed SEC1 point, 65 bytes
    /// starting with `0x04`; a compressed point would be accepted too).
    #[serde(rename = "serverPubKey", with = "public_key")]
    pub public_key: PublicKey,
    /// The bank's clock when it answered (`serverTimeMsec`, unix milliseconds); `None` if
    /// the answer has no readable time.
    #[serde(
        rename = "serverTimeMsec",
        default,
        serialize_with = "serde_helpers::unix_millis_option::serialize",
        deserialize_with = "crate::wire::readable_millis",
        skip_serializing_if = "Option::is_none"
    )]
    pub server_time: Option<Timestamp>,
}

/// Base64 of a SEC1 point, checked to lie on secp256k1 and not be the identity.
mod public_key {
    use base64::Engine as _;
    use base64::engine::general_purpose::STANDARD;

    use serde::de::Error as _;
    use serde::{Deserialize, Deserializer, Serializer};

    use crate::PublicKey;
    use crate::prelude::*;

    /// Writes base64 of the uncompressed point, as the bank sends it.
    pub(super) fn serialize<S: Serializer>(
        key: &PublicKey,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&STANDARD.encode(key.to_sec1_bytes()))
    }

    /// Reads base64 of a SEC1 point (uncompressed or compressed).
    pub(super) fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<PublicKey, D::Error> {
        // Owned: a JSON string may escape `/` as `\/`, and then it cannot be borrowed.
        let text = String::deserialize(deserializer)?;
        let bytes = STANDARD
            .decode(text.as_bytes())
            .map_err(|_| D::Error::custom("serverPubKey is not base64"))?;
        PublicKey::from_sec1_bytes(&bytes)
            .map_err(|_| D::Error::custom("serverPubKey is not a secp256k1 point"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::Engine as _;
    use base64::engine::general_purpose::STANDARD;

    /// The example of the spec (`SyncInfo`, `v261218`).
    const SPEC_EXAMPLE: &str = r#"{
        "serverKeyId": "2626ff34473bb66260b930af946fa9641a06bcd4",
        "serverPubKey": "BNDZP+AGoRC+ER1plDSUCHOw2/aBNIocmD2gS/v34/b0iQ1HBo+oS3/f402e3OXA5uCxakSjuxGMP6X0XP9VIUk=",
        "serverTimeMsec": 1755509467397
    }"#;

    const SPEC_KEY: &str =
        "BNDZP+AGoRC+ER1plDSUCHOw2/aBNIocmD2gS/v34/b0iQ1HBo+oS3/f402e3OXA5uCxakSjuxGMP6X0XP9VIUk=";

    #[test]
    fn decodes_the_spec_example() {
        let key: ServerKey = serde_json::from_str(SPEC_EXAMPLE).unwrap();
        assert_eq!(
            key.key_id.as_str(),
            "2626ff34473bb66260b930af946fa9641a06bcd4"
        );
        assert_eq!(key.server_time.unwrap().as_millisecond(), 1_755_509_467_397);
        assert_eq!(STANDARD.encode(key.public_key.to_sec1_bytes()), SPEC_KEY);
    }

    #[test]
    fn round_trips_through_the_sdk_json_form() {
        let key: ServerKey = serde_json::from_str(SPEC_EXAMPLE).unwrap();
        let json = serde_json::to_value(&key).unwrap();
        assert_eq!(json["serverPubKey"], SPEC_KEY);
        assert_eq!(json["serverTimeMsec"], 1_755_509_467_397_i64);
        let back: ServerKey = serde_json::from_value(json).unwrap();
        assert_eq!(back, key);
    }

    #[test]
    fn invalid_keys_are_errors_not_panics() {
        let with_key = |key: &str| {
            serde_json::from_str::<ServerKey>(&format!(
                r#"{{"serverKeyId":"a","serverPubKey":"{key}","serverTimeMsec":1}}"#
            ))
        };
        // Not base64.
        assert!(with_key("not base64!").is_err());
        // Empty.
        assert!(with_key("").is_err());
        // 0x04 and 64 bytes, but not on the curve (x = 0, y = 0).
        let off_curve = STANDARD.encode([&[4_u8][..], &[0_u8; 64]].concat());
        assert!(with_key(&off_curve).is_err());
        // An escaped `/` is still read.
        let escaped = with_key(&SPEC_KEY.replace('/', "\\/")).unwrap();
        assert_eq!(escaped.public_key, with_key(SPEC_KEY).unwrap().public_key);
        // Too short.
        assert!(with_key(&STANDARD.encode([4_u8, 1, 2, 3])).is_err());
        // The identity point.
        assert!(with_key(&STANDARD.encode([0_u8])).is_err());
    }
}
