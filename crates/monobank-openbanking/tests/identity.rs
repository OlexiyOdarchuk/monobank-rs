//! The client certificate over real TLS: a local server that requires a client
//! certificate from a test CA. Everything (CA, server and client certificates) is made
//! here, valid for a few days; nothing is committed.
//!
//! Whenever the `rustls` feature is compiled in, the client with a certificate uses
//! rustls (also next to `native-tls`); with `native-tls` alone it uses the platform's
//! TLS. CI runs both on Linux and macOS, and rustls on Windows, where native-tls alone
//! refuses the identity when the client is built.

#![cfg(all(
    any(feature = "tokio", feature = "blocking"),
    any(feature = "rustls", feature = "native-tls")
))]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "helpers outside #[test] functions: clippy.toml allows these only inside them"
)]

use std::sync::{Arc, Mutex, PoisonError};

use jiff::{Timestamp, ToSpan, tz::TimeZone};
#[cfg(feature = "tokio")]
use monobank_openbanking::Client;
#[cfg(feature = "blocking")]
use monobank_openbanking::blocking;
use monobank_openbanking::consent::ConsentStatus;
use monobank_openbanking::{ConsentId, Environment, Error, RetryPolicy};
use rcgen::{
    BasicConstraints, CertificateParams, CertifiedIssuer, DnType, ExtendedKeyUsagePurpose, IsCa,
    KeyPair, KeyUsagePurpose, SignatureAlgorithm,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio_rustls::TlsAcceptor;
use tokio_rustls::rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use tokio_rustls::rustls::server::WebPkiClientVerifier;
use tokio_rustls::rustls::{RootCertStore, ServerConfig, crypto::aws_lc_rs};

/// native-tls on macOS imports only RSA keys from PKCS#8 PEM; everywhere else EC, the
/// kind the test desk issues, is used.
fn algorithm() -> &'static SignatureAlgorithm {
    if cfg!(all(
        feature = "native-tls",
        not(feature = "rustls"),
        target_os = "macos"
    )) {
        &rcgen::PKCS_RSA_SHA256
    } else {
        &rcgen::PKCS_ECDSA_P256_SHA256
    }
}

/// Valid from yesterday for a week: macOS refuses server certificates valid for longer
/// than its limits.
fn params(name: &str) -> CertificateParams {
    let mut params = CertificateParams::default();
    params.distinguished_name.push(DnType::CommonName, name);
    let date = |days: i64| {
        let day = TimeZone::UTC
            .to_datetime(Timestamp::now())
            .date()
            .checked_add(days.days())
            .unwrap();
        rcgen::date_time_ymd(
            i32::from(day.year()),
            u8::try_from(day.month()).unwrap(),
            u8::try_from(day.day()).unwrap(),
        )
    };
    params.not_before = date(-1);
    params.not_after = date(7);
    params
}

struct Ca {
    issuer: CertifiedIssuer<'static, KeyPair>,
}

impl Ca {
    fn new(name: &str) -> Self {
        let mut params = params(name);
        params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        params.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign];
        let key = KeyPair::generate_for(algorithm()).unwrap();
        Self {
            issuer: CertifiedIssuer::self_signed(params, key).unwrap(),
        }
    }

    fn pem(&self) -> String {
        self.issuer.pem()
    }

    /// A leaf certificate and its key (PKCS#8 PEM).
    fn issue(&self, mut params: CertificateParams, usage: ExtendedKeyUsagePurpose) -> Leaf {
        params.key_usages = vec![KeyUsagePurpose::DigitalSignature];
        params.extended_key_usages = vec![usage];
        let key = KeyPair::generate_for(algorithm()).unwrap();
        let certificate = params.signed_by(&key, &self.issuer).unwrap();
        Leaf {
            der: certificate.der().clone(),
            pem: certificate.pem(),
            key_pem: key.serialize_pem(),
            key_der: key.serialize_der(),
        }
    }
}

struct Leaf {
    der: CertificateDer<'static>,
    pem: String,
    key_pem: String,
    key_der: Vec<u8>,
}

/// What the server saw: the client certificate of each finished handshake.
type Seen = Arc<Mutex<Vec<CertificateDer<'static>>>>;

/// A TLS server on `localhost` that requires a client certificate from `client_ca` and
/// answers every request with a valid consent status. Returns its port.
async fn server(ca: &Ca, client_ca: &Ca) -> (u16, Seen) {
    server_named(ca, client_ca, None).await
}

