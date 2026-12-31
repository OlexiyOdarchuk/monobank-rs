use crate::{AcquiringWebhookSigner, PersonalWebhookSigner, invalid};
use http::{Method, StatusCode};
use jiff::Timestamp;
use monobank_core::Result;
use percent_encoding::percent_decode_str;
use serde_json::{Value, json};
use std::cmp::Reverse;
use wiremock::matchers::{method, path, query_param};
use wiremock::{Mock, MockServer, Request, ResponseTemplate};

/// A loopback bank. Keep it alive while clients use [`Self::base_url`].
/// Mount each route once per server. The first matching response wins.
pub struct MockMonobank(MockServer);

// The address is all a test needs to tell servers apart; the mocks behind it hold
// fixture bodies that would only flood a failing assert's output.
impl std::fmt::Debug for MockMonobank {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MockMonobank")
            .field("base_url", &self.0.uri())
            .finish_non_exhaustive()
    }
}

impl MockMonobank {
    /// Starts an empty server. Unmatched requests get HTTP 404.
    pub async fn start() -> Self {
        Self(
            MockServer::builder()
                .disable_request_recording()
                .start()
                .await,
        )
    }

    /// The URL for the SDK's client builders.
    #[must_use]
    pub fn base_url(&self) -> String {
        self.0.uri()
    }

    /// Serves a fixed HTTP 200 JSON response for an exact method and path, whatever the
    /// query and body of the request. For another status there is
    /// [`mount_status`](Self::mount_status).
    ///
    /// # Errors
    /// Returns `Error::InvalidRequest` for a `route` that is no path: it must start with `/`
    /// and have no query (`?`) or fragment.
    pub async fn mount_json(&self, verb: Method, route: &str, body: &Value) -> Result<()> {
        self.mount_status(verb, route, StatusCode::OK, body).await
    }

    /// Serves a fixed response with `status` for an exact method and path, as
    /// [`mount_json`](Self::mount_json) does with 200: a 201 or a 204 that a call expects,
    /// or a 429 or a 500 that your code must handle. `body` is `&json!(..)`, or `None` for
    /// an answer without a body.
    ///
    /// The client repeats a read after a 429 or a 5xx, with pauses; with
    /// `retry(RetryPolicy::none())` a test does not wait for that.
    ///
    /// ```
    /// use http::{Method, StatusCode};
    /// use monobank_personal::{Client, Error, RetryPolicy};
    /// use monobank_testkit::MockMonobank;
    /// use serde_json::json;
    ///
    /// # #[tokio::main(flavor = "current_thread")]
    /// # async fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// let bank = MockMonobank::start().await;
    /// let body = json!({"errorDescription": "Too many requests"});
    /// bank.mount_status(
    ///     Method::GET,
    ///     "/personal/client-info",
    ///     StatusCode::TOO_MANY_REQUESTS,
    ///     &body,
    /// )
    /// .await?;
    /// let client = Client::builder("fake")
    ///     .base_url(bank.base_url())
    ///     .retry(RetryPolicy::none())
    ///     .build()?;
    /// assert!(matches!(
    ///     client.client_info().await,
    ///     Err(Error::Api(error)) if error.is_rate_limited()
    /// ));
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// # Errors
    /// Returns `Error::InvalidRequest` for a `route` that is no path, as `mount_json` does,
    /// and for a 1xx `status`, which is never the final answer.
    pub async fn mount_status(
        &self,
        verb: Method,
        route: &str,
        status: StatusCode,
        body: impl Into<Option<&Value>>,
    ) -> Result<()> {
        if !route.starts_with('/') || route.contains(['?', '#']) {
            return Err(invalid(
                "the route of a mock must be a path that starts with `/`, without a query \
                 (`?`): a mock answers whatever the query is",
            ));
        }
        if status.is_informational() {
            return Err(invalid("a 1xx status is not a final answer"));
        }
        let mut answer = ResponseTemplate::new(status.as_u16());
        if let Some(body) = body.into() {
            answer = answer.set_body_json(body);
        }
        let route = route.to_owned();
        Mock::given(move |r: &Request| r.method == verb && r.url.path() == route)
            .respond_with(answer)
            .mount(&self.0)
            .await;
        Ok(())
    }

    /// Serves a 200 on a path of the SDK's own.
    async fn mount_ok(&self, route: &'static str, body: &Value) {
        Mock::given(method("GET"))
            .and(path(route))
            .respond_with(ResponseTemplate::new(200).set_body_json(body))
            .mount(&self.0)
            .await;
    }

