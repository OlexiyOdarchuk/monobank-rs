//! The company's secp256k1 key: loading it, its id, its public half.

use core::fmt;
#[cfg(feature = "std")]
use std::path::Path;

use crate::prelude::*;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use k256::ecdsa::signature::Signer as _;
use k256::ecdsa::{Signature, SigningKey};
use k256::elliptic_curve::ALGORITHM_OID;
use k256::elliptic_curve::sec1::ToSec1Point as _;
use k256::elliptic_curve::zeroize::Zeroizing;
use k256::pkcs8::der::Decode as _;
use k256::pkcs8::{AssociatedOid as _, ObjectIdentifier, PrivateKeyInfoRef};
use k256::{PublicKey as K256PublicKey, Secp256k1, SecretKey};
use monobank_personal::PublicKey;
use sha1::{Digest as _, Sha1};

monobank_core::id_type! {
    /// The id of a company's key (`X-Key-Id`, `keyId`): hex SHA-1 of the uncompressed
    /// public point, as the bank computes it.
    ///
    /// [`CorporateKey::key_id`] computes it from the key; the bank returns the same
    /// value in [`RegistrationState::key_id`](crate::RegistrationState::key_id) once the
    /// registration is approved, and in [`Settings::id`](crate::Settings::id).
    #[doc(alias = "X-Key-Id")]
    #[doc(alias = "keyId")]
    pub struct KeyId;
}

/// The company's private key: signs every request of the API.
///
/// A secp256k1 key, as the spec's `openssl ecparam -name secp256k1 -genkey -noout`
/// writes it (SEC1, `-----BEGIN EC PRIVATE KEY-----`), or in PKCS#8 (`-----BEGIN
/// PRIVATE KEY-----`, what `openssl genpkey` and `openssl pkcs8 -topk8 -nocrypt`
/// write; also version 1 without the outer public key, as Python `ecdsa` writes it). A
/// public key stored in the hybrid form is refused ([`KeyError::HybridPublicKey`]), as
/// are explicit curve parameters ([`KeyError::ExplicitParameters`]). Spaces at the ends
/// of lines are ignored.
/// Other PEM blocks in the same text (such as `EC PARAMETERS`) are skipped. The
/// key is checked: it must be on secp256k1, its scalar must be valid (not 0, below the
/// group order), and a public key stored with it must be its own.
///
/// The key never leaves the process: `Debug` shows only its [`KeyId`], there is no
/// `Display`, and its memory is cleared when it is dropped. Signing is deterministic
/// (RFC 6979), so it needs no random numbers.
///
/// ```
/// use monobank_corporate::CorporateKey;
///
/// # fn run() -> Result<(), monobank_corporate::KeyError> {
/// let key = CorporateKey::from_pem(
///     "-----BEGIN EC PRIVATE KEY-----
/// MHQCAQEEILRmTjxr+CQlx738nebsA2oF19zDYdah2DUQ/LusIkfvoAcGBSuBBAAK
/// oUQDQgAESD9xl/SigVh/Lmyca4mubQcHcIses7UW6q+J5kfkfBBtFHJIcCWWZWAe
/// rpC1/deaqGYMVZ/LnMOaKO12rpD8og==
/// -----END EC PRIVATE KEY-----",
/// )?;
/// assert_eq!(key.key_id().as_str(), "27be533dc9936c940c86dd8dcac89aaf67d9b92f");
/// assert_eq!(format!("{key:?}"), r#"CorporateKey { key_id: "27be533dc9936c940c86dd8dcac89aaf67d9b92f" }"#);
/// # Ok(())
/// # }
/// ```
#[derive(Clone)]
pub struct CorporateKey {
    signing: SigningKey,
    key_id: KeyId,
    public: PublicKey,
}

impl fmt::Debug for CorporateKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CorporateKey")
            .field("key_id", &self.key_id.as_str())
            .finish()
    }
}

/// PEM labels, as RFC 7468 writes them.
const SEC1_LABEL: &str = "EC PRIVATE KEY";
const PKCS8_LABEL: &str = "PRIVATE KEY";
const ENCRYPTED_PKCS8_LABEL: &str = "ENCRYPTED PRIVATE KEY";

impl CorporateKey {
    /// Reads a private key from PEM text (SEC1 or PKCS#8, not encrypted).
    ///
    /// Other blocks (`EC PARAMETERS`, `PUBLIC KEY`) are skipped, but text with more
    /// than one private key is refused rather than guessed. A SEC1 key that does not
    /// name its curve is taken as secp256k1 (its value is checked against that curve,
    /// and nothing else in the key can tell the curve); `openssl ecparam -genkey`
    /// always names it.
    ///
    /// # Errors
    ///
    /// [`KeyError`], saying which check failed; it never contains key material.
    #[doc(alias = "private.pem")]
    pub fn from_pem(pem: &str) -> Result<Self, KeyError> {
        let (label, block) = find_block(pem)?;
        if block.contains("Proc-Type:") {
            // A legacy OpenSSL key encrypted with a password.
            return Err(KeyError::Encrypted);
        }
        let der = decode_pem(&without_trailing_spaces(block)).map_err(|_| KeyError::Malformed)?;
        let secret = if label == SEC1_LABEL {
            from_sec1(&der)
        } else {
            from_pkcs8(&der)
        };
        let secret = secret.map_err(|error| match error {
            KeyError::Malformed | KeyError::WrongCurve if has_explicit_curve(&der) => {
                KeyError::ExplicitParameters
            }
            error => error,
        })?;
        Self::from_secret(&secret)
    }

    /// Reads a private key from a PEM file (see [`from_pem`](Self::from_pem)).
    ///
    /// # Errors
    ///
    /// [`KeyError::Io`] if the file cannot be read; otherwise as
    /// [`from_pem`](Self::from_pem).
    #[cfg(feature = "std")]
    pub fn from_pem_file(path: impl AsRef<Path>) -> Result<Self, KeyError> {
        let text = Zeroizing::new(std::fs::read_to_string(path).map_err(KeyError::Io)?);
        Self::from_pem(&text)
    }

    fn from_secret(secret: &SecretKey) -> Result<Self, KeyError> {
        let signing = SigningKey::from(secret);
        // The public key of a valid scalar is a valid point, so this cannot fail; the
        // error only keeps a panic out of the code.
        let public =
            PublicKey::from_sec1_bytes(secret.public_key().to_sec1_point(false).as_bytes())
                .map_err(|_| KeyError::InvalidScalar)?;
        let key_id = key_id_of(&public);
        Ok(Self {
            signing,
            key_id,
            public,
        })
    }