/// [`server`], with a certificate for `name` instead of `localhost` when given.
async fn server_named(ca: &Ca, client_ca: &Ca, name: Option<&str>) -> (u16, Seen) {
    let mut params = params(name.unwrap_or("localhost"));
    params.subject_alt_names = match name {
        Some(name) => vec![rcgen::SanType::DnsName(name.try_into().unwrap())],
        None => vec![
            rcgen::SanType::DnsName("localhost".try_into().unwrap()),
            rcgen::SanType::IpAddress([127, 0, 0, 1].into()),
        ],
    };
    let leaf = ca.issue(params, ExtendedKeyUsagePurpose::ServerAuth);
    let provider = Arc::new(aws_lc_rs::default_provider());
    let mut roots = RootCertStore::empty();
    roots.add(client_ca.issuer.der().clone()).unwrap();
    let verifier =
        WebPkiClientVerifier::builder_with_provider(Arc::new(roots), Arc::clone(&provider))
            .build()
            .unwrap();
    let config = ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_client_cert_verifier(verifier)
        .with_single_cert(
            vec![leaf.der, ca.issuer.der().clone()],
            PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(leaf.key_der)),
        )
        .unwrap();
    let acceptor = TlsAcceptor::from(Arc::new(config));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let seen = Seen::default();
    let record = Arc::clone(&seen);
    tokio::spawn(async move {
        loop {
            let Ok((tcp, _)) = listener.accept().await else {
                return;
            };
            let acceptor = acceptor.clone();
            let record = Arc::clone(&record);
            tokio::spawn(async move {
                let Ok(mut tls) = acceptor.accept(tcp).await else {
                    return;
                };
                if let Some(first) = tls
                    .get_ref()
                    .1
                    .peer_certificates()
                    .and_then(|chain| chain.first())
                {
                    record
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .push(first.clone().into_owned());
                }
                let mut request: Vec<u8> = Vec::new();
                let mut buffer = [0_u8; 1024];
                while !request.windows(4).any(|w| w == b"\r\n\r\n") {
                    match tls.read(&mut buffer).await {
                        Ok(0) | Err(_) => return,
                        Ok(n) => request.extend(buffer.iter().take(n)),
                    }
                }
                let body = r#"{"consentStatus":"valid"}"#;
                // The consent "ended" is answered without a length and ended as TLS does;
                // at "cut" the connection closes without that.
                let asked = |id: &str| {
                    let path = format!("/{id}/");
                    request.windows(path.len()).any(|w| w == path.as_bytes())
                };
                if asked("cut") || asked("ended") {
                    let head = "HTTP/1.1 200 OK\r\nconnection: close\r\n\r\n";
                    let _ = tls.write_all(format!("{head}{body}").as_bytes()).await;
                    let _ = tls.flush().await;
                    if asked("ended") {
                        let _ = tls.shutdown().await;
                    }
                    return;
                }
                let response = format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = tls.write_all(response.as_bytes()).await;
                let _ = tls.shutdown().await;
            });
        }
    });
    (port, seen)
}

fn base_url(port: u16) -> String {
    format!("https://localhost:{port}")
}

#[cfg(feature = "tokio")]
async fn ask(client: &Client) -> monobank_openbanking::Result<ConsentStatus> {
    client.consent_status(&ConsentId::new("c")).await
}

#[cfg(feature = "tokio")]
#[tokio::test]
#[cfg_attr(
    all(feature = "native-tls", not(feature = "rustls"), windows),
    ignore = "native-tls alone on Windows refuses a client certificate when the client is built"
)]
async fn the_certificate_is_presented() {
    let ca = Ca::new("monobank-sdk test CA");
    let client_leaf = ca.issue(
        params("monobank-sdk test TPP"),
        ExtendedKeyUsagePurpose::ClientAuth,
    );
    let (port, seen) = server(&ca, &ca).await;

    let client = Client::builder(Environment::Stage)
        .base_url(base_url(port))
        .identity(
            format!("{}{}", client_leaf.pem, ca.pem()),
            client_leaf.key_pem,
        )
        .trust_only_root_certificate(ca.pem())
        .retry(RetryPolicy::none())
        .build()
        .unwrap();
    // Debug names the certificate by its fingerprint, never the key.
    let debug = format!("{client:?}");
    assert!(!debug.contains("PRIVATE KEY"), "{debug}");

    assert_eq!(ask(&client).await.unwrap(), ConsentStatus::Valid);
    let seen = seen.lock().unwrap().clone();
    assert_eq!(seen, [client_leaf.der]);
}

