//! Signing the order of the monopay button on the merchant's server.

use core::fmt;
#[cfg(feature = "std")]
use std::path::Path;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use monobank_core::{InvalidRequest, Result, id_type};
use p256::ecdsa::signature::MultipartSigner as _;
use p256::ecdsa::{Signature, SigningKey};
use p256::elliptic_curve::ALGORITHM_OID;
use p256::elliptic_curve::zeroize::Zeroizing;
use p256::pkcs8::der::Decode as _;
use p256::pkcs8::{AssociatedOid as _, ObjectIdentifier, PrivateKeyInfoRef};
use p256::{NistP256, PublicKey, SecretKey};
use serde::Serialize;

use crate::prelude::*;

id_type! {
    /// Your unique id of one button request (`requestId`).
    ///
    /// The docs give it a lifetime of 10 minutes: make a new one for every order (a
    /// UUID, for example). Reuse is not checked here.
    #[doc(alias = "requestId")]
    pub struct MonopayRequestId;
}

/// The private half of a monopay key: signs the orders of the monopay button.
///
/// The public half is what [`Client::monopay_import_key`](crate::Client::monopay_import_key)
/// imports; the page passes the `keyId` it returned to `window.MonoPay.init` next to
/// the fields of [`MonopaySignedOrder`].
///
/// An ECDSA P-256 key, unencrypted, as SEC1 (`-----BEGIN EC PRIVATE KEY-----`, what
/// `openssl ecparam -name prime256v1 -genkey -noout` writes) or PKCS#8 (`-----BEGIN
/// PRIVATE KEY-----`, also version 1 without the outer public key, as Python `ecdsa`
/// writes it). A public key stored in the hybrid form is refused
/// ([`MonopayKeyError::HybridPublicKey`]). The key never leaves the process: `Debug`
/// shows nothing of it, there is no `Display`, and its memory is cleared when it is
/// dropped. Signing is deterministic (RFC 6979): the same order gives the same
/// signature.
///
/// The signature follows the algorithm the docs publish and gives the same bytes as
/// go-monobank-sdk's `SignMonoPayOrder`; it has not yet been checked against the live
/// bank (the docs say the button is in beta).
///
/// ```
/// use monobank_acquiring::monopay::MonopaySigningKey;
///
/// # fn run() -> Result<(), Box<dyn core::error::Error>> {
/// // The published test key of RFC 6979 (A.2.5); never sign real orders with it.
/// let key = MonopaySigningKey::from_pem(
///     "-----BEGIN EC PRIVATE KEY-----
/// MHcCAQEEIMmvqdhFunUWa1whV2ex1pNOUMPbNuibEnuKYisSD2choAoGCCqGSM49
/// AwEHoUQDQgAEYP7UuiVanTHJYet0xjVtaMBJuJI7Yfps5mliLmDyn7Z5A/4QCLi8
/// maQa6elWKLxk8vGyDC1+n1F3o8KU1EYimQ==
/// -----END EC PRIVATE KEY-----",
/// )?;
/// assert_eq!(format!("{key:?}"), "MonopaySigningKey(***)");
///
/// // The amount and the items come from your own data, never from the browser.
/// let order = serde_json::json!({ "amount": 5000, "ccy": 980 });
/// let signed = key.sign_order("unique_request_id_12345", &serde_json::to_string(&order)?)?;
/// assert_eq!(signed.payload_base64, "eyJhbW91bnQiOjUwMDAsImNjeSI6OTgwfQ==");
///
/// // What the page passes to `window.MonoPay.init`, with `keyId` added:
/// // {"signature":"MEUCIAyW…","requestId":"unique_request_id_12345","payloadBase64":"eyJh…"}
/// let for_the_page = serde_json::to_string(&signed)?;
/// # let _ = for_the_page;
/// # Ok(())
/// # }
/// # run().unwrap();
/// ```
#[derive(Clone)]
pub struct MonopaySigningKey {
    signing: SigningKey,
}

impl fmt::Debug for MonopaySigningKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("MonopaySigningKey(***)")
    }
}