    /// The key's id, sent as `X-Key-Id`: hex SHA-1 of the uncompressed public point
    /// (lowercase, 40 characters), what the bank shows once the registration is
    /// approved.
    #[must_use]
    #[doc(alias = "X-Key-Id")]
    pub fn key_id(&self) -> &KeyId {
        &self.key_id
    }

    /// The public key as a PEM `PUBLIC KEY` block (an X.509 `SubjectPublicKeyInfo` of
    /// the uncompressed point), as `openssl ec -pubout` writes it.
    ///
    /// The registration calls send it themselves (base64 of this text in `pubkey`);
    /// it is here for the bank's cabinet, which asks for the same thing.
    #[must_use]
    #[doc(alias = "pubkey")]
    #[doc(alias = "public.pem")]
    pub fn public_key_pem(&self) -> String {
        // SubjectPublicKeyInfo { AlgorithmIdentifier { id-ecPublicKey, secp256k1 },
        // BIT STRING (0 unused bits) 04 || X || Y }: a fixed header and the point. The
        // uncompressed point keeps it identical to openssl's and go-monobank-sdk's.
        const SPKI_HEADER: [u8; 23] = [
            0x30, 0x56, 0x30, 0x10, 0x06, 0x07, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01, 0x06,
            0x05, 0x2b, 0x81, 0x04, 0x00, 0x0a, 0x03, 0x42, 0x00,
        ];
        let point = self.public_point();
        let mut der = Vec::with_capacity(SPKI_HEADER.len() + point.len());
        der.extend_from_slice(&SPKI_HEADER);
        der.extend_from_slice(&point);
        let encoded = STANDARD.encode(&der);
        let mut pem = String::from("-----BEGIN PUBLIC KEY-----\n");
        // RFC 7468: lines of 64 characters. Base64 is ASCII, so the byte chunks are
        // whole characters.
        for line in encoded.as_bytes().chunks(64) {
            pem.push_str(core::str::from_utf8(line).unwrap_or_default());
            pem.push('\n');
        }
        pem.push_str("-----END PUBLIC KEY-----\n");
        pem
    }

    /// What the registration calls send as `pubkey`: base64 of the whole
    /// [`public_key_pem`](Self::public_key_pem) text, on one line.
    pub(crate) fn pubkey_field(&self) -> String {
        STANDARD.encode(self.public_key_pem())
    }

    /// The uncompressed public point (65 bytes, `0x04 || X || Y`).
    pub(crate) fn public_point(&self) -> [u8; 65] {
        self.public.to_sec1_bytes()
    }

    /// The public key, to check signatures with: its SEC1 bytes through
    /// [`PublicKey::to_sec1_bytes`](monobank_personal::PublicKey::to_sec1_bytes), or a
    /// `k256::PublicKey` with the `k256-0_14` feature.
    #[must_use]
    pub fn public_key(&self) -> PublicKey {
        self.public
    }

    /// `base64(DER(ECDSA-secp256k1(SHA-256(message))))`, as `X-Sign` carries it.
    pub(crate) fn sign(&self, message: &[u8]) -> String {
        let signature: Signature = self.signing.sign(message);
        STANDARD.encode(signature.to_der().as_bytes())
    }
}

/// `block` without the spaces that end its lines, which the PEM decoder refuses. The
/// copy of the key is sized first, so none is left behind by a reallocation, and it is
/// cleared when dropped.
fn without_trailing_spaces(block: &str) -> Zeroizing<String> {
    let mut clean = Zeroizing::new(String::with_capacity(block.len()));
    for line in block.lines().map(str::trim_end) {
        if !clean.is_empty() {
            clean.push('\n');
        }
        clean.push_str(line);
    }
    clean
}

/// Whether a key spells its curve out instead of naming it: only explicit parameters
/// carry the field type `prime-field` (1.2.840.10045.1.1). `sec1` does not read them.
fn has_explicit_curve(der: &[u8]) -> bool {
    const PRIME_FIELD: [u8; 9] = [0x06, 0x07, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x01, 0x01];
    der.windows(PRIME_FIELD.len())
        .any(|part| part == PRIME_FIELD)
}

/// The bytes of one PEM block, its base64 wrapped at any width: RFC 7468's 64, the 76 of
/// Java's MIME encoder, or all on one line, as Go's `pem.Decode` reads them. The width is
/// taken from the first line, and every line but the last must have it; anything else
/// stays an error.
///
/// The buffer is sized before decoding, so no copy of the key is left behind by a
/// reallocation, and it is cleared when dropped, also on an error.
fn decode_pem(block: &str) -> Result<Zeroizing<Vec<u8>>, k256::pkcs8::der::pem::Error> {
    let mut decoder = k256::pkcs8::der::pem::Decoder::new_detect_wrap(block.as_bytes())?;
    let mut der = Zeroizing::new(Vec::with_capacity(decoder.remaining_len()));
    decoder.decode_to_end(&mut der)?;
    Ok(der)
}

/// `hex(SHA-1(uncompressed point))`.
fn key_id_of(public: &PublicKey) -> KeyId {
    let digest = Sha1::digest(public.to_sec1_bytes());
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut hex = String::with_capacity(40);
    for byte in digest {
        for nibble in [byte >> 4, byte & 0x0f] {
            hex.push(char::from(
                HEX.get(usize::from(nibble)).copied().unwrap_or(b'0'),
            ));
        }
    }
    KeyId::new(hex)
}

/// The first private-key block of `pem`: its label and its text, from `-----BEGIN` to
/// the end of `-----END ...-----`.
fn find_block(pem: &str) -> Result<(&'static str, &str), KeyError> {
    let count = [SEC1_LABEL, PKCS8_LABEL]
        .iter()
        .map(|label| pem.matches(&format!("-----BEGIN {label}-----")).count())
        .sum::<usize>();
    if count > 1 {
        return Err(KeyError::Ambiguous);
    }
    for label in [SEC1_LABEL, PKCS8_LABEL] {
        let begin = format!("-----BEGIN {label}-----");
        let end = format!("-----END {label}-----");
        let Some(start) = pem.find(&begin) else {
            continue;
        };
        let rest = pem.get(start..).unwrap_or_default();
        let Some(stop) = rest.find(&end) else {
            return Err(KeyError::Malformed);
        };
        return Ok((label, rest.get(..stop + end.len()).unwrap_or_default()));
    }
    if pem.contains(&format!("-----BEGIN {ENCRYPTED_PKCS8_LABEL}-----")) {
        return Err(KeyError::Encrypted);
    }
    Err(KeyError::NotFound)
}