// Without a length only TLS's own goodbye says that a body came whole: whoever cuts the
// connection can cut the answer too. Both clients read it so.
#[cfg(all(feature = "tokio", feature = "blocking", feature = "rustls"))]
#[tokio::test]
async fn a_tls_connection_closed_without_a_goodbye_is_not_the_end_of_a_body() {
    let ca = Ca::new("monobank-sdk test CA");
    let leaf = ca.issue(
        params("monobank-sdk test TPP"),
        ExtendedKeyUsagePurpose::ClientAuth,
    );
    let (port, _) = server(&ca, &ca).await;
    let (cert, key) = (format!("{}{}", leaf.pem, ca.pem()), leaf.key_pem);
    let client = Client::builder(Environment::Stage)
        .base_url(base_url(port))
        .identity(cert.clone(), key.clone())
        .trust_only_root_certificate(ca.pem())
        .retry(RetryPolicy::none())
        .build()
        .unwrap();
    let pem = ca.pem();
    let in_blocking = tokio::task::spawn_blocking(move || {
        let client = blocking::Client::builder(Environment::Stage)
            .base_url(base_url(port))
            .identity(cert, key)
            .trust_only_root_certificate(pem)
            .retry(RetryPolicy::none())
            .build()
            .unwrap();
        ["ended", "cut"].map(|id| client.consent_status(&ConsentId::new(id)))
    })
    .await
    .unwrap();
    let in_async = [
        client.consent_status(&ConsentId::new("ended")).await,
        client.consent_status(&ConsentId::new("cut")).await,
    ];
    for [ended, cut] in [in_async, in_blocking] {
        assert_eq!(ended.unwrap(), ConsentStatus::Valid);
        assert!(
            matches!(&cut, Err(Error::Transport(e)) if e.is_body()),
            "{cut:?}"
        );
    }
}

#[cfg(feature = "reqwest-0_13")]
#[tokio::test]
async fn no_certificate_fails_the_handshake() {
    let ca = Ca::new("monobank-sdk test CA");
    let (port, seen) = server(&ca, &ca).await;

    // A client that trusts the server but has no certificate of its own.
    let bare = Client::builder(Environment::Stage)
        .configure_reqwest_0_13(|http| http)
        .trust_only_root_certificate(ca.pem())
        .base_url(base_url(port))
        .retry(RetryPolicy::none())
        .build()
        .unwrap();
    let err = ask(&bare).await.unwrap_err();
    assert!(matches!(err, Error::Transport(_)), "{err:?}");
    assert!(seen.lock().unwrap().is_empty());
}

#[cfg(feature = "tokio")]
#[tokio::test]
#[cfg_attr(
    all(feature = "native-tls", not(feature = "rustls"), windows),
    ignore = "native-tls alone on Windows refuses a client certificate when the client is built"
)]
async fn a_foreign_certificate_fails_the_handshake() {
    let ca = Ca::new("monobank-sdk test CA");
    let (port, seen) = server(&ca, &ca).await;
    // A certificate from a CA the server does not know.
    let other = Ca::new("someone else's CA");
    let leaf = other.issue(params("intruder"), ExtendedKeyUsagePurpose::ClientAuth);
    let foreign = Client::builder(Environment::Stage)
        .base_url(base_url(port))
        .identity(leaf.pem, leaf.key_pem)
        .trust_only_root_certificate(ca.pem())
        .retry(RetryPolicy::none())
        .build()
        .unwrap();
    let err = ask(&foreign).await.unwrap_err();
    assert!(matches!(err, Error::Transport(_)), "{err:?}");
    assert!(seen.lock().unwrap().is_empty());
}

#[cfg(feature = "tokio")]
#[tokio::test]
#[cfg_attr(
    all(feature = "native-tls", not(feature = "rustls"), windows),
    ignore = "native-tls alone on Windows refuses a client certificate when the client is built"
)]
async fn the_server_must_be_trusted() {
    let ca = Ca::new("monobank-sdk test CA");
    let leaf = ca.issue(
        params("monobank-sdk test TPP"),
        ExtendedKeyUsagePurpose::ClientAuth,
    );
    let (port, _) = server(&ca, &ca).await;
    // Without the test CA among the roots, the server is a stranger.
    let client = Client::builder(Environment::Stage)
        .base_url(base_url(port))
        .identity(leaf.pem, leaf.key_pem)
        .retry(RetryPolicy::none())
        .build()
        .unwrap();
    let err = ask(&client).await.unwrap_err();
    assert!(
        matches!(&err, Error::Transport(e) if e.is_permanent()),
        "{err:?}"
    );
}