/// PEM labels, as RFC 7468 writes them.
const SEC1_LABEL: &str = "EC PRIVATE KEY";
const PKCS8_LABEL: &str = "PRIVATE KEY";
const ENCRYPTED_PKCS8_LABEL: &str = "ENCRYPTED PRIVATE KEY";

impl MonopaySigningKey {
    /// Reads the key from PEM text: SEC1 or PKCS#8, not encrypted.
    ///
    /// The first private-key block is used; blocks of other types are skipped, so the
    /// `EC PARAMETERS` block that `openssl ecparam -genkey` writes before the key does no
    /// harm. The key is checked: it must be on P-256 (a SEC1 key must name the curve, as
    /// openssl always does), its value must be valid, and a public key stored with it
    /// must be its own.
    ///
    /// # Errors
    ///
    /// [`MonopayKeyError`], saying which check failed; it never contains key material.
    #[doc(alias = "private.pem")]
    #[doc(alias = "ParseMonoPayPrivateKey")]
    pub fn from_pem(pem: &str) -> core::result::Result<Self, MonopayKeyError> {
        let mut encrypted = false;
        for block in pem_blocks(pem) {
            match block.label {
                SEC1_LABEL | PKCS8_LABEL => {}
                ENCRYPTED_PKCS8_LABEL => {
                    encrypted = true;
                    continue;
                }
                _ => continue,
            }
            // RFC 1421 header of a legacy OpenSSL key encrypted with a password.
            if block.label == SEC1_LABEL && block.is_encrypted_legacy() {
                return Err(MonopayKeyError::Encrypted);
            }
            let der = decode_pem(block.text).map_err(|_| MonopayKeyError::Malformed)?;
            let secret = if block.label == SEC1_LABEL {
                from_sec1(&der, CurveFrom::Sec1)?
            } else {
                from_pkcs8(&der)?
            };
            return Ok(Self {
                signing: SigningKey::from(&secret),
            });
        }
        Err(if encrypted {
            MonopayKeyError::Encrypted
        } else {
            MonopayKeyError::NotFound
        })
    }

    /// Reads the key from a PEM file (see [`from_pem`](Self::from_pem)).
    ///
    /// # Errors
    ///
    /// [`MonopayKeyError::Io`] if the file cannot be read; otherwise as
    /// [`from_pem`](Self::from_pem).
    #[cfg(feature = "std")]
    pub fn from_pem_file(path: impl AsRef<Path>) -> core::result::Result<Self, MonopayKeyError> {
        let text = Zeroizing::new(std::fs::read_to_string(path).map_err(MonopayKeyError::Io)?);
        Self::from_pem(&text)
    }

    /// Signs an order for the monopay button: ECDSA P-256 over the SHA-256 of `payload`
    /// followed by `request_id`, with nothing between them, as a base64 DER signature.
    ///
    /// `payload` is the order as a JSON object, with the fields of
    /// [`InvoiceRequest`](crate::invoice::InvoiceRequest) that the widget page lists.
    /// The same bytes are signed and encoded, never changed, so whitespace around the
    /// object is an error. The docs build the text with `JSON.stringify`; write it the
    /// same way, compact: `serde_json::to_string` does (and, like `JSON.stringify`, it
    /// leaves `<`, `>` and `&` as they are).
    ///
    /// Take the amount and the items from your own data, not from the browser. Put
    /// nothing in the order that the buyer should not see: `payloadBase64` is an
    /// encoding, not encryption, and the page receives all of it. There is no client
    /// here, so the checks of [`Mode`](crate::Mode) do not apply to the order.
    ///
    /// The signature follows the algorithm the docs publish and is the same as
    /// go-monobank-sdk's `SignMonoPayOrder` gives; it has not yet been checked against
    /// the live bank (the docs say the button is in beta).
    ///
    /// [Official docs](https://monobank.ua/api-docs/acquiring/methods/monopay/docs--signature-example),
    /// and the [widget page](https://monobank.ua/api-docs/acquiring/methods/monopay/docs--js-widget).
    ///
    /// # Errors
    ///
    /// [`Error::InvalidRequest`](crate::Error::InvalidRequest): `request_id` is blank, or
    /// `payload` is empty, is not one JSON object, or has whitespace around it. The
    /// message never quotes the input.
    #[doc(alias = "signature")]
    #[doc(alias = "SignMonoPayOrder")]
    pub fn sign_order(
        &self,
        request_id: impl Into<MonopayRequestId>,
        payload: &str,
    ) -> Result<MonopaySignedOrder> {
        let request_id = request_id.into();
        if monobank_core::is_blank(request_id.as_str()) {
            return Err(InvalidRequest::new("the monopay request id is blank").into());
        }
        check_payload(payload)?;
        let signature = self.sign_parts(payload.as_bytes(), request_id.as_str().as_bytes());
        Ok(MonopaySignedOrder {
            signature: STANDARD.encode(signature),
            request_id,
            payload_base64: STANDARD.encode(payload),
        })
    }

