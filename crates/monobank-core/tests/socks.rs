//! A SOCKS proxy of the environment in the async client. The variables belong to the
//! process, so each case runs in a child.

#![cfg(feature = "tokio")]
#![allow(
    clippy::unwrap_used,
    reason = "helpers outside #[test] functions: clippy.toml allows unwrap only inside them"
)]

use std::io::{Read as _, Write as _};
use std::net::{TcpListener, TcpStream};
use std::sync::mpsc;
use std::time::Duration;

use monobank_core::{ApiRequest, Error, RetryPolicy, TokenAuth, Transport};

const BASE: &str = "MONOBANK_TEST_SOCKS_BASE";
const EXPECTED: &str = "MONOBANK_TEST_SOCKS_EXPECTED";

/// What the proxy was asked for: the host as the client sent it, the port, and the login.
#[derive(Debug, PartialEq)]
struct Asked {
    host: String,
    port: u16,
    login: Option<String>,
}

fn take<const N: usize>(stream: &mut TcpStream) -> [u8; N] {
    let mut bytes = [0; N];
    stream.read_exact(&mut bytes).unwrap();
    bytes
}

fn text(stream: &mut TcpStream) -> String {
    let [length] = take(stream);
    let mut bytes = vec![0; usize::from(length)];
    stream.read_exact(&mut bytes).unwrap();
    String::from_utf8(bytes).unwrap()
}

/// One connection of a SOCKS5 proxy (RFC 1928, RFC 1929) that is the bank too: it answers
/// the HTTP request sent through the tunnel. `reply` is the proxy's reply code (0: done).
fn proxy(reply: u8) -> (u16, mpsc::Receiver<(Asked, String)>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        let [version, count] = take(&mut stream);
        assert_eq!(version, 5);
        let mut methods = vec![0; usize::from(count)];
        stream.read_exact(&mut methods).unwrap();
        let login = if methods.contains(&2) {
            stream.write_all(&[5, 2]).unwrap();
            assert_eq!(take(&mut stream), [1]);
            let login = format!("{}:{}", text(&mut stream), text(&mut stream));
            stream.write_all(&[1, 0]).unwrap();
            Some(login)
        } else {
            stream.write_all(&[5, 0]).unwrap();
            None
        };
        let [version, command, _, kind] = take(&mut stream);
        assert_eq!((version, command), (5, 1));
        let host = match kind {
            1 => std::net::Ipv4Addr::from(take::<4>(&mut stream)).to_string(),
            3 => text(&mut stream),
            other => unreachable!("address type {other}"),
        };
        let port = u16::from_be_bytes(take(&mut stream));
        stream
            .write_all(&[5, reply, 0, 1, 0, 0, 0, 0, 0, 0])
            .unwrap();
        let mut head = String::new();
        if reply == 0 {
            while !head.ends_with("\r\n\r\n") {
                head.push(char::from(take::<1>(&mut stream)[0]));
            }
            stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}")
                .unwrap();
        }
        tx.send((Asked { host, port, login }, head)).unwrap();
    });
    (port, rx)
}

fn run_child(variable: &str, proxy: &str, base: &str, expected: &str) {
    let mut command = std::process::Command::new(std::env::current_exe().unwrap());
    command.args(["--exact", "socks_child", "--ignored", "--nocapture"]);
    for name in ["ALL_PROXY", "HTTP_PROXY", "HTTPS_PROXY", "NO_PROXY"] {
        command
            .env_remove(name)
            .env_remove(name.to_ascii_lowercase());
    }
    let output = command
        .env_remove("REQUEST_METHOD")
        .env(variable, proxy)
        .env(BASE, base)
        .env(EXPECTED, expected)
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success() && text.contains("1 passed"),
        "{text}{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[tokio::test]
#[ignore = "run by the tests that set proxy variables"]
async fn socks_child() {
    let (Ok(base), Ok(expected)) = (std::env::var(BASE), std::env::var(EXPECTED)) else {
        return;
    };
    let client = Transport::builder("https://api.monobank.ua")
        .base_url(base)
        .allow_insecure_base_url(true)
        .retry(RetryPolicy::none())
        .timeout(Duration::from_secs(10))
        .build()
        .unwrap();
    let answer = client
        .execute::<serde_json::Value>(ApiRequest::post("/x"), &TokenAuth::new("TOKEN".into()))
        .await;
    if expected == "answered" {
        answer.unwrap();
        return;
    }
    let Err(error) = answer else {
        panic!("{answer:?}")
    };
    assert!(!error.may_have_been_done(), "{error:?}");
    let Error::Transport(error) = error else {
        panic!("{error:?}")
    };
    assert!(error.is_connect(), "{error:?}");
    let mut all = format!("{error} {error:?}");
    let mut cause = std::error::Error::source(&error);
    while let Some(next) = cause {
        all = format!("{all} {next} {next:?}");
        cause = next.source();
    }
    for hidden in ["s3cret", "TOKEN"] {
        assert!(!all.contains(hidden), "{all}");
    }
}

fn asked(host: &str, login: Option<&str>) -> Asked {
    Asked {
        host: host.to_owned(),
        port: 80,
        login: login.map(str::to_owned),
    }
}

// The name `bank.invalid` never resolves (RFC 6761), so only the proxy can have looked it up.
#[test]
fn socks5h_sends_the_name_to_the_proxy() {
    let (port, seen) = proxy(0);
    let url = format!("socks5h://user:s3cret@127.0.0.1:{port}");
    run_child("ALL_PROXY", &url, "http://bank.invalid", "answered");
    let (request, head) = seen.recv().unwrap();
    assert_eq!(request, asked("bank.invalid", Some("user:s3cret")));
    // The proxy's login stays between the client and the proxy.
    assert!(head.starts_with("POST /x HTTP/1.1\r\n"), "{head}");
    assert!(
        !head.to_ascii_lowercase().contains("proxy-authorization"),
        "{head}"
    );
}

#[test]
fn socks5_sends_an_address() {
    let (port, seen) = proxy(0);
    let url = format!("socks5://127.0.0.1:{port}");
    // An address for documentation (RFC 5737): nothing is there but the proxy's answer.
    run_child("HTTP_PROXY", &url, "http://192.0.2.7", "answered");
    assert_eq!(seen.recv().unwrap().0, asked("192.0.2.7", None));
}

#[test]
fn a_refusal_of_the_proxy_is_a_failed_connection() {
    // 5: connection refused.
    let (port, seen) = proxy(5);
    let url = format!("socks5h://user:s3cret@127.0.0.1:{port}");
    run_child("all_proxy", &url, "http://bank.invalid", "refused");
    assert_eq!(seen.recv().unwrap().0.host, "bank.invalid");
}