#[cfg(feature = "reqwest-0_13")]
#[tokio::test]
#[cfg_attr(
    all(feature = "native-tls", not(feature = "rustls"), windows),
    ignore = "native-tls alone on Windows refuses a client certificate when the client is built"
)]
async fn an_adjustment_cannot_turn_off_certificate_checks() {
    let ca = Ca::new("monobank-sdk test CA");
    let leaf = ca.issue(
        params("monobank-sdk test TPP"),
        ExtendedKeyUsagePurpose::ClientAuth,
    );
    let (port, seen) = server(&ca, &ca).await;
    // The server's CA is not trusted; the adjustment asks to accept any certificate.
    let client = Client::builder(Environment::Stage)
        .base_url(base_url(port))
        .identity(leaf.pem, leaf.key_pem)
        .configure_reqwest_0_13(|http| {
            http.tls_danger_accept_invalid_certs(true)
                .tls_danger_accept_invalid_hostnames(true)
        })
        .retry(RetryPolicy::none())
        .build()
        .unwrap();
    let err = ask(&client).await.unwrap_err();
    assert!(matches!(err, Error::Transport(_)), "{err:?}");
    // The handshake never finished, so the server saw no client certificate.
    assert!(seen.lock().unwrap().is_empty());
}

#[cfg(feature = "reqwest-0_13")]
#[tokio::test]
#[cfg_attr(
    all(feature = "native-tls", not(feature = "rustls"), windows),
    ignore = "native-tls alone on Windows refuses a client certificate when the client is built"
)]
async fn an_adjustment_cannot_turn_off_host_name_checks() {
    let ca = Ca::new("monobank-sdk test CA");
    let leaf = ca.issue(
        params("monobank-sdk test TPP"),
        ExtendedKeyUsagePurpose::ClientAuth,
    );
    // A trusted CA, but the server's certificate is for another name than `localhost`.
    let (port, seen) = server_named(&ca, &ca, Some("bank.example")).await;
    let client = Client::builder(Environment::Stage)
        .base_url(base_url(port))
        .identity(format!("{}{}", leaf.pem, ca.pem()), leaf.key_pem)
        .trust_only_root_certificate(ca.pem())
        .configure_reqwest_0_13(|http| http.tls_danger_accept_invalid_hostnames(true))
        .retry(RetryPolicy::none())
        .build()
        .unwrap();
    let err = ask(&client).await.unwrap_err();
    assert!(matches!(err, Error::Transport(_)), "{err:?}");
    assert!(seen.lock().unwrap().is_empty());
}

#[cfg(feature = "tokio")]
#[test]
#[cfg_attr(
    all(feature = "native-tls", not(feature = "rustls"), windows),
    ignore = "native-tls alone on Windows refuses a client certificate when the client is built"
)]
fn identities_are_checked_when_the_client_is_built() {
    let ca = Ca::new("monobank-sdk test CA");
    let leaf = ca.issue(
        params("monobank-sdk test TPP"),
        ExtendedKeyUsagePurpose::ClientAuth,
    );
    let build = |cert: &str, key: &str| {
        Client::builder(Environment::Stage)
            .identity(cert.to_owned(), key.to_owned())
            .build()
    };
    assert!(build(&leaf.pem, &leaf.key_pem).is_ok());
    for (cert, key) in [
        ("", leaf.key_pem.as_str()),
        (leaf.pem.as_str(), ""),
        (leaf.key_pem.as_str(), leaf.pem.as_str()),
        (
            leaf.pem.as_str(),
            "-----BEGIN ENCRYPTED PRIVATE KEY-----\nAAAA\n-----END ENCRYPTED PRIVATE KEY-----\n",
        ),
    ] {
        let err = build(cert, key).unwrap_err();
        assert!(matches!(err, Error::InvalidRequest(_)), "{err:?}");
        // The error never quotes the key.
        assert!(!err.to_string().contains("PRIVATE KEY-----\n"), "{err}");
    }
    let err = Client::builder(Environment::Stage)
        .identity(leaf.pem, leaf.key_pem)
        .trust_only_root_certificate("not a certificate")
        .build()
        .unwrap_err();
    assert!(matches!(err, Error::InvalidRequest(_)), "{err:?}");
    // A root framed as PEM but not a certificate: refused by build, not at the first
    // request.
    let garbage = "-----BEGIN CERTIFICATE-----\nAAAA\n-----END CERTIFICATE-----\n";
    let leaf = ca.issue(
        params("monobank-sdk test TPP"),
        ExtendedKeyUsagePurpose::ClientAuth,
    );
    let err = Client::builder(Environment::Stage)
        .identity(leaf.pem, leaf.key_pem)
        .trust_only_root_certificate(garbage)
        .build()
        .unwrap_err();
    assert!(matches!(err, Error::InvalidRequest(_)), "{err:?}");
}