    /// The DER signature of `payload` followed by `request_id`.
    fn sign_parts(&self, payload: &[u8], request_id: &[u8]) -> Vec<u8> {
        let signature: Signature = self.signing.multipart_sign(&[payload, request_id]);
        signature.to_der().as_bytes().to_vec()
    }
}

/// Refuses what is not one JSON object with nothing around it. The messages name the
/// rule, never the text.
fn check_payload(payload: &str) -> Result<()> {
    if payload.is_empty() {
        return Err(InvalidRequest::new("the monopay order is empty").into());
    }
    if !(payload.starts_with('{') && payload.ends_with('}')) {
        return Err(InvalidRequest::new(
            "the monopay order is not a JSON object without whitespace around it",
        )
        .into());
    }
    if serde_json::from_str::<serde::de::IgnoredAny>(payload).is_err() {
        return Err(InvalidRequest::new("the monopay order is not valid JSON").into());
    }
    Ok(())
}

/// The bytes of one PEM block, its base64 wrapped at any width: RFC 7468's 64, the 76 of
/// Java's MIME encoder, or all on one line, as Go's `pem.Decode` reads them. The width is
/// taken from the first line, and every line but the last must have it; anything else
/// stays an error.
///
/// The buffer is sized before decoding, so no copy of the key is left behind by a
/// reallocation, and it is cleared when dropped, also on an error.
fn decode_pem(
    block: &str,
) -> core::result::Result<Zeroizing<Vec<u8>>, p256::pkcs8::der::pem::Error> {
    let mut decoder = p256::pkcs8::der::pem::Decoder::new_detect_wrap(block.as_bytes())?;
    let mut der = Zeroizing::new(Vec::with_capacity(decoder.remaining_len()));
    decoder.decode_to_end(&mut der)?;
    Ok(der)
}

/// A PEM block: its label and its text from `-----BEGIN` to the end of `-----END`.
struct PemBlock<'a> {
    label: &'a str,
    text: &'a str,
}

impl PemBlock<'_> {
    /// `Proc-Type: 4,ENCRYPTED`: openssl's legacy form of a key with a passphrase.
    fn is_encrypted_legacy(&self) -> bool {
        self.text.lines().any(|line| {
            line.strip_prefix("Proc-Type:")
                .is_some_and(|value| value.trim_end().ends_with("ENCRYPTED"))
        })
    }
}

/// The PEM blocks of `text`, in order. A `-----BEGIN` without its `-----END` is
/// skipped, and the search goes on after it.
fn pem_blocks(text: &str) -> impl Iterator<Item = PemBlock<'_>> {
    const BEGIN: &str = "-----BEGIN ";
    const DASHES: &str = "-----";
    let mut rest = text;
    core::iter::from_fn(move || {
        loop {
            let start = rest.find(BEGIN)?;
            let from_begin = rest.get(start..)?;
            let after = from_begin.get(BEGIN.len()..)?;
            let Some(label_len) = after.find(DASHES) else {
                rest = "";
                return None;
            };
            let label = after.get(..label_len)?;
            let end = format!("-----END {label}-----");
            rest = after.get(label_len + DASHES.len()..)?;
            if label.contains('\n') {
                continue;
            }
            let Some(stop) = from_begin.find(&end) else {
                continue;
            };
            let block = from_begin.get(..stop + end.len())?;
            rest = from_begin.get(stop + end.len()..)?;
            return Some(PemBlock { label, text: block });
        }
    })
}

