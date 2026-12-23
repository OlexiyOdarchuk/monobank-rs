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

/// Sends `report` if it may be sent.
pub(crate) fn send(report: &Behaviour) {
    if let Err(part) = validate::check(report) {
        tracing::debug!(
            target: "monobank::report",
            part,
            "the report is not sent: a part is outside the shared vocabulary"
        );
        return;
    }
    if !state::start_send(&report.signature(), Instant::now()) {
        tracing::debug!(
            target: "monobank::report",
            "the report is not sent: already sent, or 20 sent this hour"
        );
        return;
    }
    spawn(post(ENDPOINT.to_owned(), report.payload().to_owned()));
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

/// Posts the payload. A client of its own each time: a pooled client would be tied to
/// the runtime it first ran on, and there are at most 20 sends an hour.
pub(crate) async fn post(url: String, payload: String) {
    let Ok(client) = reqwest::Client::builder()
        .timeout(TIMEOUT)
        .redirect(reqwest::redirect::Policy::none())
        .build()
    else {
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
        )
        .await;
        let requests = server.received_requests().await.unwrap();
        assert_eq!(requests[0].body, b"{\"v\":1}");
        // A refusal or no server at all is quiet.
        post(format!("{}/other", server.uri()), String::new()).await;
        post("http://127.0.0.1:9/report/v1".to_owned(), String::new()).await;
    }

    #[test]
    fn the_endpoint_is_the_worker() {
        assert_eq!(ENDPOINT, "https://monobank.ishawyha.dev/report/v1");
    }
}
