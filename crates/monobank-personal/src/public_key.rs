//! A secp256k1 public key, without k256 in the public API.

use core::fmt;
use core::hash::{Hash, Hasher};

/// A public key on the secp256k1 curve: the bank's webhook key
/// ([`ServerKey::public_key`](crate::ServerKey::public_key)) and the public half of a
/// company's key (`CorporateKey::public_key` in `monobank-corporate`).
///
/// It is always a valid point of the curve: [`from_sec1_bytes`](Self::from_sec1_bytes)
/// checks that. Bytes in and out are SEC1 (`0x04 || X || Y`, or a compressed point on
/// the way in), so no crypto crate's type is part of the SDK's API. With the
/// `k256-0_14` feature it converts to and from `k256::PublicKey` (k256 0.14); a later
/// k256 gets a feature of its own, so upgrading it is not a breaking change of the SDK.
///
/// ```
/// use monobank_personal::PublicKey;
///
/// // The key of the spec's `GET /bank/sync` example (`serverPubKey`, base64 of these bytes).
/// let point = [
///     0x04, 0xd0, 0xd9, 0x3f, 0xe0, 0x06, 0xa1, 0x10, 0xbe, 0x11, 0x1d, 0x69, 0x94, 0x34,
///     0x94, 0x08, 0x73, 0xb0, 0xdb, 0xf6, 0x81, 0x34, 0x8a, 0x1c, 0x98, 0x3d, 0xa0, 0x4b,
///     0xfb, 0xf7, 0xe3, 0xf6, 0xf4, 0x89, 0x0d, 0x47, 0x06, 0x8f, 0xa8, 0x4b, 0x7f, 0xdf,
///     0xe3, 0x4d, 0x9e, 0xdc, 0xe5, 0xc0, 0xe6, 0xe0, 0xb1, 0x6a, 0x44, 0xa3, 0xbb, 0x11,
///     0x8c, 0x3f, 0xa5, 0xf4, 0x5c, 0xff, 0x55, 0x21, 0x49,
/// ];
/// let key = PublicKey::from_sec1_bytes(&point)?;
/// assert_eq!(key.to_sec1_bytes(), point);
/// assert_eq!(format!("{key:?}"), "PublicKey(secp256k1)");
/// # Ok::<(), monobank_personal::InvalidPublicKey>(())
/// ```
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct PublicKey(k256::PublicKey);

impl PublicKey {
    /// Reads a SEC1 point: uncompressed (65 bytes, `0x04 || X || Y`) or compressed
    /// (33 bytes, `0x02` or `0x03`, then `X`).
    ///
    /// # Errors
    ///
    /// [`InvalidPublicKey`] if the bytes are not a SEC1 point of that length, the point
    /// is not on secp256k1, or it is the identity.
    pub fn from_sec1_bytes(bytes: &[u8]) -> Result<Self, InvalidPublicKey> {
        // k256 checks the tag, the length for it, that the point is on the curve and
        // that it is not the identity.
        k256::PublicKey::from_sec1_bytes(bytes)
            .map(Self)
            .map_err(|_| InvalidPublicKey(()))
    }

    /// The uncompressed SEC1 point, `0x04 || X || Y`: the form the bank sends in
    /// `serverPubKey`, and the bytes a corporate key id is the SHA-1 of.
    #[must_use]
    pub fn to_sec1_bytes(&self) -> [u8; 65] {
        use k256::elliptic_curve::sec1::ToSec1Point as _;
        // An uncompressed point of a valid key is always 65 bytes; the zeros only keep a
        // panic out of the code.
        <[u8; 65]>::try_from(self.0.to_sec1_point(false).as_bytes()).unwrap_or([0; 65])
    }

    pub(crate) fn as_k256(&self) -> &k256::PublicKey {
        &self.0
    }
}

impl Hash for PublicKey {
    fn hash<H: Hasher>(&self, state: &mut H) {
        // By the bytes `Eq` compares: one point has one uncompressed form.
        self.to_sec1_bytes().hash(state);
    }
}

impl fmt::Debug for PublicKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // A public key: nothing to hide, but its bytes say nothing to a reader either.
        f.write_str("PublicKey(secp256k1)")
    }
}

#[cfg(feature = "k256-0_14")]
impl From<k256::PublicKey> for PublicKey {
    fn from(key: k256::PublicKey) -> Self {
        Self(key)
    }
}

#[cfg(feature = "k256-0_14")]
impl From<PublicKey> for k256::PublicKey {
    fn from(key: PublicKey) -> Self {
        key.0
    }
}

/// The bytes are not a secp256k1 public key; see [`PublicKey::from_sec1_bytes`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InvalidPublicKey(());

impl fmt::Display for InvalidPublicKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("not a SEC1 point of secp256k1")
    }
}

impl core::error::Error for InvalidPublicKey {}