/// Where the curve of a SEC1 key is named.
#[derive(Clone, Copy, PartialEq, Eq)]
enum CurveFrom {
    /// A SEC1 key alone: it has to name the curve itself (go-monobank-sdk's x509
    /// parser refuses one that does not, and nothing else in the key tells the curve).
    Sec1,
    /// Inside PKCS#8, which names the curve outside the SEC1 structure.
    Pkcs8,
}

/// A SEC1 `ECPrivateKey` on P-256, with its public key checked when stored.
fn from_sec1(
    der: &[u8],
    curve_from: CurveFrom,
) -> core::result::Result<SecretKey, MonopayKeyError> {
    let key = sec1::EcPrivateKey::from_der(der).map_err(|_| MonopayKeyError::Malformed)?;
    match key.parameters.and_then(sec1::EcParameters::named_curve) {
        Some(curve) if curve != NistP256::OID => return Err(MonopayKeyError::WrongCurve),
        None if curve_from == CurveFrom::Sec1 => return Err(MonopayKeyError::WrongCurve),
        _ => {}
    }
    // `from_slice` refuses 0, values of the group order and above, and wrong lengths.
    let secret =
        SecretKey::from_slice(key.private_key).map_err(|_| MonopayKeyError::InvalidScalar)?;
    if let Some(stored) = key.public_key {
        refuse_hybrid(stored)?;
        let stored = PublicKey::from_sec1_bytes(stored).map_err(|_| MonopayKeyError::Malformed)?;
        if stored != secret.public_key() {
            return Err(MonopayKeyError::PublicKeyMismatch);
        }
    }
    Ok(secret)
}

/// A PKCS#8 `PrivateKeyInfo` of an EC key on P-256, holding a SEC1 key.
fn from_pkcs8(der: &[u8]) -> core::result::Result<SecretKey, MonopayKeyError> {
    match PrivateKeyInfoRef::from_der(der) {
        Ok(info) => from_info(&info),
        // Python `ecdsa` writes version 1 (v2) without the outer public key, which RFC
        // 5958 ties to v2 and the `pkcs8` crate therefore refuses. The private key is
        // the same either way, and OpenSSL and go-monobank-sdk load it: read it as the
        // version 0 it amounts to. Any other fault fails that parse too.
        Err(_) => {
            let v1 = v2_as_v1(der).ok_or(MonopayKeyError::Malformed)?;
            let info = PrivateKeyInfoRef::from_der(&v1).map_err(|_| MonopayKeyError::Malformed)?;
            from_info(&info)
        }
    }
}