/// A SEC1 `ECPrivateKey`: curve (when named), scalar, and the public key when stored.
fn from_sec1(der: &[u8]) -> Result<SecretKey, KeyError> {
    let key = sec1::EcPrivateKey::from_der(der).map_err(|_| KeyError::Malformed)?;
    // No parameters (allowed by SEC1, and usual inside PKCS#8, which names the curve
    // outside): taken as secp256k1, the only curve this API uses.
    if let Some(curve) = key.parameters.and_then(sec1::EcParameters::named_curve)
        && curve != Secp256k1::OID
    {
        return Err(KeyError::WrongCurve);
    }
    // `from_slice` refuses 0, values of the group order and above, and lengths other
    // than 24 to 32 bytes; a shorter value is padded (SEC1 allows leading zeros to be
    // dropped).
    let secret = SecretKey::from_slice(key.private_key).map_err(|_| KeyError::InvalidScalar)?;
    if let Some(stored) = key.public_key {
        refuse_hybrid(stored)?;
        let stored = K256PublicKey::from_sec1_bytes(stored).map_err(|_| KeyError::Malformed)?;
        if stored != secret.public_key() {
            return Err(KeyError::PublicKeyMismatch);
        }
    }
    Ok(secret)
}

/// A PKCS#8 `PrivateKeyInfo` of an EC key on secp256k1, holding a SEC1 key.
fn from_pkcs8(der: &[u8]) -> Result<SecretKey, KeyError> {
    match PrivateKeyInfoRef::from_der(der) {
        Ok(info) => from_info(&info),
        // Python `ecdsa` writes version 1 (v2) without the outer public key, which RFC
        // 5958 ties to v2 and the `pkcs8` crate therefore refuses. The private key is
        // the same either way, and OpenSSL and go-monobank-sdk load it: read it as the
        // version 0 it amounts to. Any other fault fails that parse too.
        Err(_) => {
            let v1 = v2_as_v1(der).ok_or(KeyError::Malformed)?;
            let info = PrivateKeyInfoRef::from_der(&v1).map_err(|_| KeyError::Malformed)?;
            from_info(&info)
        }
    }
}

/// The checks of [`from_pkcs8`] on a parsed `PrivateKeyInfo`.
fn from_info(info: &PrivateKeyInfoRef<'_>) -> Result<SecretKey, KeyError> {
    if info.algorithm.oid != ALGORITHM_OID {
        // Not an elliptic-curve key at all (RSA, Ed25519).
        return Err(KeyError::WrongCurve);
    }
    let curve: ObjectIdentifier = info
        .algorithm
        .parameters_oid()
        .map_err(|_| KeyError::WrongCurve)?;
    if curve != Secp256k1::OID {
        return Err(KeyError::WrongCurve);
    }
    let secret = from_sec1(info.private_key.as_bytes())?;
    // PKCS#8 v2 (RFC 5958) may carry the public key outside the SEC1 structure too.
    if let Some(outer) = info.public_key {
        let outer = outer.as_bytes().ok_or(KeyError::Malformed)?;
        refuse_hybrid(outer)?;
        let outer = K256PublicKey::from_sec1_bytes(outer).map_err(|_| KeyError::Malformed)?;
        if outer != secret.public_key() {
            return Err(KeyError::PublicKeyMismatch);
        }
    }
    Ok(secret)
}

/// A copy of a PKCS#8 `der` whose version is 1 (v2), with the version set to 0; `None`
/// when the version is not 1. Only the version byte changes, so the `pkcs8` parser still
/// checks everything else, and a v2 file that has its outer public key never gets here
/// (it parses as it is). The copy is cleared when dropped.
fn v2_as_v1(der: &[u8]) -> Option<Zeroizing<Vec<u8>>> {
    // SEQUENCE, its length (short form, or long form in one or two bytes), then the
    // version: an INTEGER of one byte.
    let header = match der.get(..2)? {
        [0x30, len] if *len < 0x80 => 2,
        [0x30, 0x81] => 3,
        [0x30, 0x82] => 4,
        _ => return None,
    };
    if der.get(header..header + 3)? != [0x02, 0x01, 0x01] {
        return None;
    }
    let mut copy = Zeroizing::new(der.to_vec());
    *copy.get_mut(header + 2)? = 0;
    Some(copy)
}

/// [`KeyError::HybridPublicKey`] for a public point in the hybrid form (0x06 or 0x07,
/// then both coordinates), which the `sec1` parser does not know and would call
/// malformed.
fn refuse_hybrid(point: &[u8]) -> Result<(), KeyError> {
    match point.first() {
        Some(0x06 | 0x07) => Err(KeyError::HybridPublicKey),
        _ => Ok(()),
    }
}

