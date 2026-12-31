//! Client certificates and extra trust roots for the SDK's own HTTP client.
//!
//! reqwest has a different `Identity` for each TLS backend, and a client built for one
//! backend refuses an identity made for the other. Only this crate knows which backend
//! its default client uses (its `rustls` and `native-tls` features, unified across the
//! whole build), so the identity is made here and not in the API crate.

use crate::error::{Error, Result};

/// The PEM label of a PKCS#8 private key, the only kind native-tls takes.
#[cfg(any(feature = "tokio", feature = "blocking"))]
const PKCS8: &str = "PRIVATE KEY";

/// Makes the identity the SDK's own client presents in the TLS handshake, for the TLS
/// backend this build uses: `cert_pem` is the certificate chain, leaf first; `key_pem`
/// the private key of the leaf.
///
/// The messages never quote the key: they name what is missing or of the wrong kind.
#[cfg(all(feature = "tokio", any(feature = "rustls", feature = "native-tls")))]
pub(crate) fn identity(cert_pem: &[u8], key_pem: &[u8]) -> Result<reqwest::Identity> {
    check_identity_pem(cert_pem, key_pem)?;
    let identity = backend_identity(cert_pem, key_pem)?;
    // reqwest builds its rustls settings on the first request, so without this a key
    // that does not belong to the certificate would fail there.
    #[cfg(feature = "rustls")]
    check_key_matches(
        cert_pem,
        key_pem,
        std::sync::Arc::new(rustls::crypto::aws_lc_rs::default_provider()),
    )?;
    Ok(identity)
}

/// Whether the key of `key_pem` belongs to the first certificate of `cert_pem`, by
/// rustls with `provider`. native-tls offers no such check.
#[cfg(all(any(feature = "tokio", feature = "blocking"), feature = "rustls"))]
fn check_key_matches(
    cert_pem: &[u8],
    key_pem: &[u8],
    provider: std::sync::Arc<rustls::crypto::CryptoProvider>,
) -> Result<()> {
    use rustls::pki_types::pem::PemObject as _;
    use rustls::pki_types::{CertificateDer, PrivateKeyDer};

    let unreadable =
        || Error::invalid("the client certificate or its private key could not be read");
    let chain = CertificateDer::pem_slice_iter(cert_pem)
        .collect::<core::result::Result<Vec<_>, _>>()
        .map_err(|_| unreadable())?;
    let key = PrivateKeyDer::from_pem_slice(key_pem).map_err(|_| unreadable())?;
    rustls::ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(rustls::ALL_VERSIONS)
        .map_err(|_| unreadable())?
        .with_root_certificates(rustls::RootCertStore::empty())
        .with_client_auth_cert(chain, key)
        .map(drop)
        .map_err(|_| {
            Error::invalid(
                "the private key does not belong to the client certificate, \
                 or one of them could not be read",
            )
        })
}

/// Without a TLS backend reqwest has no identity type: the checks run, so the message
/// says the most useful thing, and then the missing backend is the error.
#[cfg(all(
    any(feature = "tokio", feature = "blocking"),
    not(any(feature = "rustls", feature = "native-tls"))
))]
pub(crate) fn check_without_backend(cert_pem: &[u8], key_pem: &[u8]) -> Result<()> {
    check_identity_pem(cert_pem, key_pem)?;
    Err(no_backend())
}

#[cfg(any(feature = "tokio", feature = "blocking"))]
fn check_identity_pem(cert_pem: &[u8], key_pem: &[u8]) -> Result<()> {
    if find_block(cert_pem, "CERTIFICATE").is_none() {
        return Err(Error::invalid(
            "the client certificate has no PEM block -----BEGIN CERTIFICATE-----",
        ));
    }
    if find_block(key_pem, "ENCRYPTED PRIVATE KEY").is_some() {
        return Err(Error::invalid(
            "the private key is encrypted; decrypt it first \
             (openssl pkcs8 -topk8 -nocrypt -in key.pem -out key-pkcs8.pem)",
        ));
    }
    let has_key = [PKCS8, "EC PRIVATE KEY", "RSA PRIVATE KEY"]
        .iter()
        .any(|label| find_block(key_pem, label).is_some());
    if !has_key {
        return Err(Error::invalid(
            "the private key has no PEM block -----BEGIN PRIVATE KEY----- \
             (or EC PRIVATE KEY, RSA PRIVATE KEY)",
        ));
    }
    // reqwest takes the last key of a PEM, ureq and the check against the certificate
    // the first.
    let keys: usize = [PKCS8, "EC PRIVATE KEY", "RSA PRIVATE KEY"]
        .iter()
        .map(|label| {
            let begin = format!("-----BEGIN {label}-----");
            key_pem
                .windows(begin.len())
                .filter(|window| *window == begin.as_bytes())
                .count()
        })
        .sum();
    if keys > 1 {
        return Err(Error::invalid(
            "the private key file holds more than one private key; keep the one of the \
             client certificate",
        ));
    }
    Ok(())
}