/// The checks of [`from_pkcs8`] on a parsed `PrivateKeyInfo`.
fn from_info(info: &PrivateKeyInfoRef<'_>) -> core::result::Result<SecretKey, MonopayKeyError> {
    if info.algorithm.oid != ALGORITHM_OID {
        // Not an elliptic-curve key at all (RSA, Ed25519).
        return Err(MonopayKeyError::WrongCurve);
    }
    let curve: ObjectIdentifier = info
        .algorithm
        .parameters_oid()
        .map_err(|_| MonopayKeyError::WrongCurve)?;
    if curve != NistP256::OID {
        return Err(MonopayKeyError::WrongCurve);
    }
    let secret = from_sec1(info.private_key.as_bytes(), CurveFrom::Pkcs8)?;
    // PKCS#8 v2 (RFC 5958) may carry the public key outside the SEC1 structure too.
    if let Some(outer) = info.public_key {
        let outer = outer.as_bytes().ok_or(MonopayKeyError::Malformed)?;
        refuse_hybrid(outer)?;
        let outer = PublicKey::from_sec1_bytes(outer).map_err(|_| MonopayKeyError::Malformed)?;
        if outer != secret.public_key() {
            return Err(MonopayKeyError::PublicKeyMismatch);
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

/// [`MonopayKeyError::HybridPublicKey`] for a public point in the hybrid form (0x06 or 0x07,
/// then both coordinates), which the `sec1` parser does not know and would call
/// malformed.
fn refuse_hybrid(point: &[u8]) -> core::result::Result<(), MonopayKeyError> {
    match point.first() {
        Some(0x06 | 0x07) => Err(MonopayKeyError::HybridPublicKey),
        _ => Ok(()),
    }
}

/// An order signed by [`MonopaySigningKey::sign_order`]: the parameters of
/// `window.MonoPay.init` except `keyId`, which the page adds.
///
/// Serialises with the names the page needs (`signature`, `requestId`,
/// `payloadBase64`); that JSON is not masked. `Debug` shows only the request id: the
/// order can hold the buyer's e-mail and free-text comments.
#[derive(Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
pub struct MonopaySignedOrder {
    /// The signature: base64 of the ASN.1 DER ECDSA signature (`signature`).
    pub signature: String,
    /// The request id that was signed after the order (`requestId`).
    pub request_id: MonopayRequestId,
    /// The base64 of the signed order (`payloadBase64`). An encoding, not encryption:
    /// the buyer can read the whole order.
    pub payload_base64: String,
}

impl fmt::Debug for MonopaySignedOrder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MonopaySignedOrder")
            .field("signature", &"***")
            .field("request_id", &self.request_id.as_str())
            .field("payload_base64", &"***")
            .finish()
    }
}

/// Why a monopay private key could not be loaded. Never contains key material.
#[derive(Debug)]
#[non_exhaustive]
pub enum MonopayKeyError {
    /// The text has no `EC PRIVATE KEY` or `PRIVATE KEY` PEM block (a public key, or
    /// not PEM at all).
    NotFound,
    /// The key is encrypted with a passphrase; decrypt it first (`openssl ec -in
    /// key.pem -out plain.pem`).
    Encrypted,
    /// The block is not valid PEM, or its contents are not a SEC1 or PKCS#8 key.
    Malformed,
    /// The key is not on P-256 (another curve, not an EC key at all, or a SEC1 key that
    /// does not name its curve).
    WrongCurve,
    /// The private value is 0, not below the group order, or of a wrong length.
    InvalidScalar,
    /// The public key stored with the private key is not its own.
    PublicKeyMismatch,
    /// The public key stored with the private key is in the hybrid form (its point
    /// starts with 0x06 or 0x07, as `openssl ec -conv_form hybrid` writes it). The form
    /// is deprecated and not read here; export the key again in the uncompressed or
    /// compressed form. go-monobank-sdk reads it.
    HybridPublicKey,
    /// The key file could not be read (`std` feature).
    #[cfg(feature = "std")]
    Io(std::io::Error),
}

impl fmt::Display for MonopayKeyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::NotFound => "no EC PRIVATE KEY or PRIVATE KEY block in the PEM text",
            Self::Encrypted => "the monopay private key is encrypted; decrypt it first",
            Self::Malformed => "the monopay private key is not valid PEM, SEC1 or PKCS#8",
            Self::WrongCurve => "the monopay private key is not a P-256 key",
            Self::InvalidScalar => "the monopay private key's value is not a valid P-256 scalar",
            Self::PublicKeyMismatch => {
                "the public key stored with the monopay private key does not belong to it"
            }
            Self::HybridPublicKey => {
                "the public key in the file is in the hybrid form; re-export it \
                 (`openssl ec -conv_form uncompressed` or compressed)"
            }
            #[cfg(feature = "std")]
            Self::Io(_) => "the monopay key file could not be read",
        })
    }
}

impl core::error::Error for MonopayKeyError {
    fn source(&self) -> Option<&(dyn core::error::Error + 'static)> {
        match self {
            #[cfg(feature = "std")]
            Self::Io(err) => Some(err),
            _ => None,
        }
    }
}

#[cfg(test)]
#[path = "sign_tests.rs"]
mod tests;