    /// Serves `GET /personal/client-info`.
    pub async fn mount_client_info(&self, info: &Value) {
        self.mount_ok("/personal/client-info", info).await;
    }

    /// Serves a rate array at `GET /bank/currency`.
    pub async fn mount_rates(&self, rates: &Value) {
        self.mount_ok("/bank/currency", rates).await;
    }

    /// Serves the personal signer's public key at `GET /bank/sync`.
    pub async fn mount_server_key(&self, signer: &PersonalWebhookSigner) {
        self.mount_ok(
            "/bank/sync",
            &json!({
                "serverKeyId":signer.id,"serverPubKey":signer.public,
                "serverTimeMsec":Timestamp::now().as_millisecond()
            }),
        )
        .await;
    }

    /// Serves the merchant signer's public key at `GET /api/merchant/pubkey`.
    pub async fn mount_pubkey(&self, signer: &AcquiringWebhookSigner) {
        self.mount_ok("/api/merchant/pubkey", &json!({"key":signer.public}))
            .await;
    }

    /// Serves `GET /api/merchant/invoice/status` for the fixture's `invoiceId`.
    ///
    /// # Errors
    /// Returns `Error::InvalidRequest` without a nonempty string `invoiceId`.
    pub async fn mount_invoice_status(&self, invoice: &Value) -> Result<()> {
        let id = invoice
            .get("invoiceId")
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty())
            .ok_or_else(|| invalid("missing invoiceId"))?;
        Mock::given(method("GET"))
            .and(path("/api/merchant/invoice/status"))
            .and(query_param("invoiceId", id))
            .respond_with(ResponseTemplate::new(200).set_body_json(invoice))
            .mount(&self.0)
            .await;
        Ok(())
    }

    /// Serves `GET /personal/statement/{account}/{from}[/{to}]` for one account.
    /// Both Unix seconds are inclusive. An omitted end means now. Each page holds
    /// the newest 500 matching rows, in input order for ties.
    ///
    /// # Errors
    /// Returns `Error::InvalidRequest` if a row lacks an integer `time`.
    pub async fn mount_statements(&self, account: &str, rows: Vec<Value>) -> Result<()> {
        let mut timed = Vec::with_capacity(rows.len());
        for row in rows {
            let time = row
                .get("time")
                .and_then(Value::as_i64)
                .ok_or_else(|| invalid("missing statement time"))?;
            timed.push((time, row));
        }
        timed.sort_by_key(|(time, _)| Reverse(*time));
        let account = account.to_owned();
        Mock::given(method("GET"))
            .and(move |r: &Request| {
                r.url
                    .path()
                    .strip_prefix("/personal/statement/")
                    .and_then(|rest| rest.split('/').next())
                    .is_some_and(|id| percent_decode_str(id).eq(account.bytes()))
            })
            .respond_with(move |r: &Request| {
                let Some((from, to)) = window(r.url.path(), Timestamp::now().as_second()) else {
                    return ResponseTemplate::new(400)
                        .set_body_json(json!({"errorDescription":"Invalid period"}));
                };
                let start = timed.partition_point(|(time, _)| *time > to);
                let page: Vec<_> = timed
                    .iter()
                    .skip(start)
                    .take_while(|(time, _)| *time >= from)
                    .take(500)
                    .map(|(_, row)| row)
                    .collect();
                ResponseTemplate::new(200).set_body_json(page)
            })
            .mount(&self.0)
            .await;
        Ok(())
    }
}

fn window(path: &str, now: i64) -> Option<(i64, i64)> {
    let mut parts = path.split('/').skip(4);
    let from: i64 = parts.next()?.parse().ok()?;
    let to = parts
        .next()
        .map(str::parse)
        .transpose()
        .ok()?
        .unwrap_or(now);
    (parts.next().is_none() && to > from && to.saturating_sub(from) <= 2_682_000)
        .then_some((from, to))
}

#[cfg(test)]
mod tests {
    use super::window;

    #[test]
    fn accepts_the_maximum_period_and_rejects_malformed_or_empty_windows() {
        assert_eq!(
            window("/personal/statement/0/1/2682001", 0),
            Some((1, 2682001))
        );
        assert_eq!(window("/personal/statement/0/1", 2), Some((1, 2)));
        for period in [
            "1/2682002",
            "1/1",
            "2/1",
            "1/no",
            "no/2",
            "1/2/3",
            "1/",
            "1",
            "",
        ] {
            assert_eq!(window(&format!("/personal/statement/0/{period}"), 1), None);
        }
    }
}