/// rustls, used for a client certificate whenever the `rustls` feature is compiled in,
/// also next to `native-tls` (`client_identity` switches that one client to rustls):
/// native-tls cannot present a PEM identity on Windows and reads only RSA keys on
/// macOS. The key may be PKCS#8, SEC1 (`EC PRIVATE KEY`) or PKCS#1 (`RSA PRIVATE KEY`);
/// reqwest reads it and the chain from one buffer.
#[cfg(all(feature = "tokio", feature = "rustls"))]
fn backend_identity(cert_pem: &[u8], key_pem: &[u8]) -> Result<reqwest::Identity> {
    // The SDK's own copy of the key is wiped when dropped; reqwest and rustls keep
    // theirs for as long as the client lives.
    let mut pem = zeroize::Zeroizing::new(Vec::with_capacity(cert_pem.len() + key_pem.len() + 1));
    pem.extend_from_slice(cert_pem);
    pem.push(b'\n');
    pem.extend_from_slice(key_pem);
    reqwest::Identity::from_pem(&pem)
        .map_err(|_| Error::invalid("the client certificate or its private key could not be read"))
}

/// native-tls alone: a PKCS#8 key (`-----BEGIN PRIVATE KEY-----`) and the chain.
///
/// Platform limits seen in CI (native-tls 0.2): macOS imports only RSA keys from PKCS#8
/// PEM, so an EC key fails here; Windows builds the identity, but schannel refuses it at
/// the handshake ("The credentials supplied to the package were not recognized"), with
/// TLS 1.2 and 1.3 alike, so it is refused here instead (below).
#[cfg(all(
    feature = "tokio",
    feature = "native-tls",
    not(feature = "rustls"),
    not(windows)
))]
fn backend_identity(cert_pem: &[u8], key_pem: &[u8]) -> Result<reqwest::Identity> {
    // native-tls checks that the key text *starts* with the PKCS#8 label, so only the
    // block itself is passed (a file may start with a comment or other blocks).
    let Some(key) = find_block(key_pem, PKCS8) else {
        return Err(Error::invalid(NATIVE_TLS_PKCS8));
    };
    #[cfg(target_os = "macos")]
    const UNREADABLE: &str = "the client certificate or its private key could not be read \
         (native-tls on macOS reads only RSA keys); turn on the rustls feature, \
         which also reads EC keys";
    #[cfg(not(target_os = "macos"))]
    const UNREADABLE: &str = "the client certificate or its private key could not be read";
    reqwest::Identity::from_pkcs8_pem(cert_pem, key).map_err(|_| Error::invalid(UNREADABLE))
}

/// native-tls alone on Windows: refused when the client is built, not at the first
/// handshake (see above).
#[cfg(all(
    feature = "tokio",
    feature = "native-tls",
    not(feature = "rustls"),
    windows
))]
fn backend_identity(_cert_pem: &[u8], _key_pem: &[u8]) -> Result<reqwest::Identity> {
    Err(Error::invalid(NATIVE_TLS_WINDOWS))
}

/// native-tls takes only a PKCS#8 key.
#[cfg(all(
    any(feature = "tokio", feature = "blocking"),
    feature = "native-tls",
    not(feature = "rustls"),
    not(windows)
))]
const NATIVE_TLS_PKCS8: &str = "with only the native-tls feature the private key must be PKCS#8 \
     (-----BEGIN PRIVATE KEY-----); convert it with \
     openssl pkcs8 -topk8 -nocrypt -in key.pem -out key-pkcs8.pem, \
     or turn on the rustls feature, which also reads EC and RSA keys";

/// schannel refuses a PEM identity at the handshake (see `backend_identity`).
#[cfg(all(
    any(feature = "tokio", feature = "blocking"),
    feature = "native-tls",
    not(feature = "rustls"),
    windows
))]
const NATIVE_TLS_WINDOWS: &str = "native-tls on Windows cannot present a client certificate given as PEM \
     (schannel refuses it at the handshake); turn on the rustls feature";

