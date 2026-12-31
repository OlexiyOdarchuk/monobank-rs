//! Why a connection failed is in `source()`, in both clients: the expired certificate, the
//! wrong name, the unknown issuer. The text names no address and no credential.

#![cfg(all(
    feature = "blocking",
    feature = "tokio",
    any(feature = "rustls", feature = "native-tls")
))]
#![allow(
    clippy::unwrap_used,
    reason = "helpers outside #[test] functions: clippy.toml allows unwrap only inside them"
)]

use std::io::{Read as _, Write as _};
use std::net::TcpListener;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use monobank_core::{
    ApiRequest, Call, Error, RetryPolicy, TokenAuth, Transport, TransportError, blocking,
};
use rcgen::{
    BasicConstraints, CertificateParams, DnType, ExtendedKeyUsagePurpose, IsCa, Issuer, KeyPair,
    KeyUsagePurpose,
};

/// A certificate authority and its PEM.
struct Ca {
    issuer: Issuer<'static, KeyPair>,
    pem: String,
}

fn ca(name: &str) -> Ca {
    let key = KeyPair::generate().unwrap();
    let mut params = CertificateParams::new(Vec::<String>::new()).unwrap();
    params.distinguished_name.push(DnType::CommonName, name);
    params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    params.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign];
    let pem = params.self_signed(&key).unwrap().pem();
    Ca {
        issuer: Issuer::new(params, key),
        pem,
    }
}

/// The time that many months of 30 days from now, back if negative.
fn months_from_now(months: i64) -> SystemTime {
    let span = Duration::from_secs(months.unsigned_abs() * 30 * 24 * 3600);
    if months < 0 {
        SystemTime::now() - span
    } else {
        SystemTime::now() + span
    }
}

/// A TLS server whose certificate `ca` signed for `name`; answers `{}`. Its URL.
fn server(ca: &Ca, name: &str, expired: bool) -> String {
    let key = KeyPair::generate().unwrap();
    let mut params = CertificateParams::new(vec![name.to_owned()]).unwrap();
    params.distinguished_name.push(DnType::CommonName, name);
    params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
    // Months from now: macOS refuses a certificate that is valid for more than 825 days.
    let (from, to) = if expired { (-8, -2) } else { (-2, 8) };
    params.not_before = months_from_now(from).into();
    params.not_after = months_from_now(to).into();
    let certificate = params.signed_by(&key, &ca.issuer).unwrap();
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let config = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(
            vec![certificate.der().clone()],
            rustls::pki_types::PrivatePkcs8KeyDer::from(key.serialize_der()).into(),
        )
        .unwrap();
    let config = Arc::new(config);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for tcp in listener.incoming() {
            let Ok(tcp) = tcp else { return };
            let session = rustls::ServerConnection::new(Arc::clone(&config)).unwrap();
            let mut tls = rustls::StreamOwned::new(session, tcp);
            let mut head = Vec::new();
            let mut chunk = [0; 1024];
            while !head.windows(4).any(|w| w == b"\r\n\r\n") {
                match tls.read(&mut chunk) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => head.extend_from_slice(chunk.get(..n).unwrap()),
                }
            }
            let _ = tls
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}");
            tls.conn.send_close_notify();
            let _ = tls.flush();
        }
    });
    format!("https://localhost:{port}")
}

fn post() -> Call<serde_json::Value> {
    Call::json(ApiRequest::post("/pay").query("q", "QUERY-SECRET"))
}

/// The answer to one POST in the async and the blocking client, both trusting only `root`.
async fn both(url: &str, root: &str) -> [monobank_core::Result<serde_json::Value>; 2] {
    let auth = || TokenAuth::new("TOKEN-SECRET".into());
    let client = Transport::builder("https://api.monobank.ua")
        .base_url(url)
        .root_certificate(root)
        .retry(RetryPolicy::none())
        .build()
        .unwrap();
    let first = client.execute_call(post(), &auth()).await;
    let client = blocking::Transport::builder("https://api.monobank.ua")
        .base_url(url)
        .root_certificate(root)
        .retry(RetryPolicy::none())
        .build()
        .unwrap();
    let second = tokio::task::spawn_blocking(move || client.execute_call(post(), &auth()))
        .await
        .unwrap();
    [first, second]
}

fn causes(error: &TransportError) -> String {
    let mut text = String::new();
    let mut next = std::error::Error::source(error);
    while let Some(cause) = next {
        text += &cause.to_string();
        text += " | ";
        next = cause.source();
    }
    text
}

#[tokio::test]
async fn the_cause_names_what_is_wrong_with_the_certificate() {
    let bank = ca("Bank CA");
    let other = ca("Other CA");
    let good = server(&bank, "localhost", false);
    for answer in both(&good, &bank.pem).await {
        answer.unwrap();
    }
    // Words of rustls (the shorter ones from the system's verifier) and of OpenSSL; the
    // system's TLS elsewhere has its own, in the user's language.
    let cases = [
        (
            server(&bank, "localhost", true),
            &bank.pem,
            ["certificate expired", "Expired", "certificate has expired"],
        ),
        (
            server(&bank, "other.example", false),
            &bank.pem,
            ["not valid for name", "NotValidForName", "hostname mismatch"],
        ),
        (
            good,
            &other.pem,
            [
                "UnknownIssuer",
                "unknown issuer",
                "unable to get local issuer certificate",
            ],
        ),
    ];
    for (url, root, words) in cases {
        for (client, answer) in ["async", "blocking"].iter().zip(both(&url, root).await) {
            let Err(Error::Transport(error)) = answer else {
                panic!("{client}: {answer:?}");
            };
            let text = causes(&error);
            assert!(error.is_connect(), "{client}: {error:?}");
            assert!(error.is_permanent(), "{client}: {error:?}");
            if !cfg!(feature = "native-tls") || cfg!(target_os = "linux") {
                assert!(
                    words.iter().any(|word| text.contains(word)),
                    "{client}: {text}"
                );
            }
            let port = url.rsplit(':').next().unwrap();
            for hidden in ["SECRET", "/pay", "127.0.0.1", port] {
                let all = format!("{error} {error:?} {text}");
                assert!(!all.contains(hidden), "{client}: {hidden} in {all}");
            }
        }
    }
}

/// The system's reason of a refused connection is there too.
#[tokio::test]
async fn the_cause_of_a_refused_connection_is_the_systems() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    // Keeps the port from another test while nothing listens on it.
    let _held = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
    let _server = listener.accept().unwrap();
    drop(listener);
    for answer in both(&format!("https://localhost:{port}"), &ca("CA").pem).await {
        let Err(Error::Transport(error)) = answer else {
            panic!("{answer:?}");
        };
        assert!(error.is_connect() && !error.is_permanent(), "{error:?}");
        assert!(causes(&error).contains("os error"), "{}", causes(&error));
    }
}