#[cfg(test)]
mod tests {
    //! Expected values: the spec's `SyncInfo` example key (`v250818`), and SEC1's
    //! rules (SEC 1 v2, 2.3.3 and 2.3.4: the compressed prefix is `0x02` for an even
    //! `Y`, `0x03` for an odd one).

    use std::collections::HashSet;

    use base64::Engine as _;
    use base64::engine::general_purpose::STANDARD;

    use super::*;

    const SPEC_KEY: &str =
        "BNDZP+AGoRC+ER1plDSUCHOw2/aBNIocmD2gS/v34/b0iQ1HBo+oS3/f402e3OXA5uCxakSjuxGMP6X0XP9VIUk=";

    fn spec_point() -> Vec<u8> {
        STANDARD.decode(SPEC_KEY).unwrap()
    }

    /// The compressed form of an uncompressed point, by SEC1's rule.
    fn compressed(point: &[u8]) -> Vec<u8> {
        let y_is_odd = point[64] & 1 == 1;
        let mut out = vec![if y_is_odd { 0x03 } else { 0x02 }];
        out.extend_from_slice(&point[1..33]);
        out
    }

    #[test]
    fn the_uncompressed_point_comes_back_unchanged() {
        let point = spec_point();
        assert_eq!(point.len(), 65);
        let key = PublicKey::from_sec1_bytes(&point).unwrap();
        assert_eq!(key.to_sec1_bytes().as_slice(), point.as_slice());
    }

    #[test]
    fn a_compressed_point_is_the_same_key() {
        let point = spec_point();
        let key = PublicKey::from_sec1_bytes(&compressed(&point)).unwrap();
        assert_eq!(key.to_sec1_bytes().as_slice(), point.as_slice());
        assert_eq!(key, PublicKey::from_sec1_bytes(&point).unwrap());
    }

    #[test]
    fn what_is_not_a_point_is_refused() {
        let point = spec_point();
        let mut wrong_y = point.clone();
        wrong_y[64] ^= 1;
        let mut wrong_parity = compressed(&point);
        wrong_parity[0] ^= 1; // the other Y of the same X: a valid point, another key
        // X = 5: 5³ + 7 = 132 is not a square mod p, so no point has that X.
        let mut x_off_curve = vec![2_u8];
        x_off_curve.extend_from_slice(&[0; 31]);
        x_off_curve.push(5);
        // X = p + 1, not below the field's modulus p: refused, not reduced to X = 1.
        let mut x_past_p = vec![2_u8];
        x_past_p.extend_from_slice(&[0xff; 27]);
        x_past_p.extend_from_slice(&[0xfe, 0xff, 0xff, 0xfc, 0x30]);
        let cases: [(&str, Vec<u8>); 11] = [
            ("compressed, no point with that X", x_off_curve),
            ("compressed, X not below p", x_past_p),
            ("empty", vec![]),
            ("the identity", vec![0]),
            (
                "0x04 and zeros: not on the curve",
                [&[4_u8][..], &[0; 64]].concat(),
            ),
            ("Y does not match X", wrong_y),
            ("one byte short", point[..64].to_vec()),
            ("one byte long", [&point[..], &[0]].concat()),
            ("unknown prefix", [&[5_u8][..], &point[1..]].concat()),
            (
                "compressed prefix, uncompressed length",
                [&[2_u8][..], &point[1..]].concat(),
            ),
            (
                "hybrid form (0x06/0x07)",
                [&[6_u8 | (point[64] & 1)][..], &point[1..]].concat(),
            ),
        ];
        for (name, bytes) in cases {
            assert_eq!(
                PublicKey::from_sec1_bytes(&bytes),
                Err(InvalidPublicKey(())),
                "{name}"
            );
        }
        let other = PublicKey::from_sec1_bytes(&wrong_parity).unwrap();
        assert_ne!(other.to_sec1_bytes().as_slice(), point.as_slice());
    }

    #[test]
    fn equal_keys_hash_alike_and_debug_shows_no_bytes() {
        let point = spec_point();
        let a = PublicKey::from_sec1_bytes(&point).unwrap();
        let b = PublicKey::from_sec1_bytes(&compressed(&point)).unwrap();
        let set: HashSet<PublicKey> = [a, b].into_iter().collect();
        assert_eq!(set.len(), 1);
        assert_eq!(format!("{a:?}"), "PublicKey(secp256k1)");
        assert_eq!(
            InvalidPublicKey(()).to_string(),
            "not a SEC1 point of secp256k1"
        );
    }

    #[cfg(feature = "k256-0_14")]
    #[test]
    fn converts_to_and_from_k256() {
        let point = spec_point();
        let ours = PublicKey::from_sec1_bytes(&point).unwrap();
        let theirs = k256::PublicKey::from_sec1_bytes(&point).unwrap();
        assert_eq!(k256::PublicKey::from(ours), theirs);
        assert_eq!(PublicKey::from(theirs), ours);
    }
}