/// The certificates of `pem` (one or more `CERTIFICATE` blocks) that the SDK's own
/// client trusts as roots, besides the system's.
///
/// reqwest's rustls backend reads a root only when the client is built, on the first
/// request; a trial client is built here, so a malformed root fails now.
#[cfg(all(feature = "tokio", any(feature = "rustls", feature = "native-tls")))]
pub(crate) fn root_certificates(pem: &[u8]) -> Result<Vec<reqwest::Certificate>> {
    check_root_pem(pem)?;
    let unreadable = || Error::invalid("the root certificate could not be read");
    let roots = reqwest::Certificate::from_pem_bundle(pem).map_err(|_| unreadable())?;
    if roots.is_empty() {
        return Err(unreadable());
    }
    #[cfg(feature = "rustls")]
    {
        let trial = reqwest::Client::builder()
            .tls_backend_rustls()
            .tls_certs_only(roots.iter().cloned());
        // The PEM decoded; this is where rustls parses each certificate.
        trial
            .build()
            .map_err(|_| Error::invalid(UNTRUSTABLE_ROOT))?;
    }
    Ok(roots)
}

#[cfg(all(
    feature = "tokio",
    not(any(feature = "rustls", feature = "native-tls"))
))]
pub(crate) fn check_root_without_backend(pem: &[u8]) -> Result<()> {
    check_root_pem(pem)?;
    Err(no_backend())
}

#[cfg(all(feature = "rustls", any(feature = "tokio", feature = "blocking")))]
const UNTRUSTABLE_ROOT: &str = "the root certificate is not a certificate rustls can trust as \
     a root (a CA certificate in X.509 DER inside the PEM block)";

fn check_root_pem(pem: &[u8]) -> Result<()> {
    if find_block(pem, "CERTIFICATE").is_none() {
        return Err(Error::invalid(
            "the root certificate has no PEM block -----BEGIN CERTIFICATE-----",
        ));
    }
    Ok(())
}

/// The roots of `pem` for the blocking client (ureq), which trusts them instead of the
/// system's. ureq has no way to try a root first and would skip one it cannot use, so
/// with rustls each is tried in a root store here, as the async client's `build` does.
/// With native-tls alone such a root fails the TLS handshake, not `build`.
#[cfg(all(feature = "blocking", any(feature = "rustls", feature = "native-tls")))]
pub(crate) fn ureq_roots(pem: &[u8]) -> Result<Vec<ureq::tls::Certificate<'static>>> {
    check_root_pem(pem)?;
    let mut roots = Vec::new();
    for item in ureq::tls::parse_pem(pem) {
        match item {
            Ok(ureq::tls::PemItem::Certificate(cert)) => roots.push(cert),
            Ok(_) => {}
            Err(_) => return Err(Error::invalid("the root certificate could not be read")),
        }
    }
    if roots.is_empty() {
        return Err(Error::invalid("the root certificate could not be read"));
    }
    #[cfg(feature = "rustls")]
    {
        let mut trial = rustls::RootCertStore::empty();
        for root in &roots {
            let der = rustls::pki_types::CertificateDer::from(root.der());
            trial
                .add(der)
                .map_err(|_| Error::invalid(UNTRUSTABLE_ROOT))?;
        }
    }
    Ok(roots)
}

/// Without a TLS backend a root is of no use: the checks run, then the missing backend
/// is the error.
#[cfg(all(
    feature = "blocking",
    not(any(feature = "rustls", feature = "native-tls"))
))]
pub(crate) fn ureq_roots(pem: &[u8]) -> Result<Vec<core::convert::Infallible>> {
    check_root_pem(pem)?;
    Err(no_backend())
}

/// A client certificate as the blocking client presents it, checked.
#[cfg(all(feature = "blocking", any(feature = "rustls", feature = "native-tls")))]
#[derive(Clone)]
pub(crate) struct UreqIdentity {
    cert: ureq::tls::ClientCert,
    /// The provider the key was checked with, which the client then uses: the check
    /// holds for what the client does.
    #[cfg(feature = "rustls")]
    provider: std::sync::Arc<rustls::crypto::CryptoProvider>,
}

/// Without a TLS backend there is no identity: `client_identity` always fails.
#[cfg(all(
    feature = "blocking",
    not(any(feature = "rustls", feature = "native-tls"))
))]
pub(crate) type UreqIdentity = core::convert::Infallible;