#[cfg(feature = "tokio")]
#[test]
#[cfg_attr(
    not(all(feature = "native-tls", not(feature = "rustls"), windows)),
    ignore = "only native-tls alone on Windows refuses a client certificate"
)]
fn native_tls_alone_on_windows_is_refused_when_built() {
    let ca = Ca::new("monobank-sdk test CA");
    let leaf = ca.issue(
        params("monobank-sdk test TPP"),
        ExtendedKeyUsagePurpose::ClientAuth,
    );
    let err = Client::builder(Environment::Stage)
        .identity(leaf.pem, leaf.key_pem)
        .build()
        .unwrap_err();
    assert!(matches!(err, Error::InvalidRequest(_)), "{err:?}");
    assert!(err.to_string().contains("rustls feature"), "{err}");
}

#[cfg(feature = "blocking")]
#[tokio::test]
#[cfg_attr(
    all(feature = "native-tls", not(feature = "rustls"), windows),
    ignore = "schannel needs a different identity format"
)]
async fn blocking_presents_the_leaf_over_tls() {
    let ca = Ca::new("Test CA");
    let leaf = ca.issue(params("Test TPP"), ExtendedKeyUsagePurpose::ClientAuth);
    let (port, seen) = server(&ca, &ca).await;
    let client = blocking::Client::builder(Environment::Stage)
        .base_url(base_url(port))
        .identity(format!("{}{}", leaf.pem, ca.pem()), leaf.key_pem)
        .trust_only_root_certificate(ca.pem())
        .retry(RetryPolicy::none())
        .build()
        .unwrap();
    let result = tokio::task::spawn_blocking(move || client.consent_status(&ConsentId::new("c")))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(result, ConsentStatus::Valid);
    assert_eq!(*seen.lock().unwrap(), [leaf.der]);
}

/// The error of the blocking client, below, from the async one (#448, item 4).
#[cfg(all(feature = "tokio", feature = "rustls"))]
#[test]
fn a_mismatched_key_is_refused_when_the_client_is_built() {
    let ca = Ca::new("Test CA");
    let leaf = ca.issue(params("Test TPP"), ExtendedKeyUsagePurpose::ClientAuth);
    let other = KeyPair::generate_for(algorithm()).unwrap();
    let err = Client::builder(Environment::Stage)
        .identity(leaf.pem, other.serialize_pem())
        .build()
        .unwrap_err();
    assert!(matches!(err, Error::InvalidRequest(_)), "{err:?}");
    assert!(err.to_string().contains("does not belong"), "{err}");
    assert!(!format!("{err:?}").contains("PRIVATE KEY"));
}

#[cfg(all(feature = "blocking", feature = "rustls"))]
#[test]
fn blocking_refuses_a_mismatched_key_before_ureq() {
    let ca = Ca::new("Test CA");
    let leaf = ca.issue(params("Test TPP"), ExtendedKeyUsagePurpose::ClientAuth);
    let other = KeyPair::generate_for(algorithm()).unwrap();
    let err = blocking::Client::builder(Environment::Stage)
        .identity(leaf.pem, other.serialize_pem())
        .build()
        .unwrap_err();
    assert!(matches!(err, Error::InvalidRequest(_)));
    assert!(!format!("{err:?}").contains("PRIVATE KEY"));
}

#[cfg(feature = "blocking")]
#[test]
#[cfg_attr(
    not(all(feature = "native-tls", not(feature = "rustls"), windows)),
    ignore = "only native-tls alone on Windows refuses a client certificate"
)]
fn blocking_with_native_tls_alone_on_windows_is_refused_when_built() {
    let ca = Ca::new("Test CA");
    let leaf = ca.issue(params("Test TPP"), ExtendedKeyUsagePurpose::ClientAuth);
    let err = blocking::Client::builder(Environment::Stage)
        .identity(leaf.pem, leaf.key_pem)
        .build()
        .unwrap_err();
    assert!(matches!(err, Error::InvalidRequest(_)), "{err:?}");
    assert!(err.to_string().contains("rustls feature"), "{err}");
}

