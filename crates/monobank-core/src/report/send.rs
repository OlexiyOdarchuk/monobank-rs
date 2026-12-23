//! The sender, compiled only with the `autoreport` feature: the feature is the
//! application's consent, and without it the crate has no code that sends a report.
//!
//! A report that passes the vocabulary check is posted once per process per signature,
//! at most 20 an hour, in the background: on the running tokio runtime, or on a thread
//! of its own with a small runtime when the call came from outside one. The request has
//! a 5 s timeout; a failure is logged at `debug` and nothing else, so the app never
//! waits on it or sees it fail.

use std::time::{Duration, Instant};

use super::payload::Behaviour;
use super::{state, validate};

/// Where reports go: the Worker in `edge/`, which opens or updates the GitHub issue.
pub(crate) const ENDPOINT: &str = "https://monobank.ishawyha.dev/report/v1";

const TIMEOUT: Duration = Duration::from_secs(5);

/// Why `report` is not sent, if it is not: not a release, a `debug` build, a process
/// cargo started (`cargo test --release`, whatever client the receiver has), a client
/// set up for tests (its base URL overridden) or with an HTTP client the app adjusts,
/// or a part outside the shared vocabulary.
pub(crate) fn held(report: &Behaviour, build: Build) -> Option<&'static str> {
    if !validate::release(&report.env.sdk) {
        Some("not a release version")
    } else if build.debug {
        Some("a debug build")
    } else if build.under_cargo {
        Some("the process was started by cargo")
    } else if let Some(why) = report.via.held {
        Some(why)
    } else if let Err(part) = validate::check(report) {
        tracing::debug!(target: "monobank::report", part, "a part is outside the shared vocabulary");
        Some("a part is outside the shared vocabulary")
    } else {
        None
    }
}

/// What the running program is, as [`held`] reads it; [`Build::current`] in the SDK,
/// any value in tests.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Build {
    /// Built with `debug_assertions` (`cargo test`, `cargo run`).
    pub(crate) debug: bool,
    /// Started by cargo, which sets `CARGO` and `CARGO_MANIFEST_DIR` for what it runs:
    /// `cargo test --release` and `cargo run --release`.
    pub(crate) under_cargo: bool,
}

impl Build {
    pub(crate) fn current() -> Self {
        Self {
            debug: cfg!(debug_assertions),
            under_cargo: std::env::var_os("CARGO").is_some()
                || std::env::var_os("CARGO_MANIFEST_DIR").is_some(),
        }
    }
}

/// Sends `report`; the caller checked [`held`].
pub(crate) fn send(report: &Behaviour) {
    if !state::start_send(&report.signature(), Instant::now()) {
        tracing::debug!(
            target: "monobank::report",
            "the report is not sent: already sent, or 20 sent this hour"
        );
        return;
    }
    spawn(post(
        ENDPOINT.to_owned(),
        report.payload().to_owned(),
        report.via.proxy.clone(),
    ));
}

fn spawn(task: impl Future<Output = ()> + Send + 'static) {
    if let Ok(runtime) = tokio::runtime::Handle::try_current() {
        drop(runtime.spawn(task));
        return;
    }
    let thread = std::thread::Builder::new()
        .name("monobank-report".to_owned())
        .spawn(move || {
            if let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            {
                runtime.block_on(task);
            }
        });
    if thread.is_err() {
        tracing::debug!(target: "monobank::report", "the report is not sent: no thread");
    }
}

/// A client for one report: through `proxy`, the one the SDK's client sends through,
/// so a report leaves the way the app's calls do (maintainer, 2026-12-23). Without
/// one, reqwest's default applies, the `HTTPS_PROXY` of the environment, as for the
/// SDK's own client.
fn client(proxy: Option<reqwest::Proxy>) -> Option<reqwest::Client> {
    let mut builder = reqwest::Client::builder()
        .timeout(TIMEOUT)
        .redirect(reqwest::redirect::Policy::none());
    if let Some(proxy) = proxy {
        builder = builder.proxy(proxy);
    }
    builder.build().ok()
}

/// Posts the payload. A client of its own each time: a pooled client would be tied to
/// the runtime it first ran on, and there are at most 20 sends an hour. It is built on
/// the blocking pool, as building one reads the system's certificates.
pub(crate) async fn post(url: String, payload: String, proxy: Option<reqwest::Proxy>) {
    let Ok(Some(client)) = tokio::task::spawn_blocking(move || client(proxy)).await else {
        tracing::debug!(target: "monobank::report", "the report is not sent: no HTTP client");
        return;
    };
    let response = client
        .post(url)
        .header(http::header::CONTENT_TYPE, "application/json")
        .header(http::header::USER_AGENT, crate::USER_AGENT)
        .body(payload)
        .send()
        .await;
    match response {
        Ok(response) if response.status().is_success() => {
            tracing::debug!(target: "monobank::report", "the report was sent");
        }
        Ok(response) => tracing::debug!(
            target: "monobank::report",
            status = response.status().as_u16(),
            "the report server refused the report"
        ),
        Err(_) => tracing::debug!(
            target: "monobank::report",
            "the report could not be sent"
        ),
    }
}

#[cfg(test)]
mod tests {
    use wiremock::matchers::{header, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    use super::*;

    #[tokio::test]
    async fn the_payload_is_posted_as_json() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/report/v1"))
            .and(header("content-type", "application/json"))
            .respond_with(ResponseTemplate::new(202))
            .expect(1)
            .mount(&server)
            .await;
        post(
            format!("{}/report/v1", server.uri()),
            "{\"v\":1}".to_owned(),
            None,
        )
        .await;
        let requests = server.received_requests().await.unwrap();
        assert_eq!(requests[0].body, b"{\"v\":1}");
        // A refusal or no server at all is quiet.
        post(format!("{}/other", server.uri()), String::new(), None).await;
        post(
            "http://127.0.0.1:9/report/v1".to_owned(),
            String::new(),
            None,
        )
        .await;
    }

    /// The maintainer's decision of 2026-12-23: a report goes through the proxy the
    /// client is set up with, not around it.
    #[tokio::test]
    async fn a_report_goes_through_the_client_s_proxy() {
        let proxy = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(202))
            .expect(1)
            .mount(&proxy)
            .await;
        let transport = crate::Transport::builder("https://api.monobank.ua")
            .proxy(proxy.uri())
            .build()
            .unwrap();
        let via = transport.report_via();
        assert_eq!(via.held, None);
        post(
            "http://report.invalid/report/v1".to_owned(),
            "{\"v\":1}".to_owned(),
            via.proxy.clone(),
        )
        .await;
        let requests = proxy.received_requests().await.unwrap();
        assert_eq!(requests.len(), 1, "the request went to the proxy");
        assert_eq!(requests[0].url.path(), "/report/v1");
        assert_eq!(requests[0].body, b"{\"v\":1}");
    }

    #[test]
    fn the_endpoint_is_the_worker() {
        assert_eq!(ENDPOINT, "https://monobank.ishawyha.dev/report/v1");
    }
}