/// The identity the blocking client presents: `cert_pem` the chain, leaf first;
/// `key_pem` the leaf's private key.
///
/// With rustls (used for a client certificate whenever it is compiled in, as by the
/// async client) the key must belong to the certificate: ureq builds its rustls
/// settings on the first request and panics on a key that does not, so the same check
/// runs here first, with the same provider, and fails with an error instead.
#[cfg(all(feature = "blocking", feature = "rustls"))]
pub(crate) fn ureq_identity(cert_pem: &[u8], key_pem: &[u8]) -> Result<UreqIdentity> {
    check_identity_pem(cert_pem, key_pem)?;
    let unreadable =
        || Error::invalid("the client certificate or its private key could not be read");
    let chain = ureq_certificates(cert_pem).ok_or_else(unreadable)?;
    // ureq and rustls read the first private key of the PEM alike (both through
    // `rustls-pki-types`).
    let key = ureq::tls::PrivateKey::from_pem(key_pem).map_err(|_| unreadable())?;
    let provider = std::sync::Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    check_key_matches(cert_pem, key_pem, std::sync::Arc::clone(&provider))?;
    Ok(UreqIdentity {
        cert: ureq::tls::ClientCert::new_with_certs(&chain, key),
        provider,
    })
}

/// native-tls alone: a PKCS#8 key, as for the async client. ureq builds the identity
/// on the first request, so a key that does not belong to the certificate (or, on
/// macOS, one that is not RSA) fails that request with a transport error.
#[cfg(all(
    feature = "blocking",
    feature = "native-tls",
    not(feature = "rustls"),
    not(windows)
))]
pub(crate) fn ureq_identity(cert_pem: &[u8], key_pem: &[u8]) -> Result<UreqIdentity> {
    check_identity_pem(cert_pem, key_pem)?;
    let Some(key) = find_block(key_pem, PKCS8) else {
        return Err(Error::invalid(NATIVE_TLS_PKCS8));
    };
    let unreadable =
        || Error::invalid("the client certificate or its private key could not be read");
    let chain = ureq_certificates(cert_pem).ok_or_else(unreadable)?;
    let key = ureq::tls::PrivateKey::from_pem(key).map_err(|_| unreadable())?;
    Ok(UreqIdentity {
        cert: ureq::tls::ClientCert::new_with_certs(&chain, key),
    })
}

/// native-tls alone on Windows: refused, as for the async client.
#[cfg(all(
    feature = "blocking",
    feature = "native-tls",
    not(feature = "rustls"),
    windows
))]
pub(crate) fn ureq_identity(cert_pem: &[u8], key_pem: &[u8]) -> Result<UreqIdentity> {
    check_identity_pem(cert_pem, key_pem)?;
    Err(Error::invalid(NATIVE_TLS_WINDOWS))
}

/// The certificates of `pem`, or `None` if a block does not decode or there is none.
#[cfg(all(feature = "blocking", any(feature = "rustls", feature = "native-tls")))]
#[cfg(any(feature = "rustls", not(windows)))]
fn ureq_certificates(pem: &[u8]) -> Option<Vec<ureq::tls::Certificate<'static>>> {
    let mut chain = Vec::new();
    for item in ureq::tls::parse_pem(pem) {
        match item {
            Ok(ureq::tls::PemItem::Certificate(cert)) => chain.push(cert),
            Ok(_) => {}
            Err(_) => return None,
        }
    }
    (!chain.is_empty()).then_some(chain)
}

/// The TLS settings of the blocking client: the backend this build has (native-tls if
/// both are on, as for the async client) and the system's roots, or only `roots` if the
/// user gave some. A client with a certificate uses rustls whenever it is compiled in,
/// with the provider its key was checked with.
#[cfg(all(feature = "blocking", any(feature = "rustls", feature = "native-tls")))]
pub(crate) fn ureq_tls(
    config: ureq::config::ConfigBuilder<ureq::typestate::AgentScope>,
    roots: &[ureq::tls::Certificate<'static>],
    identity: Option<&UreqIdentity>,
) -> ureq::config::ConfigBuilder<ureq::typestate::AgentScope> {
    use ureq::tls::{RootCerts, TlsConfig, TlsProvider};
    #[cfg(feature = "native-tls")]
    let provider = TlsProvider::NativeTls;
    #[cfg(not(feature = "native-tls"))]
    let provider = TlsProvider::Rustls;
    let roots = if roots.is_empty() {
        // rustls: the platform's verifier (as reqwest's rustls backend); native-tls: the
        // roots it loads by default.
        RootCerts::PlatformVerifier
    } else {
        RootCerts::new_with_certs(roots)
    };
    let mut tls = TlsConfig::builder().provider(provider).root_certs(roots);
    if let Some(identity) = identity {
        #[cfg(feature = "rustls")]
        {
            tls = tls
                .provider(TlsProvider::Rustls)
                .unversioned_rustls_crypto_provider(std::sync::Arc::clone(&identity.provider));
        }
        tls = tls.client_cert(Some(identity.cert.clone()));
    }
    config.tls_config(tls.build())
}

/// No TLS backend: plain `http` only (tests against loopback).
#[cfg(all(
    feature = "blocking",
    not(any(feature = "rustls", feature = "native-tls"))
))]
pub(crate) fn ureq_tls(
    config: ureq::config::ConfigBuilder<ureq::typestate::AgentScope>,
    _roots: &[core::convert::Infallible],
    _identity: Option<&UreqIdentity>,
) -> ureq::config::ConfigBuilder<ureq::typestate::AgentScope> {
    config
}

