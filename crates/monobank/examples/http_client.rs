//! The HTTP side of a client: timeouts, a proxy, a private CA, and what a
//! `TransportError` says. The tests make real connection failures on this machine, so
//! they need no network.
//!
//! ```sh
//! cargo run -p monobank --example http_client
//! MONO_PROXY=http://proxy.internal:3128 cargo run -p monobank --example http_client
//! cargo test -p monobank --example http_client
//! ```
//!
//! The pieces between `// region: name` and `// endregion` are shown on the
//! documentation site (HTTP client and TLS).

use std::time::Duration;

use monobank::personal::PublicClient;
use monobank::{Error, TransportError};

type Result<T = ()> = std::result::Result<T, Box<dyn std::error::Error>>;

// region: builder
fn client() -> Result<PublicClient> {
    let mut builder = PublicClient::builder()
        // One attempt, from connecting to the last byte (default 60 s). A retry gets
        // the time again.
        .timeout(Duration::from_secs(20))
        // Connecting with the TLS handshake (default 10 s).
        .connect_timeout(Duration::from_secs(5));
    // Without `proxy`, the environment's HTTPS_PROXY and NO_PROXY are used.
    if let Ok(proxy) = std::env::var("MONO_PROXY") {
        builder = builder.proxy(proxy);
    }
    // A private CA, for a TLS-inspecting proxy you control. The bank needs none.
    if let Ok(file) = std::env::var("MONO_EXTRA_CA_PEM") {
        builder = builder.root_certificate(std::fs::read(file)?);
    }
    // `build` checks the URLs and the certificate; nothing is sent yet.
    Ok(builder.build()?)
}
// endregion

// region: transport
/// A line for the log: what kind of failure, never the URL.
fn describe(error: &TransportError) -> &'static str {
    if error.is_connect() {
        // Name, connection or TLS handshake: the request was not sent.
        "no connection"
    } else if error.is_timeout() {
        "timed out"
    } else if error.is_body() {
        // The bank answered success and its body broke off: a payment may have been made.
        "answer cut off"
    } else {
        "failed before an answer"
    }
}
// endregion

// region: reqwest
/// With the `reqwest-0_13` feature: a setting the builder does not offer. The SDK
/// applies its own settings first and puts back redirects off and certificate checks
/// on afterwards.
#[cfg(feature = "reqwest-0_13")]
fn tuned() -> monobank::Result<PublicClient> {
    PublicClient::builder()
        .configure_reqwest_0_13(|http| http.pool_max_idle_per_host(4))
        .build()
}
// endregion

// Also built with the tests, so the items only `main` uses count as used.
#[tokio::main]
async fn main() -> Result {
    #[cfg(feature = "reqwest-0_13")]
    let _tuned = tuned()?;
    match client()?.rates().await {
        Ok(rates) => println!("{} rates", rates.len()),
        Err(Error::Transport(error)) => println!("{}: {error}", describe(&error)),
        Err(error) => println!("{error}"),
    }
    Ok(())
}

/// A client of a local address, without retries, so each test sees one failure.
#[cfg(test)]
fn local(base_url: &str, timeout: Duration) -> Result<PublicClient> {
    Ok(PublicClient::builder()
        .base_url(base_url)
        .retry(monobank::RetryPolicy::none())
        .timeout(timeout)
        .build()?)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn transport(result: monobank::Result<impl std::fmt::Debug>) -> TransportError {
        match result {
            Err(Error::Transport(error)) => error,
            other => panic!("expected a transport error, got {other:?}"),
        }
    }

    // `TransportError`'s docs: `is_connect` when no connection was made (the request was
    // not sent), `is_timeout` when the time ran out.

    #[tokio::test]
    async fn a_closed_port_is_no_connection() {
        // A port that refuses connections: the listener's, after it is gone, while a connection
        // it accepted is open. No `bind(0)` or `connect` is given the port meanwhile.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let client = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
        let server = listener.accept().unwrap().0;
        drop(listener);
        let _held = (client, server);
        let client = local(&format!("http://127.0.0.1:{port}"), Duration::from_secs(5)).unwrap();
        let error = transport(client.rates().await);
        assert!(error.is_connect());
        assert_eq!(describe(&error), "no connection");
        // The text names no address.
        assert!(!error.to_string().contains(&port.to_string()));
    }

    #[tokio::test]
    async fn a_host_that_never_answers_times_out() {
        // Accepts the connection and never answers.
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let _server = tokio::spawn(async move {
            let mut open = Vec::new();
            while let Ok((socket, _)) = listener.accept().await {
                open.push(socket);
            }
        });
        let client = local(&format!("http://{address}"), Duration::from_millis(300)).unwrap();
        let error = transport(client.rates().await);
        assert!(error.is_timeout());
        assert!(!error.is_connect());
        assert_eq!(describe(&error), "timed out");
    }

    #[test]
    fn a_proxy_that_is_not_http_is_refused_by_build() {
        let result = PublicClient::builder()
            .proxy("ftp://proxy.internal")
            .build();
        assert!(matches!(result, Err(Error::InvalidRequest(_))));
    }

    #[test]
    fn plain_http_to_another_host_is_refused_by_build() {
        let result = PublicClient::builder()
            .base_url("http://example.org")
            .build();
        assert!(matches!(result, Err(Error::InsecureUrl(_))));
    }
}
