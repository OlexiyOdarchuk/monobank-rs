//! The client certificate (QWAC) and its key, as the builder holds them until `build`.

use core::fmt;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use monobank_core::Secret;
use sha2::{Digest as _, Sha256};

/// A certificate chain and its private key in PEM. `Debug` shows the SHA-256
/// fingerprint of the leaf certificate (what `openssl x509 -noout -fingerprint -sha256`
/// prints) and never the key.
#[derive(Clone)]
pub(crate) struct PemIdentity {
    pub(crate) cert_pem: String,
    pub(crate) key_pem: Secret,
}

impl fmt::Debug for PemIdentity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Identity")
            .field(
                "sha256",
                &Fingerprint(fingerprint(&self.cert_pem).as_deref()),
            )
            .field("key", &self.key_pem)
            .finish()
    }
}

/// Prints a fingerprint as is, or `<no certificate>`.
pub(crate) struct Fingerprint<'a>(pub(crate) Option<&'a str>);

impl fmt::Debug for Fingerprint<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0.unwrap_or("<no certificate>"))
    }
}

/// The SHA-256 fingerprint of the first certificate of `pem`, as upper-case hex pairs
/// joined by `:`, or `None` if there is no certificate block that decodes.
pub(crate) fn fingerprint(pem: &str) -> Option<String> {
    const BEGIN: &str = "-----BEGIN CERTIFICATE-----";
    const END: &str = "-----END CERTIFICATE-----";
    let start = pem.find(BEGIN)? + BEGIN.len();
    let body = pem.get(start..)?;
    let body = body.get(..body.find(END)?)?;
    let base64: String = body.chars().filter(|c| !c.is_ascii_whitespace()).collect();
    let der = STANDARD.decode(base64).ok()?;
    let digest = Sha256::digest(der);
    let pairs: Vec<String> = digest.iter().map(|b| format!("{b:02X}")).collect();
    Some(pairs.join(":"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fingerprint_is_of_the_first_certificate() {
        // "AAEC" is base64 of the bytes 0, 1, 2.
        let pem = "junk\n-----BEGIN CERTIFICATE-----\nAA\nEC\n-----END CERTIFICATE-----\n\
                   -----BEGIN CERTIFICATE-----\nAAAA\n-----END CERTIFICATE-----\n";
        let expected: Vec<String> = Sha256::digest([0u8, 1, 2])
            .iter()
            .map(|b| format!("{b:02X}"))
            .collect();
        assert_eq!(fingerprint(pem).unwrap(), expected.join(":"));
        assert_eq!(fingerprint("no pem"), None);
        assert_eq!(
            fingerprint("-----BEGIN CERTIFICATE-----\n!!\n-----END CERTIFICATE-----"),
            None
        );
    }

    #[test]
    fn debug_never_shows_the_key() {
        let identity = PemIdentity {
            cert_pem: "-----BEGIN CERTIFICATE-----\nAAEC\n-----END CERTIFICATE-----".to_owned(),
            key_pem: Secret::from(
                "-----BEGIN PRIVATE KEY-----\nSECRETKEY\n-----END PRIVATE KEY-----",
            ),
        };
        let debug = format!("{identity:?}");
        assert!(!debug.contains("SECRETKEY"), "{debug}");
        assert!(
            debug.contains(&fingerprint(&identity.cert_pem).unwrap()),
            "{debug}"
        );
        let none = PemIdentity {
            cert_pem: String::new(),
            key_pem: Secret::from("k"),
        };
        assert!(format!("{none:?}").contains("<no certificate>"));
    }
}