#[cfg(not(any(feature = "rustls", feature = "native-tls")))]
fn no_backend() -> Error {
    Error::invalid("certificates need a TLS backend: turn on the rustls or native-tls feature")
}

/// The PEM block `-----BEGIN label-----` ... `-----END label-----` of `pem`, both lines
/// included, if there is one.
pub(crate) fn find_block<'a>(pem: &'a [u8], label: &str) -> Option<&'a [u8]> {
    let begin = format!("-----BEGIN {label}-----");
    let end = format!("-----END {label}-----");
    let start = find(pem, begin.as_bytes())?;
    let after_begin = start + begin.len();
    let rest = pem.get(after_begin..)?;
    let stop = after_begin + find(rest, end.as_bytes())? + end.len();
    pem.get(start..stop)
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_whole_blocks_only() {
        let pem = b"junk\n-----BEGIN PRIVATE KEY-----\nAAAA\n-----END PRIVATE KEY-----\nmore";
        assert_eq!(
            find_block(pem, "PRIVATE KEY").unwrap(),
            b"-----BEGIN PRIVATE KEY-----\nAAAA\n-----END PRIVATE KEY-----"
        );
        // "EC PRIVATE KEY" contains "PRIVATE KEY-----" but not its BEGIN line.
        let ec = b"-----BEGIN EC PRIVATE KEY-----\nAA\n-----END EC PRIVATE KEY-----";
        assert!(find_block(ec, "PRIVATE KEY").is_none());
        assert!(find_block(ec, "EC PRIVATE KEY").is_some());
        assert!(find_block(b"-----BEGIN CERTIFICATE-----\nAA", "CERTIFICATE").is_none());
        assert!(find_block(b"", "CERTIFICATE").is_none());
    }

    #[cfg(feature = "tokio")]
    fn check_identity(cert: &[u8], key: &[u8]) -> Result<()> {
        #[cfg(any(feature = "rustls", feature = "native-tls"))]
        return identity(cert, key).map(drop);
        #[cfg(not(any(feature = "rustls", feature = "native-tls")))]
        return check_without_backend(cert, key);
    }

    #[cfg(all(feature = "tokio", any(feature = "rustls", feature = "native-tls")))]
    #[test]
    fn a_malformed_root_fails_at_once() {
        let garbage = b"-----BEGIN CERTIFICATE-----\nAAAA\n-----END CERTIFICATE-----\n";
        assert!(matches!(
            root_certificates(garbage),
            Err(Error::InvalidRequest(_))
        ));
        assert!(root_certificates(b"no pem").is_err());
    }

    // Backends differ in which of two keys they take, so the one checked against the
    // certificate might not be the one presented.
    #[cfg(feature = "tokio")]
    #[test]
    fn refuses_a_file_with_two_private_keys() {
        let cert = b"-----BEGIN CERTIFICATE-----\nAAAA\n-----END CERTIFICATE-----\n";
        let pkcs8 = "-----BEGIN PRIVATE KEY-----\nAAAA\n-----END PRIVATE KEY-----\n";
        let ec = "-----BEGIN EC PRIVATE KEY-----\nAAAA\n-----END EC PRIVATE KEY-----\n";
        for keys in [[pkcs8, pkcs8], [pkcs8, ec], [ec, pkcs8]] {
            let err = check_identity(cert, keys.concat().as_bytes()).unwrap_err();
            assert!(err.to_string().contains("more than one"), "{err}");
        }
    }

    #[cfg(feature = "tokio")]
    #[test]
    fn refuses_what_is_not_an_identity() {
        let cert = b"-----BEGIN CERTIFICATE-----\nAAAA\n-----END CERTIFICATE-----\n";
        let err = check_identity(b"nothing", b"-----BEGIN PRIVATE KEY-----").unwrap_err();
        assert!(err.to_string().contains("CERTIFICATE"), "{err}");
        let encrypted =
            b"-----BEGIN ENCRYPTED PRIVATE KEY-----\nAAAA\n-----END ENCRYPTED PRIVATE KEY-----";
        let err = check_identity(cert, encrypted).unwrap_err();
        assert!(err.to_string().contains("encrypted"), "{err}");
        let err = check_identity(cert, b"no key here").unwrap_err();
        assert!(err.to_string().contains("PRIVATE KEY"), "{err}");
        // A block that is there but is not a certificate or key.
        let key = b"-----BEGIN PRIVATE KEY-----\n!!!\n-----END PRIVATE KEY-----\n";
        assert!(matches!(
            check_identity(cert, key),
            Err(Error::InvalidRequest(_))
        ));
    }

    #[cfg(all(
        feature = "tokio",
        feature = "native-tls",
        not(feature = "rustls"),
        not(windows)
    ))]
    #[test]
    fn native_tls_asks_for_pkcs8() {
        let cert = b"-----BEGIN CERTIFICATE-----\nAAAA\n-----END CERTIFICATE-----\n";
        let ec = b"-----BEGIN EC PRIVATE KEY-----\nAAAA\n-----END EC PRIVATE KEY-----\n";
        let err = check_identity(cert, ec).unwrap_err();
        assert!(err.to_string().contains("PKCS#8"), "{err}");
    }

    #[cfg(all(
        feature = "tokio",
        feature = "native-tls",
        not(feature = "rustls"),
        windows
    ))]
    #[test]
    fn native_tls_on_windows_is_refused() {
        let cert = b"-----BEGIN CERTIFICATE-----\nAAAA\n-----END CERTIFICATE-----\n";
        let key = b"-----BEGIN PRIVATE KEY-----\nAAAA\n-----END PRIVATE KEY-----\n";
        let err = check_identity(cert, key).unwrap_err();
        assert!(err.to_string().contains("rustls feature"), "{err}");
    }

    #[cfg(all(
        feature = "tokio",
        not(any(feature = "rustls", feature = "native-tls"))
    ))]
    #[test]
    fn without_a_backend_says_so() {
        let cert = b"-----BEGIN CERTIFICATE-----\nAAAA\n-----END CERTIFICATE-----\n";
        let key = b"-----BEGIN PRIVATE KEY-----\nAAAA\n-----END PRIVATE KEY-----\n";
        let err = check_identity(cert, key).unwrap_err();
        assert!(err.to_string().contains("TLS backend"), "{err}");
        assert!(check_root_without_backend(cert).is_err());
    }

    #[cfg(all(feature = "blocking", any(feature = "rustls", feature = "native-tls")))]
    #[test]
    fn the_blocking_client_reads_the_roots_of_a_pem() {
        assert!(matches!(
            ureq_roots(b"no pem"),
            Err(Error::InvalidRequest(_))
        ));
        let garbage = b"-----BEGIN CERTIFICATE-----\n!!!!\n-----END CERTIFICATE-----\n";
        assert!(matches!(ureq_roots(garbage), Err(Error::InvalidRequest(_))));
        // Base64 that decodes but is no certificate: rustls refuses it here; native-tls
        // alone cannot tell, and takes one root for each block.
        let two = b"-----BEGIN CERTIFICATE-----\nAAAA\n-----END CERTIFICATE-----\n\
                    -----BEGIN CERTIFICATE-----\nAAEC\n-----END CERTIFICATE-----\n";
        #[cfg(feature = "rustls")]
        assert!(matches!(ureq_roots(two), Err(Error::InvalidRequest(_))));
        #[cfg(not(feature = "rustls"))]
        assert_eq!(ureq_roots(two).map(|r| r.len()).ok(), Some(2));
    }

    #[cfg(all(
        feature = "blocking",
        not(any(feature = "rustls", feature = "native-tls"))
    ))]
    #[test]
    fn the_blocking_client_needs_a_backend_for_roots() {
        let cert = b"-----BEGIN CERTIFICATE-----\nAAAA\n-----END CERTIFICATE-----\n";
        let err = ureq_roots(cert).unwrap_err();
        assert!(err.to_string().contains("TLS backend"), "{err}");
    }
}