/// The file the child process of the next test takes as the system's roots.
#[cfg(all(target_os = "linux", feature = "tokio", feature = "blocking"))]
const SYSTEM_ROOTS: &str = "SSL_CERT_FILE";

/// A root given by the application replaces the system's: a host signed by a system root
/// is then refused. Linux only: there the system's roots can be named by a variable, read
/// by a process of its own.
#[cfg(all(target_os = "linux", feature = "tokio", feature = "blocking"))]
#[test]
fn a_given_root_replaces_the_system_roots() {
    let file = std::env::temp_dir().join(format!("mb-system-roots-{}.pem", std::process::id()));
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "system_roots_child", "--ignored"])
        .env(SYSTEM_ROOTS, &file)
        .env_remove("SSL_CERT_DIR")
        .output()
        .unwrap();
    let _ = std::fs::remove_file(&file);
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(output.status.success(), "{text}");
    assert!(text.contains("1 passed"), "{text}");
}

#[cfg(all(target_os = "linux", feature = "tokio", feature = "blocking"))]
#[tokio::test]
#[ignore = "run by a_given_root_replaces_the_system_roots, with its own system roots"]
async fn system_roots_child() {
    let Some(file) = std::env::var_os(SYSTEM_ROOTS) else {
        return;
    };
    let system = Ca::new("monobank-sdk test system CA");
    let own = Ca::new("monobank-sdk test own CA");
    std::fs::write(file, system.pem()).unwrap();
    let tpp = system.issue(
        params("monobank-sdk test TPP"),
        ExtendedKeyUsagePurpose::ClientAuth,
    );
    let (port, _) = server(&system, &system).await;

    let identity = || (format!("{}{}", tpp.pem, system.pem()), tpp.key_pem.clone());
    let asynchronous = |root: Option<String>| {
        let (cert, key) = identity();
        let mut builder = Client::builder(Environment::Stage)
            .base_url(base_url(port))
            .identity(cert, key)
            .retry(RetryPolicy::none());
        if let Some(root) = root {
            builder = builder.trust_only_root_certificate(root);
        }
        builder.build().unwrap()
    };
    let blocking_answer = |root: Option<String>| {
        let (cert, key) = identity();
        tokio::task::spawn_blocking(move || {
            let mut builder = blocking::Client::builder(Environment::Stage)
                .base_url(base_url(port))
                .identity(cert, key)
                .retry(RetryPolicy::none());
            if let Some(root) = root {
                builder = builder.trust_only_root_certificate(root);
            }
            builder
                .build()
                .unwrap()
                .consent_status(&ConsentId::new("c"))
        })
    };

    // Without a root of its own the host is trusted: the CA is one of the system's here.
    ask(&asynchronous(None)).await.unwrap();
    blocking_answer(None).await.unwrap().unwrap();

    let error = ask(&asynchronous(Some(own.pem()))).await.unwrap_err();
    assert!(
        matches!(&error, Error::Transport(e) if e.is_permanent()),
        "{error:?}"
    );
    let error = blocking_answer(Some(own.pem())).await.unwrap().unwrap_err();
    assert!(
        matches!(&error, Error::Transport(e) if e.is_permanent()),
        "{error:?}"
    );
}

/// The blocking client refuses it too, not only at the first handshake.
#[cfg(all(feature = "blocking", feature = "rustls"))]
#[test]
fn a_root_that_is_no_certificate_is_refused_by_the_blocking_build() {
    let ca = Ca::new("monobank-sdk test CA");
    let leaf = ca.issue(
        params("monobank-sdk test TPP"),
        ExtendedKeyUsagePurpose::ClientAuth,
    );
    // Two real roots in one PEM are taken.
    let other = Ca::new("monobank-sdk test other CA");
    blocking::Client::builder(Environment::Stage)
        .identity(leaf.pem.clone(), leaf.key_pem.clone())
        .trust_only_root_certificate(format!("{}{}", ca.pem(), other.pem()))
        .build()
        .unwrap();
    let garbage = "-----BEGIN CERTIFICATE-----\nAAAA\n-----END CERTIFICATE-----\n";
    let error = blocking::Client::builder(Environment::Stage)
        .identity(leaf.pem, leaf.key_pem)
        .trust_only_root_certificate(garbage)
        .build()
        .unwrap_err();
    assert!(matches!(error, Error::InvalidRequest(_)), "{error:?}");
}