/// Why a private key could not be loaded. Never contains key material.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum KeyError {
    /// The text has no `EC PRIVATE KEY` or `PRIVATE KEY` PEM block (a public key, or
    /// not PEM at all).
    #[error("no EC PRIVATE KEY or PRIVATE KEY block in the PEM text")]
    NotFound,
    /// The text has more than one private key (`EC PRIVATE KEY` or `PRIVATE KEY`
    /// blocks): keep the one meant for the API in a file of its own.
    #[error("the PEM text has more than one private key")]
    Ambiguous,
    /// The key is encrypted with a password; decrypt it first (`openssl ec -in
    /// key.pem -out plain.pem`).
    #[error("the private key is encrypted; decrypt it first")]
    Encrypted,
    /// The block is not valid PEM, or its contents are not a SEC1 or PKCS#8 key.
    #[error("the private key is not valid PEM, SEC1 or PKCS#8")]
    Malformed,
    /// The key is not on secp256k1 (a P-256 key, or not an EC key at all).
    #[error("the private key is not a secp256k1 key")]
    WrongCurve,
    /// The private scalar is 0, not below the group order, or not of 24 to 32 bytes (a
    /// leading zero can make it 33). openssl reads the last and writes the usual 32
    /// bytes back.
    #[error(
        "the private key's value is not a valid secp256k1 scalar; if openssl reads the \
         file, re-export it (`openssl ec -in key.pem -out fixed.pem`)"
    )]
    InvalidScalar,
    /// The key spells out its curve (`-param_enc explicit`) instead of naming it.
    #[error(
        "the key has explicit curve parameters; convert it to the named curve \
         (`openssl ec -in key.pem -param_enc named_curve -out named.pem`)"
    )]
    ExplicitParameters,
    /// The public key stored with the private key is not its own.
    #[error("the public key stored with the private key does not belong to it")]
    PublicKeyMismatch,
    /// The public key stored with the private key is in the hybrid form (its point
    /// starts with 0x06 or 0x07, as `openssl ec -conv_form hybrid` writes it). The form
    /// is deprecated and not read here; export the key again in the uncompressed or
    /// compressed form. go-monobank-sdk reads it.
    #[error(
        "the public key in the file is in the hybrid form; re-export it \
         (`openssl ec -conv_form uncompressed` or compressed)"
    )]
    HybridPublicKey,
    /// The key file could not be read.
    #[cfg(feature = "std")]
    #[error("the key file could not be read")]
    Io(#[source] std::io::Error),
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A test key made with the spec's command (`openssl ecparam -name secp256k1
    /// -genkey -noout`). Its id and public PEM below came from go-monobank-sdk's
    /// `auth.NewCorpAuthMaker(...).KeyID` and `PublicKeyPEM()` on 2026-12-17.
    pub(crate) const SEC1: &str = "-----BEGIN EC PRIVATE KEY-----
MHQCAQEEILRmTjxr+CQlx738nebsA2oF19zDYdah2DUQ/LusIkfvoAcGBSuBBAAK
oUQDQgAESD9xl/SigVh/Lmyca4mubQcHcIses7UW6q+J5kfkfBBtFHJIcCWWZWAe
rpC1/deaqGYMVZ/LnMOaKO12rpD8og==
-----END EC PRIVATE KEY-----
";
    const GO_KEY_ID: &str = "27be533dc9936c940c86dd8dcac89aaf67d9b92f";
    const GO_PUBLIC_PEM: &str = "-----BEGIN PUBLIC KEY-----\nMFYwEAYHKoZIzj0CAQYFK4EEAAoDQgAESD9xl/SigVh/Lmyca4mubQcHcIses7UW\n6q+J5kfkfBBtFHJIcCWWZWAerpC1/deaqGYMVZ/LnMOaKO12rpD8og==\n-----END PUBLIC KEY-----\n";

    /// The same key as `openssl pkcs8 -topk8 -nocrypt` writes it (go-monobank-sdk
    /// refuses this form).
    const PKCS8: &str = "-----BEGIN PRIVATE KEY-----
MIGEAgEAMBAGByqGSM49AgEGBSuBBAAKBG0wawIBAQQgtGZOPGv4JCXHvfyd5uwD
agXX3MNh1qHYNRD8u6wiR++hRANCAARIP3GX9KKBWH8ubJxria5tBwdwix6ztRbq
r4nmR+R8EG0UckhwJZZlYB6ukLX915qoZgxVn8ucw5oo7XaukPyi
-----END PRIVATE KEY-----
";

    /// `openssl ecparam -name secp256k1 -genkey` without `-noout`: a parameters block
    /// first. go-monobank-sdk gives this key the id below.
    const WITH_PARAMS: &str = "-----BEGIN EC PARAMETERS-----
BgUrgQQACg==
-----END EC PARAMETERS-----
-----BEGIN EC PRIVATE KEY-----
MHQCAQEEIJOXcSN6Vqlnd4hDx+YmwulcHsmrgLd5NYpc0WxbDRwxoAcGBSuBBAAK
oUQDQgAEt7aV4qzmC8SLJE3KIt+OCZYCfFde4mui7qgC/H3yUPvqndWmVx7QN3OY
DDgbH7Gb504zVrkkzzRhOWvlZBqP5Q==
-----END EC PRIVATE KEY-----
";
    const WITH_PARAMS_GO_KEY_ID: &str = "f76e02114b3b23a682908d4558985c018513447c";

    /// A P-256 key. go-monobank-sdk loads it as if it were secp256k1 and gives it the
    /// id `9049f4cf1cc3ec3b9d99364ca2d24a1d56734766` (go-audit C3).
    const P256: &str = "-----BEGIN EC PRIVATE KEY-----
MHcCAQEEIOp7CaIzaY34oF8vIdgTGAPv0UTO1peWpFe6YYt0OmqhoAoGCCqGSM49
AwEHoUQDQgAEcmZ4PLhIAz7DwkQ8GrB0/ZqTasLctZixKnC4KkDHsBwVfR8qJL3P
DAtb5+k6KI86J84OSUtsAX1u0fntt/PBDg==
-----END EC PRIVATE KEY-----
";

    fn sec1_of(scalar: &[u8], public: Option<&[u8]>) -> String {
        sec1_with(scalar, true, public)
    }

    fn sec1_with(scalar: &[u8], named: bool, public: Option<&[u8]>) -> String {
        use k256::pkcs8::der::Encode as _;
        let key = sec1::EcPrivateKey {
            private_key: scalar,
            parameters: named.then_some(sec1::EcParameters::NamedCurve(Secp256k1::OID)),
            public_key: public,
        };
        pem_of("EC PRIVATE KEY", &key.to_der().unwrap())
    }

    fn pem_of(label: &str, der: &[u8]) -> String {
        let text = STANDARD.encode(der);
        // RFC 7468: lines of at most 64 characters.
        let lines: Vec<&str> = (0..text.len())
            .step_by(64)
            .map(|i| &text[i..text.len().min(i + 64)])
            .collect();
        format!(
            "-----BEGIN {label}-----\n{}\n-----END {label}-----\n",
            lines.join("\n")
        )
    }

    /// [`PKCS8`] as a v2 key (RFC 5958) with `public` as its outer public key.
    fn pkcs8_v2_with(public: &[u8]) -> String {
        use k256::pkcs8::der::Encode as _;
        use k256::pkcs8::der::asn1::BitStringRef;
        let (_, der) = k256::pkcs8::der::pem::decode_vec(PKCS8.as_bytes()).unwrap();
        let mut info = PrivateKeyInfoRef::from_der(&der).unwrap();
        info.public_key = Some(BitStringRef::from_bytes(public).unwrap());
        pem_of("PRIVATE KEY", &info.to_der().unwrap())
    }

    #[test]
    fn key_id_and_public_key_match_go_monobank_sdk() {
        let key = CorporateKey::from_pem(SEC1).unwrap();
        assert_eq!(key.key_id().as_str(), GO_KEY_ID);
        assert_eq!(key.public_key_pem(), GO_PUBLIC_PEM);
        assert_eq!(key.pubkey_field(), STANDARD.encode(GO_PUBLIC_PEM));
        assert_eq!(key.public_point().len(), 65);
    }

    #[test]
    fn pkcs8_and_extra_blocks_load_the_same_key() {
        let key = CorporateKey::from_pem(PKCS8).unwrap();
        assert_eq!(key.key_id().as_str(), GO_KEY_ID);
        let key = CorporateKey::from_pem(WITH_PARAMS).unwrap();
        assert_eq!(key.key_id().as_str(), WITH_PARAMS_GO_KEY_ID);
        let crlf = SEC1.replace('\n', "\r\n");
        assert_eq!(
            CorporateKey::from_pem(&crlf).unwrap().key_id().as_str(),
            GO_KEY_ID
        );
    }

    #[test]
    fn sec1_without_a_curve_and_pkcs8_v2_load() {
        let mut one = [0u8; 32];
        one[31] = 1;
        let named = CorporateKey::from_pem(&sec1_of(&one, None)).unwrap();
        let unnamed = CorporateKey::from_pem(&sec1_with(&one, false, None)).unwrap();
        assert_eq!(named.key_id(), unnamed.key_id());
        let own = CorporateKey::from_pem(SEC1).unwrap().public_point();
        let v2 = CorporateKey::from_pem(&pkcs8_v2_with(&own)).unwrap();
        assert_eq!(v2.key_id().as_str(), GO_KEY_ID);
    }

    /// The test key with spaces and line breaks around it and after its lines, as a
    /// copy through an environment variable or an editor leaves them.
    #[test]
    fn trailing_spaces_and_line_breaks_around_a_pem_are_accepted() {
        for pem in [SEC1, PKCS8] {
            let spaced = pem.replace('\n', "  \t\n");
            for text in [
                format!("\n\n  \n{pem}\n \n\n"),
                spaced.clone(),
                spaced.replace('\n', "\r\n"),
                pem.trim_end().to_owned() + "   ",
            ] {
                let key = CorporateKey::from_pem(&text).unwrap_or_else(|e| panic!("{e}: {text:?}"));
                assert_eq!(key.key_id().as_str(), GO_KEY_ID);
            }
        }
    }

    /// `openssl ecparam -name secp256k1 -genkey -noout -param_enc explicit`, a key made
    /// for this test.
    const EXPLICIT_SEC1: &str = "-----BEGIN EC PRIVATE KEY-----
MIIBUQIBAQQgiguO83sJBJLX6Td34KYbZr2+G/GGhoyPB9BWFdjxSmCggeMwgeAC
AQEwLAYHKoZIzj0BAQIhAP////////////////////////////////////7///wv
MEQEIAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAABCAAAAAAAAAAAAAA
AAAAAAAAAAAAAAAAAAAAAAAAAAAABwRBBHm+Zn753LusVaBilc6HCwcCm/zbLc4o
2VnygVsW+BeYSDradyajxGVdpPv8DhEIqP0XtEimhVQZnEfQj/sQ1LgCIQD/////
///////////////+uq7c5q9IoDu/0l6M0DZBQQIBAaFEA0IABJLXw4jQ2UiYG7QA
F58yFawXWoyXly16gEl5dFjOH1ixRDJKo4tz0tuxOFtfw+4UEqlAormlgo7L9XS0
zLMVPt4=
-----END EC PRIVATE KEY-----
";

    /// The same key, `openssl pkcs8 -topk8 -nocrypt`.
    const EXPLICIT_PKCS8: &str = "-----BEGIN PRIVATE KEY-----
MIIBYQIBADCB7AYHKoZIzj0CATCB4AIBATAsBgcqhkjOPQEBAiEA////////////
/////////////////////////v///C8wRAQgAAAAAAAAAAAAAAAAAAAAAAAAAAAA
AAAAAAAAAAAAAAAEIAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAHBEEE
eb5mfvncu6xVoGKVzocLBwKb/NstzijZWfKBWxb4F5hIOtp3JqPEZV2k+/wOEQio
/Re0SKaFVBmcR9CP+xDUuAIhAP////////////////////66rtzmr0igO7/SXozQ
NkFBAgEBBG0wawIBAQQgiguO83sJBJLX6Td34KYbZr2+G/GGhoyPB9BWFdjxSmCh
RANCAASS18OI0NlImBu0ABefMhWsF1qMl5cteoBJeXRYzh9YsUQySqOLc9LbsThb
X8PuFBKpQKK5pYKOy/V0tMyzFT7e
-----END PRIVATE KEY-----
";

    #[test]
    fn explicit_curve_parameters_are_refused_with_the_conversion() {
        for pem in [EXPLICIT_SEC1, EXPLICIT_PKCS8] {
            let error = CorporateKey::from_pem(pem).unwrap_err();
            assert!(matches!(error, KeyError::ExplicitParameters), "{error:?}");
            assert!(
                error.to_string().contains("-param_enc named_curve"),
                "{error}"
            );
        }
    }

    /// A scalar of 33 bytes (a leading zero) is not read; openssl reads it and writes
    /// 32 bytes back.
    #[test]
    fn a_scalar_of_a_wrong_length_is_refused_with_the_conversion() {
        let mut long = [7; 33];
        long[0] = 0;
        for scalar in [&long[..], &[7; 23]] {
            let error = CorporateKey::from_pem(&sec1_of(scalar, None)).unwrap_err();
            assert!(matches!(error, KeyError::InvalidScalar), "{error:?}");
            assert!(error.to_string().contains("openssl ec -in"), "{error}");
        }
    }

    #[test]
    fn debug_shows_only_the_key_id() {
        let key = CorporateKey::from_pem(SEC1).unwrap();
        let debug = format!("{key:?}");
        assert_eq!(debug, format!("CorporateKey {{ key_id: {GO_KEY_ID:?} }}"));
    }

    #[test]
    fn wrong_keys_are_refused_with_the_reason() {
        let err = |pem: &str| CorporateKey::from_pem(pem).unwrap_err();
        assert!(matches!(err(P256), KeyError::WrongCurve));
        assert!(matches!(err(GO_PUBLIC_PEM), KeyError::NotFound));
        assert!(matches!(err("not a key"), KeyError::NotFound));
        assert!(matches!(
            err(
                "-----BEGIN ENCRYPTED PRIVATE KEY-----\nAAAA\n-----END ENCRYPTED PRIVATE KEY-----\n"
            ),
            KeyError::Encrypted
        ));
        assert!(matches!(
            err(
                "-----BEGIN EC PRIVATE KEY-----\nProc-Type: 4,ENCRYPTED\nDEK-Info: AES-128-CBC,00\n\nAAAA\n-----END EC PRIVATE KEY-----\n"
            ),
            KeyError::Encrypted
        ));
        assert!(matches!(
            err("-----BEGIN EC PRIVATE KEY-----\n!!!!\n-----END EC PRIVATE KEY-----\n"),
            KeyError::Malformed
        ));
        assert!(matches!(
            err("-----BEGIN EC PRIVATE KEY-----\nAAAA\n"),
            KeyError::Malformed
        ));
        // Zero, and the group order itself, are not keys (go-audit C3: Go takes 0).
        assert!(matches!(
            err(&sec1_of(&[0; 32], None)),
            KeyError::InvalidScalar
        ));
        let order = hex("fffffffffffffffffffffffffffffffebaaedce6af48a03bbfd25e8cd0364141");
        assert!(matches!(
            err(&sec1_of(&order, None)),
            KeyError::InvalidScalar
        ));
        // A stored public key of another key.
        let other = CorporateKey::from_pem(WITH_PARAMS).unwrap().public_point();
        let mut one = [0u8; 32];
        one[31] = 1;
        let mismatch = err(&sec1_of(&one, Some(&other)));
        assert!(
            matches!(mismatch, KeyError::PublicKeyMismatch),
            "{mismatch:?}"
        );
        // The same scalar without a stored public key is fine.
        assert!(CorporateKey::from_pem(&sec1_of(&one, None)).is_ok());
        // Two private keys in one text: refused, not guessed.
        assert!(matches!(
            err(&format!("{SEC1}{PKCS8}")),
            KeyError::Ambiguous
        ));
        assert!(matches!(
            err(&format!("{SEC1}{WITH_PARAMS}")),
            KeyError::Ambiguous
        ));
        // A PKCS#8 v2 key whose outer public key is another key's.
        assert!(matches!(
            err(&pkcs8_v2_with(&other)),
            KeyError::PublicKeyMismatch
        ));
        let messages = [
            err(P256).to_string(),
            err(&sec1_of(&one, Some(&other))).to_string(),
        ];
        assert!(messages.iter().all(|m| !m.contains("MHQ")), "{messages:?}");
    }

    /// [`SEC1`] and [`PKCS8`] wrapped at 76 characters (as Java's MIME encoder writes)
    /// and on one line, made with coreutils' `base64 -w 76` and `base64 -w 0` of the
    /// same bytes.
    const SEC1_76: &str = "-----BEGIN EC PRIVATE KEY-----
MHQCAQEEILRmTjxr+CQlx738nebsA2oF19zDYdah2DUQ/LusIkfvoAcGBSuBBAAKoUQDQgAESD9x
l/SigVh/Lmyca4mubQcHcIses7UW6q+J5kfkfBBtFHJIcCWWZWAerpC1/deaqGYMVZ/LnMOaKO12
rpD8og==
-----END EC PRIVATE KEY-----
";
    const SEC1_ONE_LINE: &str = "-----BEGIN EC PRIVATE KEY-----
MHQCAQEEILRmTjxr+CQlx738nebsA2oF19zDYdah2DUQ/LusIkfvoAcGBSuBBAAKoUQDQgAESD9xl/SigVh/Lmyca4mubQcHcIses7UW6q+J5kfkfBBtFHJIcCWWZWAerpC1/deaqGYMVZ/LnMOaKO12rpD8og==
-----END EC PRIVATE KEY-----
";
    const PKCS8_76: &str = "-----BEGIN PRIVATE KEY-----
MIGEAgEAMBAGByqGSM49AgEGBSuBBAAKBG0wawIBAQQgtGZOPGv4JCXHvfyd5uwDagXX3MNh1qHY
NRD8u6wiR++hRANCAARIP3GX9KKBWH8ubJxria5tBwdwix6ztRbqr4nmR+R8EG0UckhwJZZlYB6u
kLX915qoZgxVn8ucw5oo7XaukPyi
-----END PRIVATE KEY-----
";
    const PKCS8_ONE_LINE: &str = "-----BEGIN PRIVATE KEY-----
MIGEAgEAMBAGByqGSM49AgEGBSuBBAAKBG0wawIBAQQgtGZOPGv4JCXHvfyd5uwDagXX3MNh1qHYNRD8u6wiR++hRANCAARIP3GX9KKBWH8ubJxria5tBwdwix6ztRbqr4nmR+R8EG0UckhwJZZlYB6ukLX915qoZgxVn8ucw5oo7XaukPyi
-----END PRIVATE KEY-----
";

    #[test]
    fn a_key_wrapped_at_76_or_on_one_line_is_the_same_key() {
        const MESSAGE: &[u8] = b"1797499417/personal/corp/settings";
        let want = CorporateKey::from_pem(SEC1).unwrap();
        for (name, pem) in [
            ("SEC1, 76", SEC1_76.to_owned()),
            ("SEC1, one line", SEC1_ONE_LINE.to_owned()),
            ("SEC1, 76, CRLF", SEC1_76.replace('\n', "\r\n")),
            ("PKCS#8, 76", PKCS8_76.to_owned()),
            ("PKCS#8, one line", PKCS8_ONE_LINE.to_owned()),
            (
                "SEC1, one line, no newline at the end",
                SEC1_ONE_LINE.trim_end().to_owned(),
            ),
        ] {
            let key = CorporateKey::from_pem(&pem).unwrap_or_else(|e| panic!("{name}: {e}"));
            assert_eq!(key.key_id().as_str(), GO_KEY_ID, "{name}");
            assert_eq!(key.public_key_pem(), GO_PUBLIC_PEM, "{name}");
            // RFC 6979: the same key gives the same signature.
            assert_eq!(key.sign(MESSAGE), want.sign(MESSAGE), "{name}");
        }
    }

    #[test]
    fn a_broken_body_is_refused_whatever_the_wrapping() {
        let err = |pem: &str| CorporateKey::from_pem(pem).unwrap_err();
        let edit = |pem: &str, from: &str, to: &str| {
            assert!(pem.contains(from), "{from:?} is not in the key");
            pem.replacen(from, to, 1)
        };
        // The first line is 76 characters, the rest are 64.
        let body = SEC1_ONE_LINE.lines().nth(1).unwrap();
        let (first, rest) = body.split_at(76);
        let rest: Vec<&str> = (0..rest.len())
            .step_by(64)
            .map(|i| &rest[i..rest.len().min(i + 64)])
            .collect();
        let two_widths = format!(
            "-----BEGIN EC PRIVATE KEY-----\n{first}\n{}\n-----END EC PRIVATE KEY-----\n",
            rest.join("\n")
        );
        for (name, pem) in [
            // A character outside base64.
            ("76, bad character", edit(SEC1_76, "MHQ", "MH!")),
            ("one line, bad character", edit(SEC1_ONE_LINE, "MHQ", "MH!")),
            // Cut short: the DER inside is incomplete.
            ("one line, cut", edit(SEC1_ONE_LINE, "rpD8og==", "")),
            ("lines of two widths", two_widths),
            ("blank line", edit(SEC1_76, "\nl/Sig", "\n\nl/Sig")),
        ] {
            assert!(matches!(err(&pem), KeyError::Malformed), "{name}");
        }
    }

    #[test]
    #[cfg(feature = "std")]
    fn a_missing_file_is_an_io_error() {
        let err = CorporateKey::from_pem_file("/nonexistent/monobank/key.pem").unwrap_err();
        assert!(matches!(err, KeyError::Io(_)));
    }

    /// A throwaway secp256k1 key as Python `ecdsa` 0.19.2 writes it with
    /// `to_pem(format="pkcs8")`: version 1 (v2) without the outer public key, base64 at
    /// 76 characters. Its id, from `openssl ec -pubout -outform DER | tail -c 65 |
    /// sha1sum`, is [`ECDSA_KEY_ID`].
    const ECDSA_V2_NO_PUBLIC: &str = "-----BEGIN PRIVATE KEY-----
MIGEAgEBMBAGByqGSM49AgEGBSuBBAAKBG0wawIBAQQgIi9LV5DtIq+J8qUMBrpOXL9Hg6GYBj3w
RiMnyTpps++hRANCAARIPIDautkJZCGE08L2QTob2yR+Pmmuf554JKRpp1Hm3D5166iEQrvtHdXD
KPWQqtuslRizB3febyYEshrsM/da
-----END PRIVATE KEY-----
";
    /// The same key after `openssl pkcs8 -topk8 -nocrypt`: version 0.
    const ECDSA_V1: &str = "-----BEGIN PRIVATE KEY-----
MIGEAgEAMBAGByqGSM49AgEGBSuBBAAKBG0wawIBAQQgIi9LV5DtIq+J8qUMBrpO
XL9Hg6GYBj3wRiMnyTpps++hRANCAARIPIDautkJZCGE08L2QTob2yR+Pmmuf554
JKRpp1Hm3D5166iEQrvtHdXDKPWQqtuslRizB3febyYEshrsM/da
-----END PRIVATE KEY-----
";
    const ECDSA_KEY_ID: &str = "80e38bfa771d013c60425a6c8860b43d636c5502";
    /// The same key after `openssl ec -conv_form hybrid` (SEC1; the point starts with
    /// 0x06), and that file after `openssl pkcs8 -topk8 -nocrypt`.
    const HYBRID_SEC1: &str = "-----BEGIN EC PRIVATE KEY-----
MHQCAQEEICIvS1eQ7SKvifKlDAa6Tly/R4OhmAY98EYjJ8k6abPvoAcGBSuBBAAK
oUQDQgAGSDyA2rrZCWQhhNPC9kE6G9skfj5prn+eeCSkaadR5tw+deuohEK77R3V
wyj1kKrbrJUYswd33m8mBLIa7DP3Wg==
-----END EC PRIVATE KEY-----
";
    const HYBRID_PKCS8: &str = "-----BEGIN PRIVATE KEY-----
MIGEAgEAMBAGByqGSM49AgEGBSuBBAAKBG0wawIBAQQgIi9LV5DtIq+J8qUMBrpO
XL9Hg6GYBj3wRiMnyTpps++hRANCAAZIPIDautkJZCGE08L2QTob2yR+Pmmuf554
JKRpp1Hm3D5166iEQrvtHdXDKPWQqtuslRizB3febyYEshrsM/da
-----END PRIVATE KEY-----
";
    /// [`ECDSA_V2_NO_PUBLIC`] with the outer `[1]` public key added in the hybrid form.
    /// No tool at hand writes it, so it was assembled byte by byte; `openssl pkey`
    /// loads it.
    const HYBRID_OUTER: &str = "-----BEGIN PRIVATE KEY-----
MIHIAgEBMBAGByqGSM49AgEGBSuBBAAKBG0wawIBAQQgIi9LV5DtIq+J8qUMBrpO
XL9Hg6GYBj3wRiMnyTpps++hRANCAARIPIDautkJZCGE08L2QTob2yR+Pmmuf554
JKRpp1Hm3D5166iEQrvtHdXDKPWQqtuslRizB3febyYEshrsM/dagUIABkg8gNq6
2QlkIYTTwvZBOhvbJH4+aa5/nngkpGmnUebcPnXrqIRCu+0d1cMo9ZCq26yVGLMH
d95vJgSyGuwz91o=
-----END PRIVATE KEY-----
";

    /// `pem`'s single block with its PKCS#8 version set to `version`.
    fn with_version(pem: &str, version: u8) -> String {
        let (_, mut der) = k256::pkcs8::der::pem::decode_vec(pem.as_bytes()).unwrap();
        // SEQUENCE header (0x30 0x81 len), then INTEGER 0x02 0x01 version.
        assert_eq!(&der[..2], &[0x30, 0x81]);
        assert_eq!(&der[3..5], &[0x02, 0x01]);
        der[5] = version;
        pem_of("PRIVATE KEY", &der)
    }

    #[test]
    fn a_v2_pkcs8_without_a_public_key_loads_as_its_v1_file() {
        let v2 = CorporateKey::from_pem(ECDSA_V2_NO_PUBLIC).unwrap();
        let v1 = CorporateKey::from_pem(ECDSA_V1).unwrap();
        assert_eq!(v2.key_id().as_str(), ECDSA_KEY_ID);
        assert_eq!(v1.key_id().as_str(), ECDSA_KEY_ID);
        assert_eq!(v2.public_point(), v1.public_point());
        assert_eq!(v2.public_key_pem(), v1.public_key_pem());
        // The openssl file with only its version changed to 1: the same.
        let v2 = CorporateKey::from_pem(&with_version(ECDSA_V1, 1)).unwrap();
        assert_eq!(v2.key_id().as_str(), ECDSA_KEY_ID);
    }

    #[test]
    fn the_other_pkcs8_versions_stay_refused() {
        let err = |pem: &str| CorporateKey::from_pem(pem).unwrap_err();
        // Version 0 with an outer public key, even its own: refused, as by OpenSSL.
        let own = CorporateKey::from_pem(SEC1).unwrap().public_point();
        let v1_with_public = with_version(&pkcs8_v2_with(&own), 0);
        assert!(
            matches!(err(&v1_with_public), KeyError::Malformed),
            "{:?}",
            err(&v1_with_public)
        );
        // Versions past 1.
        for version in [2, 0xff] {
            assert!(matches!(
                err(&with_version(ECDSA_V1, version)),
                KeyError::Malformed
            ));
        }
        // A v2 key with another key's outer public key is still a mismatch.
        let other = CorporateKey::from_pem(WITH_PARAMS).unwrap().public_point();
        assert!(matches!(
            err(&pkcs8_v2_with(&other)),
            KeyError::PublicKeyMismatch
        ));
    }

    /// [`ECDSA_V1`] as PKCS#8 of `version`, with `extra` DER appended after the private
    /// key, the SEQUENCE length fixed.
    fn pkcs8_with(version: u8, extra: &[u8]) -> String {
        let (_, der) = k256::pkcs8::der::pem::decode_vec(ECDSA_V1.as_bytes()).unwrap();
        assert_eq!(&der[..2], &[0x30, 0x81]);
        let mut body = der[3..].to_vec();
        body[2] = version;
        body.extend_from_slice(extra);
        let len = u16::try_from(body.len()).unwrap();
        let mut out = match u8::try_from(len) {
            Ok(short) => vec![0x30, 0x81, short],
            Err(_) => [&[0x30, 0x82][..], &len.to_be_bytes()].concat(),
        };
        out.extend_from_slice(&body);
        pem_of("PRIVATE KEY", &out)
    }

    /// `[1]` IMPLICIT BIT STRING of `point`, no unused bits.
    fn outer(point: &[u8]) -> Vec<u8> {
        let mut out = vec![0x81, u8::try_from(point.len() + 1).unwrap(), 0];
        out.extend_from_slice(point);
        out
    }

    #[test]
    fn odd_pkcs8_structures_stay_malformed() {
        let own = CorporateKey::from_pem(ECDSA_V1).unwrap().public_point();
        let other = CorporateKey::from_pem(SEC1).unwrap().public_point();
        // The forms these build on load: v2 without and with its own `[1]`.
        for pem in [pkcs8_with(1, &[]), pkcs8_with(1, &outer(&own))] {
            let key = CorporateKey::from_pem(&pem).unwrap();
            assert_eq!(key.key_id().as_str(), ECDSA_KEY_ID);
        }
        let trailing = [0x04, 0x01, 0x00];
        let mut constructed = outer(&own);
        constructed[0] = 0xa1;
        let mut unused_bit = outer(&own);
        unused_bit[2] = 1;
        let mut long_length = vec![0x81, 0x81];
        long_length.extend_from_slice(&outer(&own)[1..]);
        let after_two = [&[0xa2, 0x00][..], &outer(&other)].concat();
        let two = [outer(&own), outer(&own)].concat();
        for (name, extra) in [
            ("v2 without [1], then an OCTET STRING", trailing.to_vec()),
            (
                "v2 with its [1], then an OCTET STRING",
                [outer(&own), trailing.to_vec()].concat(),
            ),
            ("[1] constructed", constructed),
            ("[1] with an unused bit", unused_bit),
            ("[1] with a length not in its shortest form", long_length),
            ("another key's [1] after a [2]", after_two),
            ("two [1]", two),
        ] {
            let err = CorporateKey::from_pem(&pkcs8_with(1, &extra)).unwrap_err();
            assert!(matches!(err, KeyError::Malformed), "{name}: {err:?}");
        }
    }

    #[test]
    fn a_hybrid_public_point_is_named_in_the_refusal() {
        for (name, pem) in [
            ("SEC1", HYBRID_SEC1),
            ("PKCS#8, inside SEC1", HYBRID_PKCS8),
            ("PKCS#8, outer", HYBRID_OUTER),
        ] {
            let err = CorporateKey::from_pem(pem).unwrap_err();
            assert!(matches!(err, KeyError::HybridPublicKey), "{name}: {err:?}");
            assert_eq!(
                err.to_string(),
                "the public key in the file is in the hybrid form; re-export it \
                 (`openssl ec -conv_form uncompressed` or compressed)",
                "{name}"
            );
        }
    }

    #[test]
    fn signatures_verify_with_the_public_key() {
        use k256::ecdsa::VerifyingKey;
        use k256::ecdsa::signature::Verifier as _;
        let key = CorporateKey::from_pem(SEC1).unwrap();
        let sign = key.sign(b"1797499417/personal/corp/settings");
        let der = STANDARD.decode(sign).unwrap();
        let signature = Signature::from_der(&der).unwrap();
        VerifyingKey::from_sec1_bytes(&key.public_key().to_sec1_bytes())
            .unwrap()
            .verify(b"1797499417/personal/corp/settings", &signature)
            .unwrap();
    }

    pub(crate) fn hex(text: &str) -> Vec<u8> {
        (0..text.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&text[i..i + 2], 16).unwrap())
            .collect()
    }
}
